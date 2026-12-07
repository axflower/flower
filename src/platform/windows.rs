#![cfg_attr(not(target_os = "windows"), forbid(unsafe_code))]
//! Windows Text Services Framework boundary for Flower.
//!
//! The TSF/COM module is compiled only for Windows. It exports the in-process
//! server entry points, a class factory for the Flower text service, and a
//! text service that maintains per-context engine sessions and applies
//! composition updates through synchronous TSF edit sessions.

pub const TEXT_SERVICE_DESCRIPTION: &str = crate::registration::FLOWER_TEXT_SERVICE_DESCRIPTION;

/// Reports whether the Windows TSF frontend was built.
pub fn is_supported_platform() -> bool {
    cfg!(target_os = "windows")
}

#[cfg(target_os = "windows")]
pub const FLOWER_TEXT_SERVICE_CLSID: windows::core::GUID =
    windows::core::GUID::from_u128(crate::registration::FLOWER_TEXT_SERVICE_CLSID_U128);

#[cfg(target_os = "windows")]
#[allow(non_snake_case)]
mod windows_exports {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::ptr;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use std::sync::{Mutex, MutexGuard};
    use std::thread::ThreadId;

    use crate::engine::{
        map_windows_virtual_key, CompositionUpdate, EngineRouter, KeyEvent, Modifiers,
    };
    use crate::platform::candidate::{
        deferred_action_is_valid, edit_publish_decision, AcceptedCandidateAction,
        CandidatePopupAction, DeferredActionState, DeferredActionTicket, EditPublishDecision,
        PopupRect,
    };
    use crate::platform::composition::{CompositionController, CompositionHost};
    use crate::platform::{CandidatePopupModel, CandidatePopupWindow, PopupError};
    use crate::settings::{Settings, SettingsStore};
    use windows::core::{implement, AsImpl, Error, IUnknown, Interface, Result, GUID, HRESULT};
    use windows::Win32::Foundation::{
        BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_POINTER,
        E_UNEXPECTED, FALSE, LPARAM, RECT, S_FALSE, S_OK, TRUE, WPARAM,
    };
    use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::TextServices::{
        ITfComposition, ITfCompositionSink, ITfContext, ITfContextComposition, ITfContextView,
        ITfEditSession, ITfEditSession_Impl, ITfInsertAtSelection, ITfKeyEventSink,
        ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfRange, ITfTextInputProcessor,
        ITfTextInputProcessor_Impl, ITfThreadMgr, TF_ANCHOR_END, TF_ES_ASYNC, TF_ES_READWRITE,
        TF_ES_SYNC, TF_IAS_QUERYONLY,
    };
    use windows_core::{ComObjectInterface, IUnknownImpl};

    use super::FLOWER_TEXT_SERVICE_CLSID;

    static OBJECT_COUNT: AtomicU32 = AtomicU32::new(0);
    static SERVER_LOCK_COUNT: AtomicU32 = AtomicU32::new(0);

    struct ObjectRegistration;

    impl ObjectRegistration {
        fn new() -> Self {
            OBJECT_COUNT.fetch_add(1, Ordering::SeqCst);
            Self
        }
    }

    impl Drop for ObjectRegistration {
        fn drop(&mut self) {
            let _ = OBJECT_COUNT.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn release_server_lock() -> Result<()> {
        let mut current = SERVER_LOCK_COUNT.load(Ordering::SeqCst);

        while current > 0 {
            match SERVER_LOCK_COUNT.compare_exchange_weak(
                current,
                current - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(()),
                Err(observed) => current = observed,
            }
        }

        Err(E_UNEXPECTED.into())
    }

    fn can_unload() -> bool {
        OBJECT_COUNT.load(Ordering::SeqCst) == 0 && SERVER_LOCK_COUNT.load(Ordering::SeqCst) == 0
    }

    type ActivationToken = u64;

    static NEXT_ACTIVATION_TOKEN: AtomicU64 = AtomicU64::new(1);

    fn next_activation_token() -> ActivationToken {
        NEXT_ACTIVATION_TOKEN.fetch_add(1, Ordering::SeqCst)
    }

    /// A popup window owned by the thread that created it.
    ///
    /// The registration guard keeps `DllCanUnloadNow` false for as long as the
    /// window state exists, including while it is leased out of thread-local
    /// storage for a Win32 call.
    struct ThreadPopup {
        window: CandidatePopupWindow,
        _registration: ObjectRegistration,
    }

    thread_local! {
        static THREAD_POPUPS: RefCell<HashMap<ActivationToken, ThreadPopup>> =
            RefCell::new(HashMap::new());
    }

    fn register_thread_popup(token: ActivationToken, window: CandidatePopupWindow) -> bool {
        let popup = ThreadPopup {
            window,
            _registration: ObjectRegistration::new(),
        };
        match THREAD_POPUPS.try_with(|popups| popups.borrow_mut().insert(token, popup)) {
            Ok(displaced) => {
                // Drop outside the RefCell borrow so a displaced window never
                // runs Win32 destruction while thread-local storage is
                // borrowed.
                drop(displaced);
                true
            }
            Err(_) => false,
        }
    }

    /// Leases a window from the owning thread. The RefCell borrow ends before
    /// the caller performs any Win32 calls, and a non-owner thread is never
    /// given access to an `HWND` created elsewhere.
    fn take_thread_popup(token: ActivationToken, owner_thread: ThreadId) -> Option<ThreadPopup> {
        if std::thread::current().id() != owner_thread {
            return None;
        }

        THREAD_POPUPS
            .try_with(|popups| popups.borrow_mut().remove(&token))
            .ok()
            .flatten()
    }

    fn return_thread_popup(token: ActivationToken, owner_thread: ThreadId, popup: ThreadPopup) {
        if std::thread::current().id() != owner_thread {
            drop(popup);
            return;
        }

        let displaced = THREAD_POPUPS.try_with(|popups| popups.borrow_mut().insert(token, popup));
        drop(displaced);
    }

    fn close_thread_popup(token: ActivationToken, owner_thread: ThreadId) {
        let Some(mut popup) = take_thread_popup(token, owner_thread) else {
            return;
        };

        popup.window.hide();
        let _ = popup.window.destroy();
        drop(popup);
    }

    #[implement(IClassFactory)]
    struct ClassFactory {
        _registration: ObjectRegistration,
    }

    impl ClassFactory {
        fn new() -> Self {
            Self {
                _registration: ObjectRegistration::new(),
            }
        }
    }

    impl IClassFactory_Impl for ClassFactory_Impl {
        fn CreateInstance(
            &self,
            outer: Option<&IUnknown>,
            interface_id: *const GUID,
            object: *mut *mut c_void,
        ) -> Result<()> {
            if object.is_null() || interface_id.is_null() {
                return Err(E_POINTER.into());
            }

            // SAFETY: The null check above establishes that the caller supplied
            // the required output pointer.
            unsafe {
                object.write(ptr::null_mut());
            }

            if outer.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }

            let service: IUnknown = TextService::new().into();

            // SAFETY: `interface_id` and `object` are non-null output pointers,
            // and `service` is a live COM identity. The query adds a reference
            // for the caller; dropping `service` releases only our local one.
            unsafe {
                service.query(interface_id, object).ok()?;
            }

            Ok(())
        }

        fn LockServer(&self, lock: BOOL) -> Result<()> {
            if lock.as_bool() {
                SERVER_LOCK_COUNT.fetch_add(1, Ordering::SeqCst);
                Ok(())
            } else {
                release_server_lock()
            }
        }
    }

    type ContextKey = usize;

    #[derive(Clone)]
    struct ContextEntry {
        context: ITfContext,
        router: EngineRouter,
        composition: Option<ITfComposition>,
        controller: CompositionController,
        popup_model: CandidatePopupModel,
    }

    impl ContextEntry {
        fn new(context: &ITfContext, settings: &Settings) -> Option<Self> {
            let router = EngineRouter::with_page_size(settings.candidate_page_size).ok()?;
            Some(Self {
                context: context.clone(),
                router,
                composition: None,
                controller: CompositionController::new(),
                popup_model: CandidatePopupModel::new(),
            })
        }
    }

    struct Activation {
        thread_manager: ITfThreadMgr,
        keystroke_manager: ITfKeystrokeMgr,
        client_id: u32,
        contexts: HashMap<ContextKey, ContextEntry>,
        /// Unique identity for this activation and its thread-local window.
        token: ActivationToken,
        /// Thread that created the service and owns the popup window.
        owner_thread: ThreadId,
        /// Incremented on every focus transition so stale key work cannot
        /// republish or show a popup after focus changed.
        focus_epoch: u64,
        /// 当前 TSF 服务是否拥有前台焦点。
        foreground: bool,
        shown_context: Option<ContextKey>,
        /// True while a key callback owns the synchronous edit session.
        /// Recursive key callbacks pass through instead of starting another.
        processing: bool,
        /// Immutable settings captured when this activation started.
        settings: Settings,
    }

    type SharedActivation = Rc<RefCell<Option<Activation>>>;

    fn context_key(context: &ITfContext) -> ContextKey {
        // TSF supplies the same COM interface identity across callbacks for a
        // context. The raw interface pointer is stable; a Rust reference
        // address is not.
        context.as_raw() as usize
    }

    /// 查询当前 TSF 焦点文档的 top context。
    ///
    /// 调用方不得同时借用候选激活状态。`None` 表示查询失败或当前没有焦点
    /// context，二者都必须使延迟鼠标动作失效。
    fn focused_context_key(thread_manager: &ITfThreadMgr) -> Option<ContextKey> {
        // SAFETY: The thread manager is retained for the activation lifetime.
        // `GetFocus` and `GetTop` return counted COM references.
        unsafe {
            let document = thread_manager.GetFocus().ok()?;
            let context = document.GetTop().ok()?;
            Some(context_key(&context))
        }
    }

    fn virtual_key_is_down(virtual_key: VIRTUAL_KEY) -> bool {
        // SAFETY: GetKeyState has no pointer arguments and reports the current
        // thread's keyboard state.
        unsafe { GetKeyState(virtual_key.0 as i32) < 0 }
    }

    fn map_key_event(wparam: WPARAM) -> Option<KeyEvent> {
        let modifiers = Modifiers {
            shift: virtual_key_is_down(VK_SHIFT),
            control: virtual_key_is_down(VK_CONTROL),
            alt: virtual_key_is_down(VK_MENU),
            meta: virtual_key_is_down(VK_LWIN) || virtual_key_is_down(VK_RWIN),
        };

        if modifiers.is_command() {
            return None;
        }

        map_windows_virtual_key(wparam.0 as u32, modifiers)
    }

    /// Maps a popup construction failure to the HRESULT reported by `Activate`.
    fn popup_activation_hresult(error: &PopupError) -> HRESULT {
        match error {
            PopupError::Win32 { source, .. } => source.code(),
            PopupError::NoSnapshot | PopupError::Destroyed => E_UNEXPECTED,
        }
    }

    struct TfCompositionHost {
        context: ITfContext,
        composition: Option<ITfComposition>,
        edit_cookie: u32,
    }

    impl TfCompositionHost {
        fn new(context: ITfContext, composition: Option<ITfComposition>, edit_cookie: u32) -> Self {
            Self {
                context,
                composition,
                edit_cookie,
            }
        }

        fn into_composition(self) -> Option<ITfComposition> {
            self.composition
        }

        fn text_range(&mut self) -> Result<ITfRange> {
            let Some(composition) = self.composition.clone() else {
                return Err(E_UNEXPECTED.into());
            };

            // SAFETY: The composition is a live TSF object for this context.
            match unsafe { composition.GetRange() } {
                Ok(range) => Ok(range),
                Err(error) => {
                    self.end_composition_best_effort();
                    Err(error)
                }
            }
        }

        fn end_composition(&mut self) -> Result<()> {
            let Some(composition) = self.composition.take() else {
                return Ok(());
            };

            // SAFETY: The composition is live and this edit session owns a
            // read/write lock through `edit_cookie`.
            if let Err(error) = unsafe { composition.EndComposition(self.edit_cookie) } {
                self.composition = Some(composition);
                return Err(error);
            }

            Ok(())
        }

        fn end_composition_best_effort(&mut self) {
            let Some(composition) = self.composition.take() else {
                return;
            };

            // SAFETY: The composition was live before cleanup began. Cleanup is
            // best effort, and the original failure remains the reported error.
            let _ = unsafe { composition.EndComposition(self.edit_cookie) };
        }
    }

    impl CompositionHost for TfCompositionHost {
        type Error = Error;

        fn begin(&mut self, preedit: &str) -> Result<()> {
            let insert: ITfInsertAtSelection = self.context.cast()?;
            // SAFETY: A query-only insertion returns a live range at the
            // selection without changing document text.
            let range =
                unsafe { insert.InsertTextAtSelection(self.edit_cookie, TF_IAS_QUERYONLY, &[]) }?;
            let composition_manager: ITfContextComposition = self.context.cast()?;

            // SAFETY: The queried range and context are live in the current
            // read/write edit session.
            let composition = unsafe {
                composition_manager.StartComposition(
                    self.edit_cookie,
                    &range,
                    None::<&ITfCompositionSink>,
                )
            }?;
            self.composition = Some(composition.clone());

            let text: Vec<u16> = preedit.encode_utf16().collect();
            // SAFETY: The new composition belongs to this edit session and the
            // UTF-16 buffer remains alive for the duration of the call.
            let set_text = unsafe { composition.GetRange() }.and_then(|range| {
                // SAFETY: `range` is live and `text` is a valid UTF-16 buffer.
                unsafe { range.SetText(self.edit_cookie, 0, &text) }
            });

            if let Err(error) = set_text {
                self.end_composition_best_effort();
                return Err(error);
            }

            Ok(())
        }

        fn replace(&mut self, preedit: &str) -> Result<()> {
            let range = self.text_range()?;
            let text: Vec<u16> = preedit.encode_utf16().collect();
            // SAFETY: The range belongs to the active composition, and the
            // UTF-16 buffer remains alive for the duration of the call.
            unsafe { range.SetText(self.edit_cookie, 0, &text) }
        }

        fn commit(&mut self, text: &str) -> Result<()> {
            let range = self.text_range()?;
            let text: Vec<u16> = text.encode_utf16().collect();
            // SAFETY: The range belongs to the active composition, and the
            // UTF-16 buffer remains alive for the duration of the call.
            unsafe { range.SetText(self.edit_cookie, 0, &text) }?;
            self.end_composition()
        }

        fn cancel(&mut self) -> Result<()> {
            let range = self.text_range()?;
            // SAFETY: The range belongs to the active composition and this edit
            // session owns its read/write cookie. Clearing it removes only the
            // preedit inserted by Flower before ending the composition.
            unsafe { range.SetText(self.edit_cookie, 0, &[]) }?;
            self.end_composition()
        }
    }

    #[derive(Clone)]
    struct EditSessionOutcome {
        composition: Option<ITfComposition>,
        controller: CompositionController,
        caret: Option<RECT>,
    }

    #[derive(Clone)]
    struct EditTarget {
        activation: SharedActivation,
        thread_manager: ITfThreadMgr,
        token: ActivationToken,
        owner_thread: ThreadId,
        key: ContextKey,
        focus_epoch: u64,
    }

    /// 异步鼠标编辑完成后发布状态所需的数据。
    ///
    /// 该结构不持有 `TextService` 的 COM 强引用，只持有一个可失效的激活状态
    /// 线程本地 `Rc<RefCell<_>>` 和 RAII processing guard，因此不会形成服务与
    /// 窗口回调环，也不会被错误线程共享。
    struct PopupActionCompletion {
        target: EditTarget,
        expected_revision: u64,
        entry: Option<ContextEntry>,
        update: Option<CompositionUpdate>,
        completed: bool,
        _processing: ProcessingGuard,
    }

    struct EditSessionState {
        composition: Option<ITfComposition>,
        controller: CompositionController,
        outcome: Option<EditSessionOutcome>,
    }

    #[implement(ITfEditSession)]
    struct EditSession {
        context: ITfContext,
        update: CompositionUpdate,
        state: Mutex<EditSessionState>,
        completion: Mutex<Option<PopupActionCompletion>>,
        requires_preflight: bool,
        _registration: ObjectRegistration,
    }

    impl EditSession {
        fn new(
            context: ITfContext,
            update: CompositionUpdate,
            composition: Option<ITfComposition>,
            controller: CompositionController,
        ) -> Self {
            Self {
                context,
                update,
                state: Mutex::new(EditSessionState {
                    composition,
                    controller,
                    outcome: None,
                }),
                completion: Mutex::new(None),
                requires_preflight: false,
                _registration: ObjectRegistration::new(),
            }
        }

        fn new_popup_action(
            context: ITfContext,
            update: CompositionUpdate,
            composition: Option<ITfComposition>,
            controller: CompositionController,
            completion: PopupActionCompletion,
        ) -> Self {
            Self {
                context,
                update,
                state: Mutex::new(EditSessionState {
                    composition,
                    controller,
                    outcome: None,
                }),
                completion: Mutex::new(Some(completion)),
                requires_preflight: true,
                _registration: ObjectRegistration::new(),
            }
        }

        fn lock_state(&self) -> MutexGuard<'_, EditSessionState> {
            match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            }
        }

        fn take_outcome(&self) -> Option<EditSessionOutcome> {
            let mut state = self.lock_state();
            state.outcome.take()
        }

        fn take_completion(&self) -> Option<PopupActionCompletion> {
            match self.completion.lock() {
                Ok(mut guard) => guard.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            }
        }
    }

    impl ITfEditSession_Impl for EditSession_Impl {
        fn DoEditSession(&self, edit_cookie: u32) -> Result<()> {
            let this = self.get_impl();
            let completion = this.take_completion();
            if this.requires_preflight && completion.is_none() {
                return Err(E_UNEXPECTED.into());
            }
            if completion
                .as_ref()
                .is_some_and(|completion| !completion.preflight())
            {
                if let Some(completion) = completion {
                    completion.invalidate();
                }
                return Err(E_UNEXPECTED.into());
            }

            let (composition, controller) = {
                let state = this.lock_state();
                (state.composition.clone(), state.controller)
            };
            let mut host = TfCompositionHost::new(this.context.clone(), composition, edit_cookie);
            let mut controller = controller;
            let result = controller.apply_update(&mut host, &this.update);
            let caret = if result.is_ok() && controller.is_active() {
                host.composition.as_ref().and_then(|composition| {
                    composition_caret(&this.context, composition, edit_cookie)
                })
            } else {
                None
            };
            let composition = host.into_composition();

            let mut state = this.lock_state();
            state.composition = composition.clone();
            let outcome = if result.is_ok() {
                Some(EditSessionOutcome {
                    composition,
                    controller,
                    caret,
                })
            } else {
                None
            };
            if result.is_ok() {
                state.controller = controller;
                state.outcome = outcome.clone();
            }
            drop(state);
            if let Some(completion) = completion {
                completion.finish(result.is_ok(), outcome);
            }
            result
        }
    }

    /// Returns the best-effort screen-space caret rectangle at the end of the
    /// composition preedit.
    ///
    /// This runs inside the synchronous TSF edit session, so the context view
    /// and composition range are valid. Failure only suppresses popup
    /// positioning; the document edit has already succeeded.
    fn composition_caret(
        context: &ITfContext,
        composition: &ITfComposition,
        edit_cookie: u32,
    ) -> Option<RECT> {
        // SAFETY: The context, composition, and queried range are live TSF
        // objects owned by the current edit session. `GetTextExt` only reads
        // layout information, and `rect`/`clipped` are valid output storage
        // for the duration of the call.
        unsafe {
            let range = composition.GetRange().ok()?;
            let collapsed = collapsed_range_end(&range, edit_cookie)?;
            let view: ITfContextView = context.GetActiveView().ok()?;
            let mut rect = RECT::default();
            let mut clipped = BOOL::default();
            view.GetTextExt(edit_cookie, &collapsed, &mut rect, &mut clipped)
                .ok()?;
            if clipped.as_bool() {
                return None;
            }
            Some(rect)
        }
    }

    /// Clones a range and collapses it to its end for caret positioning.
    fn collapsed_range_end(range: &ITfRange, edit_cookie: u32) -> Option<ITfRange> {
        // SAFETY: `range` is a live range owned by the current edit session.
        // `ITfRange::Clone` creates an independent TSF range object, so
        // collapsing the clone cannot modify the composition range. Failure to
        // clone or collapse only suppresses popup positioning.
        unsafe {
            let collapsed = range.Clone().ok()?;
            collapsed.Collapse(edit_cookie, TF_ANCHOR_END).ok()?;
            Some(collapsed)
        }
    }

    /// 请求一次同步键盘编辑并取回编辑会话结果。
    ///
    /// TSF `SetText` 与 `EndComposition` 不是单一事务：即使调用返回错误，
    /// 宿主文档也可能已经被部分修改。调用方只能恢复引擎侧快照，不能把
    /// `None` 解释为“文档保证未变”或执行自动回滚。
    fn request_key_edit_session(
        context: &ITfContext,
        client_id: u32,
        update: CompositionUpdate,
        composition: Option<ITfComposition>,
        controller: CompositionController,
    ) -> Option<EditSessionOutcome> {
        let session: ITfEditSession =
            EditSession::new(context.clone(), update, composition, controller).into();

        // SAFETY: The context is live and `session` remains alive until the
        // synchronous request returns.
        let requested = unsafe {
            context.RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READWRITE)
        };
        match requested {
            // SAFETY: `session` was created from `EditSession` above.
            Ok(result) if result.is_ok() => unsafe {
                <ITfEditSession as AsImpl<EditSession>>::as_impl(&session).take_outcome()
            },
            Ok(_) | Err(_) => None,
        }
    }

    fn dispatch_popup_action(
        shared: &SharedActivation,
        token: ActivationToken,
        owner_thread: ThreadId,
        action: CandidatePopupAction,
    ) {
        if std::thread::current().id() != owner_thread {
            return;
        }

        let initial = {
            let Ok(activation) = shared.try_borrow() else {
                return;
            };
            let Some(active) = activation
                .as_ref()
                .filter(|active| active.token == token && active.foreground)
            else {
                return;
            };
            if active.processing {
                return;
            }
            let Some(key) = active.shown_context else {
                return;
            };
            let Some(entry) = active.contexts.get(&key) else {
                return;
            };
            let Some(snapshot) = entry.popup_model.snapshot() else {
                return;
            };
            if entry.popup_model.accept_action(&action).is_err() {
                return;
            }
            (
                active.thread_manager.clone(),
                key,
                active.focus_epoch,
                snapshot.revision,
            )
        };
        let (thread_manager, key, focus_epoch, expected_revision) = initial;

        // Query TSF focus without borrowing the thread-local activation.
        let focus_context_matches = focused_context_key(&thread_manager) == Some(key);
        if !focus_context_matches {
            clear_invalid_popup_action(shared, token, owner_thread, key);
            return;
        }

        let ticket = DeferredActionTicket {
            activation: token,
            focus_epoch,
            context: key,
            revision: expected_revision,
        };
        let prepared = {
            let Ok(mut activation) = shared.try_borrow_mut() else {
                return;
            };
            let Some(active) = activation.as_mut().filter(|active| active.token == token) else {
                return;
            };
            if active.processing {
                return;
            }
            let state = deferred_action_state(active, ticket, owner_thread, focus_context_matches);
            if !deferred_action_is_valid(ticket, state) {
                None
            } else {
                let Some(entry) = active.contexts.get(&key) else {
                    return;
                };
                let Ok(accepted) = entry.popup_model.accept_action(&action) else {
                    return;
                };
                let entry = entry.clone();
                active.processing = true;
                let processing = ProcessingGuard {
                    activation: Rc::clone(shared),
                    token,
                    owner_thread,
                };
                Some((
                    entry,
                    active.client_id,
                    thread_manager,
                    accepted,
                    processing,
                ))
            }
        };
        let Some((old_entry, client_id, thread_manager, accepted, processing)) = prepared else {
            clear_invalid_popup_action(shared, token, owner_thread, key);
            return;
        };

        let mut entry = old_entry;
        let update = match accepted {
            AcceptedCandidateAction::Select { index, .. } => entry.router.select_candidate(index),
            AcceptedCandidateAction::PreviousPage { .. } => entry.router.previous_page(),
            AcceptedCandidateAction::NextPage { .. } => entry.router.next_page(),
        };
        let update = match update {
            Ok(update) => update,
            Err(_) => {
                clear_invalid_popup_action(shared, token, owner_thread, key);
                return;
            }
        };

        let update_for_completion = update.clone();
        let context = entry.context.clone();
        let composition = entry.composition.take();
        let controller = entry.controller;
        let target = EditTarget {
            activation: Rc::clone(shared),
            thread_manager,
            token,
            owner_thread,
            key,
            focus_epoch,
        };
        let completion = PopupActionCompletion {
            target,
            expected_revision,
            entry: Some(entry),
            update: Some(update_for_completion),
            completed: false,
            _processing: processing,
        };
        let session: ITfEditSession = EditSession::new_popup_action(
            context.clone(),
            update,
            composition,
            controller,
            completion,
        )
        .into();

        // SAFETY: The context belongs to the retained activation entry and
        // remains live through the COM session reference. Async dispatch
        // prevents document edits from running inside the popup WndProc.
        let requested = unsafe {
            context.RequestEditSession(client_id, &session, TF_ES_ASYNC | TF_ES_READWRITE)
        };
        if !matches!(&requested, Ok(result) if result.is_ok()) {
            // SAFETY: `session` was created from `EditSession` above.
            if let Some(completion) = unsafe {
                <ITfEditSession as AsImpl<EditSession>>::as_impl(&session).take_completion()
            } {
                completion.invalidate();
            }
        }
    }

    fn deferred_action_state(
        active: &Activation,
        ticket: DeferredActionTicket,
        owner_thread: ThreadId,
        focus_context_matches: bool,
    ) -> DeferredActionState {
        DeferredActionState {
            owner_thread_matches: std::thread::current().id() == owner_thread,
            activation: Some(active.token),
            foreground: active.foreground,
            focus_epoch: active.focus_epoch,
            focus_context_matches,
            shown_context: active.shown_context,
            revision: active
                .contexts
                .get(&ticket.context)
                .and_then(|entry| entry.popup_model.snapshot())
                .map(|snapshot| snapshot.revision),
        }
    }

    fn clear_invalid_popup_action(
        shared: &SharedActivation,
        token: ActivationToken,
        owner_thread: ThreadId,
        key: ContextKey,
    ) {
        if std::thread::current().id() != owner_thread {
            return;
        }
        {
            let Ok(mut activation) = shared.try_borrow_mut() else {
                return;
            };
            if let Some(active) = activation
                .as_mut()
                .filter(|active| active.token == token && active.shown_context == Some(key))
            {
                active.shown_context = None;
            }
        }

        let Some(mut popup) = take_thread_popup(token, owner_thread) else {
            return;
        };
        popup.window.cancel_pending_actions();
        popup.window.hide();
        let still_owned = shared.try_borrow().ok().is_some_and(
            |activation| matches!(activation.as_ref(), Some(active) if active.token == token),
        );
        if still_owned {
            return_thread_popup(token, owner_thread, popup);
        }
    }

    #[implement(ITfTextInputProcessor, ITfKeyEventSink)]
    struct TextService {
        activation: SharedActivation,
        owner_thread: ThreadId,
        _registration: ObjectRegistration,
    }

    impl TextService {
        fn new() -> Self {
            Self {
                activation: Rc::new(RefCell::new(None)),
                owner_thread: std::thread::current().id(),
                _registration: ObjectRegistration::new(),
            }
        }

        fn owns_current_thread(&self) -> bool {
            std::thread::current().id() == self.owner_thread
        }

        /// Restores a context entry only when the activation that started the
        /// key is still active. The entry and any displaced entry are dropped
        /// after the activation borrow is released.
        fn restore_context(&self, token: ActivationToken, key: ContextKey, entry: ContextEntry) {
            restore_activation_context(&self.activation, token, key, entry);
        }
    }

    fn restore_activation_context(
        shared: &SharedActivation,
        token: ActivationToken,
        key: ContextKey,
        entry: ContextEntry,
    ) {
        let mut entry = Some(entry);
        let displaced = {
            let Ok(mut activation) = shared.try_borrow_mut() else {
                drop(entry);
                return;
            };
            activation
                .as_mut()
                .filter(|active| active.token == token)
                .and_then(|active| {
                    entry
                        .take()
                        .and_then(|entry| active.contexts.insert(key, entry))
                })
        };

        // TSF objects and popup state are released after the activation borrow.
        drop(entry);
        drop(displaced);
    }

    /// Clears an activation's in-flight edit flag when the callback exits.
    ///
    /// The flag is cleared only while the same activation token is still
    /// present, so a callback that outlived a Deactivate/Activate cycle cannot
    /// modify the replacement activation.
    struct ProcessingGuard {
        activation: SharedActivation,
        token: ActivationToken,
        owner_thread: ThreadId,
    }

    impl Drop for ProcessingGuard {
        fn drop(&mut self) {
            if std::thread::current().id() != self.owner_thread {
                return;
            }
            let token = self.token;
            let Ok(mut activation) = self.activation.try_borrow_mut() else {
                return;
            };
            if let Some(active) = activation.as_mut().filter(|active| active.token == token) {
                active.processing = false;
            }
        }
    }

    /// 将一次成功编辑的 router/popup 状态发布回当前激活。
    ///
    /// 键盘和鼠标共用此路径。Win32 调用发生在激活借用之外；重入按键由
    /// `ProcessingGuard` 的 processing 标志拒绝。
    fn publish_successful_edit(
        target: &EditTarget,
        mut entry: ContextEntry,
        update: &CompositionUpdate,
        outcome: EditSessionOutcome,
    ) {
        if std::thread::current().id() != target.owner_thread {
            drop(entry);
            return;
        }
        entry.composition = outcome.composition;
        entry.controller = outcome.controller;
        let caret = outcome.caret;
        entry.popup_model.apply_update(update);

        let focus_context_matches = focused_context_key(&target.thread_manager) == Some(target.key);
        let (decision, shown_context) = {
            let Ok(activation) = target.activation.try_borrow() else {
                drop(entry);
                return;
            };
            let (current_token, current_epoch, shown_context) = match activation.as_ref() {
                Some(active) => (Some(active.token), active.focus_epoch, active.shown_context),
                None => (None, 0, None),
            };
            (
                edit_publish_decision(
                    current_token,
                    target.token,
                    current_epoch,
                    target.focus_epoch,
                ),
                shown_context,
            )
        };

        if decision == EditPublishDecision::Discard {
            // 新的激活不能接收旧 token 的编辑结果。
            drop(entry);
            return;
        }

        let allow_show = decision == EditPublishDecision::PublishAndShow && focus_context_matches;
        let mut popup = take_thread_popup(target.token, target.owner_thread);
        let mut visible = false;

        if let Some(popup) = popup.as_mut() {
            if shown_context != Some(target.key) {
                popup.window.hide();
            }

            if entry
                .popup_model
                .snapshot()
                .is_some_and(|snapshot| popup.window.update(snapshot).is_ok())
            {
                let can_show_now = allow_show && {
                    target
                        .activation
                        .try_borrow()
                        .ok()
                        .is_some_and(|activation| {
                            matches!(
                                activation.as_ref(),
                                Some(active)
                                    if active.token == target.token
                                        && active.focus_epoch == target.focus_epoch
                            )
                        })
                };
                visible = can_show_now
                    && caret.is_some_and(|caret| {
                        popup
                            .window
                            .show_at(PopupRect::new(
                                caret.left,
                                caret.top,
                                caret.right,
                                caret.bottom,
                            ))
                            .is_ok()
                    });
            }

            if !visible {
                popup.window.hide();
            }
        }

        // Publish the entry and popup visibility with one short borrow. Focus or
        // activation changes observed here win over the captured key state.
        let mut entry = Some(entry);
        let mut displaced = None;
        let mut keep_popup = false;
        let mut hide_now = visible;
        {
            let Ok(mut activation) = target.activation.try_borrow_mut() else {
                drop(entry);
                return;
            };
            if let Some(active) = activation
                .as_mut()
                .filter(|active| active.token == target.token)
            {
                keep_popup = true;
                let still_focused = active.foreground
                    && active.focus_epoch == target.focus_epoch
                    && focus_context_matches;
                if visible && still_focused {
                    active.shown_context = Some(target.key);
                    hide_now = false;
                } else {
                    active.shown_context = None;
                }
                if let Some(entry) = entry.take() {
                    displaced = active.contexts.insert(target.key, entry);
                }
            }
        }
        drop(entry);
        drop(displaced);

        if let Some(popup) = popup {
            if hide_now {
                popup.window.hide();
                keep_popup = target
                    .activation
                    .try_borrow()
                    .ok()
                    .is_some_and(|activation| {
                        matches!(
                            activation.as_ref(),
                            Some(active) if active.token == target.token
                        )
                    });
            }

            if keep_popup {
                return_thread_popup(target.token, target.owner_thread, popup);
            } else {
                // Activation ended while the popup was leased; destroy outside
                // the activation borrow.
                drop(popup);
            }
        }
    }

    impl PopupActionCompletion {
        fn preflight(&self) -> bool {
            if std::thread::current().id() != self.target.owner_thread {
                return false;
            }
            let focus_context_matches =
                focused_context_key(&self.target.thread_manager) == Some(self.target.key);
            let ticket = DeferredActionTicket {
                activation: self.target.token,
                focus_epoch: self.target.focus_epoch,
                context: self.target.key,
                revision: self.expected_revision,
            };
            let Ok(activation) = self.target.activation.try_borrow() else {
                return false;
            };
            let Some(active) = activation
                .as_ref()
                .filter(|active| active.token == self.target.token)
            else {
                return false;
            };
            if !active.processing {
                return false;
            }
            deferred_action_is_valid(
                ticket,
                deferred_action_state(
                    active,
                    ticket,
                    self.target.owner_thread,
                    focus_context_matches,
                ),
            )
        }

        fn invalidate(mut self) {
            self.completed = true;
            clear_invalid_popup_action(
                &self.target.activation,
                self.target.token,
                self.target.owner_thread,
                self.target.key,
            );
        }

        fn finish(mut self, succeeded: bool, outcome: Option<EditSessionOutcome>) {
            self.completed = true;
            let Some(outcome) = outcome else {
                clear_invalid_popup_action(
                    &self.target.activation,
                    self.target.token,
                    self.target.owner_thread,
                    self.target.key,
                );
                return;
            };
            if !succeeded {
                clear_invalid_popup_action(
                    &self.target.activation,
                    self.target.token,
                    self.target.owner_thread,
                    self.target.key,
                );
                return;
            }
            let Some(entry) = self.entry.take() else {
                return;
            };
            let Some(update) = self.update.take() else {
                return;
            };
            publish_successful_edit(&self.target, entry, &update, outcome);
        }
    }

    impl Drop for PopupActionCompletion {
        fn drop(&mut self) {
            if !self.completed {
                clear_invalid_popup_action(
                    &self.target.activation,
                    self.target.token,
                    self.target.owner_thread,
                    self.target.key,
                );
            }
        }
    }

    impl Drop for TextService {
        fn drop(&mut self) {
            let active = self
                .activation
                .try_borrow_mut()
                .ok()
                .and_then(|mut activation| activation.take());

            if let Some(active) = active {
                // Best effort: only the owning thread can destroy the window.
                close_thread_popup(active.token, active.owner_thread);
                // Release TSF references after the activation borrow is gone.
                drop(active);
            }
        }
    }

    impl ITfTextInputProcessor_Impl for TextService_Impl {
        fn Activate(&self, thread_manager: Option<&ITfThreadMgr>, client_id: u32) -> Result<()> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let Some(thread_manager) = thread_manager else {
                return Err(E_INVALIDARG.into());
            };

            // Load configuration once per activation, before borrowing the
            // activation state and before creating its popup. Errors use
            // defaults without rewriting the configured file or surfacing a
            // host UI.
            let settings = SettingsStore::for_current_user()
                .and_then(|store| store.load())
                .unwrap_or_default();
            let keystroke_manager: ITfKeystrokeMgr = thread_manager.cast()?;
            let key_sink: ITfKeyEventSink =
                <Self as ComObjectInterface<ITfKeyEventSink>>::as_interface_ref(self).to_owned();

            {
                let Ok(activation) = self.get_impl().activation.try_borrow() else {
                    return Err(E_UNEXPECTED.into());
                };
                if activation.is_some() {
                    return Err(E_UNEXPECTED.into());
                }
            }

            let mut popup = match CandidatePopupWindow::new() {
                Ok(popup) => popup,
                Err(error) => return Err(popup_activation_hresult(&error).into()),
            };
            if let Err(error) = popup.set_theme(settings.theme) {
                return Err(popup_activation_hresult(&error).into());
            }
            let token = next_activation_token();
            let owner_thread = std::thread::current().id();
            let action_activation = Rc::clone(&self.get_impl().activation);
            let action_sink: Rc<dyn Fn(CandidatePopupAction)> = Rc::new(move |action| {
                dispatch_popup_action(&action_activation, token, owner_thread, action);
            });
            if let Err(error) = popup.set_action_sink(Some(action_sink)) {
                return Err(popup_activation_hresult(&error).into());
            }
            if !register_thread_popup(token, popup) {
                return Err(E_UNEXPECTED.into());
            }

            let published = {
                let Ok(mut activation) = self.get_impl().activation.try_borrow_mut() else {
                    close_thread_popup(token, owner_thread);
                    return Err(E_UNEXPECTED.into());
                };
                if activation.is_some() {
                    false
                } else {
                    *activation = Some(Activation {
                        thread_manager: thread_manager.clone(),
                        keystroke_manager: keystroke_manager.clone(),
                        client_id,
                        contexts: HashMap::new(),
                        token,
                        owner_thread,
                        focus_epoch: 0,
                        foreground: true,
                        shown_context: None,
                        processing: false,
                        settings,
                    });
                    true
                }
            };
            if !published {
                close_thread_popup(token, owner_thread);
                return Err(E_UNEXPECTED.into());
            }

            // SAFETY: Both interfaces belong to live COM objects. TSF retains
            // its own reference to `key_sink` after a successful advise.
            let advised =
                unsafe { keystroke_manager.AdviseKeyEventSink(client_id, &key_sink, TRUE) };

            if let Err(error) = advised {
                let stale = {
                    let Ok(mut activation) = self.get_impl().activation.try_borrow_mut() else {
                        close_thread_popup(token, owner_thread);
                        return Err(error);
                    };
                    let should_rollback = matches!(
                        activation.as_ref(),
                        Some(active) if active.token == token
                    );
                    if should_rollback {
                        activation.take()
                    } else {
                        None
                    }
                };
                drop(stale);
                close_thread_popup(token, owner_thread);
                return Err(error);
            }

            Ok(())
        }

        fn Deactivate(&self) -> Result<()> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let active = {
                let Ok(mut activation) = self.get_impl().activation.try_borrow_mut() else {
                    return Err(E_UNEXPECTED.into());
                };
                activation.take()
            };
            let Some(mut active) = active else {
                return Ok(());
            };

            // SAFETY: The keystroke manager was obtained from the thread manager
            // during activation and remains live in this state.
            let unadvised = unsafe {
                active
                    .keystroke_manager
                    .UnadviseKeyEventSink(active.client_id)
            };
            if let Err(error) = unadvised {
                let token = active.token;
                let owner_thread = active.owner_thread;
                let displaced = {
                    let Ok(mut activation) = self.get_impl().activation.try_borrow_mut() else {
                        close_thread_popup(token, owner_thread);
                        return Err(error);
                    };
                    if activation.is_none() {
                        activation.replace(active)
                    } else {
                        Some(active)
                    }
                };
                let restored = displaced.is_none();
                drop(displaced);
                if !restored {
                    // A newer activation won the race, so the failed
                    // deactivation state cannot be restored. Release its
                    // window rather than leaking a thread-local popup.
                    close_thread_popup(token, owner_thread);
                }
                return Err(error);
            }

            close_thread_popup(active.token, active.owner_thread);
            active.shown_context = None;
            active.contexts.clear();
            drop(active);
            Ok(())
        }
    }

    impl ITfKeyEventSink_Impl for TextService_Impl {
        fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            // Every focus transition invalidates key work that started under
            // the previous focus state. Focus loss additionally hides the
            // popup and clears its context.
            let popup = {
                let Ok(mut activation) = self.get_impl().activation.try_borrow_mut() else {
                    return Err(E_UNEXPECTED.into());
                };
                activation.as_mut().and_then(|active| {
                    active.focus_epoch = active.focus_epoch.wrapping_add(1);
                    active.foreground = foreground.as_bool();
                    if foreground.as_bool() {
                        None
                    } else {
                        active.shown_context = None;
                        Some((active.token, active.owner_thread))
                    }
                })
            };

            if let Some((token, owner_thread)) = popup {
                if let Some(mut popup) = take_thread_popup(token, owner_thread) {
                    popup.window.cancel_pending_actions();
                    popup.window.hide();

                    let still_owned = {
                        self.get_impl()
                            .activation
                            .try_borrow()
                            .ok()
                            .is_some_and(|activation| {
                                matches!(activation.as_ref(), Some(active) if active.token == token)
                            })
                    };
                    if still_owned {
                        return_thread_popup(token, owner_thread, popup);
                    } else {
                        // The activation ended while the window was leased;
                        // dropping destroys it outside the activation borrow.
                        drop(popup);
                    }
                }
            }

            Ok(())
        }

        fn OnTestKeyDown(
            &self,
            context: Option<&ITfContext>,
            wparam: WPARAM,
            _lparam: LPARAM,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let Some(context) = context else {
                return Ok(FALSE);
            };
            let Some(event) = map_key_event(wparam) else {
                return Ok(FALSE);
            };
            let key = context_key(context);

            let (router, page_size) = {
                let Ok(activation) = self.get_impl().activation.try_borrow() else {
                    return Ok(FALSE);
                };
                let Some(active) = activation.as_ref() else {
                    return Ok(FALSE);
                };
                if active.processing {
                    return Ok(FALSE);
                }
                (
                    active.contexts.get(&key).map(|entry| entry.router.clone()),
                    active.settings.candidate_page_size,
                )
            };
            let router = match router {
                Some(router) => router,
                None => match EngineRouter::with_page_size(page_size) {
                    Ok(router) => router,
                    Err(_) => return Ok(FALSE),
                },
            };

            match router.test_key(event) {
                Ok(true) => Ok(TRUE),
                Ok(false) | Err(_) => Ok(FALSE),
            }
        }

        fn OnTestKeyUp(
            &self,
            _context: Option<&ITfContext>,
            _wparam: WPARAM,
            _lparam: LPARAM,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            Ok(FALSE)
        }

        fn OnKeyDown(
            &self,
            context: Option<&ITfContext>,
            wparam: WPARAM,
            _lparam: LPARAM,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let Some(context) = context else {
                return Ok(FALSE);
            };
            let Some(event) = map_key_event(wparam) else {
                return Ok(FALSE);
            };
            let key = context_key(context);

            let (entry, client_id, token, owner_thread, focus_epoch, thread_manager, settings) = {
                let Ok(mut activation) = self.get_impl().activation.try_borrow_mut() else {
                    return Ok(FALSE);
                };
                let Some(active) = activation.as_mut() else {
                    return Ok(FALSE);
                };
                if active.processing {
                    return Ok(FALSE);
                }
                let entry = active.contexts.remove(&key);
                let client_id = active.client_id;
                let token = active.token;
                let owner_thread = active.owner_thread;
                let focus_epoch = active.focus_epoch;
                let thread_manager = active.thread_manager.clone();
                let settings = active.settings.clone();
                active.processing = true;
                (
                    entry,
                    client_id,
                    token,
                    owner_thread,
                    focus_epoch,
                    thread_manager,
                    settings,
                )
            };
            let _guard = ProcessingGuard {
                activation: Rc::clone(&self.get_impl().activation),
                token,
                owner_thread,
            };

            let was_existing = entry.is_some();
            let old_entry = entry.clone();
            let mut entry = match entry {
                Some(entry) => entry,
                None => match ContextEntry::new(context, &settings) {
                    Some(entry) => entry,
                    None => return Ok(FALSE),
                },
            };

            let update = match entry.router.process_key(event) {
                Ok(update) => update,
                Err(_) => {
                    if let Some(old_entry) = old_entry {
                        self.get_impl().restore_context(token, key, old_entry);
                    }
                    return Ok(FALSE);
                }
            };

            if !update.handled {
                if was_existing {
                    self.get_impl().restore_context(token, key, entry);
                }
                return Ok(FALSE);
            }

            let update_for_popup = update.clone();
            let outcome = request_key_edit_session(
                &entry.context,
                client_id,
                update,
                entry.composition.take(),
                entry.controller,
            );

            let Some(outcome) = outcome else {
                // The edit session did not report success. Restore the engine
                // and popup snapshots, but do not claim the TSF document is
                // unchanged: SetText may already have partially applied before
                // a later EndComposition failure.
                if let Some(old_entry) = old_entry {
                    self.get_impl().restore_context(token, key, old_entry);
                }
                return Ok(FALSE);
            };

            let target = EditTarget {
                activation: Rc::clone(&self.get_impl().activation),
                thread_manager,
                token,
                owner_thread,
                key,
                focus_epoch,
            };
            publish_successful_edit(&target, entry, &update_for_popup, outcome);

            Ok(TRUE)
        }

        fn OnKeyUp(
            &self,
            _context: Option<&ITfContext>,
            _wparam: WPARAM,
            _lparam: LPARAM,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            Ok(FALSE)
        }

        fn OnPreservedKey(
            &self,
            _context: Option<&ITfContext>,
            _guid: *const GUID,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            Ok(FALSE)
        }
    }

    fn get_class_object(
        class_id: *const GUID,
        interface_id: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if object.is_null() {
            return Err(E_POINTER.into());
        }

        // SAFETY: The null check above establishes that the COM output pointer
        // is writable.
        unsafe {
            object.write(ptr::null_mut());
        }

        if class_id.is_null() || interface_id.is_null() {
            return Err(E_POINTER.into());
        }

        // SAFETY: Both identifiers were checked for null above.
        if unsafe { *class_id } != FLOWER_TEXT_SERVICE_CLSID {
            return Err(CLASS_E_CLASSNOTAVAILABLE.into());
        }

        let factory: IUnknown = ClassFactory::new().into();

        // SAFETY: `interface_id` and `object` are non-null. The query transfers
        // one counted interface reference to the caller.
        unsafe {
            factory.query(interface_id, object).ok()?;
        }

        Ok(())
    }

    /// Reports whether the DLL has no live COM objects or server locks.
    #[no_mangle]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        if can_unload() {
            S_OK
        } else {
            S_FALSE
        }
    }

    /// Returns the Flower class factory for the requested COM interface.
    #[no_mangle]
    pub extern "system" fn DllGetClassObject(
        class_id: *const GUID,
        interface_id: *const GUID,
        object: *mut *mut c_void,
    ) -> HRESULT {
        match catch_unwind(AssertUnwindSafe(|| {
            get_class_object(class_id, interface_id, object)
        })) {
            Ok(Ok(())) => S_OK,
            Ok(Err(error)) => error.code(),
            Err(_) => E_UNEXPECTED,
        }
    }
}

#[cfg(target_os = "windows")]
pub use windows_exports::{DllCanUnloadNow, DllGetClassObject};

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::{FLOWER_TEXT_SERVICE_CLSID, TEXT_SERVICE_DESCRIPTION};

    #[test]
    fn text_service_clsid_matches_registration() {
        assert_eq!(
            FLOWER_TEXT_SERVICE_CLSID.to_u128(),
            0x3d5b7cb1_96cb_4f44_a792_64304f6e7426
        );
    }

    #[test]
    fn text_service_description_is_stable() {
        assert_eq!(TEXT_SERVICE_DESCRIPTION, "Flower Pinyin input method");
    }
}
