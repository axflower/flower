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
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::ptr;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    use crate::ai::{AiInput, Request, Response};

    use crate::ai::{AiStatus, ScopeBlockReason};
    use crate::engine::{
        map_windows_virtual_key, CompositionUpdate, EngineRouter, KeyEvent, Modifiers,
    };
    use crate::engine::{Lexicon, RankingOrder};
    use crate::platform::candidate::{
        deferred_action_is_valid, edit_publish_decision, AcceptedCandidateAction,
        CandidatePopupAction, DeferredActionState, DeferredActionTicket, EditPublishDecision,
        PopupRect,
    };
    use crate::platform::composition::{CompositionController, CompositionHost};
    use crate::platform::diagnostics::{record, record_result, Stage};
    use crate::platform::{CandidatePopupModel, CandidatePopupWindow, PopupError};
    use crate::settings::{Settings, SettingsStore};
    use crate::user_dictionary::{
        auto_phrases_tsv, AutoPhrase, DictionaryError, DictionaryStore, LearningWorker,
    };
    use windows::core::{implement, AsImpl, Error, IUnknown, Interface, Result, GUID, HRESULT};
    use windows::Win32::Foundation::{
        BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_POINTER,
        E_UNEXPECTED, FALSE, HWND, LPARAM, POINT, RECT, S_FALSE, S_OK, TRUE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, GetKeyboardState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::TextServices::{
        ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
        ITfContextComposition, ITfContextView, ITfEditSession, ITfEditSession_Impl,
        ITfInsertAtSelection, ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfRange,
        ITfTextInputProcessor, ITfTextInputProcessor_Impl, ITfThreadMgr, TF_AE_NONE, TF_ANCHOR_END,
        TF_ANCHOR_START, TF_ES_ASYNC, TF_ES_READ, TF_ES_READWRITE, TF_ES_SYNC, TF_IAS_QUERYONLY,
        TF_SELECTION, TF_SELECTIONSTYLE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetGUIThreadInfo, GetWindowThreadProcessId, IsChild, GUITHREADINFO,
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
    type TerminationUi = Rc<RefCell<Option<(std::rc::Weak<UiState>, std::rc::Weak<UiData>)>>>;

    #[derive(Clone)]
    struct ActiveComposition {
        handle: ITfComposition,
        terminated: Rc<Cell<bool>>,
        ui: TerminationUi,
    }

    impl std::ops::Deref for ActiveComposition {
        type Target = ITfComposition;

        fn deref(&self) -> &Self::Target {
            &self.handle
        }
    }

    #[implement(ITfCompositionSink)]
    struct CompositionSink {
        terminated: Rc<Cell<bool>>,
        ui: TerminationUi,
        owner_thread: ThreadId,
        _registration: ObjectRegistration,
    }

    impl ITfCompositionSink_Impl for CompositionSink_Impl {
        fn OnCompositionTerminated(
            &self,
            _edit_cookie: u32,
            _composition: Option<&ITfComposition>,
        ) -> Result<()> {
            if std::thread::current().id() != self.owner_thread {
                return Err(E_UNEXPECTED.into());
            }
            self.terminated.set(true);
            let binding = self.ui.borrow().clone();
            if let Some((ui, data)) = binding {
                if let (Some(ui), Some(data)) = (ui.upgrade(), data.upgrade()) {
                    if data.alive.get() {
                        ui.end();
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone)]
    struct ContextEntry {
        context: ITfContext,
        router: EngineRouter,
        composition: Option<ActiveComposition>,
        controller: CompositionController,
        popup_model: CandidatePopupModel,
    }

    impl ContextEntry {
        fn composition_terminated(&self) -> bool {
            self.composition
                .as_ref()
                .is_some_and(|composition| composition.terminated.get())
        }

        fn new(context: &ITfContext, settings: &Settings, lexicon: &Lexicon) -> Option<Self> {
            let mut router =
                EngineRouter::from_lexicon(lexicon.clone(), settings.candidate_page_size).ok()?;
            router.set_input_options(settings.enter_literal, settings.arrows_edit);
            router.set_chinese_script(settings.chinese_script);
            let _ = router.set_emoji_candidates(settings.emoji_candidates);
            router.set_candidate_width(Some(crate::engine::paging::DEFAULT_CANDIDATE_WIDTH));
            Some(Self {
                context: context.clone(),
                router,
                composition: None,
                controller: CompositionController::new(),
                popup_model: CandidatePopupModel::new(),
            })
        }
    }

    /// Merges the optionally downloaded lexicon package into the personal
    /// overlay. A missing, oversized, truncated-to-empty or unparsable package
    /// is ignored: the personal dictionary and built-in tables always load.
    fn with_external_lexicon(personal: String) -> String {
        let Some(package) = crate::lexicon_update::external_overlay() else {
            record(Stage::ExternalLexiconIgnored, S_OK);
            return personal;
        };
        record(
            if package.truncated {
                Stage::ExternalLexiconTruncated
            } else {
                Stage::ExternalLexicon
            },
            S_OK,
        );
        if personal.is_empty() {
            return package.text;
        }
        let mut combined = package.text;
        if !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&personal);
        combined
    }

    struct Activation {
        ui: Rc<UiState>,
        _activation_flags: u32,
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
        english: bool,
        shift: ShiftGesture,
        writing_gesture: WritingGesture,
        settings_worker: Option<SettingsLaunchWorker>,
        ai_startup: Option<AiStartupWorker>,
        /// Validated personal overlay; base indexes are loaded only for real input.
        pending_lexicon: Option<String>,
        context_generation: Rc<Cell<u64>>,
        _thread_events: Option<ThreadEvents>,
        _keyboard_events: Option<KeyboardEvents>,
        observed_key: Option<ObservedPhysicalKey>,
        /// Activation snapshot; script override is never written to disk.
        settings: Settings,
        lexicon: Lexicon,
        rankings: Arc<Vec<RankingOrder>>,
        ranking_data: crate::user_dictionary::UserDictionary,
        ranking_snapshot: Arc<crate::engine::RankingSnapshot>,
        auto_phrases: Arc<Vec<AutoPhrase>>,
        auto_phrase_lexicon: Option<Arc<Lexicon>>,
        adaptive_ranking_enabled: bool,
        learning: Option<LearningWorker>,
        _learning_registration: Option<ObjectRegistration>,
        local_data_error: bool,
        ai: Option<AiScheduler>,
        ai_unavailable: AiStatus,
    }

    fn starts_pinyin(event: KeyEvent) -> bool {
        !event.is_passthrough()
            && !event.modifiers.shift
            && matches!(event.key, crate::engine::Key::Char(c) if c.is_ascii_alphabetic())
    }

    fn ensure_input_lexicon(active: &mut Activation) -> Result<()> {
        let Some(overlay) = active.pending_lexicon.as_ref() else {
            return Ok(());
        };
        // No COM calls while installing the immutable snapshot. Failed loads
        // leave the pending state intact and never publish an empty input table.
        let lexicon = Lexicon::builtin()
            .and_then(|base| base.with_overlay(overlay))
            .map_err(|_| Error::from(E_UNEXPECTED))?;
        for entry in active.contexts.values_mut() {
            entry.router.initialize_dormant_lexicon(lexicon.clone());
        }
        active.lexicon = lexicon;
        active.pending_lexicon = None;
        // Retain each dormant router's punctuation/quote state.
        if active.settings.ai_correction_enabled
            && active.ai.is_none()
            && active.ai_startup.is_none()
        {
            match AiStartupWorker::start_protected() {
                Ok(worker) => active.ai_startup = Some(worker),
                Err(_) => active.ai_unavailable = AiStatus::ClientFailed,
            }
        }
        Ok(())
    }

    type SharedActivation = Rc<RefCell<Option<Activation>>>;

    struct ThreadWritingPanel {
        window: crate::platform::writing_ui::WritingPanel,
        _registration: ObjectRegistration,
    }

    struct ThreadPolishPopup {
        window: crate::platform::polish_ui::PolishPopup,
        key: ContextKey,
        _registration: ObjectRegistration,
    }

    struct ThreadSymbolPanel {
        window: crate::platform::symbol_ui::SymbolPanel,
        key: ContextKey,
        _registration: ObjectRegistration,
    }

    thread_local! {
        static POLISH_POPUPS: RefCell<HashMap<ActivationToken, ThreadPolishPopup>> =
            RefCell::new(HashMap::new());
        static WRITING_PANELS: RefCell<HashMap<ActivationToken, ThreadWritingPanel>> =
            RefCell::new(HashMap::new());
        static SYMBOL_PANELS: RefCell<HashMap<ActivationToken, ThreadSymbolPanel>> =
            RefCell::new(HashMap::new());
        static WRITING_BUSY: RefCell<std::collections::HashSet<ActivationToken>> =
            RefCell::new(std::collections::HashSet::new());
    }

    struct WritingLease(ActivationToken);

    impl WritingLease {
        fn acquire(token: ActivationToken) -> Option<Self> {
            WRITING_BUSY
                .with(|busy| busy.borrow_mut().insert(token))
                .then(|| Self(token))
        }
    }

    impl Drop for WritingLease {
        fn drop(&mut self) {
            WRITING_BUSY.with(|busy| {
                busy.borrow_mut().remove(&self.0);
            });
        }
    }

    fn close_writing_panel(token: ActivationToken) {
        close_polish_popup(token);
        close_symbol_panel(token);
        // TSF can release the service after Rust has destroyed this thread's
        // window map. The map already dropped its windows in that case.
        let panel = WRITING_PANELS
            .try_with(|panels| panels.borrow_mut().remove(&token))
            .ok()
            .flatten();
        // Closing joins the worker. Keep its registration alive until then.
        if let Some(mut panel) = panel {
            panel.window.close();
        }
    }

    fn close_polish_popup(token: ActivationToken) {
        let popup = POLISH_POPUPS
            .try_with(|popups| popups.borrow_mut().remove(&token))
            .ok()
            .flatten();
        if let Some(mut popup) = popup {
            popup.window.close();
        }
    }

    fn polish_popup_open(token: ActivationToken) -> bool {
        POLISH_POPUPS.with(|p| p.borrow().get(&token).is_some_and(|p| p.window.is_open()))
    }

    fn close_symbol_panel(token: ActivationToken) {
        // TSF may release the service after Rust has destroyed this thread's
        // window map, so a missing map is not an error.
        let panel = SYMBOL_PANELS
            .try_with(|panels| panels.borrow_mut().remove(&token))
            .ok()
            .flatten();
        if let Some(mut panel) = panel {
            panel.window.close();
        }
    }

    /// Esc closes the symbol panel exactly like the polish popup, but only for
    /// the context that opened it.
    fn symbol_escape_target(
        shared: &SharedActivation,
        context: &ITfContext,
        key: usize,
    ) -> Option<ActivationToken> {
        if key != 0x1b {
            return None;
        }
        let token = shared.try_borrow().ok()?.as_ref()?.token;
        let key = context_key(context).ok()?;
        SYMBOL_PANELS.with(|panels| {
            panels
                .borrow()
                .get(&token)
                .filter(|panel| panel.key == key && panel.window.is_open())
                .map(|_| token)
        })
    }

    fn pressed_modifiers() -> Modifiers {
        Modifiers {
            control: virtual_key_is_down(VK_CONTROL),
            shift: virtual_key_is_down(VK_SHIFT),
            alt: virtual_key_is_down(VK_MENU),
            meta: virtual_key_is_down(VK_LWIN) || virtual_key_is_down(VK_RWIN),
        }
    }

    /// Reports whether the symbol panel chord matches. An absent chord disables
    /// the panel shortcut; an unsupported or colliding one is ignored instead of
    /// shadowing a writing shortcut.
    fn symbol_shortcut_matches(
        shortcuts: crate::settings::WritingShortcuts,
        symbol: Option<crate::settings::WritingShortcut>,
        key: usize,
        modifiers: Modifiers,
    ) -> bool {
        if !shortcuts.allows_symbol(symbol) {
            return false;
        }
        let (Some(symbol), Ok(key)) = (symbol, u16::try_from(key)) else {
            return false;
        };
        symbol.matches(key, modifiers)
    }

    fn current_symbol_shortcut(shared: &SharedActivation, key: usize) -> bool {
        // The Win+L style lock chord never belongs to a context shortcut.
        if virtual_key_is_down(VIRTUAL_KEY(0xa5)) {
            return false;
        }
        let Some((shortcuts, symbol)) = shared.try_borrow().ok().and_then(|state| {
            state.as_ref().map(|active| {
                (
                    active.settings.writing_shortcuts,
                    active.settings.symbol_shortcut,
                )
            })
        }) else {
            return false;
        };
        symbol_shortcut_matches(shortcuts, symbol, key, pressed_modifiers())
    }

    /// Mirrors the emoji switch from settings onto a context's session. Called
    /// on construction and on every key path, so a settings reload or a changed
    /// activation snapshot reaches the active composition too.
    fn sync_emoji_candidates(router: &mut EngineRouter, settings: &Settings) {
        if router.session().emoji_candidates() != settings.emoji_candidates {
            let _ = router.set_emoji_candidates(settings.emoji_candidates);
        }
    }

    fn polish_escape_target(
        shared: &SharedActivation,
        context: &ITfContext,
        key: usize,
    ) -> Option<ActivationToken> {
        if key != 0x1b {
            return None;
        }
        let token = shared.try_borrow().ok()?.as_ref()?.token;
        let key = context_key(context).ok()?;
        POLISH_POPUPS.with(|p| {
            p.borrow()
                .get(&token)
                .filter(|p| p.key == key && p.window.is_open())
                .map(|_| token)
        })
    }

    fn writing_shortcut(
        key: usize,
        modifiers: Modifiers,
        shortcuts: crate::settings::WritingShortcuts,
    ) -> Option<crate::writing::Task> {
        if !shortcuts.is_valid() {
            return None;
        }
        match key {
            key if u16::try_from(key)
                .ok()
                .is_some_and(|key| shortcuts.draft.matches(key, modifiers)) =>
            {
                Some(crate::writing::Task::draft())
            }
            key if u16::try_from(key)
                .ok()
                .is_some_and(|key| shortcuts.polish.matches(key, modifiers)) =>
            {
                Some(crate::writing::Task::polish())
            }
            key if u16::try_from(key).ok().is_some_and(|key| {
                shortcuts
                    .expand
                    .is_some_and(|shortcut| shortcut.matches(key, modifiers))
            }) =>
            {
                Some(crate::writing::Task::expand())
            }
            _ => None,
        }
    }

    fn current_writing_shortcut(
        shared: &SharedActivation,
        key: usize,
    ) -> Option<crate::writing::Task> {
        // Copy the activation snapshot and release the borrow before routing or opening UI.
        if virtual_key_is_down(VIRTUAL_KEY(0xa5)) {
            return None;
        }
        let shortcuts = shared
            .try_borrow()
            .ok()?
            .as_ref()?
            .settings
            .writing_shortcuts;
        writing_shortcut(
            key,
            Modifiers {
                control: virtual_key_is_down(VK_CONTROL),
                shift: virtual_key_is_down(VK_SHIFT),
                alt: virtual_key_is_down(VK_MENU),
                meta: virtual_key_is_down(VK_LWIN) || virtual_key_is_down(VK_RWIN),
            },
            shortcuts,
        )
    }

    #[cfg(test)]
    thread_local! {
        static WRITING_NOTICES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    #[cfg(test)]
    fn writing_notice(message: &str) {
        WRITING_NOTICES.with(|notices| notices.borrow_mut().push(message.to_owned()));
    }

    #[cfg(not(test))]
    fn writing_notice(message: &str) {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
        let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = MessageBoxW(
                None,
                windows::core::PCWSTR(text.as_ptr()),
                windows::core::w!("Flower AI"),
                MB_OK | MB_ICONWARNING,
            );
        }
    }

    const WRITING_TARGET_ERROR: &str = "原文或目标已变化，无法安全应用；可以复制结果。";

    #[implement(windows::Win32::UI::TextServices::ITfTextEditSink)]
    struct WritingObserver {
        invalid: Rc<Cell<bool>>,
    }

    impl windows::Win32::UI::TextServices::ITfTextEditSink_Impl for WritingObserver_Impl {
        fn OnEndEdit(
            &self,
            _: Option<&ITfContext>,
            _: u32,
            _: Option<&windows::Win32::UI::TextServices::ITfEditRecord>,
        ) -> Result<()> {
            self.invalid.set(true);
            Ok(())
        }
    }

    struct WritingObservation {
        source: windows::Win32::UI::TextServices::ITfSource,
        cookie: u32,
        _sink: windows::Win32::UI::TextServices::ITfTextEditSink,
    }

    impl WritingObservation {
        fn connect(context: &ITfContext, invalid: Rc<Cell<bool>>) -> Result<Self> {
            use windows::Win32::UI::TextServices::{ITfSource, ITfTextEditSink};
            let source = context.cast::<ITfSource>()?;
            let sink: ITfTextEditSink = WritingObserver { invalid }.into();
            let cookie = unsafe { source.AdviseSink(&ITfTextEditSink::IID, &sink)? };
            Ok(Self {
                source,
                cookie,
                _sink: sink,
            })
        }
    }

    impl Drop for WritingObservation {
        fn drop(&mut self) {
            unsafe {
                let _ = self.source.UnadviseSink(self.cookie);
            }
        }
    }

    include!("wps_selection.rs");

    struct WritingBinding {
        wps: Option<wps_selection::Selection>,
        context: ITfContext,
        range: ITfRange,
        style: TF_SELECTIONSTYLE,
        original: String,
        task: crate::writing::Task,
        key: ContextKey,
        token: ActivationToken,
        owner: ThreadId,
        focus: windows::Win32::Foundation::HWND,
        root: windows::Win32::Foundation::HWND,
        process: u32,
        root_owner: WindowOwner,
        invalid: Rc<Cell<bool>>,
        used: Cell<bool>,
        // Only inline polish is invalidated by every focus/context transition.
        polish_guard: Option<(u64, u64)>,
        _observation: WritingObservation,
    }

    #[cfg(test)]
    thread_local! {
        // Weak observation only; tests must not extend a production binding's life.
        static LAST_WRITING_BINDING: RefCell<Option<std::rc::Weak<WritingBinding>>> =
            const { RefCell::new(None) };
        static WRITING_CAPTURE_CALLS: Cell<usize> = const { Cell::new(0) };
        static WRITING_BODY_READS: Cell<usize> = const { Cell::new(0) };
        static RANKING_BODY_READS: Cell<usize> = const { Cell::new(0) };
    }

    // TS_SS_DISJOINTSEL and TS_SD_READONLY are both bit 0, in different
    // fields. A store supporting multiple selections may have one writable
    // selection. Count the actual ranges separately in writing_selection.
    fn writing_writable(status: windows::Win32::UI::TextServices::TS_STATUS) -> bool {
        use windows::Win32::UI::TextServices::{TS_SD_LOADING, TS_SD_READONLY};
        status.dwDynamicFlags & (TS_SD_READONLY | TS_SD_LOADING) == 0
    }

    #[test]
    fn writing_status_separates_multi_selection_capability_from_read_only() {
        use windows::Win32::UI::TextServices::*;
        for capability in [0, TS_SS_DISJOINTSEL] {
            for (flags, writable) in [(0, true), (TS_SD_READONLY, false), (TS_SD_LOADING, false)] {
                assert_eq!(
                    writing_writable(TS_STATUS {
                        dwStaticFlags: capability,
                        dwDynamicFlags: flags
                    }),
                    writable
                );
            }
        }
    }

    fn retry_office_selection(code: HRESULT, fetched: u32, empty_slots: bool, flags: u32) -> bool {
        use windows::Win32::{Foundation::E_NOTIMPL, UI::TextServices::TS_SS_DISJOINTSEL};
        matches!(code, E_INVALIDARG | E_NOTIMPL)
            && fetched == 0
            && empty_slots
            && flags & TS_SS_DISJOINTSEL == 0
    }

    #[test]
    fn writing_selection_retry_requires_clean_failure_and_single_selection_store() {
        use windows::Win32::{Foundation::E_NOTIMPL, UI::TextServices::TS_SS_DISJOINTSEL};
        for code in [E_INVALIDARG, E_NOTIMPL] {
            assert!(retry_office_selection(code, 0, true, 0));
            assert!(!retry_office_selection(code, 1, true, 0));
            assert!(!retry_office_selection(code, 0, false, 0));
            assert!(!retry_office_selection(code, 0, true, TS_SS_DISJOINTSEL));
        }
        assert!(!retry_office_selection(E_UNEXPECTED, 0, true, 0));
    }

    fn writing_selection(
        context: &ITfContext,
        cookie: u32,
    ) -> Result<(ITfRange, TF_SELECTIONSTYLE)> {
        // Start at zero, not TF_DEFAULT_SELECTION: the latter returns only the
        // default even when additional selections exist. Two slots detect them
        // without reading any selected or surrounding text.
        let mut selections = [TF_SELECTION::default(), TF_SELECTION::default()];
        let mut fetched = 0;
        let result = unsafe { context.GetSelection(cookie, 0, &mut selections, &mut fetched) };
        // Some single-selection stores reject a two-slot buffer. Never retry
        // a partial response or a store advertising disjoint selections.
        if result.as_ref().is_err_and(|e| {
            // Never issue another COM call on a partial reply. In particular
            // the ManuallyDrop slots must reach single_writing_selection.
            fetched == 0
                && selections.iter().all(|s| s.range.is_none())
                && unsafe { context.GetStatus() }.is_ok_and(|status| {
                    writing_writable(status)
                        && retry_office_selection(e.code(), fetched, true, status.dwStaticFlags)
                })
        }) && office_document_window(context)
        {
            let retry = unsafe {
                context.GetSelection(cookie, u32::MAX, &mut selections[..1], &mut fetched)
            };
            return single_writing_selection(selections, fetched, retry);
        }
        single_writing_selection(selections, fetched, result)
    }

    fn single_writing_selection(
        selections: [TF_SELECTION; 2],
        fetched: u32,
        result: Result<()>,
    ) -> Result<(ITfRange, TF_SELECTIONSTYLE)> {
        // Release both returned COM references, including partial/error replies.
        let style = selections[0].style;
        let ranges = selections
            .map(|mut selection| unsafe { std::mem::ManuallyDrop::take(&mut selection.range) });
        result?;
        if fetched != 1 {
            return Err(E_UNEXPECTED.into());
        }
        let [range, extra] = ranges;
        if extra.is_some() {
            return Err(E_UNEXPECTED.into());
        }
        Ok((range.ok_or_else(|| Error::from(E_UNEXPECTED))?, style))
    }

    // 500 Unicode scalars occupy at most 1000 UTF-16 units. One extra unit
    // distinguishes overflow without ever reading surrounding text.
    fn writing_range_text(range: &ITfRange, cookie: u32) -> Result<String> {
        let cursor = unsafe { range.Clone()? };
        let mut text_units = Vec::new();
        while !unsafe { cursor.IsEmpty(cookie)? }.as_bool() {
            let mut buffer = [0u16; 1001];
            let capacity = 1001 - text_units.len();
            let mut fetched = 0;
            unsafe {
                cursor.GetText(
                    cookie,
                    windows::Win32::UI::TextServices::TF_TF_MOVESTART,
                    &mut buffer[..capacity],
                    &mut fetched,
                )?;
            }
            if fetched == 0 || fetched as usize > capacity {
                return Err(E_INVALIDARG.into());
            }
            text_units.extend_from_slice(&buffer[..fetched as usize]);
            if text_units.len() > 1000 {
                return Err(E_INVALIDARG.into());
            }
        }
        let text = String::from_utf16(&text_units).map_err(|_| Error::from(E_INVALIDARG))?;
        if text.chars().count() > 500 {
            return Err(E_INVALIDARG.into());
        }
        Ok(text)
    }

    type CapturedWritingRange = (ITfRange, TF_SELECTIONSTYLE, String);

    #[derive(Clone, Copy)]
    enum CaptureFailure {
        Session,
        Scope(ScopeBlockReason),
        ScopeValue(HRESULT),
        Status,
        Selection,
        Empty,
        Whitespace,
        DraftSelection,
        Read,
        Changed,
    }

    impl CaptureFailure {
        fn notice(self, result: &Result<HRESULT>) {
            let message = match self {
                Self::Session => {
                    let hr = result.as_ref().map_or_else(|e| e.code(), |hr| *hr);
                    writing_notice(&format!(
                        "应用未允许读取选区（0x{:08X}）。请退出弹窗后重新选择正文。",
                        hr.0
                    ));
                    return;
                }
                Self::Scope(reason) => reason.label(),
                Self::ScopeValue(code) => {
                    writing_notice(&format!(
                        "{}（0x{:08X}）",
                        ScopeBlockReason::Value.label(),
                        code.0
                    ));
                    return;
                }
                Self::Status => "应用未确认正文可编辑。请检查只读状态并等待文档加载完成。",
                Self::Selection => "无法确认唯一选区。请只选择一段连续正文。",
                Self::Empty => "应用只返回了光标位置，请重新选择 1–500 字正文。",
                Self::Whitespace => "选区只有空白，请选择包含正文的内容。",
                Self::DraftSelection => "请先取消选区，将光标放在要插入的位置。",
                Self::Read => "所选文字超过 500 字或无法安全读取，请缩短选区。",
                Self::Changed => "无法可靠绑定原选区，请重新选择。",
            };
            writing_notice(message);
        }
    }

    #[implement(ITfEditSession)]
    struct WritingCapture {
        compatible: bool,
        // Revalidation must not read a newly selected TSF range.
        require_wps_caret: bool,
        context: ITfContext,
        task: crate::writing::Task,
        result: Rc<RefCell<Option<CapturedWritingRange>>>,
        failure: Rc<Cell<CaptureFailure>>,
    }

    impl ITfEditSession_Impl for WritingCapture_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            #[cfg(test)]
            WRITING_CAPTURE_CALLS.with(|calls| calls.set(calls.get() + 1));
            let (range, style) =
                authorized_writing_selection(&self.context, cookie, self.compatible, &self.task)
                    .map_err(|failure| {
                        self.failure.set(failure);
                        Error::from(E_UNEXPECTED)
                    })?;
            self.failure.set(CaptureFailure::Selection);
            let empty = unsafe { range.IsEmpty(cookie)? }.as_bool();
            self.failure.set(CaptureFailure::Empty);
            // Signal a verified WPS caret to the inline caller only. Invoke
            // automation outside the TSF lock, after RequestEditSession returns.
            if empty
                && self.compatible
                && matches!(self.task, crate::writing::Task::Polish { .. })
                && host_name() == "wps.exe"
                && office_document_window(&self.context)
            {
                *self.result.borrow_mut() = Some((unsafe { range.Clone()? }, style, String::new()));
                return Ok(());
            }
            if self.require_wps_caret {
                return Err(E_UNEXPECTED.into());
            }
            let original = match self.task {
                crate::writing::Task::Draft { .. } if empty => String::new(),
                crate::writing::Task::Draft { .. } => {
                    self.failure.set(CaptureFailure::DraftSelection);
                    return Err(E_UNEXPECTED.into());
                }
                crate::writing::Task::Polish { .. } | crate::writing::Task::Expand { .. }
                    if !empty =>
                {
                    #[cfg(test)]
                    WRITING_BODY_READS.with(|calls| calls.set(calls.get() + 1));
                    match writing_range_text(&range, cookie) {
                        Ok(text) => text,
                        Err(error) => {
                            self.failure.set(CaptureFailure::Read);
                            return Err(error);
                        }
                    }
                }
                _ => return Err(E_UNEXPECTED.into()),
            };
            if !matches!(self.task, crate::writing::Task::Draft { .. })
                && original.trim().is_empty()
            {
                self.failure.set(CaptureFailure::Whitespace);
                return Err(E_UNEXPECTED.into());
            }
            self.failure.set(CaptureFailure::Changed);
            let cloned = unsafe { range.Clone()? };
            *self.result.borrow_mut() = Some((cloned, style, original));
            Ok(())
        }
    }

    fn writing_activation_valid(
        shared: &SharedActivation,
        token: ActivationToken,
    ) -> Option<(ITfThreadMgr, u32)> {
        let state = shared.try_borrow().ok()?;
        let active = state.as_ref()?;
        if active.token != token
            || active.owner_thread != std::thread::current().id()
            || active.processing
            || active
                .contexts
                .values()
                .any(|entry| entry.composition.is_some() || entry.router.is_composing())
        {
            return None;
        }
        Some((active.thread_manager.clone(), active.client_id))
    }

    #[implement(ITfEditSession)]
    struct WritingApply {
        binding: Rc<WritingBinding>,
        shared: std::rc::Weak<RefCell<Option<Activation>>>,
        output: String,
        success: Rc<Cell<bool>>,
    }

    impl ITfEditSession_Impl for WritingApply_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            let binding = &self.binding;
            let shared = self
                .shared
                .upgrade()
                .ok_or_else(|| Error::from(E_UNEXPECTED))?;
            let (manager, _) = writing_activation_valid(&shared, binding.token)
                .ok_or_else(|| Error::from(E_UNEXPECTED))?;
            if binding.invalid.get()
                || binding
                    .task
                    .validate_output(&binding.original, &self.output)
                    .is_err()
                || !polish_activation_matches(binding, &shared)
                || ((binding.polish_guard.is_some() || binding.root_owner.pid != binding.process)
                    && !polish_host_matches(binding))
                || focused_context_key(&manager) != Some(binding.key)
                || unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() }
                    != binding.focus
            {
                return Err(E_UNEXPECTED.into());
            }
            let (selection, style) = authorized_writing_selection(
                &binding.context,
                cookie,
                writing_compatibility(&shared, binding.token),
                &binding.task,
            )
            .map_err(|_| Error::from(E_UNEXPECTED))?;
            unsafe {
                if selection.CompareStart(cookie, &binding.range, TF_ANCHOR_START)? != 0
                    || selection.CompareEnd(cookie, &binding.range, TF_ANCHOR_END)? != 0
                    || style.ase != binding.style.ase
                    || style.fInterimChar != binding.style.fInterimChar
                    || writing_range_text(&binding.range, cookie)? != binding.original
                    || binding.invalid.get()
                    || !polish_activation_matches(binding, &shared)
                    || writing_activation_valid(&shared, binding.token).is_none()
                    || focused_context_key(&manager) != Some(binding.key)
                    || windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() != binding.focus
                    || ((binding.polish_guard.is_some()
                        || binding.root_owner.pid != binding.process)
                        && !polish_host_matches(binding))
                {
                    return Err(E_UNEXPECTED.into());
                }
                let output: Vec<u16> = self.output.encode_utf16().collect();
                // The sole text mutation. Never use the current insertion point.
                binding.range.SetText(cookie, 0, &output)?;
                let caret = binding.range.Clone()?;
                caret.Collapse(cookie, TF_ANCHOR_END)?;
                let selection = TF_SELECTION {
                    range: std::mem::ManuallyDrop::new(Some(caret)),
                    style: TF_SELECTIONSTYLE {
                        ase: TF_AE_NONE,
                        fInterimChar: FALSE,
                    },
                };
                let mut selection = [selection];
                let selected = binding.context.SetSelection(cookie, &selection);
                std::mem::ManuallyDrop::drop(&mut selection[0].range);
                selected?;
            }
            self.success.set(true);
            Ok(())
        }
    }

    fn apply_writing_binding(
        binding: Rc<WritingBinding>,
        shared: &std::rc::Weak<RefCell<Option<Activation>>>,
        panel: windows::Win32::Foundation::HWND,
        output: &str,
    ) -> std::result::Result<(), String> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
        let denied = || WRITING_TARGET_ERROR.to_string();
        if binding.used.replace(true)
            || binding.invalid.get()
            || binding.owner != std::thread::current().id()
            || binding
                .task
                .validate_output(&binding.original, output)
                .is_err()
        {
            return Err(denied());
        }
        let shared = shared.upgrade().ok_or_else(denied)?;
        let (manager, client) =
            writing_activation_valid(&shared, binding.token).ok_or_else(denied)?;
        unsafe {
            if panel.is_invalid()
                || GetForegroundWindow() != panel
                || !writing_windows_match(&binding)
                || !SetForegroundWindow(binding.root).as_bool()
            {
                return Err(denied());
            }
            let _ = SetFocus(binding.focus);
            if GetFocus() != binding.focus || focused_context_key(&manager) != Some(binding.key) {
                return Err(denied());
            }
        }
        let success = Rc::new(Cell::new(false));
        let context = binding.context.clone();
        let session: ITfEditSession = WritingApply {
            binding,
            shared: Rc::downgrade(&shared),
            output: output.into(),
            success: Rc::clone(&success),
        }
        .into();
        let result =
            unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READWRITE) };
        if !matches!(result, Ok(hr) if hr.is_ok()) || !success.get() {
            return Err(denied());
        }
        Ok(())
    }

    // Unlike Draft, this gate never restores focus or activates any window.
    fn polish_binding_valid(
        binding: &WritingBinding,
        shared: &std::rc::Weak<RefCell<Option<Activation>>>,
    ) -> bool {
        let valid = (|| {
            if binding.invalid.get()
                || binding.used.get()
                || binding.owner != std::thread::current().id()
            {
                return false;
            }
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            if !polish_activation_matches(binding, &shared) {
                return false;
            }
            // Clone the manager and release activation before any COM/Win32.
            let Some((manager, _)) = writing_activation_valid(&shared, binding.token) else {
                return false;
            };
            polish_host_matches(binding)
                && focused_context_key(&manager) == Some(binding.key)
                && !binding.invalid.get()
                && writing_activation_valid(&shared, binding.token).is_some()
                && polish_activation_matches(binding, &shared)
        })();
        if !valid {
            binding.invalid.set(true);
        }
        valid
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct WindowOwner {
        pid: u32,
        tid: u32,
    }

    fn window_owner(hwnd: HWND) -> WindowOwner {
        let mut pid = 0;
        let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        WindowOwner { pid, tid }
    }

    fn process_image(pid: u32) -> Option<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use windows::Win32::System::Threading::*;
        unsafe {
            let mut buf = vec![0u16; 32768];
            let mut size = buf.len() as u32;
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let result = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut size,
            );
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            result.ok()?;
            Some(std::ffi::OsString::from_wide(&buf[..size as usize]).into())
        }
    }

    fn window_class(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    // WPS embeds a local document frame inside another wps.exe process.
    // Only the decoration may cross that boundary. The document, its parent
    // and its frame must all stay on the editor thread. Never query text here.
    fn wps_frame(focus: HWND, root: HWND, editor: WindowOwner, shell: WindowOwner) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::*;
        if editor.pid == shell.pid || editor.tid == 0 || shell.tid == 0 {
            return false;
        }
        let mut hwnd = focus;
        for name in ["_WwG", "_WwB", "_WwF", "OpusApp"] {
            if window_owner(hwnd) != editor || window_class(hwnd) != name {
                return false;
            }
            hwnd = unsafe { GetAncestor(hwnd, GA_PARENT) };
        }
        for _ in 0..8 {
            if window_owner(hwnd) != shell || window_class(hwnd) != "OpusApp" {
                return false;
            }
            if hwnd == root {
                let Some(image) = process_image(editor.pid) else {
                    return false;
                };
                return image
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("wps.exe"))
                    && process_image(shell.pid).as_ref() == Some(&image);
            }
            hwnd = unsafe { GetAncestor(hwnd, GA_PARENT) };
        }
        false
    }

    fn writing_windows_match(binding: &WritingBinding) -> bool {
        use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let editor = window_owner(binding.focus);
        let shell = window_owner(binding.root);
        unsafe {
            editor.pid == binding.process
                && editor.pid == GetCurrentProcessId()
                && editor.tid == GetCurrentThreadId()
                && shell == binding.root_owner
                && IsWindow(binding.focus).as_bool()
                && IsWindow(binding.root).as_bool()
                && GetAncestor(binding.focus, GA_ROOT) == binding.root
                && (editor == shell
                    || (!matches!(binding.task, crate::writing::Task::Draft { .. })
                        && wps_frame(binding.focus, binding.root, editor, shell)))
        }
    }

    fn polish_host_matches(binding: &WritingBinding) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        binding.owner == std::thread::current().id()
            && writing_windows_match(binding)
            && unsafe { GetForegroundWindow() == binding.root && GetFocus() == binding.focus }
    }

    #[cfg(test)]
    #[test]
    #[ignore = "read-only check of an existing WPS text canvas, no document access"]
    fn native_wps_frame_identity() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let focus = HWND(
            std::env::var("FLOWER_WPS_CANVAS")
                .unwrap()
                .parse::<usize>()
                .unwrap() as *mut _,
        );
        let root = unsafe { GetAncestor(focus, GA_ROOT) };
        let editor = window_owner(focus);
        let shell = window_owner(root);
        assert_ne!(editor.pid, shell.pid);
        assert_ne!(editor.tid, shell.tid);
        assert!(wps_frame(focus, root, editor, shell));
        assert!(!wps_frame(
            unsafe { GetAncestor(focus, GA_PARENT) },
            root,
            editor,
            shell
        ));
        assert!(!wps_frame(focus, root, shell, editor));
        assert!(!wps_frame(
            focus,
            root,
            editor,
            WindowOwner { tid: 0, ..shell }
        ));
    }

    fn polish_activation_matches(binding: &WritingBinding, shared: &SharedActivation) -> bool {
        let Some((epoch, generation)) = binding.polish_guard else {
            return true;
        };
        shared.try_borrow().ok().is_some_and(|s| {
            s.as_ref().is_some_and(|a| {
                a.token == binding.token
                    && a.focus_epoch == epoch
                    && a.context_generation.get() == generation
            })
        })
    }

    // Recheck both the TSF authorization and WPS selection before sending or
    // committing. A TSF caret must never become the target of the replacement.
    fn current_wps_selection(
        binding: &WritingBinding,
        weak: &std::rc::Weak<RefCell<Option<Activation>>>,
    ) -> Option<wps_selection::Selection> {
        let old = binding.wps.as_ref()?;
        if !polish_binding_valid(binding, weak) {
            return None;
        }
        let shared = weak.upgrade()?;
        let (_, client) = writing_activation_valid(&shared, binding.token)?;
        let result = Rc::new(RefCell::new(None));
        let session: ITfEditSession = WritingCapture {
            compatible: writing_compatibility(&shared, binding.token),
            require_wps_caret: true,
            context: binding.context.clone(),
            task: binding.task,
            result: Rc::clone(&result),
            failure: Rc::new(Cell::new(CaptureFailure::Session)),
        }
        .into();
        let captured = unsafe {
            binding
                .context
                .RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ)
        };
        if !matches!(captured, Ok(hr) if hr.is_ok())
            || result.borrow().is_none()
            || !polish_binding_valid(binding, weak)
        {
            return None;
        }
        let (selection, text) = wps_selection::capture(&binding.context, Some(old)).ok()?;
        (text == binding.original && polish_binding_valid(binding, weak)).then_some(selection)
    }

    fn apply_polish_binding(
        binding: Rc<WritingBinding>,
        shared: &std::rc::Weak<RefCell<Option<Activation>>>,
        output: &str,
    ) -> std::result::Result<(), String> {
        let denied = || WRITING_TARGET_ERROR.to_owned();
        if !polish_binding_valid(&binding, shared)
            || binding
                .task
                .validate_output(&binding.original, output)
                .is_err()
        {
            return Err(denied());
        }
        if binding.wps.is_some() {
            let selection = current_wps_selection(&binding, shared).ok_or_else(denied)?;
            return selection
                .replace(output, || {
                    polish_binding_valid(&binding, shared) && !binding.used.replace(true)
                })
                .map_err(|_| denied());
        }
        if binding.used.replace(true) {
            return Err(denied());
        }
        let shared = shared.upgrade().ok_or_else(denied)?;
        let (_, client) = writing_activation_valid(&shared, binding.token).ok_or_else(denied)?;
        let context = binding.context.clone();
        let success = Rc::new(Cell::new(false));
        let session: ITfEditSession = WritingApply {
            binding,
            shared: Rc::downgrade(&shared),
            output: output.into(),
            success: Rc::clone(&success),
        }
        .into();
        let result =
            unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READWRITE) };
        if matches!(result, Ok(hr) if hr.is_ok()) && success.get() {
            Ok(())
        } else {
            Err(denied())
        }
    }

    #[implement(ITfEditSession)]
    struct PolishAnchor {
        context: ITfContext,
        range: ITfRange,
        result: Rc<Cell<Option<RECT>>>,
    }
    impl ITfEditSession_Impl for PolishAnchor_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            unsafe {
                let view = self.context.GetActiveView()?;
                let mut rect = RECT::default();
                let mut clipped = FALSE;
                if view
                    .GetTextExt(cookie, &self.range, &mut rect, &mut clipped)
                    .is_ok()
                    && !clipped.as_bool()
                    && valid_caret_rect(rect)
                {
                    self.result.set(Some(rect));
                } else if let Ok(viewport) = view.GetScreenExt() {
                    self.result.set(
                        gui_caret_for_view(&view, viewport)
                            .or_else(|| viewport_edge_anchor(viewport)),
                    );
                }
            }
            Ok(())
        }
    }

    #[cfg(test)]
    thread_local! {
        static WRITING_TEST_STORE: RefCell<Option<crate::settings::SettingsStore>> = const { RefCell::new(None) };
    }

    /// Reads the caret rectangle of the live selection so the symbol panel opens
    /// next to the text being edited. Read-only: it never mutates the document.
    #[implement(ITfEditSession)]
    struct SymbolAnchor {
        context: ITfContext,
        result: Rc<Cell<Option<RECT>>>,
    }

    impl ITfEditSession_Impl for SymbolAnchor_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            unsafe {
                let Ok((range, _style)) = writing_selection(&self.context, cookie) else {
                    return Ok(());
                };
                let Ok(view) = self.context.GetActiveView() else {
                    return Ok(());
                };
                let mut rect = RECT::default();
                let mut clipped = FALSE;
                if view
                    .GetTextExt(cookie, &range, &mut rect, &mut clipped)
                    .is_ok()
                    && !clipped.as_bool()
                    && valid_caret_rect(rect)
                {
                    self.result.set(Some(rect));
                } else if let Ok(viewport) = view.GetScreenExt() {
                    self.result.set(
                        gui_caret_for_view(&view, viewport)
                            .or_else(|| viewport_edge_anchor(viewport)),
                    );
                }
            }
            Ok(())
        }
    }

    /// Writes the chosen symbol over the current selection, which inserts it at
    /// the caret when the selection is empty — the same result as typing it.
    #[implement(ITfEditSession)]
    struct SymbolInsert {
        context: ITfContext,
        text: String,
        success: Rc<Cell<bool>>,
    }

    impl ITfEditSession_Impl for SymbolInsert_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            let output: Vec<u16> = self.text.encode_utf16().collect();
            if output.is_empty() {
                return Err(E_UNEXPECTED.into());
            }
            unsafe {
                let (range, _style) = writing_selection(&self.context, cookie)?;
                range.SetText(cookie, 0, &output)?;
                let caret = range.Clone()?;
                caret.Collapse(cookie, TF_ANCHOR_END)?;
                let selection = TF_SELECTION {
                    range: std::mem::ManuallyDrop::new(Some(caret)),
                    style: TF_SELECTIONSTYLE {
                        ase: TF_AE_NONE,
                        fInterimChar: FALSE,
                    },
                };
                let mut selection = [selection];
                let selected = self.context.SetSelection(cookie, &selection);
                std::mem::ManuallyDrop::drop(&mut selection[0].range);
                selected?;
            }
            self.success.set(true);
            Ok(())
        }
    }

    /// Shortcut entry point: shows the special symbol panel, or folds it away
    /// when it is already open for this context.
    fn toggle_symbol_panel(shared: &SharedActivation, context: &ITfContext) {
        let Some((token, owner, client, composing)) = shared.try_borrow().ok().and_then(|state| {
            let active = state.as_ref()?;
            Some((
                active.token,
                active.owner_thread,
                active.client_id,
                active
                    .contexts
                    .values()
                    .any(|entry| entry.composition.is_some() || entry.router.is_composing()),
            ))
        }) else {
            return;
        };
        if owner != std::thread::current().id() {
            return;
        }
        let Ok(key) = context_key(context) else {
            return;
        };
        let existing = SYMBOL_PANELS.with(|panels| panels.borrow_mut().remove(&token));
        if let Some(panel) = existing {
            // Dropping the panel closes and destroys its window.
            let toggled = panel.key == key && panel.window.is_open();
            drop(panel);
            if toggled {
                return;
            }
        }
        // An unfinished pinyin composition owns the caret; never split it.
        if composing {
            return;
        }
        let anchor = Rc::new(Cell::new(None));
        let session: ITfEditSession = SymbolAnchor {
            context: context.clone(),
            result: Rc::clone(&anchor),
        }
        .into();
        let _ = unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ) };
        let anchor = anchor.get().or_else(|| {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
            use windows::Win32::UI::WindowsAndMessaging::{
                GetAncestor, GetForegroundWindow, GetWindowRect, GA_ROOT,
            };
            unsafe {
                let focus = GetFocus();
                let root = GetAncestor(focus, GA_ROOT);
                let window = if root.is_invalid() {
                    GetForegroundWindow()
                } else {
                    root
                };
                let mut rect = RECT::default();
                GetWindowRect(window, &mut rect).ok()?;
                (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
            }
        });
        let Some(anchor) = anchor else {
            return;
        };
        // The picker callback outlives this key callback, so it owns its own
        // context reference instead of borrowing the caller's.
        let context = context.clone();
        let weak = Rc::downgrade(shared);
        let pick: crate::platform::symbol_ui::PickCallback = Box::new(move |symbol: &str| {
            let shared = weak
                .upgrade()
                .ok_or_else(|| "符号面板已关闭。".to_owned())?;
            let live = shared.try_borrow().ok().and_then(|state| {
                state
                    .as_ref()
                    .filter(|active| {
                        active.token == token && active.owner_thread == std::thread::current().id()
                    })
                    .map(|active| (active.client_id, active.thread_manager.clone()))
            });
            let Some((client, manager)) = live else {
                return Err("符号面板已关闭。".to_owned());
            };
            if focused_context_key(&manager) != Some(key) {
                return Err("光标位置已变化，未插入符号。".to_owned());
            }
            let success = Rc::new(Cell::new(false));
            let session: ITfEditSession = SymbolInsert {
                context: context.clone(),
                text: symbol.to_owned(),
                success: Rc::clone(&success),
            }
            .into();
            let result = unsafe {
                context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READWRITE)
            };
            if !matches!(result, Ok(hr) if hr.is_ok()) || !success.get() {
                return Err("无法在当前位置插入符号。".to_owned());
            }
            Ok(())
        });
        if let Ok(mut window) = crate::platform::symbol_ui::open_panel(anchor, pick) {
            if writing_activation_valid(shared, token).is_some() {
                let panel = ThreadSymbolPanel {
                    window,
                    key,
                    _registration: ObjectRegistration::new(),
                };
                let displaced =
                    SYMBOL_PANELS.with(|panels| panels.borrow_mut().insert(token, panel));
                drop(displaced);
            } else {
                window.close();
            }
        }
    }

    fn writing_settings_store() -> Option<crate::settings::SettingsStore> {
        #[cfg(not(test))]
        {
            crate::settings::SettingsStore::for_current_user().ok()
        }
        #[cfg(test)]
        {
            WRITING_TEST_STORE.with(|store| store.borrow().clone())
        }
    }

    fn writing_online_authorized(
        shared: &SharedActivation,
        store: Option<&crate::settings::SettingsStore>,
    ) -> bool {
        // The user's explicit save applies to an already active browser context.
        // Activation/focus/model identities are checked independently by callers.
        shared
            .try_borrow()
            .ok()
            .is_some_and(|state| state.is_some())
            && crate::writing::config::online_enabled(store)
    }

    fn open_polish_popup(shared: &SharedActivation, context: &ITfContext) {
        // Tests must use an explicit isolated store, never discover the user's store.
        let store = writing_settings_store();
        open_polish_popup_with_store(shared, context, store.as_ref());
    }

    fn open_polish_popup_with_store(
        shared: &SharedActivation,
        context: &ITfContext,
        store: Option<&crate::settings::SettingsStore>,
    ) {
        if !writing_online_authorized(shared, store) {
            writing_notice(&crate::writing::WritingError::OnlineDisabled.to_string());
            return;
        }
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetWindowRect, GA_ROOT};
        let snapshot = shared.try_borrow().ok().and_then(|s| {
            let a = s.as_ref()?;
            Some((
                a.token,
                a.owner_thread,
                a.client_id,
                a.settings.online_polish.clone(),
                a.settings.model_api.clone(),
                a.settings.chinese_script,
                (a.focus_epoch, a.context_generation.get()),
                a.contexts
                    .values()
                    .any(|e| e.composition.is_some() || e.router.is_composing()),
            ))
        });
        let Some((token, owner, client, options, model_api, active_script, guard, composing)) =
            snapshot
        else {
            return;
        };
        let Some(_lease) = WritingLease::acquire(token) else {
            return;
        };
        // This precedes all selection/text queries. Key credentials are only
        // consulted by the worker after an explicitly authorized start.
        if !options.enabled {
            writing_notice("请先在设置中启用在线润色，保存后重新切换 Flower。");
            return;
        }
        let profile = model_api.active().ok();
        let Some(profile) = profile.filter(|p| {
            store.is_some_and(|store| crate::writing::config::polish_authorized(store, p))
        }) else {
            writing_notice("模型连接或润色授权已变化，请保存设置并重新切换 Flower。");
            return;
        };
        if composing {
            writing_notice("请先完成或取消当前拼音输入，再润色所选文字。");
            return;
        }
        let existing = POLISH_POPUPS.with(|p| p.borrow_mut().remove(&token));
        if let Some(popup) = existing {
            if popup.window.is_open() {
                popup.window.show();
                if writing_activation_valid(shared, token).is_some() {
                    let displaced = POLISH_POPUPS.with(|p| p.borrow_mut().insert(token, popup));
                    drop(displaced);
                }
                return;
            }
            drop(popup);
        }
        let draft_open =
            WRITING_PANELS.with(|p| p.borrow().get(&token).is_some_and(|p| p.window.is_open()));
        if draft_open {
            writing_notice("请先关闭当前帮写窗口，再润色所选文字。");
            return;
        }
        let Some((manager, _)) = writing_activation_valid(shared, token) else {
            return;
        };
        let Ok(key) = context_key(context) else {
            return;
        };
        let focus = unsafe { GetFocus() };
        let root = unsafe { GetAncestor(focus, GA_ROOT) };
        if focused_context_key(&manager) != Some(key) {
            return;
        }
        let invalid = Rc::new(Cell::new(false));
        let Ok(observation) = WritingObservation::connect(context, Rc::clone(&invalid)) else {
            writing_notice("无法可靠绑定原选区，请重新选择。");
            return;
        };
        let result = Rc::new(RefCell::new(None));
        let task = crate::writing::Task::Polish {
            style: options.style,
        };
        let failure = Rc::new(Cell::new(CaptureFailure::Session));
        let session: ITfEditSession = WritingCapture {
            compatible: writing_compatibility(shared, token),
            require_wps_caret: false,
            context: context.clone(),
            task,
            result: Rc::clone(&result),
            failure: Rc::clone(&failure),
        }
        .into();
        let captured =
            unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ) };
        let capture = result.borrow_mut().take();
        let Some((range, style, mut original)) =
            capture.filter(|_| matches!(captured, Ok(hr) if hr.is_ok()))
        else {
            failure.get().notice(&captured);
            return;
        };
        let wps = if original.is_empty() {
            if invalid.get()
                || unsafe { GetFocus() } != focus
                || focused_context_key(&manager) != Some(key)
            {
                return;
            }
            let Ok((selection, text)) = wps_selection::capture(context, None) else {
                writing_notice("请在可编辑的 WPS 正文中选择 1–500 字连续纯文本，关闭修订后重试。");
                return;
            };
            original = text;
            Some(selection)
        } else {
            None
        };
        if original.trim().is_empty() || original.chars().count() > 500 {
            return;
        }
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(focus, Some(&mut process));
        }
        let binding = Rc::new(WritingBinding {
            context: context.clone(),
            range,
            style,
            original,
            task,
            key,
            token,
            owner,
            focus,
            root,
            process,
            root_owner: window_owner(root),
            invalid,
            used: Cell::new(false),
            polish_guard: Some(guard),
            wps,
            _observation: observation,
        });
        let weak = Rc::downgrade(shared);
        if !polish_binding_valid(&binding, &weak) {
            writing_notice("无法可靠绑定原选区，请重新选择。");
            return;
        }
        let anchor = Rc::new(Cell::new(None));
        let session: ITfEditSession = PolishAnchor {
            context: context.clone(),
            range: binding.range.clone(),
            result: Rc::clone(&anchor),
        }
        .into();
        let _ = unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ) };
        let anchor = anchor.get().or_else(|| {
            let mut rect = RECT::default();
            unsafe {
                GetWindowRect(focus, &mut rect).ok()?;
            }
            viewport_edge_anchor(rect)
        });
        let Some(anchor) = anchor else {
            writing_notice("无法定位原选区，请重新选择。");
            return;
        };
        let request = polish_request(&options, active_script, binding.original.clone());
        let apply_binding = Rc::clone(&binding);
        let apply_weak = weak.clone();
        let apply = Box::new(move |text: &str| {
            apply_polish_binding(Rc::clone(&apply_binding), &apply_weak, text)
        });
        // The shortcut starts the request immediately. The bound selection is
        // still revalidated before applying the returned result.
        let validate = Box::new(move || polish_binding_valid(&binding, &weak));
        let registration = ObjectRegistration::new();
        if !store.is_some_and(|store| crate::writing::config::polish_authorized(store, &profile)) {
            writing_notice("模型连接或润色授权已变化，本次未发送。");
            return;
        }
        match crate::platform::polish_ui::open_popup(
            request,
            profile,
            anchor,
            apply,
            validate,
            store.cloned(),
            None,
        ) {
            Ok(mut window) => {
                if writing_activation_valid(shared, token).is_some() {
                    let popup = ThreadPolishPopup {
                        window,
                        key,
                        _registration: registration,
                    };
                    let displaced = POLISH_POPUPS.with(|p| p.borrow_mut().insert(token, popup));
                    drop(displaced);
                } else {
                    window.close();
                }
            }
            Err(error) => writing_notice(&error),
        }
    }

    fn polish_request(
        options: &crate::settings::OnlinePolishSettings,
        active_script: crate::ChineseScript,
        input: String,
    ) -> crate::writing::WritingRequest {
        crate::writing::WritingRequest {
            id: 1,
            task: crate::writing::Task::Polish {
                style: options.style,
            },
            script: options.script.unwrap_or(active_script),
            input,
        }
    }

    fn open_writing_panel(
        shared: &SharedActivation,
        context: &ITfContext,
        task: crate::writing::Task,
    ) {
        let store = writing_settings_store();
        if !writing_online_authorized(shared, store.as_ref()) {
            writing_notice(&crate::writing::WritingError::OnlineDisabled.to_string());
            return;
        }
        if matches!(task, crate::writing::Task::Polish { .. }) {
            open_polish_popup(shared, context);
            return;
        }
        use crate::platform::writing_ui::{open_panel_with_store, ApplyCallback, PanelSource};
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, IsWindow, GA_ROOT};
        let Some((token, owner, script, client, composing)) =
            shared.try_borrow().ok().and_then(|s| {
                let a = s.as_ref()?;
                Some((
                    a.token,
                    a.owner_thread,
                    a.settings.chinese_script,
                    a.client_id,
                    a.contexts
                        .values()
                        .any(|e| e.composition.is_some() || e.router.is_composing()),
                ))
            })
        else {
            return;
        };
        let Some(_lease) = WritingLease::acquire(token) else {
            return;
        };
        if composing {
            writing_notice("请先完成或取消当前拼音输入，再打开 AI 面板。");
            return;
        }
        if polish_popup_open(token) {
            writing_notice("请先关闭当前润色候选，再打开新的 AI 任务。");
            return;
        }
        let existing = WRITING_PANELS.with(|p| p.borrow_mut().remove(&token));
        if let Some(panel) = existing {
            if panel.window.is_open() {
                let result = panel.window.show(task);
                let live = shared
                    .try_borrow()
                    .ok()
                    .is_some_and(|s| s.as_ref().is_some_and(|a| a.token == token));
                if live {
                    let displaced = WRITING_PANELS.with(|p| p.borrow_mut().insert(token, panel));
                    drop(displaced);
                }
                if let Err(error) = result {
                    writing_notice(&error);
                }
                return;
            }
            drop(panel);
        }
        let result = Rc::new(RefCell::new(None));
        let Some((manager, _)) = writing_activation_valid(shared, token) else {
            return;
        };
        let original_key = context_key(context).ok();
        let original_focus = unsafe { GetFocus() };
        let original_root = unsafe { GetAncestor(original_focus, GA_ROOT) };
        if original_key.is_none() || focused_context_key(&manager) != original_key {
            return;
        }
        let failure = Rc::new(Cell::new(CaptureFailure::Session));
        let session: ITfEditSession = WritingCapture {
            compatible: writing_compatibility(shared, token),
            require_wps_caret: false,
            context: context.clone(),
            task,
            result: Rc::clone(&result),
            failure: Rc::clone(&failure),
        }
        .into();
        let invalid = Rc::new(Cell::new(false));
        // Observe before capture to avoid an unobserved host-edit interval.
        let observation = WritingObservation::connect(context, Rc::clone(&invalid)).ok();
        let captured =
            unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ) };
        let mut source = PanelSource::Manual;
        let mut apply: Option<ApplyCallback> = None;
        let panel_hwnd = Rc::new(Cell::new(windows::Win32::Foundation::HWND::default()));
        let captured_range = result.borrow_mut().take();
        if matches!(captured, Ok(hr) if hr.is_ok()) {
            if let Some((range, style, original)) = captured_range {
                if !original.is_empty() {
                    source = PanelSource::Selection(original.clone());
                }
                unsafe {
                    let focus = original_focus;
                    let root = original_root;
                    let mut process = 0;
                    let same_thread = GetWindowThreadProcessId(focus, Some(&mut process))
                        == windows::Win32::System::Threading::GetCurrentThreadId();
                    if let (Some(observation), Ok(key)) = (observation, context_key(context)) {
                        if same_thread
                            && IsWindow(focus).as_bool()
                            && IsWindow(root).as_bool()
                            && !invalid.get()
                            && GetFocus() == focus
                            && GetAncestor(focus, GA_ROOT) == root
                            && focused_context_key(&manager) == Some(key)
                        {
                            if original.is_empty() {
                                source = PanelSource::Insertion;
                            } else if matches!(task, crate::writing::Task::Expand { .. }) {
                                source = PanelSource::Selection(original.clone());
                            }
                            let binding = Rc::new(WritingBinding {
                                context: context.clone(),
                                range,
                                style,
                                original,
                                task,
                                key,
                                token,
                                owner,
                                focus,
                                root,
                                process,
                                root_owner: window_owner(root),
                                invalid,
                                used: Cell::new(false),
                                polish_guard: None,
                                wps: None,
                                _observation: observation,
                            });
                            #[cfg(test)]
                            LAST_WRITING_BINDING.with(|last| {
                                *last.borrow_mut() = Some(Rc::downgrade(&binding));
                            });
                            let weak = Rc::downgrade(shared);
                            let hwnd = Rc::clone(&panel_hwnd);
                            apply = Some(Box::new(move |text| {
                                apply_writing_binding(Rc::clone(&binding), &weak, hwnd.get(), text)
                            }));
                        }
                    }
                }
            }
        }
        if matches!(task, crate::writing::Task::Expand { .. })
            && (apply.is_none()
                || !matches!(&source, PanelSource::Selection(text) if !text.trim().is_empty()))
        {
            failure.get().notice(&captured);
            return;
        }
        if writing_activation_valid(shared, token).is_none() {
            return;
        }
        let registration = ObjectRegistration::new();
        match open_panel_with_store(task, script, source, apply, store) {
            Ok(mut window) => {
                panel_hwnd.set(window.hwnd());
                let live = shared
                    .try_borrow()
                    .ok()
                    .is_some_and(|s| s.as_ref().is_some_and(|a| a.token == token));
                if live {
                    let panel = ThreadWritingPanel {
                        window,
                        _registration: registration,
                    };
                    let displaced = WRITING_PANELS.with(|p| p.borrow_mut().insert(token, panel));
                    drop(displaced);
                } else {
                    window.close();
                }
            }
            Err(_) => writing_notice("无法打开 AI 面板，请稍后重试。"),
        }
    }

    // A validated gear click carries no document data. Run both the local
    // path check and launch here, independent of TSF focus and idle delivery.
    struct SettingsLaunchWorker {
        thread: Option<std::thread::JoinHandle<std::result::Result<(), AiStatus>>>,
        _registration: ObjectRegistration,
    }

    impl Drop for SettingsLaunchWorker {
        fn drop(&mut self) {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn queue_settings_check(
        active: &mut Activation,
        launch: impl FnOnce() -> std::result::Result<(), AiStatus> + Send + 'static,
    ) -> std::io::Result<()> {
        if active.settings_worker.is_none() {
            let registration = ObjectRegistration::new();
            let thread = std::thread::Builder::new()
                .name("flower-settings-launch".into())
                .spawn(launch)?;
            active.settings_worker = Some(SettingsLaunchWorker {
                thread: Some(thread),
                _registration: registration,
            });
        }
        Ok(())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SettingsRoute {
        ProtocolOnly,
        ProtocolFirst,
        DesktopFirst,
    }

    #[derive(Clone, Copy)]
    enum SettingsAttempt {
        Click,
        ProtocolFailed,
        DesktopFailed,
    }

    impl SettingsRoute {
        fn for_host(packaged: bool, host: &str) -> Self {
            if packaged {
                Self::ProtocolOnly
            } else if host == "wps.exe" {
                Self::ProtocolFirst
            } else {
                Self::DesktopFirst
            }
        }

        fn launch(
            self,
            uri: &SettingsUriLaunch,
            shared: &SharedActivation,
            token: ActivationToken,
            owner: ThreadId,
            attempt: SettingsAttempt,
        ) {
            // The host is fixed for this activation. Each path is tried at most
            // once, whether failure is synchronous or delivered by the timer.
            let desktop = || -> bool {
                let Ok(mut state) = shared.try_borrow_mut() else {
                    return false;
                };
                let Some(active) = state
                    .as_mut()
                    .filter(|a| a.token == token && a.owner_thread == owner)
                else {
                    return false;
                };
                queue_settings_check(active, launch_desktop_settings).is_ok()
            };
            let protocol = || uri.start().is_ok();
            if !self.try_launch(attempt, desktop, protocol) {
                settings_launch_error(AiStatus::ClientFailed);
            }
        }

        fn try_launch(
            self,
            attempt: SettingsAttempt,
            desktop: impl FnOnce() -> bool,
            protocol: impl FnOnce() -> bool,
        ) -> bool {
            match (self, attempt) {
                (Self::ProtocolOnly, SettingsAttempt::Click) => protocol(),
                (Self::ProtocolFirst, SettingsAttempt::Click) => protocol() || desktop(),
                (Self::DesktopFirst, SettingsAttempt::Click) => desktop() || protocol(),
                (Self::ProtocolFirst, SettingsAttempt::ProtocolFailed) => desktop(),
                (Self::DesktopFirst, SettingsAttempt::DesktopFailed) => protocol(),
                _ => false,
            }
        }
    }

    #[test]
    fn wps_gear_prefers_foreground_protocol_with_one_desktop_fallback() {
        let wps = SettingsRoute::for_host(false, "wps.exe");
        assert!(wps.try_launch(SettingsAttempt::Click, || panic!(), || true));
        assert!(wps.try_launch(SettingsAttempt::Click, || true, || false));
        assert!(wps.try_launch(SettingsAttempt::ProtocolFailed, || true, || panic!()));
        assert!(!wps.try_launch(SettingsAttempt::DesktopFailed, || panic!(), || panic!()));
        let packaged = SettingsRoute::for_host(true, "wps.exe");
        assert!(!packaged.try_launch(SettingsAttempt::Click, || panic!(), || false));
        assert!(!packaged.try_launch(SettingsAttempt::ProtocolFailed, || panic!(), || panic!()));
        let desktop = SettingsRoute::for_host(false, "winword.exe");
        assert!(desktop.try_launch(SettingsAttempt::Click, || true, || panic!()));
        assert!(desktop.try_launch(SettingsAttempt::DesktopFailed, || panic!(), || true));
    }

    fn launch_desktop_settings() -> std::result::Result<(), AiStatus> {
        use std::os::windows::process::CommandExt;
        let helper = protected_settings_helper()?;
        let directory = helper.parent().ok_or(AiStatus::UnsupportedPath)?;
        std::process::Command::new(&helper)
            .current_dir(directory)
            .creation_flags(0x08000000) // CREATE_NO_WINDOW; exact helper, no arguments.
            .spawn()
            .map(|_| ())
            .map_err(|_| AiStatus::ClientFailed)
    }

    fn settings_launch_error(reason: AiStatus) {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let message = match reason {
            AiStatus::MissingHelper | AiStatus::ModulePathFailed => windows::core::w!(
                "未找到 Flower 设置程序。刚升级过 Flower？请重新打开当前应用，或从开始菜单打开“Flower 设置”。"
            ),
            AiStatus::UnsupportedPath | AiStatus::UnsafeDirectory => windows::core::w!(
                "无法访问 Flower 安装目录。请从开始菜单打开“Flower 设置”，并检查安装路径及读取权限。"
            ),
            _ => windows::core::w!(
                "当前应用无法启动 Flower 设置。请从开始菜单打开“Flower 设置”。"
            ),
        };
        unsafe {
            let _ = MessageBoxW(
                None,
                message,
                windows::core::w!("Flower"),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    fn in_app_container() -> bool {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{GetTokenInformation, TokenIsAppContainer, TOKEN_QUERY};
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = HANDLE::default();
        let mut flag = 0u32;
        let mut size = 0;
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let result = GetTokenInformation(
                token,
                TokenIsAppContainer,
                Some((&mut flag as *mut u32).cast()),
                4,
                &mut size,
            );
            let _ = CloseHandle(token);
            result.is_ok() && size == 4 && flag != 0
        }
    }

    // Launch on the foreground UI thread while the click still has user activation.
    // Never pass host data, a path, or command line arguments through the URI.
    #[derive(Default)]
    struct SettingsUriLaunch(RefCell<Option<windows::Foundation::IAsyncOperation<bool>>>);

    impl SettingsUriLaunch {
        fn start(&self) -> Result<()> {
            if self.0.borrow().is_some() {
                return Ok(());
            }
            let uri = windows::Foundation::Uri::CreateUri(&windows::core::HSTRING::from(
                "flower-settings-3d5b7cb1:open",
            ))?;
            let operation = windows::System::Launcher::LaunchUriAsync(&uri)?;
            self.0.replace(Some(operation));
            Ok(())
        }

        fn failed(&self) -> bool {
            let Some(operation) = self.0.take() else {
                return false;
            };
            if operation.Status().ok() == Some(windows::Foundation::AsyncStatus::Started) {
                self.0.replace(Some(operation));
                return false;
            }
            !operation.GetResults().unwrap_or(false)
        }
    }

    fn poll_settings_result(
        shared: &SharedActivation,
        token: ActivationToken,
        owner: ThreadId,
    ) -> Option<std::result::Result<(), AiStatus>> {
        if std::thread::current().id() != owner {
            return None;
        }
        let mut state = shared.try_borrow_mut().ok()?;
        let active = state
            .as_mut()
            .filter(|a| a.token == token && a.owner_thread == owner)?;
        if !active
            .settings_worker
            .as_ref()?
            .thread
            .as_ref()?
            .is_finished()
        {
            return None;
        }
        let thread = active.settings_worker.as_mut()?.thread.take()?;
        let result = thread.join().unwrap_or(Err(AiStatus::ClientFailed));
        active.settings_worker = None;
        Some(result)
    }

    type AiStartupResult = std::result::Result<Box<dyn AiTransport + Send>, AiStatus>;

    #[cfg(test)]
    thread_local! {
        static AI_STARTUP_TEST_INITIALIZER:
            RefCell<Option<Box<dyn FnOnce() -> AiStartupResult + Send>>> =
                const { RefCell::new(None) };
    }

    /// Installation checks and client setup never run in a key callback.
    /// The pin outlives the joined worker and every unconsumed transport result.
    struct AiStartupWorker {
        cancel: Arc<std::sync::atomic::AtomicBool>,
        result: std::sync::mpsc::Receiver<AiStartupResult>,
        thread: Option<std::thread::JoinHandle<()>>,
        _registration: ObjectRegistration,
    }

    impl AiStartupWorker {
        fn start_protected() -> std::io::Result<Self> {
            #[cfg(test)]
            if let Some(initialize) = AI_STARTUP_TEST_INITIALIZER.with(|s| s.borrow_mut().take()) {
                return Self::start(initialize);
            }
            Self::start(|| {
                let helper = protected_ai_helper()?;
                let client =
                    crate::ai::ipc::AiClient::start(helper).map_err(|_| AiStatus::ClientFailed)?;
                Ok(Box::new(client))
            })
        }

        fn start(
            initialize: impl FnOnce() -> AiStartupResult + Send + 'static,
        ) -> std::io::Result<Self> {
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cancelled = Arc::clone(&cancel);
            let (sender, result) = std::sync::mpsc::channel();
            let registration = ObjectRegistration::new();
            let thread = std::thread::Builder::new()
                .name("flower-ai-startup".into())
                .spawn(move || {
                    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    let result = initialize();
                    if !cancelled.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = sender.send(result);
                    }
                })?;
            Ok(Self {
                cancel,
                result,
                thread: Some(thread),
                _registration: registration,
            })
        }
    }

    impl Drop for AiStartupWorker {
        fn drop(&mut self) {
            self.cancel
                .store(true, std::sync::atomic::Ordering::Release);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn poll_ai_startup(shared: &SharedActivation, token: ActivationToken, owner: ThreadId) {
        if std::thread::current().id() != owner {
            return;
        }
        let Ok(mut state) = shared.try_borrow_mut() else {
            return;
        };
        let Some(active) = state.as_mut().filter(|a| a.token == token && !a.processing) else {
            return;
        };
        let Some(worker) = active.ai_startup.as_ref() else {
            return;
        };
        if !active.settings.ai_correction_enabled {
            worker
                .cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
        // A message may arrive before the sending thread exits. Do not join
        // from this timer until the worker is known to have finished.
        if !worker.thread.as_ref().is_some_and(|t| t.is_finished()) {
            return;
        }
        if !worker.cancel.load(std::sync::atomic::Ordering::Acquire) {
            match worker
                .result
                .try_recv()
                .unwrap_or(Err(AiStatus::ClientFailed))
            {
                Ok(transport) => {
                    let mut ai = AiScheduler::new(transport);
                    // Input may already be composing by the time setup ends.
                    ai.input();
                    active.ai = Some(ai);
                }
                Err(reason) => active.ai_unavailable = reason,
            }
        }
        // Scheduler acquires its independent pin before startup releases its pin.
        active.ai_startup = None;
    }

    include!("ui_element.rs");

    trait AiTransport {
        fn submit(&self, request: Request) -> bool;
        fn try_result(&self) -> Option<Response>;
        fn cancel(&self);
        fn shutdown(&mut self);
    }

    impl AiTransport for crate::ai::ipc::AiClient {
        fn submit(&self, request: Request) -> bool {
            self.submit(request)
        }
        fn try_result(&self) -> Option<Response> {
            self.try_result()
        }
        fn cancel(&self) {
            self.cancel();
        }
        fn shutdown(&mut self) {
            self.shutdown();
        }
    }

    struct AiScheduler {
        transport: Box<dyn AiTransport>,
        // Drop calls shutdown/join before this independent DLL count is released.
        _registration: ObjectRegistration,
        last_input: Instant,
        next_id: u64,
        attempted: bool,
        pending: Option<AiPending>,
        status: AiStatus,
    }

    impl Drop for AiScheduler {
        fn drop(&mut self) {
            self.transport.shutdown();
        }
    }

    impl AiScheduler {
        fn new(transport: Box<dyn AiTransport>) -> Self {
            Self {
                transport,
                _registration: ObjectRegistration::new(),
                last_input: Instant::now(),
                next_id: 0,
                attempted: true,
                pending: None,
                status: AiStatus::Waiting,
            }
        }

        fn cancel_pending(&mut self) {
            // Do not wait for another eligible composition to supersede a
            // queued request. Escape and focus loss may have no successor.
            if self.pending.take().is_some_and(|p| p.dispatched.is_some()) {
                self.transport.cancel();
            }
        }

        fn input(&mut self) {
            self.last_input = Instant::now();
            self.cancel_pending();
            self.attempted = false;
            self.status = AiStatus::Waiting;
        }

        fn invalidate(&mut self) {
            self.cancel_pending();
            self.attempted = true;
            self.status = AiStatus::Waiting;
        }
    }

    fn ai_status(active: &Activation) -> AiStatus {
        if !active.settings.ai_correction_enabled {
            AiStatus::Disabled
        } else {
            active
                .ai
                .as_ref()
                .map_or(active.ai_unavailable, |ai| ai.status)
        }
    }

    fn refresh_ai_status(shared: &SharedActivation, token: ActivationToken, owner: ThreadId) {
        let status = shared
            .try_borrow()
            .ok()
            .and_then(|state| state.as_ref().filter(|a| a.token == token).map(ai_status));
        if let Some(status) = status {
            if let Some(mut popup) = take_thread_popup(token, owner) {
                if !ui_allows(shared, token) {
                    popup.window.hide();
                }
                let _ = popup.window.set_ai_status(status);
                return_thread_popup(token, owner, popup);
            }
        }
    }

    fn set_ai_status(shared: &SharedActivation, ticket: &AiTicket, status: AiStatus) {
        if let Ok(mut state) = shared.try_borrow_mut() {
            if let Some(ai) = state
                .as_mut()
                .filter(|a| a.token == ticket.token)
                .and_then(|a| a.ai.as_mut())
            {
                if ai
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.ticket.id == ticket.id)
                {
                    ai.status = status;
                }
            }
        }
    }

    #[derive(Clone)]
    struct AiTicket {
        id: u64,
        token: ActivationToken,
        owner: ThreadId,
        epoch: u64,
        generation: u64,
        key: ContextKey,
        revision: u64,
    }

    struct AiPending {
        ticket: AiTicket,
        queued: Instant,
        dispatched: Option<Instant>,
        input: Option<AiInput>,
        reading: bool,
    }

    /// Resolve our DLL by an address in this module, never the host executable.
    fn protected_ai_helper() -> std::result::Result<std::path::PathBuf, AiStatus> {
        let helper = settings_helper_at_module_path(&loaded_flower_module()?)?;
        if !helper
            .parent()
            .is_some_and(|parent| parent.join("ai").is_dir())
        {
            return Err(AiStatus::MissingAssets);
        }
        Ok(helper)
    }

    // Only an explicit gear click follows a newer machine installation. The
    // private AI protocol stays bound to the version of the loaded DLL.
    fn protected_settings_helper() -> std::result::Result<std::path::PathBuf, AiStatus> {
        if let Some(dll) = crate::platform::registration::current_flower_dll() {
            let helper = settings_helper_at_module_path(&dll)?;
            if !dll.is_file() {
                return Err(AiStatus::MissingHelper);
            }
            return Ok(helper);
        }
        settings_helper_at_module_path(&loaded_flower_module()?)
    }

    fn loaded_flower_module() -> std::result::Result<std::path::PathBuf, AiStatus> {
        use std::os::windows::ffi::OsStringExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::System::LibraryLoader::{
            GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        };
        let mut module = HMODULE::default();
        let mut path = vec![0u16; 32768];
        // SAFETY: The address belongs to this loaded DLL; no refcount change.
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(protected_ai_helper as *const () as *const u16),
                &mut module,
            )
            .map_err(|_| AiStatus::ModulePathFailed)?;
            let len = GetModuleFileNameW(module, &mut path) as usize;
            if len == 0 || len >= path.len() {
                return Err(AiStatus::ModulePathFailed);
            }
            path.truncate(len);
        }
        Ok(std::path::PathBuf::from(std::ffi::OsString::from_wide(
            &path,
        )))
    }

    #[cfg(test)]
    fn ai_helper_at_module_path(
        dll: &std::path::Path,
    ) -> std::result::Result<std::path::PathBuf, AiStatus> {
        let helper = settings_helper_at_module_path(dll)?;
        if !helper
            .parent()
            .is_some_and(|parent| parent.join("ai").is_dir())
        {
            return Err(AiStatus::MissingAssets);
        }
        Ok(helper)
    }

    fn settings_helper_at_module_path(
        dll: &std::path::Path,
    ) -> std::result::Result<std::path::PathBuf, AiStatus> {
        let parent = dll.parent().ok_or(AiStatus::UnsupportedPath)?;
        let directory = crate::platform::install_path::normalize_runtime_directory(parent)
            .map_err(|_| AiStatus::UnsupportedPath)?;
        crate::platform::install_path::check_install_path(&directory)
            .map_err(|_| AiStatus::UnsafeDirectory)?;
        let helper = directory.join("flower-settings.exe");
        if !helper.is_file() {
            return Err(AiStatus::MissingHelper);
        }
        Ok(helper)
    }

    #[cfg(test)]
    #[test]
    #[ignore = "requires FLOWER_INSTALLED_SETTINGS for a read-only installed-version check"]
    fn native_gear_resolves_current_installation_outside_loaded_module() {
        let expected =
            std::path::PathBuf::from(std::env::var_os("FLOWER_INSTALLED_SETTINGS").unwrap());
        assert_ne!(loaded_flower_module().unwrap().parent(), expected.parent());
        assert_eq!(protected_settings_helper().unwrap(), expected);
    }

    #[cfg(test)]
    #[test]
    fn native_ai_canonical_module_path_uses_one_structural_gate() {
        let module = std::env::current_exe().unwrap().canonicalize().unwrap();
        let normal =
            crate::platform::install_path::normalize_runtime_directory(module.parent().unwrap())
                .unwrap();
        // 0.5.22 removed the owner/DACL admission policy: a user-writable
        // installation root is admitted by structure, so both spellings must
        // reach the same verdict instead of an ACL rejection.
        assert_eq!(
            ai_helper_at_module_path(&module),
            ai_helper_at_module_path(&normal.join(module.file_name().unwrap())),
            "verbatim and ordinary spellings must reach the same structural gate"
        );
    }

    fn ai_ticket_valid(active: &Activation, ticket: &AiTicket) -> bool {
        active.token == ticket.token
            && active.owner_thread == ticket.owner
            && std::thread::current().id() == ticket.owner
            && active.foreground
            && !active.processing
            && !active.english
            && active.focus_epoch == ticket.epoch
            && active.context_generation.get() == ticket.generation
            && active.shown_context == Some(ticket.key)
            && active.contexts.get(&ticket.key).is_some_and(|entry| {
                entry.controller.is_active()
                    && entry.composition.is_some()
                    && !entry.composition_terminated()
                    && entry.popup_model.snapshot().is_some_and(|snapshot| {
                        snapshot.revision == ticket.revision
                            && snapshot.page == 0
                            && snapshot.highlighted == Some(0)
                    })
            })
            && active.ai.as_ref().is_some_and(|ai| {
                ai.pending
                    .as_ref()
                    .is_some_and(|p| p.ticket.id == ticket.id)
            })
    }

    fn clear_ai_pending(shared: &SharedActivation, ticket: &AiTicket) {
        if let Ok(mut state) = shared.try_borrow_mut() {
            if let Some(ai) = state
                .as_mut()
                .filter(|a| a.token == ticket.token)
                .and_then(|a| a.ai.as_mut())
            {
                if ai
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.ticket.id == ticket.id)
                {
                    ai.cancel_pending();
                    if ai.status == AiStatus::Checking {
                        ai.status = AiStatus::Waiting;
                    }
                }
            }
        }
    }

    #[implement(ITfEditSession)]
    struct AiReadSession {
        activation: std::rc::Weak<RefCell<Option<Activation>>>,
        ticket: AiTicket,
        context: ITfContext,
        manager: ITfThreadMgr,
        // None is the send gate; Some is the result publication gate.
        response: Option<Response>,
        _registration: ObjectRegistration,
    }

    impl ITfEditSession_Impl for AiReadSession_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            let this = self.get_impl();
            if std::thread::current().id() != this.ticket.owner {
                return Err(E_UNEXPECTED.into());
            }
            let Some(shared) = this.activation.upgrade() else {
                return Ok(());
            };
            let valid = focused_context_key(&this.manager) == Some(this.ticket.key)
                && shared.try_borrow().ok().is_some_and(|state| {
                    state
                        .as_ref()
                        .is_some_and(|a| ai_ticket_valid(a, &this.ticket))
                });
            // No source text is constructed before the read-cookie privacy gate.
            if !valid {
                clear_ai_pending(&shared, &this.ticket);
                return Ok(());
            }
            let allow_undeclared = shared.try_borrow().ok().and_then(|state| {
                state
                    .as_ref()
                    .map(|a| a.settings.ai_undeclared_scope_compatibility)
            });
            let Some(allow_undeclared) = allow_undeclared else {
                clear_ai_pending(&shared, &this.ticket);
                return Ok(());
            };
            // Release the activation borrow before calling application COM code.
            if let Err(reason) = check_ai_scope(&this.context, cookie, allow_undeclared) {
                set_ai_status(&shared, &this.ticket, AiStatus::ScopeBlocked(reason));
                clear_ai_pending(&shared, &this.ticket);
                refresh_ai_status(&shared, this.ticket.token, this.ticket.owner);
                return Ok(());
            }
            if this.response.is_none() {
                let Ok(mut state) = shared.try_borrow_mut() else {
                    clear_ai_pending(&shared, &this.ticket);
                    return Ok(());
                };
                let Some(active) = state.as_mut().filter(|a| ai_ticket_valid(a, &this.ticket))
                else {
                    return Ok(());
                };
                let ai = active.ai.as_mut().unwrap();
                if ai.pending.as_ref().is_some_and(|pending| {
                    pending.queued.elapsed() > Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS)
                }) {
                    ai.cancel_pending();
                    ai.status = AiStatus::EditFailed;
                    return Ok(());
                }
                let input = active
                    .contexts
                    .get(&this.ticket.key)
                    .and_then(|e| e.router.ai_input());
                let ai = active.ai.as_mut().unwrap();
                let Some(input) = input else {
                    ai.cancel_pending();
                    ai.status = AiStatus::Ineligible;
                    return Ok(());
                };
                if ai.transport.submit(Request {
                    raw: input.raw.clone(),
                    reading: input.reading.clone(),
                    id: this.ticket.id,
                    text: input.source.clone(),
                }) {
                    if let Some(pending) = ai.pending.as_mut() {
                        pending.dispatched = Some(Instant::now());
                        pending.input = Some(input);
                        pending.reading = false;
                        ai.status = AiStatus::Checking;
                    }
                } else {
                    ai.cancel_pending();
                    ai.status = AiStatus::Failed;
                }
                return Ok(());
            }
            let response = this.response.as_ref().unwrap();
            let composition = {
                let Ok(state) = shared.try_borrow() else {
                    return Ok(());
                };
                state
                    .as_ref()
                    .and_then(|a| a.contexts.get(&this.ticket.key))
                    .and_then(|e| e.composition.clone())
            };
            let caret = composition
                .as_ref()
                .and_then(|c| composition_caret(&this.context, c, cookie));
            let snapshot = {
                let Ok(mut state) = shared.try_borrow_mut() else {
                    return Ok(());
                };
                let Some(active) = state.as_mut().filter(|a| ai_ticket_valid(a, &this.ticket))
                else {
                    drop(state);
                    clear_ai_pending(&shared, &this.ticket);
                    return Ok(());
                };
                let pending = active.ai.as_mut().unwrap().pending.take().unwrap();
                active.ai.as_mut().unwrap().status = AiStatus::Waiting;
                if response.id != pending.ticket.id
                    || !pending.dispatched.is_some_and(|at| {
                        at.elapsed() <= Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS)
                    })
                {
                    active.ai.as_mut().unwrap().status = AiStatus::Failed;
                    return Ok(());
                }
                let entry = active.contexts.get_mut(&this.ticket.key).unwrap();
                let Some(input) = pending.input else {
                    return Ok(());
                };
                if entry.router.ai_input().as_ref() != Some(&input) {
                    return Ok(());
                }
                let Some(corrected) = response.corrected.as_ref() else {
                    active.ai.as_mut().unwrap().status = AiStatus::NoSuggestion;
                    return Ok(());
                };
                let update = if response.reading.is_empty() {
                    entry.router.apply_ai_candidate(&input, corrected)
                } else {
                    entry
                        .router
                        .apply_ai_spelling_candidate(&input, corrected, &response.reading)
                };
                let Some(update) = update else {
                    return Ok(());
                };
                // AI never passes through CompositionController or a write cookie.
                entry.popup_model.apply_update(&update);
                let snapshot = entry.popup_model.snapshot().cloned();
                active.ai.as_mut().unwrap().status = AiStatus::Suggested;
                snapshot
            };
            if let Some(snapshot) = snapshot {
                if let Some(ui) = activation_ui(&shared, this.ticket.token) {
                    ui.publish(
                        &this.context,
                        Some(&snapshot),
                        caret.map(|r| PopupRect::new(r.left, r.top, r.right, r.bottom)),
                        this.ticket.token,
                        this.ticket.owner,
                    );
                }
                if let Some(mut popup) = take_thread_popup(this.ticket.token, this.ticket.owner) {
                    popup.window.cancel_pending_actions();
                    if popup.window.update_snapshot(&snapshot).is_ok() {
                        if let Some(caret) = caret.filter(|_| ui_allows(&shared, this.ticket.token))
                        {
                            let _ = popup.window.show_at_owned(
                                PopupRect::new(caret.left, caret.top, caret.right, caret.bottom),
                                candidate_popup_owner(&this.context),
                            );
                        } else {
                            popup.window.hide();
                        }
                    }
                    // Native window creation/notifications can synchronously
                    // change focus while this popup is leased out of the map.
                    let manager = shared.try_borrow().ok().and_then(|state| {
                        state
                            .as_ref()
                            .filter(|active| {
                                active.token == this.ticket.token
                                    && active.foreground
                                    && active.focus_epoch == this.ticket.epoch
                                    && active.context_generation.get() == this.ticket.generation
                                    && active.shown_context == Some(this.ticket.key)
                            })
                            .map(|active| active.thread_manager.clone())
                    });
                    if !ui_allows(&shared, this.ticket.token)
                        || !manager.is_some_and(|manager| {
                            focused_context_key(&manager) == Some(this.ticket.key)
                        })
                    {
                        popup.window.hide();
                    }
                    if let Some(ui) = activation_ui(&shared, this.ticket.token) {
                        ui.set_shown(popup.window.is_visible());
                    }
                    return_thread_popup(this.ticket.token, this.ticket.owner, popup);
                }
            }
            refresh_ai_status(&shared, this.ticket.token, this.ticket.owner);
            Ok(())
        }
    }

    /// Timer callback only queues read sessions. It never writes host text.
    fn ai_idle(shared: &SharedActivation, token: ActivationToken, owner: ThreadId) {
        poll_ai_startup(shared, token, owner);
        if std::thread::current().id() != owner {
            return;
        }
        let manager = {
            let Ok(state) = shared.try_borrow() else {
                return;
            };
            let Some(active) = state.as_ref().filter(|a| a.token == token) else {
                return;
            };
            active.thread_manager.clone()
        };
        // Query COM outside the activation borrow, including when no result is
        // ready. A missing top context must release the retained source now.
        let focused = focused_context_key(&manager);
        let work = (|| {
            let mut state = shared.try_borrow_mut().ok()?;
            let active = state.as_mut().filter(|a| a.token == token)?;
            if focused.is_none() || focused != active.shown_context {
                active.ai.as_mut()?.invalidate();
                return None;
            }
            if active.processing {
                return None;
            }
            let invalid = active
                .ai
                .as_ref()
                .and_then(|ai| ai.pending.as_ref())
                .is_some_and(|pending| !ai_ticket_valid(active, &pending.ticket));
            if invalid {
                active.ai.as_mut()?.invalidate();
                return None;
            }
            let ai = active.ai.as_mut()?;
            if let Some(pending) = ai.pending.as_ref() {
                if pending.dispatched.is_none()
                    && pending.queued.elapsed()
                        > Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS)
                {
                    ai.cancel_pending();
                    ai.status = AiStatus::EditFailed;
                    return None;
                }
                if pending.dispatched.is_some_and(|at| {
                    at.elapsed() > Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS)
                }) {
                    ai.cancel_pending();
                    ai.status = AiStatus::Failed;
                    return None;
                }
                if pending.reading {
                    return None;
                }
                let response = ai.transport.try_result()?;
                let pending = ai.pending.as_mut()?;
                if response.id != pending.ticket.id {
                    ai.cancel_pending();
                    ai.status = AiStatus::Failed;
                    return None;
                }
                pending.reading = true;
                let ticket = pending.ticket.clone();
                let context = active.contexts.get(&ticket.key)?.context.clone();
                return Some((
                    ticket,
                    context,
                    active.thread_manager.clone(),
                    active.client_id,
                    Some(response),
                ));
            }
            // Drain late/duplicate responses before accepting a new request.
            let _ = ai.transport.try_result();
            if ai.attempted
                || ai.last_input.elapsed() < Duration::from_millis(crate::ai::DEBOUNCE_MS)
                || !active.foreground
                || active.english
            {
                return None;
            }
            let key = active.shown_context?;
            let entry = active.contexts.get(&key)?;
            if !entry.controller.is_active()
                || entry.composition.is_none()
                || entry.composition_terminated()
            {
                return None;
            }
            let snapshot = entry.popup_model.snapshot()?;
            if snapshot.page != 0 || snapshot.highlighted != Some(0) {
                return None;
            }
            let revision = snapshot.revision;
            ai.next_id = ai.next_id.checked_add(1)?;
            ai.attempted = true;
            ai.status = AiStatus::Checking;
            let ticket = AiTicket {
                id: ai.next_id,
                token,
                owner,
                epoch: active.focus_epoch,
                generation: active.context_generation.get(),
                key,
                revision,
            };
            ai.pending = Some(AiPending {
                ticket: ticket.clone(),
                queued: Instant::now(),
                dispatched: None,
                input: None,
                reading: true,
            });
            Some((
                ticket,
                entry.context.clone(),
                active.thread_manager.clone(),
                active.client_id,
                None,
            ))
        })();
        refresh_ai_status(shared, token, owner);
        let Some((ticket, context, manager, client, response)) = work else {
            return;
        };
        if focused_context_key(&manager) != Some(ticket.key) {
            clear_ai_pending(shared, &ticket);
            return;
        }
        let session: ITfEditSession = AiReadSession {
            activation: Rc::downgrade(shared),
            ticket: ticket.clone(),
            context: context.clone(),
            manager,
            response,
            _registration: ObjectRegistration::new(),
        }
        .into();
        // SAFETY: TSF owns the read cookie and schedules this on the owning STA.
        let status =
            unsafe { context.RequestEditSession(client, &session, TF_ES_ASYNC | TF_ES_READ) };
        if !matches!(status, Ok(hr) if hr.is_ok()) {
            set_ai_status(shared, &ticket, AiStatus::EditFailed);
            clear_ai_pending(shared, &ticket);
            refresh_ai_status(shared, token, owner);
        }
    }

    /// Tracks only a standalone physical Shift gesture; test callbacks never mutate it.
    #[derive(Default)]
    struct ShiftGesture {
        pressed: Option<(u32, ContextKey, u64)>,
        context_generation: u64,
    }

    fn writing_modifier(key: usize) -> u8 {
        match key {
            0x11 | 0xa2 | 0xa3 => 1,
            0x12 | 0xa4 | 0xa5 => 2,
            0x10 | 0xa0 | 0xa1 => 4,
            0x5b | 0x5c => 8,
            _ => 0,
        }
    }

    #[derive(Default)]
    struct WritingGesture {
        held: u8,
        invalid: bool,
        releasing: bool,
        binding: Option<(ContextKey, u64, u64, ActivationToken)>,
        task: Option<crate::writing::Task>,
    }

    impl WritingGesture {
        fn down(
            &mut self,
            bit: u8,
            repeat: bool,
            unsafe_snapshot: bool,
            binding: (ContextKey, u64, u64, ActivationToken),
            shortcuts: crate::settings::WritingShortcuts,
        ) {
            if self.held == 0 {
                self.binding = Some(binding);
                self.invalid = false;
            }
            self.invalid |= bit == 0
                || repeat
                || unsafe_snapshot
                || self.binding != Some(binding)
                || self.held & bit != 0
                || self.releasing;
            self.held |= bit;
            self.task = None;
            if self.invalid {
                self.task = None;
                return;
            }
            if shortcuts.is_valid() {
                if shortcuts.draft.key == 0 && shortcuts.draft.modifiers == self.held {
                    self.task = Some(crate::writing::Task::draft());
                } else if shortcuts.polish.key == 0 && shortcuts.polish.modifiers == self.held {
                    self.task = Some(crate::writing::Task::polish());
                } else if shortcuts
                    .expand
                    .is_some_and(|shortcut| shortcut.key == 0 && shortcut.modifiers == self.held)
                {
                    self.task = Some(crate::writing::Task::expand());
                }
            }
        }

        fn up(
            &mut self,
            bit: u8,
            binding: Option<(ContextKey, u64, u64, ActivationToken)>,
        ) -> Option<crate::writing::Task> {
            self.invalid |= self.binding != binding || self.held & bit == 0;
            self.releasing = true;
            self.held &= !bit;
            if self.held != 0 {
                return None;
            }
            let task = if self.invalid { None } else { self.task.take() };
            *self = Self::default();
            task
        }
    }

    fn writing_snapshot_unsafe(known: u8, bit: u8, key: usize, lparam: LPARAM) -> bool {
        let mut state = [0u8; 256];
        if unsafe { GetKeyboardState(&mut state) }.is_err() {
            return true;
        }
        writing_keyboard_unsafe(&state, known, bit, key, lparam)
    }

    fn writing_keyboard_unsafe(
        state: &[u8; 256],
        known: u8,
        bit: u8,
        key: usize,
        lparam: LPARAM,
    ) -> bool {
        // Right Alt (including generic extended Alt) is AltGr, never a gesture.
        if state[0xa5] & 0x80 != 0
            || key == 0xa5
            || (key == 0x12 && lparam.0 as usize & (1 << 24) != 0)
        {
            return true;
        }
        if [(0xa0, 0xa1), (0xa2, 0xa3), (0xa4, 0xa5), (0x5b, 0x5c)]
            .iter()
            .any(|&(left, right)| state[left] & state[right] & 0x80 != 0)
        {
            return true;
        }
        state.iter().enumerate().any(|(key, value)| {
            if key < 8 || value & 0x80 == 0 {
                return false;
            }
            let modifier = writing_modifier(key);
            modifier == 0 || modifier & (known | bit) == 0
        })
    }

    fn shift_identity(key: usize, lparam: LPARAM) -> Option<u32> {
        match key {
            0xA0 => Some(0x2A),
            0xA1 => Some(0x36),
            0x10 => Some(((lparam.0 as usize >> 16) & 0xFF) as u32),
            _ => None,
        }
    }

    fn command_modifiers_down() -> bool {
        [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(virtual_key_is_down)
    }

    fn keyboard_has_other_down(state: &[u8; 256]) -> bool {
        state[0xA0] & state[0xA1] & 0x80 != 0
            || state.iter().enumerate().any(|(key, value)| {
                key >= 8 && !matches!(key, 0x10 | 0xA0 | 0xA1) && value & 0x80 != 0
            })
    }

    fn other_keys_down() -> bool {
        let mut state = [0; 256];
        // Failure is not evidence of a standalone gesture.
        unsafe { GetKeyboardState(&mut state) }.is_err() || keyboard_has_other_down(&state)
    }

    #[implement(windows::Win32::UI::TextServices::ITfThreadMgrEventSink)]
    struct FocusInvalidator {
        generation: Rc<Cell<u64>>,
        ui: Option<std::rc::Weak<UiState>>,
        owner_thread: ThreadId,
        _registration: ObjectRegistration,
    }

    impl FocusInvalidator {
        fn invalidate(&self) -> Result<()> {
            if std::thread::current().id() != self.owner_thread {
                return Err(E_UNEXPECTED.into());
            }
            self.generation.set(self.generation.get().wrapping_add(1));
            if let Some(ui) = self.ui.as_ref().and_then(|ui| ui.upgrade()) {
                ui.end();
            }
            Ok(())
        }
    }

    impl windows::Win32::UI::TextServices::ITfThreadMgrEventSink_Impl for FocusInvalidator_Impl {
        fn OnInitDocumentMgr(
            &self,
            _: Option<&windows::Win32::UI::TextServices::ITfDocumentMgr>,
        ) -> Result<()> {
            Ok(())
        }
        fn OnUninitDocumentMgr(
            &self,
            _: Option<&windows::Win32::UI::TextServices::ITfDocumentMgr>,
        ) -> Result<()> {
            self.get_impl().invalidate()
        }
        fn OnSetFocus(
            &self,
            _: Option<&windows::Win32::UI::TextServices::ITfDocumentMgr>,
            _: Option<&windows::Win32::UI::TextServices::ITfDocumentMgr>,
        ) -> Result<()> {
            self.get_impl().invalidate()
        }
        fn OnPushContext(&self, _: Option<&ITfContext>) -> Result<()> {
            self.get_impl().invalidate()
        }
        fn OnPopContext(&self, _: Option<&ITfContext>) -> Result<()> {
            self.get_impl().invalidate()
        }
    }

    struct ThreadEvents {
        source: windows::Win32::UI::TextServices::ITfSource,
        cookie: u32,
    }

    impl ThreadEvents {
        #[cfg(test)]
        fn subscribe(manager: &ITfThreadMgr, generation: Rc<Cell<u64>>) -> Result<Self> {
            Self::subscribe_ui(manager, generation, None)
        }

        fn subscribe_ui(
            manager: &ITfThreadMgr,
            generation: Rc<Cell<u64>>,
            ui: Option<std::rc::Weak<UiState>>,
        ) -> Result<Self> {
            use windows::Win32::UI::TextServices::ITfThreadMgrEventSink;
            let source: windows::Win32::UI::TextServices::ITfSource = manager.cast()?;
            let sink: ITfThreadMgrEventSink = FocusInvalidator {
                generation,
                ui,
                owner_thread: std::thread::current().id(),
                _registration: ObjectRegistration::new(),
            }
            .into();
            let cookie = unsafe { source.AdviseSink(&ITfThreadMgrEventSink::IID, &sink) }?;
            Ok(Self { source, cookie })
        }
    }

    impl Drop for ThreadEvents {
        fn drop(&mut self) {
            let _ = unsafe { self.source.UnadviseSink(self.cookie) };
        }
    }

    impl ShiftGesture {
        fn down(
            &mut self,
            shift: Option<u32>,
            repeat: bool,
            command: bool,
            context: ContextKey,
            epoch: u64,
        ) {
            if repeat && shift.is_some() {
                if command {
                    self.pressed = None;
                }
                return;
            }
            self.pressed = match (shift, self.pressed, command) {
                (Some(key), None, false) => Some((key, context, epoch)),
                _ => None,
            };
        }

        fn matches(&self, key: u32, context: ContextKey, epoch: u64, command: bool) -> bool {
            !command && self.pressed == Some((key, context, epoch))
        }
    }

    fn claim_promotion(claim: &Cell<bool>, allowed: bool) -> bool {
        allowed && !claim.replace(true)
    }

    #[test]
    fn shift_gesture_rejects_chords_repeat_rearming_and_stale_focus() {
        let mut shift = ShiftGesture::default();
        shift.down(Some(42), false, false, 1, 2);
        assert!(shift.matches(42, 1, 2, false));
        assert!(!shift.matches(54, 1, 2, false));
        assert!(!shift.matches(42, 2, 2, false));
        assert!(!shift.matches(42, 1, 3, false));
        assert!(!shift.matches(42, 1, 2, true));
        shift.down(Some(42), true, false, 1, 2);
        assert!(shift.matches(42, 1, 2, false));
        shift.down(None, false, false, 1, 2); // Shift+letter cancels.
        shift.down(Some(42), true, false, 1, 2); // Auto-repeat cannot re-arm.
        assert!(shift.pressed.is_none());
        shift.down(Some(42), false, true, 1, 2);
        assert!(shift.pressed.is_none());
        shift.down(Some(42), false, false, 1, 2);
        shift.down(Some(54), false, false, 1, 2); // Both Shift keys are a chord.
        assert!(shift.pressed.is_none());
    }

    #[test]
    fn shift_keyboard_snapshot_rejects_preheld_letters_and_both_shifts() {
        let mut keys = [0u8; 256];
        keys[0xA0] = 0x80;
        assert!(!keyboard_has_other_down(&keys));
        keys[b'A' as usize] = 0x80;
        assert!(keyboard_has_other_down(&keys));
        keys[b'A' as usize] = 0;
        keys[0xA1] = 0x80;
        assert!(keyboard_has_other_down(&keys));
        keys[0xA1] = 0;
        keys[0x14] = 1; // Caps Lock toggle alone is not a held key.
        assert!(!keyboard_has_other_down(&keys));
        keys[VK_CONTROL.0 as usize] = 0x80;
        assert!(keyboard_has_other_down(&keys));
    }

    #[cfg(test)]
    #[test]
    fn unsafe_or_duplicate_completion_never_claims_a_second_promotion() {
        let claim = Cell::new(false);
        assert!(!claim_promotion(&claim, false));
        assert!(!claim.get());
        assert!(claim_promotion(&claim, true));
        assert!(!claim_promotion(&claim, true));
    }

    fn sync_idle_rankings(
        shared: &SharedActivation,
        token: ActivationToken,
        router: &mut EngineRouter,
    ) {
        if router.is_composing() {
            return;
        }
        if let Ok(activation) = shared.try_borrow() {
            if let Some(active) = activation.as_ref().filter(|a| a.token == token) {
                router.set_ranking_orders(Arc::clone(&active.rankings));
                router.set_ranking_snapshot(Arc::clone(&active.ranking_snapshot));
                router.set_auto_phrase_lexicon(active.auto_phrase_lexicon.clone());
            }
        }
    }

    fn auto_phrase_index(
        phrases: &[AutoPhrase],
    ) -> std::result::Result<Option<Arc<Lexicon>>, DictionaryError> {
        if phrases.is_empty() {
            return Ok(None);
        }
        Lexicon::from_tsv(&auto_phrases_tsv(phrases)?)
            .map(|lexicon| Some(Arc::new(lexicon)))
            .map_err(|_| DictionaryError::InvalidData)
    }

    fn context_key(context: &ITfContext) -> Result<ContextKey> {
        // Only IID_IUnknown has COM's canonical identity guarantee. Callers
        // retain their context reference for the entire lifetime of this key.
        // A failed query must never become a raw-interface or sentinel key.
        Ok(context.cast::<IUnknown>()?.as_raw() as usize)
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
            context_key(&context).ok()
        }
    }

    fn virtual_key_is_down(virtual_key: VIRTUAL_KEY) -> bool {
        // SAFETY: GetKeyState has no pointer arguments and reports the current
        // thread's keyboard state.
        unsafe { GetKeyState(virtual_key.0 as i32) < 0 }
    }

    fn caps_lock_on() -> bool {
        unsafe { GetKeyState(0x14) & 1 != 0 }
    }

    fn observe_key_down(
        shared: &SharedActivation,
        context: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<()> {
        let mode = context.and_then(|context| shared_key_mode(shared, context));
        let Some((epoch, _)) = mode else {
            if let Ok(mut state) = shared.try_borrow_mut() {
                if let Some(active) = state.as_mut() {
                    active.shift.pressed = None;
                    active.writing_gesture = WritingGesture::default();
                }
            }
            return Ok(());
        };
        let context = context.unwrap();
        let key = context_key(context)?;
        let bit = writing_modifier(wparam.0);
        let repeat = lparam.0 as usize & (1 << 30) != 0;
        {
            let Ok(mut state) = shared.try_borrow_mut() else {
                return Ok(());
            };
            let Some(active) = state
                .as_mut()
                .filter(|a| a.foreground && !a.processing && a.focus_epoch == epoch)
            else {
                return Ok(());
            };
            let binding = (key, epoch, active.context_generation.get(), active.token);
            if active
                .writing_gesture
                .binding
                .is_some_and(|old| old != binding)
            {
                active.writing_gesture = WritingGesture::default();
            }
            let unsafe_snapshot =
                writing_snapshot_unsafe(active.writing_gesture.held, bit, wparam.0, lparam);
            active.writing_gesture.down(
                bit,
                repeat,
                unsafe_snapshot,
                binding,
                active.settings.writing_shortcuts,
            );
            if active.shift.context_generation != active.context_generation.get()
                || active
                    .shift
                    .pressed
                    .is_some_and(|(_, old_context, old_epoch)| {
                        old_context != key || old_epoch != epoch
                    })
            {
                active.shift.pressed = None;
            }
            let was_pressed = active.shift.pressed.is_some();
            active.shift.down(
                shift_identity(wparam.0, lparam),
                repeat,
                command_modifiers_down() || other_keys_down(),
                key,
                epoch,
            );
            if !was_pressed && active.shift.pressed.is_some() {
                active.shift.context_generation = active.context_generation.get();
            }
            if active.writing_gesture.held.count_ones() >= 2 || caps_lock_on() {
                active.shift.pressed = None;
            }
            if let Some(ai) = active.ai.as_mut() {
                ai.invalidate();
            }
        }
        if wparam.0 == 0x14 {
            let composing = shared.try_borrow().ok().is_some_and(|state| {
                state.as_ref().is_some_and(|a| {
                    a.contexts
                        .get(&key)
                        .is_some_and(|e| e.router.is_composing())
                })
            });
            if composing {
                let _ = apply_engine_key(shared, context, None, false)?;
            }
        }
        Ok(())
    }

    include!("keyboard_observer.rs");

    fn map_key_event(wparam: WPARAM) -> Option<KeyEvent> {
        let modifiers = Modifiers {
            shift: virtual_key_is_down(VK_SHIFT),
            control: virtual_key_is_down(VK_CONTROL),
            alt: virtual_key_is_down(VK_MENU),
            meta: virtual_key_is_down(VK_LWIN) || virtual_key_is_down(VK_RWIN),
        };

        if modifiers.is_command()
            && !map_windows_virtual_key(wparam.0 as u32, modifiers)
                .is_some_and(KeyEvent::is_script_toggle)
        {
            return None;
        }

        // Keep these printable keys distinct from physical PageUp/PageDown.
        // The engine still pages on them outside an ASCII address.
        match wparam.0 {
            0xBB if !modifiers.shift => {
                Some(KeyEvent::new(crate::engine::Key::Char('='), modifiers))
            }
            0xBD if !modifiers.shift => {
                Some(KeyEvent::new(crate::engine::Key::Char('-'), modifiers))
            }
            _ => map_windows_virtual_key(wparam.0 as u32, modifiers),
        }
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
        composition: Option<ActiveComposition>,
        edit_cookie: u32,
    }

    impl TfCompositionHost {
        fn new(
            context: ITfContext,
            composition: Option<ActiveComposition>,
            edit_cookie: u32,
        ) -> Self {
            Self {
                context,
                composition,
                edit_cookie,
            }
        }

        fn into_composition(self) -> Option<ActiveComposition> {
            self.composition
        }

        fn text_range(&mut self) -> Result<ITfRange> {
            let Some(composition) = self.composition.clone() else {
                return Err(E_UNEXPECTED.into());
            };
            if composition.terminated.get() {
                return Err(E_UNEXPECTED.into());
            }

            // SAFETY: The composition is a live TSF object for this context.
            match unsafe { composition.GetRange() } {
                Ok(range) => Ok(range),
                Err(error) => {
                    self.end_composition_best_effort();
                    Err(error)
                }
            }
        }

        fn move_selection_to_end(&self, range: &ITfRange) -> Result<()> {
            self.move_selection(range, None)
        }

        fn move_selection(&self, range: &ITfRange, offset: Option<usize>) -> Result<()> {
            let caret = unsafe { range.Clone() }?;
            if let Some(offset) = offset {
                let offset = i32::try_from(offset).map_err(|_| Error::from(E_UNEXPECTED))?;
                unsafe { caret.Collapse(self.edit_cookie, TF_ANCHOR_START) }?;
                let mut shifted = 0;
                unsafe {
                    caret.ShiftEnd(self.edit_cookie, offset, &mut shifted, std::ptr::null())
                }?;
                if shifted != offset {
                    return Err(E_UNEXPECTED.into());
                }
            }
            unsafe { caret.Collapse(self.edit_cookie, TF_ANCHOR_END) }?;
            let selection = TF_SELECTION {
                range: std::mem::ManuallyDrop::new(Some(caret)),
                style: TF_SELECTIONSTYLE {
                    ase: TF_AE_NONE,
                    fInterimChar: FALSE,
                },
            };
            let result = unsafe {
                self.context
                    .SetSelection(self.edit_cookie, std::slice::from_ref(&selection))
            };
            drop(std::mem::ManuallyDrop::into_inner(selection.range));
            result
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

    fn validate_preedit_caret(preedit: &str, caret: Option<usize>) -> Result<()> {
        let Some(caret) = caret else { return Ok(()) };
        let mut units = 0;
        if caret == 0 {
            return Ok(());
        }
        for character in preedit.chars() {
            units += character.len_utf16();
            if units == caret {
                return Ok(());
            }
            if units > caret {
                break;
            }
        }
        Err(E_UNEXPECTED.into())
    }

    impl CompositionHost for TfCompositionHost {
        type Error = Error;

        fn begin(&mut self, preedit: &str, caret_utf16: Option<usize>) -> Result<()> {
            validate_preedit_caret(preedit, caret_utf16)?;
            let insert: Result<ITfInsertAtSelection> = self.context.cast();
            record_result(Stage::QueryInsert, &insert);
            let insert = insert?;
            // SAFETY: A query-only insertion returns a live range at the
            // selection without changing document text.
            let range =
                unsafe { insert.InsertTextAtSelection(self.edit_cookie, TF_IAS_QUERYONLY, &[]) };
            record_result(Stage::QueryInsertionRange, &range);
            let range = range?;
            let composition_manager: ITfContextComposition = self.context.cast()?;
            let terminated = Rc::new(Cell::new(false));
            let ui = Rc::new(RefCell::new(None));
            let sink: ITfCompositionSink = CompositionSink {
                terminated: Rc::clone(&terminated),
                ui: Rc::clone(&ui),
                owner_thread: std::thread::current().id(),
                _registration: ObjectRegistration::new(),
            }
            .into();

            // SAFETY: The queried range and context are live in the current
            // read/write edit session.
            let composition =
                unsafe { composition_manager.StartComposition(self.edit_cookie, &range, &sink) };
            record_result(Stage::StartComposition, &composition);
            let composition = ActiveComposition {
                handle: composition?,
                terminated,
                ui,
            };
            self.composition = Some(composition.clone());

            let text: Vec<u16> = preedit.encode_utf16().collect();
            // SAFETY: The new composition belongs to this edit session and the
            // UTF-16 buffer remains alive for the duration of the call.
            let set_text = unsafe { composition.GetRange() }.and_then(|range| {
                // SAFETY: `range` is live and `text` is a valid UTF-16 buffer.
                unsafe { range.SetText(self.edit_cookie, 0, &text) }?;
                self.move_selection(&range, caret_utf16)
            });
            record_result(Stage::SetInitialText, &set_text);

            if let Err(error) = set_text {
                self.end_composition_best_effort();
                return Err(error);
            }

            Ok(())
        }

        fn replace(&mut self, preedit: &str, caret_utf16: Option<usize>) -> Result<()> {
            validate_preedit_caret(preedit, caret_utf16)?;
            let range = self.text_range()?;
            let text: Vec<u16> = preedit.encode_utf16().collect();
            // SAFETY: The range belongs to the active composition, and the
            // UTF-16 buffer remains alive for the duration of the call.
            unsafe { range.SetText(self.edit_cookie, 0, &text) }?;
            self.move_selection(&range, caret_utf16)
        }

        fn commit(&mut self, text: &str) -> Result<()> {
            let text: Vec<u16> = text.encode_utf16().collect();
            if self.composition.is_none() {
                let insert: ITfInsertAtSelection = self.context.cast()?;
                // SAFETY: This is an explicit key commit in the current write
                // session. No surrounding document text is read.
                let range = unsafe {
                    insert.InsertTextAtSelection(
                        self.edit_cookie,
                        windows::Win32::UI::TextServices::INSERT_TEXT_AT_SELECTION_FLAGS(0),
                        &text,
                    )
                }?;
                return self.move_selection_to_end(&range);
            }
            let range = self.text_range()?;
            // SAFETY: The range belongs to the active composition, and the
            // UTF-16 buffer remains alive for the duration of the call.
            unsafe { range.SetText(self.edit_cookie, 0, &text) }?;
            self.move_selection_to_end(&range)?;
            self.end_composition()
        }

        fn cancel(&mut self) -> Result<()> {
            let range = self.text_range()?;
            // SAFETY: The range belongs to the active composition and this edit
            // session owns its read/write cookie. Clearing it removes only the
            // preedit inserted by Flower before ending the composition.
            unsafe { range.SetText(self.edit_cookie, 0, &[]) }?;
            self.move_selection_to_end(&range)?;
            self.end_composition()
        }
    }

    #[derive(Clone)]
    struct EditSessionOutcome {
        composition: Option<ActiveComposition>,
        controller: CompositionController,
        caret: Option<RECT>,
        learning_allowed: bool,
        learning_prefix: String,
    }

    fn learning_scope_value_is_safe(scope: i32) -> bool {
        matches!(scope, 0 | 3 | 50 | 52 | 53 | 54 | 55 | 57 | 58 | 68)
    }

    #[derive(Clone, Copy)]
    enum ScopePolicy {
        Learning,
        Ai,
    }

    fn scope_policy(
        scopes: &[windows::Win32::UI::TextServices::InputScope],
        _policy: ScopePolicy,
    ) -> std::result::Result<(), ScopeBlockReason> {
        use windows::Win32::UI::TextServices::*;
        if scopes.iter().any(|s| {
            [
                IS_PASSWORD,
                IS_PRIVATE,
                IS_NUMERIC_PASSWORD,
                IS_NUMERIC_PIN,
                IS_ALPHANUMERIC_PIN,
                IS_ALPHANUMERIC_PIN_SET,
            ]
            .contains(s)
        }) {
            return Err(ScopeBlockReason::Sensitive);
        }
        if scopes.iter().all(|s| learning_scope_value_is_safe(s.0)) {
            Ok(())
        } else {
            Err(ScopeBlockReason::Unsupported)
        }
    }

    #[cfg(test)]
    #[test]
    fn learning_scope_policy_rejects_password_private_and_unknown_values() {
        for scope in [0, 3, 50, 52, 53, 54, 55, 57, 58, 68] {
            assert!(learning_scope_value_is_safe(scope));
        }
        for scope in [-1, 31, 61, 63, 64, 65, 66, 999] {
            assert!(!learning_scope_value_is_safe(scope));
        }
        use windows::Win32::UI::TextServices::InputScope;
        assert_eq!(
            scope_policy(&[InputScope(3)], ScopePolicy::Learning),
            Ok(())
        );
        assert!(learning_scope_value_is_safe(3));
        for scope in [0, 3, 50, 52, 53, 54, 55, 57, 58, 68] {
            assert_eq!(scope_policy(&[InputScope(scope)], ScopePolicy::Ai), Ok(()));
        }
        assert_eq!(
            scope_policy(&[InputScope(999), InputScope(61)], ScopePolicy::Ai),
            Err(ScopeBlockReason::Sensitive)
        );
        assert_eq!(
            scope_policy(&[InputScope(0), InputScope(999)], ScopePolicy::Ai),
            Err(ScopeBlockReason::Unsupported)
        );
    }

    #[cfg(test)]
    fn scope_allows_learning(context: &ITfContext, cookie: u32) -> bool {
        check_scope(context, cookie, ScopePolicy::Learning).is_ok()
    }

    fn writing_compatibility(shared: &SharedActivation, token: ActivationToken) -> bool {
        shared.try_borrow().is_ok_and(|s| {
            s.as_ref()
                .is_some_and(|a| a.token == token && a.settings.ai_undeclared_scope_compatibility)
        })
    }

    fn host_name() -> String {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name()?.to_str().map(str::to_ascii_lowercase))
            .unwrap_or_default()
    }

    fn is_word_canvas(host: &str, classes: [&str; 4]) -> bool {
        matches!(host, "wps.exe" | "winword.exe") && classes == ["_WwG", "_WwB", "_WwF", "OpusApp"]
    }

    fn office_document_window(context: &ITfContext) -> bool {
        use windows::Win32::UI::{Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::*};
        unsafe {
            let view = || context.GetActiveView().and_then(|v| v.GetWnd()).ok();
            let Some(window) = view() else { return false };
            let focus = GetFocus();
            let class = window_class;
            let canvas = || {
                let parent = GetAncestor(focus, GA_PARENT);
                let frame = GetAncestor(parent, GA_PARENT);
                let root = GetAncestor(focus, GA_ROOT);
                IsWindowVisible(focus).as_bool()
                    && root == GetForegroundWindow()
                    && GetFocus() == focus
                    && is_word_canvas(
                        &host_name(),
                        [&class(focus), &class(parent), &class(frame), &class(root)],
                    )
            };
            if !canvas() {
                return false;
            }
            let root = GetAncestor(focus, GA_ROOT);
            let editor = window_owner(focus);
            let shell = window_owner(root);
            if editor != shell && !wps_frame(focus, root, editor, shell) {
                return false;
            }
            // A WPS view can identify its outer OpusApp. Only accept that
            // exact ancestor, and run the style checks on the local canvas.
            if editor != shell && window_owner(window) == shell && IsChild(window, focus).as_bool()
            {
                checked_edit_window(focus, || (view() == Some(window)).then_some(focus), true)
                    && canvas()
                    && wps_frame(focus, root, editor, shell)
            } else {
                checked_edit_window(window, view, true) && canvas()
            }
        }
    }

    fn weixin_surface(host: &str, root: &str, focused: &str, render: &str) -> bool {
        // Qt 5.15.14 uses a Qt child and a sibling MMUI renderer. Reject
        // unrelated Qt dialogs, browser views and generic custom controls.
        host == "weixin.exe"
            && root == "Qt51514QWindowIcon"
            && render == "MMUIRenderSubWindowHW"
            && (focused == root || focused == render)
    }

    fn weixin_editor(context: &ITfContext) -> bool {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled},
            WindowsAndMessaging::*,
        };
        let host = host_name();
        if host != "weixin.exe" {
            return false;
        }
        unsafe {
            let view = || context.GetActiveView().and_then(|v| v.GetWnd()).ok();
            let Some(window) = view() else { return false };
            let focus = GetFocus();
            let root = GetAncestor(focus, GA_ROOT);
            let Ok(render) =
                FindWindowExW(root, None, windows::core::w!("MMUIRenderSubWindowHW"), None)
            else {
                return false;
            };
            let owner = window_owner(focus);
            let surface = || {
                root == GetForegroundWindow()
                    && focus == GetFocus()
                    && (focus == root || GetAncestor(focus, GA_PARENT) == root)
                    && GetAncestor(render, GA_PARENT) == root
                    && [root, focus, render].into_iter().all(|h| {
                        window_owner(h) == owner
                            && IsWindowVisible(h).as_bool()
                            && IsWindowEnabled(h).as_bool()
                    })
                    && weixin_surface(
                        &host,
                        &window_class(root),
                        &window_class(focus),
                        &window_class(render),
                    )
            };
            surface() && checked_edit_window(window, view, true) && surface()
        }
    }

    #[test]
    fn weixin_only_accepts_the_observed_chat_surface() {
        let qt = "Qt51514QWindowIcon";
        let render = "MMUIRenderSubWindowHW";
        for focus in [qt, render] {
            assert!(weixin_surface("weixin.exe", qt, focus, render));
        }
        assert!(!weixin_surface("other.exe", qt, qt, render));
        assert!(!weixin_surface("weixin.exe", qt, "Edit", render));
        assert!(!weixin_surface("weixin.exe", qt, qt, ""));
        assert!(!weixin_surface("weixin.exe", "#32770", qt, render));
    }

    // Explicit writing shortcuts only. Do not inherit the general custom-window
    // exception used by offline correction, even if that setting is enabled.
    fn authorized_writing_selection(
        context: &ITfContext,
        cookie: u32,
        compatible: bool,
        task: &crate::writing::Task,
    ) -> std::result::Result<(ITfRange, TF_SELECTIONSTYLE), CaptureFailure> {
        let status = unsafe { context.GetStatus() }.map_err(|_| CaptureFailure::Status)?;
        if !writing_writable(status) {
            return Err(CaptureFailure::Status);
        }
        let compatible = compatible && !matches!(task, crate::writing::Task::Draft { .. });
        let selection =
            writing_selection(context, cookie).map_err(|_| CaptureFailure::Selection)?;
        let (range, style) = resolve_writing_selection(
            context,
            cookie,
            selection,
            status.dwStaticFlags,
            compatible,
            || office_document_window(context),
        )
        .map_err(|_| CaptureFailure::Selection)?;
        writing_scope(
            context,
            cookie,
            &range,
            compatible,
            matches!(task, crate::writing::Task::Polish { .. }),
        )?;
        Ok((range, style))
    }

    fn resolve_writing_selection(
        context: &ITfContext,
        cookie: u32,
        mut selected: (ITfRange, TF_SELECTIONSTYLE),
        static_flags: u32,
        compatible: bool,
        office: impl FnOnce() -> bool,
    ) -> Result<(ITfRange, TF_SELECTIONSTYLE)> {
        use windows::Win32::UI::TextServices::TS_SS_DISJOINTSEL;
        let valid = |(range, style): &(ITfRange, TF_SELECTIONSTYLE)| -> Result<()> {
            if style.fInterimChar.as_bool()
                || context_key(&unsafe { range.GetContext()? })? != context_key(context)?
            {
                return Err(E_UNEXPECTED.into());
            }
            Ok(())
        };
        valid(&selected)?;
        // Some Office stores report a caret at index zero even though the
        // default selection is a range. Never retry partial or multi-select replies.
        if compatible
            && static_flags & TS_SS_DISJOINTSEL == 0
            && unsafe { selected.0.IsEmpty(cookie)? }.as_bool()
            && office()
        {
            let mut slots = [TF_SELECTION::default(), TF_SELECTION::default()];
            let mut fetched = 0;
            let result =
                unsafe { context.GetSelection(cookie, u32::MAX, &mut slots[..1], &mut fetched) };
            selected = single_writing_selection(slots, fetched, result)?;
            valid(&selected)?;
        }
        Ok(selected)
    }

    fn office_scope_retry(
        code: HRESULT,
        compatible: bool,
        verified: impl FnOnce() -> bool,
    ) -> bool {
        use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL};
        compatible && matches!(code, E_FAIL | E_INVALIDARG | E_NOTIMPL) && verified()
    }

    fn writing_scope(
        context: &ITfContext,
        cookie: u32,
        range: &ITfRange,
        compatible: bool,
        polish: bool,
    ) -> std::result::Result<(), CaptureFailure> {
        use windows::Win32::UI::TextServices::GUID_PROP_INPUTSCOPE;
        let property = unsafe { context.GetAppProperty(&GUID_PROP_INPUTSCOPE) };
        record_result(Stage::LearningAppProperty, &property);
        let property = property.map_err(|_| CaptureFailure::Scope(ScopeBlockReason::Property))?;
        let result = writing_scope_property(context, cookie, range, &property, compatible, || {
            office_document_window(context)
        });
        match result {
            Err(CaptureFailure::Scope(
                reason @ (ScopeBlockReason::Undeclared | ScopeBlockReason::Empty),
            )) => writing_scope_decision(Err(reason), compatible, || {
                native_edit_scope(context)
                    || office_document_window(context)
                    || (polish && weixin_editor(context))
            })
            .map_err(CaptureFailure::Scope),
            other => other,
        }
    }

    fn writing_scope_property(
        context: &ITfContext,
        cookie: u32,
        range: &ITfRange,
        property: &windows::Win32::UI::TextServices::ITfReadOnlyProperty,
        compatible: bool,
        office: impl FnOnce() -> bool,
    ) -> std::result::Result<(), CaptureFailure> {
        let value = unsafe { property.GetValue(cookie, range) };
        record_result(Stage::LearningScopeValue, &value);
        match value {
            Ok(value) => {
                application_scope_value(&value, ScopePolicy::Ai).map_err(CaptureFailure::Scope)
            }
            Err(error) => {
                // A failed whole-range query is never an undeclared scope. Only
                // an unbroken chain of explicitly safe declarations can replace it.
                if office_scope_retry(error.code(), compatible, || {
                    unsafe { range.IsEmpty(cookie) }.is_ok_and(|empty| !empty.as_bool()) && office()
                }) {
                    return validate_scope_segments(
                        context,
                        cookie,
                        range,
                        ScopePolicy::Ai,
                        property,
                    )
                    .map_err(|reason| match reason {
                        ScopeBlockReason::Sensitive | ScopeBlockReason::Unsupported => {
                            CaptureFailure::Scope(reason)
                        }
                        _ => CaptureFailure::ScopeValue(error.code()),
                    });
                }
                Err(CaptureFailure::ScopeValue(error.code()))
            }
        }
    }

    fn writing_scope_decision(
        result: std::result::Result<(), ScopeBlockReason>,
        compatible: bool,
        verified: impl FnOnce() -> bool,
    ) -> std::result::Result<(), ScopeBlockReason> {
        if compatible
            && matches!(
                result,
                Err(ScopeBlockReason::Undeclared | ScopeBlockReason::Empty)
            )
            && verified()
        {
            return Ok(());
        }
        result
    }

    #[test]
    fn office_scope_retry_excludes_lock_access_and_unverified_windows() {
        use windows::Win32::{
            Foundation::{E_ACCESSDENIED, E_FAIL, E_NOTIMPL},
            UI::TextServices::TF_E_NOLOCK,
        };
        for code in [E_FAIL, E_INVALIDARG, E_NOTIMPL] {
            assert!(office_scope_retry(code, true, || true));
            assert!(!office_scope_retry(code, false, || panic!()));
            assert!(!office_scope_retry(code, true, || false));
        }
        for code in [E_ACCESSDENIED, TF_E_NOLOCK, E_UNEXPECTED] {
            assert!(!office_scope_retry(code, true, || panic!()));
        }
    }

    #[test]
    fn writing_compatibility_only_accepts_verified_undeclared_editors() {
        use ScopeBlockReason::*;
        for reason in [Undeclared, Empty] {
            assert!(writing_scope_decision(Err(reason), true, || true).is_ok());
            assert!(writing_scope_decision(Err(reason), true, || false).is_err());
            assert!(writing_scope_decision(Err(reason), false, || panic!()).is_err());
        }
        for reason in [
            Sensitive,
            Unsupported,
            Selection,
            Property,
            Value,
            Read,
            InvalidValue,
            InvalidList,
            Interface,
        ] {
            assert!(writing_scope_decision(Err(reason), true, || panic!()).is_err());
        }
    }
    #[test]
    fn word_canvas_excludes_dialogs_and_unrelated_hosts() {
        let canvas = ["_WwG", "_WwB", "_WwF", "OpusApp"];
        assert!(is_word_canvas("wps.exe", canvas));
        assert!(!is_word_canvas("other.exe", canvas));
        for i in 0..4 {
            let mut dialog = canvas;
            dialog[i] = "Qt5QWindowIcon";
            assert!(!is_word_canvas("wps.exe", dialog));
        }
    }

    fn check_scope(
        context: &ITfContext,
        cookie: u32,
        policy: ScopePolicy,
    ) -> std::result::Result<(), ScopeBlockReason> {
        let result = application_scope(context, cookie, policy);
        match result {
            Err(reason)
                if native_scope_fallback_allowed(policy, reason) && native_edit_scope(context) =>
            {
                Ok(())
            }
            _ => result,
        }
    }

    fn native_scope_fallback_allowed(_policy: ScopePolicy, reason: ScopeBlockReason) -> bool {
        matches!(
            reason,
            ScopeBlockReason::Property
                | ScopeBlockReason::Value
                | ScopeBlockReason::Undeclared
                | ScopeBlockReason::Empty
        )
    }

    fn check_ai_scope(
        context: &ITfContext,
        cookie: u32,
        allow_undeclared: bool,
    ) -> std::result::Result<(), ScopeBlockReason> {
        check_undeclared_scope(context, cookie, ScopePolicy::Ai, allow_undeclared)
    }

    fn check_learning_scope(
        context: &ITfContext,
        cookie: u32,
        allow_undeclared: bool,
    ) -> std::result::Result<(), ScopeBlockReason> {
        check_undeclared_scope(context, cookie, ScopePolicy::Learning, allow_undeclared)
    }

    fn check_undeclared_scope(
        context: &ITfContext,
        cookie: u32,
        policy: ScopePolicy,
        allow_undeclared: bool,
    ) -> std::result::Result<(), ScopeBlockReason> {
        let result = check_scope(context, cookie, policy);
        if allow_undeclared
            && matches!(
                result,
                Err(ScopeBlockReason::Undeclared | ScopeBlockReason::Empty)
            )
        {
            unsafe {
                if let Ok(window) = context.GetActiveView().and_then(|view| view.GetWnd()) {
                    if checked_edit_window(
                        window,
                        || context.GetActiveView().and_then(|view| view.GetWnd()).ok(),
                        true,
                    ) {
                        return Ok(());
                    }
                }
            }
        }
        result
    }

    fn native_edit_scope(context: &ITfContext) -> bool {
        // Called only on the edit-session thread, never cached between sending
        // and publication. No document text or window title is inspected.
        unsafe {
            let Ok(view) = context.GetActiveView() else {
                return false;
            };
            let Ok(window) = view.GetWnd() else {
                return false;
            };
            native_edit_window(window, || {
                context.GetActiveView().and_then(|v| v.GetWnd()).ok()
            })
        }
    }

    unsafe fn native_edit_window(
        window: windows::Win32::Foundation::HWND,
        current_view: impl Fn() -> Option<windows::Win32::Foundation::HWND>,
    ) -> bool {
        checked_edit_window(window, current_view, false)
    }

    unsafe fn checked_edit_window(
        window: windows::Win32::Foundation::HWND,
        current_view: impl Fn() -> Option<windows::Win32::Foundation::HWND>,
        allow_custom: bool,
    ) -> bool {
        use windows::Win32::Foundation::{GetLastError, SetLastError, WIN32_ERROR};
        use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let focus = GetFocus();
        let identity = || {
            let owned = |hwnd| {
                let mut process = 0;
                IsWindow(hwnd).as_bool()
                    && GetWindowThreadProcessId(hwnd, Some(&mut process)) == GetCurrentThreadId()
                    && process == GetCurrentProcessId()
            };
            owned(window)
                && owned(focus)
                && GetFocus() == focus
                && (window == focus || IsChild(window, focus).as_bool())
        };
        if !identity() {
            return false;
        }
        let native_class = || {
            let mut class = [0u16; 128];
            let count = GetClassNameW(focus, &mut class);
            if count <= 0 {
                return None;
            }
            let class = String::from_utf16_lossy(&class[..count as usize]);
            Some(
                [
                    "Edit",
                    "RichEdit20A",
                    "RichEdit20W",
                    "RICHEDIT50A",
                    "RICHEDIT50W",
                    "RichEditD2DPT",
                ]
                .iter()
                .any(|name| class.eq_ignore_ascii_case(name)),
            )
        };
        let attributes = || {
            if !matches!(native_class(), Some(native) if native || allow_custom) {
                return false;
            }
            SetLastError(WIN32_ERROR(0));
            let style = GetWindowLongW(focus, GWL_STYLE);
            if style == 0 && GetLastError() != WIN32_ERROR(0) {
                return false;
            }
            style as u32 & (0x20 | 0x800 | WS_DISABLED.0) == 0
        };
        if !attributes() {
            return false;
        }
        let password_clear = match native_class() {
            Some(true) => native_password_clear(focus),
            Some(false) => allow_custom,
            None => false,
        };
        // Querying the view can call application COM code; recheck identity and
        // attributes after it, as well as after the native class procedure.
        password_clear && current_view() == Some(window) && identity() && attributes()
    }

    unsafe fn native_password_clear(focus: windows::Win32::Foundation::HWND) -> bool {
        #[cfg(target_pointer_width = "64")]
        use windows::Win32::UI::WindowsAndMessaging::GetClassLongPtrW;
        use windows::Win32::UI::WindowsAndMessaging::{CallWindowProcW, GCLP_WNDPROC, WNDPROC};
        #[cfg(target_pointer_width = "64")]
        let procedure = GetClassLongPtrW(focus, GCLP_WNDPROC);
        #[cfg(target_pointer_width = "32")]
        let procedure =
            windows::Win32::UI::WindowsAndMessaging::GetClassLongW(focus, GCLP_WNDPROC) as usize;
        if procedure == 0 {
            return false;
        }
        // The caller has checked the native class and current-thread ownership.
        // Use CallWindowProcW (not a direct function-pointer call), since Win32
        // may return a special internal procedure value. Bypass per-window
        // application subclass code for this read-only integer query. This
        // relies on the standard class procedure, not a hard real-time timeout.
        let procedure = std::mem::transmute::<usize, WNDPROC>(procedure);
        CallWindowProcW(procedure, focus, 0xD2, WPARAM(0), LPARAM(0)).0 == 0
    }

    fn application_scope(
        context: &ITfContext,
        cookie: u32,
        policy: ScopePolicy,
    ) -> std::result::Result<(), ScopeBlockReason> {
        use windows::Win32::UI::TextServices::GUID_PROP_INPUTSCOPE;
        // Read the application's declaration over the actual selection inside
        // this edit session. Missing, unsupported, or mixed unsafe scopes deny
        // learning; never fall back to a different property channel.
        unsafe {
            let mut selection = [TF_SELECTION::default()];
            let mut fetched = 0;
            let result = context.GetSelection(cookie, u32::MAX, &mut selection, &mut fetched);
            let range = std::mem::ManuallyDrop::take(&mut selection[0].range);
            if result.is_err() || fetched != 1 {
                return Err(ScopeBlockReason::Selection);
            }
            let Some(range) = range else {
                return Err(ScopeBlockReason::Selection);
            };
            let property = context.GetAppProperty(&GUID_PROP_INPUTSCOPE);
            record_result(Stage::LearningAppProperty, &property);
            let Ok(property) = property else {
                return Err(ScopeBlockReason::Property);
            };
            let value = property.GetValue(cookie, &range);
            record_result(Stage::LearningScopeValue, &value);
            let Ok(value) = value else {
                return Err(ScopeBlockReason::Value);
            };
            application_scope_value(&value, policy)
        }
    }

    fn application_scope_value(
        value: &windows::core::VARIANT,
        policy: ScopePolicy,
    ) -> std::result::Result<(), ScopeBlockReason> {
        use windows::Win32::UI::TextServices::ITfInputScope;
        unsafe {
            // VARIANT's discriminant must be checked before querying its payload.
            let vt = value.as_raw().Anonymous.Anonymous.vt;
            if vt == 0 {
                return Err(ScopeBlockReason::Undeclared);
            }
            if vt != 13 {
                return Err(ScopeBlockReason::InvalidValue);
            }
            let Ok(unknown) = windows::core::IUnknown::try_from(value) else {
                return Err(ScopeBlockReason::InvalidValue);
            };
            let Ok(scope) = unknown.cast::<ITfInputScope>() else {
                return Err(ScopeBlockReason::Interface);
            };
            let mut scopes = std::ptr::null_mut();
            let mut count = 0;
            let read = scope.GetInputScopes(&mut scopes, &mut count);
            struct ScopeAllocation(*mut windows::Win32::UI::TextServices::InputScope);
            impl Drop for ScopeAllocation {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(self.0.cast())) };
                    }
                }
            }
            let allocation = ScopeAllocation(scopes);
            read.map_err(|_| ScopeBlockReason::Read)?;
            if count == 0 {
                return Err(ScopeBlockReason::Empty);
            }
            if allocation.0.is_null() || count > 256 {
                return Err(ScopeBlockReason::InvalidList);
            }
            scope_policy(
                std::slice::from_raw_parts(allocation.0, count as usize),
                policy,
            )
        }
    }

    /// No native-window or undeclared-selection fallback proves safety of a
    /// different range. Every nonempty property segment must cover it exactly.
    fn application_scope_range(
        context: &ITfContext,
        cookie: u32,
        range: &ITfRange,
        policy: ScopePolicy,
    ) -> std::result::Result<(), ScopeBlockReason> {
        use windows::Win32::UI::TextServices::GUID_PROP_INPUTSCOPE;
        unsafe {
            let property = context
                .GetAppProperty(&GUID_PROP_INPUTSCOPE)
                .map_err(|_| ScopeBlockReason::Property)?;
            validate_scope_segments(context, cookie, range, policy, &property)
        }
    }

    fn validate_scope_segments(
        context: &ITfContext,
        cookie: u32,
        range: &ITfRange,
        policy: ScopePolicy,
        property: &windows::Win32::UI::TextServices::ITfReadOnlyProperty,
    ) -> std::result::Result<(), ScopeBlockReason> {
        use windows::Win32::UI::TextServices::GUID_PROP_INPUTSCOPE;
        unsafe {
            if property.GetType().map_err(|_| ScopeBlockReason::Property)? != GUID_PROP_INPUTSCOPE {
                return Err(ScopeBlockReason::InvalidValue);
            }
            let owner = property
                .GetContext()
                .map_err(|_| ScopeBlockReason::Property)?;
            if context_key(&owner).map_err(|_| ScopeBlockReason::Property)?
                != context_key(context).map_err(|_| ScopeBlockReason::Property)?
            {
                return Err(ScopeBlockReason::Property);
            }
            let enumeration_target = range.Clone().map_err(|_| ScopeBlockReason::Read)?;
            let mut enumeration = None;
            property
                .EnumRanges(cookie, &mut enumeration, &enumeration_target)
                .map_err(|_| ScopeBlockReason::Read)?;
            let enumeration = enumeration.ok_or(ScopeBlockReason::Read)?;
            let mut cursor = range.Clone().map_err(|_| ScopeBlockReason::Read)?;
            cursor
                .Collapse(cookie, TF_ANCHOR_START)
                .map_err(|_| ScopeBlockReason::Read)?;
            // At most 64 nonempty UTF-16 segments plus one terminal read.
            for _ in 0..=64 {
                let mut segments = [None];
                let mut fetched = 0;
                enumeration
                    .Next(&mut segments, &mut fetched)
                    .map_err(|_| ScopeBlockReason::Read)?;
                let [segment] = segments;
                if fetched == 0 {
                    if segment.is_some()
                        || cursor
                            .CompareStart(cookie, range, TF_ANCHOR_END)
                            .map_err(|_| ScopeBlockReason::Read)?
                            != 0
                    {
                        return Err(ScopeBlockReason::Read);
                    }
                    return Ok(());
                }
                if fetched != 1 {
                    return Err(ScopeBlockReason::Read);
                }
                let segment = segment.ok_or(ScopeBlockReason::Read)?;
                // EnumRanges may return a whole constant-property span which
                // overlaps the target. Validate its intersection, never read or
                // move application-owned range objects outside that target.
                let segment = segment.Clone().map_err(|_| ScopeBlockReason::Read)?;
                if segment
                    .CompareStart(cookie, range, TF_ANCHOR_START)
                    .map_err(|_| ScopeBlockReason::Read)?
                    < 0
                {
                    segment
                        .ShiftStartToRange(cookie, range, TF_ANCHOR_START)
                        .map_err(|_| ScopeBlockReason::Read)?;
                }
                if segment
                    .CompareEnd(cookie, range, TF_ANCHOR_END)
                    .map_err(|_| ScopeBlockReason::Read)?
                    > 0
                {
                    segment
                        .ShiftEndToRange(cookie, range, TF_ANCHOR_END)
                        .map_err(|_| ScopeBlockReason::Read)?;
                }
                if segment
                    .IsEmpty(cookie)
                    .map_err(|_| ScopeBlockReason::Read)?
                    .as_bool()
                    || segment
                        .CompareStart(cookie, &cursor, TF_ANCHOR_START)
                        .map_err(|_| ScopeBlockReason::Read)?
                        != 0
                    || segment
                        .CompareEnd(cookie, &cursor, TF_ANCHOR_START)
                        .map_err(|_| ScopeBlockReason::Read)?
                        <= 0
                    || segment
                        .CompareEnd(cookie, range, TF_ANCHOR_END)
                        .map_err(|_| ScopeBlockReason::Read)?
                        > 0
                {
                    return Err(ScopeBlockReason::Read);
                }
                let value_range = segment.Clone().map_err(|_| ScopeBlockReason::Read)?;
                let value = property
                    .GetValue(cookie, &value_range)
                    .map_err(|_| ScopeBlockReason::Value)?;
                application_scope_value(&value, policy)?;
                cursor = segment.Clone().map_err(|_| ScopeBlockReason::Read)?;
                cursor
                    .Collapse(cookie, TF_ANCHOR_END)
                    .map_err(|_| ScopeBlockReason::Read)?;
            }
            Err(ScopeBlockReason::Read)
        }
    }

    fn show_local_data_error() {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
        unsafe {
            let _ = MessageBoxW(None,
            windows::core::w!("Flower 未能加载本地词典或保存部分学习记录。已上屏的文字不受影响。请检查词典容量和文件访问权限，然后重新切换到 Flower。"),
            windows::core::w!("Flower 本地词典"), MB_OK | MB_ICONWARNING);
        }
    }

    #[derive(Clone)]
    struct EditTarget {
        context_generation: Option<u64>,
        switch_to_english: bool,
        promotion_claim: Rc<Cell<bool>>,
        activation: SharedActivation,
        thread_manager: ITfThreadMgr,
        token: ActivationToken,
        owner_thread: ThreadId,
        key: ContextKey,
        focus_epoch: u64,
    }

    impl EditTarget {
        fn is_current(&self) -> bool {
            if std::thread::current().id() != self.owner_thread
                || focused_context_key(&self.thread_manager) != Some(self.key)
            {
                return false;
            }
            self.activation.try_borrow().ok().is_some_and(|state| {
                state.as_ref().is_some_and(|active| {
                    self.context_generation.map_or(true, |generation| {
                        generation == active.context_generation.get()
                    }) && active.token == self.token
                        && active.focus_epoch == self.focus_epoch
                        && active.foreground
                })
            })
        }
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
        composition: Option<ActiveComposition>,
        controller: CompositionController,
        outcome: Option<EditSessionOutcome>,
    }

    #[implement(ITfEditSession)]
    struct RankingCapture {
        target: EditTarget,
        context: ITfContext,
        composition: Option<ActiveComposition>,
        allow_undeclared: bool,
        result: Rc<RefCell<String>>,
    }

    impl ITfEditSession_Impl for RankingCapture_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            let this = self.get_impl();
            if !this.target.is_current()
                || check_learning_scope(&this.context, cookie, this.allow_undeclared).is_err()
            {
                return Ok(());
            }
            let (selection, _) = writing_selection(&this.context, cookie)?;
            unsafe {
                if !selection.IsEmpty(cookie)?.as_bool() {
                    return Ok(());
                }
                let range = if let Some(composition) = &this.composition {
                    if composition.terminated.get() {
                        return Ok(());
                    }
                    let range = composition.GetRange()?;
                    // A same-context mouse move outside our composition is not
                    // proof of continuity. Never reuse its old host prefix.
                    if selection.CompareStart(cookie, &range, TF_ANCHOR_START)? < 0
                        || selection.CompareEnd(cookie, &range, TF_ANCHOR_END)? > 0
                    {
                        return Ok(());
                    }
                    range
                } else {
                    selection
                };
                // Returned selection/composition ranges may share their COM
                // object with the host. Move only an independent clone.
                let range = range.Clone()?;
                range.Collapse(cookie, TF_ANCHOR_START)?;
                let mut shifted = 0;
                range.ShiftStart(cookie, -64, &mut shifted, std::ptr::null())?;
                if !(-64..=0).contains(&shifted) {
                    return Ok(());
                }
                if range.IsEmpty(cookie)?.as_bool() {
                    return Ok(());
                }
                // Recheck after application COM calls, before accessing text.
                if !this.target.is_current()
                    || application_scope_range(&this.context, cookie, &range, ScopePolicy::Learning)
                        .is_err()
                    || !this.target.is_current()
                {
                    return Ok(());
                }
                let mut units = [0u16; 64];
                let mut fetched = 0;
                #[cfg(test)]
                RANKING_BODY_READS.with(|reads| reads.set(reads.get() + 1));
                range.GetText(cookie, 0, &mut units, &mut fetched)?;
                if fetched > 64 {
                    return Ok(());
                }
                let Ok(text) = String::from_utf16(&units[..fetched as usize]) else {
                    return Ok(());
                };
                if !this.target.is_current() {
                    return Ok(());
                }
                if let Some(marker) = crate::engine::PinyinSession::separator_marker(&text) {
                    *this.result.borrow_mut() = marker.to_owned();
                    return Ok(());
                }
                *this.result.borrow_mut() = text
                    .chars()
                    .rev()
                    .take_while(|c| crate::engine::is_han(*c))
                    .take(32)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
            }
            Ok(())
        }
    }

    fn capture_ranking_prefix(
        context: &ITfContext,
        client: u32,
        composition: Option<ActiveComposition>,
        target: EditTarget,
        allow_undeclared: bool,
    ) -> String {
        let result = Rc::new(RefCell::new(String::new()));
        let session: ITfEditSession = RankingCapture {
            target,
            context: context.clone(),
            composition,
            allow_undeclared,
            result: Rc::clone(&result),
        }
        .into();
        let status =
            unsafe { context.RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ) };
        if matches!(status, Ok(hr) if hr.is_ok()) {
            result.borrow().clone()
        } else {
            String::new()
        }
    }

    #[implement(ITfEditSession)]
    struct EditSession {
        key_preflight: Option<EditTarget>,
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
            composition: Option<ActiveComposition>,
            controller: CompositionController,
        ) -> Self {
            Self {
                key_preflight: None,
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
            composition: Option<ActiveComposition>,
            controller: CompositionController,
            completion: PopupActionCompletion,
        ) -> Self {
            Self {
                key_preflight: None,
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
            record(Stage::DoEditSession, S_OK);
            let this = self.get_impl();
            if this
                .key_preflight
                .as_ref()
                .is_some_and(|target| !target.is_current())
            {
                record(Stage::EditTargetRejected, E_UNEXPECTED);
                return Err(E_UNEXPECTED.into());
            }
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
            if composition
                .as_ref()
                .is_some_and(|composition| composition.terminated.get())
            {
                return Err(E_UNEXPECTED.into());
            }
            // Copy the current activation setting, releasing the borrow before
            // application COM calls. Missing/stale snapshots grant no compatibility.
            let allow_undeclared = this
                .key_preflight
                .as_ref()
                .or_else(|| completion.as_ref().map(|completion| &completion.target))
                .is_some_and(|target| {
                    target.activation.try_borrow().ok().is_some_and(|state| {
                        state.as_ref().is_some_and(|active| {
                            active.token == target.token
                                && active.settings.ai_undeclared_scope_compatibility
                        })
                    })
                });
            let learning_allowed = this.update.commit.is_some()
                && check_learning_scope(&this.context, edit_cookie, allow_undeclared).is_ok();
            let prefix_result = Rc::new(RefCell::new(String::new()));
            if learning_allowed {
                if let Some(target) = this
                    .key_preflight
                    .as_ref()
                    .or_else(|| completion.as_ref().map(|c| &c.target))
                {
                    // The commit callback uses its current edit cookie again;
                    // mouse actions must not persist a previously cached prefix.
                    let capture: ITfEditSession = RankingCapture {
                        target: target.clone(),
                        context: this.context.clone(),
                        composition: composition.clone(),
                        allow_undeclared,
                        result: Rc::clone(&prefix_result),
                    }
                    .into();
                    let _ = unsafe { capture.DoEditSession(edit_cookie) };
                }
            }
            let mut host = TfCompositionHost::new(this.context.clone(), composition, edit_cookie);
            let mut controller = controller;
            let result = controller
                .apply_update(&mut host, &this.update)
                .and_then(|()| {
                    if controller.is_active()
                        && host
                            .composition
                            .as_ref()
                            .is_some_and(|composition| composition.terminated.get())
                    {
                        Err(E_UNEXPECTED.into())
                    } else {
                        Ok(())
                    }
                });
            record_result(Stage::ApplyUpdate, &result);
            if this.update.commit.is_some() {
                record_result(Stage::CommitUpdate, &result);
            }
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
                    learning_allowed,
                    learning_prefix: crate::engine::short_suffix(&prefix_result.borrow()),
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
        // All TSF range and view queries stay inside the current edit session.
        // A layout miss must not suppress otherwise valid candidates forever.
        unsafe {
            let view: ITfContextView = context.GetActiveView().ok()?;
            if let Some(collapsed) = composition
                .GetRange()
                .ok()
                .and_then(|range| collapsed_range_end(&range, edit_cookie))
            {
                let mut rect = RECT::default();
                let mut clipped = BOOL::default();
                let result = view.GetTextExt(edit_cookie, &collapsed, &mut rect, &mut clipped);
                record_result(Stage::LayoutTextExt, &result);
                if result.is_ok() {
                    if clipped.as_bool() {
                        return None;
                    }
                    if valid_caret_rect(rect) {
                        return Some(rect);
                    }
                }
            }
            let screen_ext = view.GetScreenExt();
            record_result(Stage::LayoutScreenExt, &screen_ext);
            let viewport = screen_ext
                .ok()
                .filter(|r| r.right > r.left && r.bottom > r.top);
            let view_window = view.GetWnd();
            record_result(Stage::LayoutViewWindow, &view_window);
            let view_window = view_window.ok().filter(|wnd| !wnd.0.is_null());
            let bounds = viewport.or_else(|| view_window.and_then(focused_view_bounds));
            record(
                Stage::AnchorBounds,
                if bounds.is_some() { S_OK } else { S_FALSE },
            );
            let bounds = bounds?;
            if let Some(rect) = gui_caret_for_view(&view, bounds) {
                record(Stage::AnchorGui, S_OK);
                return Some(rect);
            }
            record(Stage::AnchorView, S_OK);
            if viewport.is_some() {
                viewport_edge_anchor(bounds)
            } else {
                // An outer HWND is less precise than a TSF viewport. Use its
                // upper edge rather than placing a list below the entire host.
                Some(RECT {
                    left: bounds.left,
                    right: bounds.left,
                    top: bounds.top,
                    bottom: bounds.top.saturating_add(1),
                })
            }
        }
    }

    fn candidate_popup_owner(context: &ITfContext) -> HWND {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};
        unsafe {
            let focus = GetFocus();
            let from_view = context
                .GetActiveView()
                .and_then(|view| view.GetWnd())
                .ok()
                .filter(|hwnd| !hwnd.0.is_null());
            let window = from_view.unwrap_or(focus);
            let root = GetAncestor(window, GA_ROOT);
            let thread = GetCurrentThreadId();
            if GetWindowThreadProcessId(window, None) != thread
                || GetWindowThreadProcessId(root, None) != thread
                || (!focus.0.is_null() && GetAncestor(focus, GA_ROOT) != root)
            {
                return HWND::default();
            }
            root
        }
    }

    fn focused_view_bounds(window: HWND) -> Option<RECT> {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetWindowRect, IsWindowVisible, GA_ROOT,
        };
        unsafe {
            let focus = GetFocus();
            if focus.0.is_null()
                || GetWindowThreadProcessId(window, None) != GetCurrentThreadId()
                || GetAncestor(window, GA_ROOT) != GetAncestor(focus, GA_ROOT)
                || !IsWindowVisible(window).as_bool()
            {
                return None;
            }
            let mut bounds = RECT::default();
            GetWindowRect(window, &mut bounds).ok()?;
            (bounds.right > bounds.left && bounds.bottom > bounds.top).then_some(bounds)
        }
    }

    fn valid_caret_rect(rect: RECT) -> bool {
        rect.right >= rect.left && rect.bottom > rect.top
    }

    fn viewport_edge_anchor(rect: RECT) -> Option<RECT> {
        (rect.right > rect.left && rect.bottom > rect.top).then(|| RECT {
            left: rect.left,
            right: rect.left,
            top: rect.bottom.saturating_sub(1),
            bottom: rect.bottom,
        })
    }

    #[cfg(test)]
    #[test]
    fn caret_geometry_accepts_zero_width_but_never_empty_or_inverted_viewports() {
        assert!(valid_caret_rect(RECT {
            left: -20,
            top: 10,
            right: -20,
            bottom: 26
        }));
        for rect in [
            RECT::default(),
            RECT {
                left: 20,
                top: 10,
                right: 19,
                bottom: 26,
            },
            RECT {
                left: 20,
                top: 10,
                right: 22,
                bottom: 10,
            },
        ] {
            assert!(!valid_caret_rect(rect));
        }
        assert!(viewport_edge_anchor(RECT::default()).is_none());
        assert!(viewport_edge_anchor(RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 200
        })
        .is_none());
        let anchor = viewport_edge_anchor(RECT {
            left: -1920,
            top: -200,
            right: -1000,
            bottom: 600,
        })
        .unwrap();
        assert_eq!(
            (anchor.left, anchor.right, anchor.top, anchor.bottom),
            (-1920, -1920, 599, 600)
        );
    }

    unsafe fn gui_caret_for_view(view: &ITfContextView, viewport: RECT) -> Option<RECT> {
        let window = view.GetWnd().ok()?;
        if window.0.is_null() {
            return None;
        }
        let thread = GetWindowThreadProcessId(window, None);
        if thread == 0 {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(thread, &mut info).ok()?;
        let caret_window = info.hwndCaret;
        if caret_window.0.is_null()
            || !(caret_window == window || IsChild(window, caret_window).as_bool())
            || !(info.hwndFocus == window || IsChild(window, info.hwndFocus).as_bool())
        {
            return None;
        }
        let mut top_left = POINT {
            x: info.rcCaret.left,
            y: info.rcCaret.top,
        };
        let mut bottom_right = POINT {
            x: info.rcCaret.right,
            y: info.rcCaret.bottom,
        };
        if !ClientToScreen(caret_window, &mut top_left).as_bool()
            || !ClientToScreen(caret_window, &mut bottom_right).as_bool()
        {
            return None;
        }
        let rect = RECT {
            left: top_left.x,
            top: top_left.y,
            right: bottom_right.x,
            bottom: bottom_right.y,
        };
        (valid_caret_rect(rect)
            && rect.left >= viewport.left
            && rect.right <= viewport.right
            && rect.top >= viewport.top
            && rect.bottom <= viewport.bottom)
            .then_some(rect)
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
    fn request_checked_key_edit_session(
        context: &ITfContext,
        client_id: u32,
        update: CompositionUpdate,
        composition: Option<ActiveComposition>,
        controller: CompositionController,
        target: Option<EditTarget>,
    ) -> Option<EditSessionOutcome> {
        let mut edit = EditSession::new(context.clone(), update, composition, controller);
        edit.key_preflight = target;
        let session: ITfEditSession = edit.into();

        // SAFETY: The context is live and `session` remains alive until the
        // synchronous request returns.
        let requested = unsafe {
            context.RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READWRITE)
        };
        record_result(Stage::RequestKeyEdit, &requested);
        if let Ok(status) = requested.as_ref() {
            record(Stage::EditSessionResult, *status);
        }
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
        if !ui_allows(shared, token) {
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
                if let Some(ai) = active.ai.as_mut() {
                    ai.invalidate();
                }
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
            context_generation: None,
            switch_to_english: false,
            promotion_claim: Rc::new(Cell::new(false)),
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

        if let Some(ui) = activation_ui(shared, token) {
            ui.end();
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

    #[implement(ITfTextInputProcessorEx, ITfTextInputProcessor, ITfKeyEventSink)]
    struct TextService {
        activation: SharedActivation,
        stores: Option<(SettingsStore, DictionaryStore)>,
        owner_thread: ThreadId,
        _registration: ObjectRegistration,
    }

    impl TextService {
        fn new() -> Self {
            Self {
                activation: Rc::new(RefCell::new(None)),
                stores: None,
                owner_thread: std::thread::current().id(),
                _registration: ObjectRegistration::new(),
            }
        }

        fn owns_current_thread(&self) -> bool {
            std::thread::current().id() == self.owner_thread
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
        if outcome.controller.is_active()
            && outcome
                .composition
                .as_ref()
                .is_some_and(|composition| composition.terminated.get())
        {
            clear_invalid_popup_action(
                &target.activation,
                target.token,
                target.owner_thread,
                target.key,
            );
            return;
        }
        let learning_allowed = outcome.learning_allowed;
        let events = if update.commit.is_some() {
            entry.router.pending_promotions().to_vec()
        } else {
            Vec::new()
        };
        let phrase_events = if update.commit.is_some() {
            entry.router.pending_phrase_learning().to_vec()
        } else {
            Vec::new()
        };
        let word_events = if update.commit.is_some() {
            entry.router.pending_learning().to_vec()
        } else {
            Vec::new()
        };
        let word_prefix = outcome.learning_prefix.clone();
        entry.composition = outcome.composition;
        entry.controller = outcome.controller;
        let caret = outcome.caret;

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
        let mut display_update = update.clone();
        if entry.router.is_composing() {
            if let (Some(popup), Some(caret)) = (popup.as_ref(), caret) {
                if let Ok(width) = popup.window.candidate_width_budget(PopupRect::new(
                    caret.left,
                    caret.top,
                    caret.right,
                    caret.bottom,
                )) {
                    display_update = entry.router.set_candidate_width(Some(width));
                }
            }
        }
        entry.popup_model.apply_update(&display_update);

        if let Some(ui) = activation_ui(&target.activation, target.token) {
            if allow_show {
                ui.publish(
                    &entry.context,
                    entry.popup_model.snapshot(),
                    caret.map(|r| PopupRect::new(r.left, r.top, r.right, r.bottom)),
                    target.token,
                    target.owner_thread,
                );
                if let Some(composition) = &entry.composition {
                    let live = ui
                        .live
                        .borrow()
                        .as_ref()
                        .map(|live| Rc::downgrade(&live.data));
                    *composition.ui.borrow_mut() = live.map(|data| (Rc::downgrade(&ui), data));
                }
            } else {
                ui.end();
            }
        }

        if let Some(popup) = popup.as_mut() {
            if shown_context != Some(target.key) {
                popup.window.hide();
            }

            if entry
                .popup_model
                .snapshot()
                .is_some_and(|snapshot| popup.window.update_snapshot(snapshot).is_ok())
            {
                let can_show_now = allow_show && ui_allows(&target.activation, target.token) && {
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
                            .show_at_owned(
                                PopupRect::new(caret.left, caret.top, caret.right, caret.bottom),
                                candidate_popup_owner(&entry.context),
                            )
                            .is_ok()
                    });
            }

            if !visible {
                popup.window.hide();
            }
        }

        if let Some(ui) = activation_ui(&target.activation, target.token) {
            ui.set_shown(visible);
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
                    && focus_context_matches
                    && target.context_generation.map_or(true, |generation| {
                        generation == active.context_generation.get()
                    });
                if update.commit.is_some() {
                    if let Some(entry) = entry.as_mut() {
                        entry.router.finish_repair(
                            still_focused
                                && learning_allowed
                                && active.adaptive_ranking_enabled
                                && active.ranking_data.learning_enabled,
                        );
                    }
                }
                if target.switch_to_english && still_focused {
                    active.english = true;
                }
                if (!events.is_empty() || !phrase_events.is_empty() || !word_events.is_empty())
                    && claim_promotion(
                        &target.promotion_claim,
                        still_focused && learning_allowed && active.adaptive_ranking_enabled,
                    )
                {
                    let mut ranking_data = active.ranking_data.clone();
                    if ranking_data.rankings != *active.rankings {
                        ranking_data.rankings.clone_from(&active.rankings);
                    }
                    if ranking_data.auto_phrases != *active.auto_phrases {
                        ranking_data.auto_phrases.clone_from(&active.auto_phrases);
                    }
                    let staged = ranking_data
                        .with_commit(&events, &phrase_events, &word_events, &word_prefix)
                        .and_then(|data| {
                            let index = if data.auto_phrases == *active.auto_phrases {
                                active.auto_phrase_lexicon.clone()
                            } else {
                                auto_phrase_index(&data.auto_phrases)?
                            };
                            // A refused batch must not change the next candidate
                            // list. Never block the host waiting for disk I/O.
                            if let Some(worker) = active.learning.as_ref() {
                                worker.submit_selection_commit(
                                    &events,
                                    &phrase_events,
                                    &word_events,
                                    &word_prefix,
                                )?;
                            }
                            Ok((data, index))
                        });
                    match staged {
                        Ok((ranking_data, index)) => {
                            active.rankings = Arc::new(ranking_data.rankings.clone());
                            active.auto_phrases = Arc::new(ranking_data.auto_phrases.clone());
                            active.ranking_snapshot = Arc::new(ranking_data.ranking_snapshot());
                            active.ranking_data = ranking_data;
                            active.auto_phrase_lexicon = index;
                        }
                        _ => active.local_data_error = true,
                    }
                }
                if still_focused
                    && entry.as_ref().is_some_and(|e| {
                        e.popup_model
                            .snapshot()
                            .is_some_and(|s| !s.candidates.is_empty())
                    })
                {
                    active.shown_context = Some(target.key);
                    hide_now = !visible;
                } else {
                    active.shown_context = None;
                }
                if let Some(mut entry) = entry.take() {
                    if let Some(ai) = active.ai.as_mut() {
                        ai.input();
                    }
                    if !entry.router.is_composing() {
                        entry
                            .router
                            .set_ranking_orders(Arc::clone(&active.rankings));
                        entry
                            .router
                            .set_ranking_snapshot(Arc::clone(&active.ranking_snapshot));
                        entry
                            .router
                            .set_auto_phrase_lexicon(active.auto_phrase_lexicon.clone());
                    }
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
            if self
                .entry
                .as_ref()
                .is_some_and(ContextEntry::composition_terminated)
            {
                return false;
            }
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
            if !active.processing || !active.ui.allowed() {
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
                close_writing_panel(active.token);
                active.ui.close();
                // Best effort: only the owning thread can destroy the window.
                close_thread_popup(active.token, active.owner_thread);
                // Release TSF references after the activation borrow is gone.
                drop(active);
            }
        }
    }

    impl TextService_Impl {
        fn activate_internal(
            &self,
            thread_manager: Option<&ITfThreadMgr>,
            client_id: u32,
            flags: u32,
        ) -> Result<()> {
            record(Stage::Activate, S_OK);
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let Some(thread_manager) = thread_manager else {
                return Err(E_INVALIDARG.into());
            };

            {
                let activation = self
                    .get_impl()
                    .activation
                    .try_borrow()
                    .map_err(|_| Error::from(E_UNEXPECTED))?;
                if activation.is_some() {
                    return Err(E_UNEXPECTED.into());
                }
            }

            // Load configuration once per activation, before borrowing the
            // activation state and before creating its popup. Invalid shortcut
            // configurations reject activation instead of silently re-enabling
            // default shortcuts. Other load errors retain the existing fallback.
            let settings = match self
                .get_impl()
                .stores
                .as_ref()
                .map(|(settings, _)| Ok(settings.clone()))
                .unwrap_or_else(SettingsStore::for_current_user)
                .and_then(|store| store.load())
            {
                Ok(settings) => settings,
                Err(crate::settings::SettingsError::InvalidWritingShortcuts) => {
                    return Err(E_INVALIDARG.into());
                }
                Err(_) => Settings::default(),
            };
            let lexicon = Lexicon::dormant();
            let mut pending_lexicon = String::new();
            let mut local_data_error = false;
            let mut learning = None;
            let mut rankings = Arc::new(Vec::new());
            let mut ranking_data = crate::user_dictionary::UserDictionary::default();
            let mut auto_phrases = Arc::new(Vec::new());
            let mut auto_phrase_lexicon = None;
            let mut adaptive_ranking_enabled = false;
            match self
                .get_impl()
                .stores
                .as_ref()
                .map(|(_, dictionary)| Ok(dictionary.clone()))
                .unwrap_or_else(DictionaryStore::for_current_user)
                .and_then(|store| store.load_for_input().map(|data| (store, data)))
            {
                Ok((store, data)) => match data.base_lexicon_tsv().ok() {
                    Some(tsv) => {
                        pending_lexicon = with_external_lexicon(tsv);
                        match auto_phrase_index(&data.auto_phrases) {
                            Ok(index) => {
                                auto_phrase_lexicon = index;
                                auto_phrases = Arc::new(data.auto_phrases.clone());
                            }
                            Err(_) => local_data_error = true,
                        }
                        adaptive_ranking_enabled = data.adaptive_ranking_enabled;
                        ranking_data.preferences.clone_from(&data.preferences);
                        if adaptive_ranking_enabled {
                            ranking_data = data.clone();
                            rankings = Arc::new(data.rankings.clone());
                            match LearningWorker::start(store, data.generation) {
                                Ok(worker) => learning = Some(worker),
                                Err(_) => local_data_error = true,
                            }
                        }
                    }
                    None => local_data_error = true,
                },
                Err(_) => local_data_error = true,
            }
            let ui_manager: Result<ITfUIElementMgr> = thread_manager.cast();
            record_result(Stage::UiElementManager, &ui_manager);
            let ui_manager = ui_manager?;
            let keystroke_manager: ITfKeystrokeMgr = thread_manager.cast()?;
            let key_sink: ITfKeyEventSink =
                <Self as ComObjectInterface<ITfKeyEventSink>>::as_interface_ref(self).to_owned();

            let context_generation = Rc::new(Cell::new(0));
            let ui = Rc::new(UiState {
                manager: Some(ui_manager),
                ..UiState::default()
            });
            let thread_events = ThreadEvents::subscribe_ui(
                thread_manager,
                Rc::clone(&context_generation),
                Some(Rc::downgrade(&ui)),
            );
            record_result(Stage::AdviseThreadEvents, &thread_events);
            let thread_events = thread_events?;
            let popup = CandidatePopupWindow::new();
            if let Err(error) = &popup {
                record(Stage::PopupCreate, popup_activation_hresult(error));
            } else {
                record(Stage::PopupCreate, S_OK);
            }
            let mut popup = match popup {
                Ok(popup) => popup,
                Err(error) => return Err(popup_activation_hresult(&error).into()),
            };
            if let Err(error) = popup.set_appearance(settings.theme, settings.skin) {
                record(Stage::PopupTheme, popup_activation_hresult(&error));
                return Err(popup_activation_hresult(&error).into());
            }
            if self.get_impl().stores.is_none() {
                popup.follow_appearance(crate::platform::shared_appearance::read);
            }
            let token = next_activation_token();
            let owner_thread = std::thread::current().id();
            // Focusing a settings control must not start a model broker.
            let ai_unavailable = AiStatus::Waiting;
            let ai = None;
            let route = SettingsRoute::for_host(in_app_container(), &host_name());
            let uri_launch = Rc::new(SettingsUriLaunch::default());
            {
                let uri_launch = uri_launch.clone();
                let weak = Rc::downgrade(&self.get_impl().activation);
                let sink: Rc<dyn Fn()> = Rc::new(move || {
                    if let Some(shared) = weak.upgrade() {
                        if uri_launch.failed() {
                            route.launch(
                                &uri_launch,
                                &shared,
                                token,
                                owner_thread,
                                SettingsAttempt::ProtocolFailed,
                            );
                        }
                        if let Some(Err(reason)) =
                            poll_settings_result(&shared, token, owner_thread)
                        {
                            if route == SettingsRoute::DesktopFirst {
                                route.launch(
                                    &uri_launch,
                                    &shared,
                                    token,
                                    owner_thread,
                                    SettingsAttempt::DesktopFailed,
                                );
                            } else {
                                settings_launch_error(reason);
                            }
                        }
                        ai_idle(&shared, token, owner_thread);
                    }
                });
                if popup.set_idle_sink(Some(sink)).is_err() {
                    return Err(E_UNEXPECTED.into());
                }
            }
            let _ = popup.set_ai_status(if !settings.ai_correction_enabled {
                AiStatus::Disabled
            } else if ai.is_some() {
                AiStatus::Waiting
            } else {
                ai_unavailable
            });
            let action_activation = Rc::clone(&self.get_impl().activation);
            let action_sink: Rc<dyn Fn(CandidatePopupAction)> = Rc::new(move |action| {
                dispatch_popup_action(&action_activation, token, owner_thread, action);
            });
            if let Err(error) = popup.set_action_sink(Some(action_sink)) {
                record(Stage::PopupActionSink, popup_activation_hresult(&error));
                return Err(popup_activation_hresult(&error).into());
            }
            let weak = Rc::downgrade(&self.get_impl().activation);
            let settings_sink: Rc<dyn Fn()> = Rc::new(move || {
                let Some(shared) = weak.upgrade() else { return };
                if std::thread::current().id() != owner_thread || !ui_allows(&shared, token) {
                    return;
                }
                // Retain the activation and UI gate at hit time. A setting
                // request never needs a document, edit cookie or AI broker.
                if uri_launch.0.borrow().is_none()
                    && shared.try_borrow().is_ok_and(|s| {
                        s.as_ref().is_some_and(|a| {
                            a.token == token
                                && a.owner_thread == owner_thread
                                && a.settings_worker.is_none()
                        })
                    })
                {
                    route.launch(
                        &uri_launch,
                        &shared,
                        token,
                        owner_thread,
                        SettingsAttempt::Click,
                    );
                }
            });
            if let Err(error) = popup.set_settings_action_sink(Some(settings_sink)) {
                return Err(popup_activation_hresult(&error).into());
            }
            let keyboard_events = KeyboardEvents::subscribe(&self.get_impl().activation, token);
            record_result(Stage::ObserveKeyboard, &keyboard_events);
            let keyboard_events = keyboard_events?;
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
                        ui,
                        _activation_flags: flags,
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
                        english: false,
                        shift: ShiftGesture::default(),
                        writing_gesture: WritingGesture::default(),
                        settings_worker: None,
                        ai_startup: None,
                        pending_lexicon: Some(pending_lexicon),
                        context_generation: Rc::clone(&context_generation),
                        _thread_events: Some(thread_events),
                        _keyboard_events: Some(keyboard_events),
                        observed_key: None,
                        settings,
                        lexicon,
                        rankings,
                        ranking_snapshot: Arc::new(ranking_data.ranking_snapshot()),
                        ranking_data,
                        auto_phrases,
                        auto_phrase_lexicon,
                        adaptive_ranking_enabled,
                        _learning_registration: learning
                            .as_ref()
                            .map(|_| ObjectRegistration::new()),
                        learning,
                        local_data_error,
                        ai,
                        ai_unavailable,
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
            record_result(Stage::AdviseKeySink, &advised);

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

            record(Stage::ActivationReady, S_OK);
            Ok(())
        }
    }

    impl ITfTextInputProcessorEx_Impl for TextService_Impl {
        fn ActivateEx(
            &self,
            manager: Option<&ITfThreadMgr>,
            client: u32,
            flags: u32,
        ) -> Result<()> {
            let result = self.activate_internal(manager, client, flags);
            record_result(Stage::ActivateResult, &result);
            result
        }
    }

    impl ITfTextInputProcessor_Impl for TextService_Impl {
        fn Activate(&self, manager: Option<&ITfThreadMgr>, client: u32) -> Result<()> {
            let result = self.activate_internal(manager, client, 0);
            record_result(Stage::ActivateResult, &result);
            result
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
            // An attempted deactivation ends key gestures even if unadvising
            // fails and the activation must be restored for orderly cleanup.
            active.writing_gesture = WritingGesture::default();
            active.shift.pressed = None;
            close_writing_panel(active.token);
            active.ui.close();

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
            if let Some(worker) = active.learning.as_mut() {
                if worker.shutdown().is_err() {
                    active.local_data_error = true;
                }
            }
            let local_data_error = active.local_data_error;
            drop(active);
            if local_data_error {
                show_local_data_error();
            }
            Ok(())
        }
    }

    fn shared_key_mode(shared: &SharedActivation, context: &ITfContext) -> Option<(u64, bool)> {
        let (manager, epoch, english) = {
            let state = shared.try_borrow().ok()?;
            let active = state.as_ref().filter(|a| a.foreground && !a.processing)?;
            (
                active.thread_manager.clone(),
                active.focus_epoch,
                active.english,
            )
        };
        (focused_context_key(&manager) == Some(context_key(context).ok()?))
            .then_some((epoch, english))
    }

    fn apply_engine_key(
        shared: &SharedActivation,
        context: &ITfContext,
        event: Option<KeyEvent>,
        switch_to_english: bool,
    ) -> Result<BOOL> {
        let key = context_key(context)?;

        let (
            entry,
            client_id,
            token,
            owner_thread,
            focus_epoch,
            thread_manager,
            settings,
            lexicon,
            context_generation,
        ) = {
            let Ok(mut activation) = shared.try_borrow_mut() else {
                return Ok(FALSE);
            };
            let Some(active) = activation.as_mut() else {
                return Ok(FALSE);
            };
            if active.processing {
                return Ok(FALSE);
            }
            if event.is_some_and(starts_pinyin) && active.pending_lexicon.is_some() {
                record(Stage::KeyLexiconBegin, S_OK);
                let loaded = ensure_input_lexicon(active);
                record_result(Stage::KeyLexicon, &loaded);
                loaded?;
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
                active.lexicon.clone(),
                active.context_generation.get(),
            )
        };
        let _guard = ProcessingGuard {
            activation: Rc::clone(shared),
            token,
            owner_thread,
        };

        let was_existing = entry.is_some();
        let mut old_entry = entry.clone();
        let mut entry = match entry {
            Some(entry) => entry,
            None => match ContextEntry::new(context, &settings, &lexicon) {
                Some(entry) => entry,
                None => return Ok(FALSE),
            },
        };
        if entry.composition_terminated() {
            clear_invalid_popup_action(shared, token, owner_thread, key);
            let Ok(router) =
                EngineRouter::from_lexicon(lexicon.clone(), settings.candidate_page_size)
            else {
                return Ok(FALSE);
            };
            entry.router = router;
            entry
                .router
                .set_input_options(settings.enter_literal, settings.arrows_edit);
            entry.router.set_chinese_script(settings.chinese_script);
            entry
                .router
                .set_candidate_width(Some(crate::engine::paging::DEFAULT_CANDIDATE_WIDTH));
            entry.composition = None;
            entry.controller = CompositionController::new();
            entry.popup_model.hide();
            old_entry = Some(entry.clone());
        }

        sync_idle_rankings(shared, token, &mut entry.router);
        sync_emoji_candidates(&mut entry.router, &settings);
        // Only the real key path requests a read edit session; OnTest remains
        // prediction-only. Always replace, including failure with empty context.
        let separator = event.is_some_and(|e| {
            matches!(
                e.key,
                crate::engine::Key::Char(
                    '.' | ':' | '/' | '\\' | '_' | '?' | '&' | '#' | '@' | '%' | '+' | '~'
                )
            )
        });
        let prefix = if entry.router.is_composing() || event.is_some_and(starts_pinyin) || separator
        {
            capture_ranking_prefix(
                context,
                client_id,
                entry.composition.clone(),
                EditTarget {
                    context_generation: Some(context_generation),
                    switch_to_english: false,
                    promotion_claim: Rc::new(Cell::new(false)),
                    activation: Rc::clone(shared),
                    thread_manager: thread_manager.clone(),
                    token,
                    owner_thread,
                    key,
                    focus_epoch,
                },
                settings.ai_undeclared_scope_compatibility,
            )
        } else {
            String::new()
        };
        entry.router.set_host_prefix(&prefix);
        let update = match match event {
            Some(event) if event.is_script_toggle() => {
                Ok(entry.router.project_chinese_script(settings.chinese_script))
            }
            Some(event) => entry.router.process_key(event),
            None => Ok(entry.router.commit_raw()),
        } {
            Ok(update) => update,
            Err(error) => {
                if let Some(old_entry) = old_entry {
                    restore_activation_context(shared, token, key, old_entry);
                }
                // A full spelling still owns the key. Forwarding the next
                // letter would insert it outside the live composition.
                return Ok(BOOL::from(error == crate::EngineError::InputTooLong));
            }
        };

        if !update.handled {
            if was_existing {
                restore_activation_context(shared, token, key, entry);
            }
            return Ok(FALSE);
        }

        let target = EditTarget {
            context_generation: event.is_none().then_some(context_generation),
            switch_to_english,
            promotion_claim: Rc::new(Cell::new(false)),
            activation: Rc::clone(shared),
            thread_manager,
            token,
            owner_thread,
            key,
            focus_epoch,
        };
        let update_for_popup = update.clone();
        let outcome = request_checked_key_edit_session(
            &entry.context,
            client_id,
            update,
            entry.composition.take(),
            entry.controller,
            Some(target.clone()),
        );

        let Some(outcome) = outcome else {
            // The edit session did not report success. Restore the engine
            // and popup snapshots, but do not claim the TSF document is
            // unchanged: SetText may already have partially applied before
            // a later EndComposition failure.
            if let Some(old_entry) = old_entry {
                restore_activation_context(shared, token, key, old_entry);
            }
            return Ok(FALSE);
        };

        publish_successful_edit(&target, entry, &update_for_popup, outcome);

        Ok(TRUE)
    }

    impl TextService_Impl {
        fn key_mode(&self, context: &ITfContext) -> Option<(u64, bool)> {
            shared_key_mode(&self.get_impl().activation, context)
        }
        fn apply_engine_key(&self, context: &ITfContext, event: Option<KeyEvent>) -> Result<BOOL> {
            apply_engine_key(&self.get_impl().activation, context, event, event.is_none())
        }
    }

    fn observe_key_up(
        shared: &SharedActivation,
        context: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        let bit = writing_modifier(wparam.0);
        if bit != 0 {
            let binding = context.and_then(|context| {
                let (epoch, _) = shared_key_mode(shared, context)?;
                Some((context_key(context).ok()?, epoch))
            });
            let task = {
                let Ok(mut state) = shared.try_borrow_mut() else {
                    return Ok(FALSE);
                };
                let Some(active) = state.as_mut() else {
                    return Ok(FALSE);
                };
                if writing_snapshot_unsafe(active.writing_gesture.held, bit, wparam.0, lparam) {
                    active.writing_gesture.invalid = true;
                    active.writing_gesture.task = None;
                }
                let had_gesture = active.writing_gesture.held.count_ones() >= 2
                    || active.writing_gesture.task.is_some();
                let binding = binding.map(|(key, epoch)| {
                    (key, epoch, active.context_generation.get(), active.token)
                });
                if binding.is_none() || active.writing_gesture.binding != binding {
                    active.writing_gesture = WritingGesture::default();
                    active.shift.pressed = None;
                    return Ok(FALSE);
                }
                let task = active.writing_gesture.up(bit, binding);
                if had_gesture || task.is_some() {
                    active.shift.pressed = None;
                }
                task
            };
            if let (Some(task), Some(context)) = (task, context) {
                open_writing_panel(shared, context, task);
            }
            // Never eat modifier releases: the host must see balanced key state.
            if shift_identity(wparam.0, lparam).is_none() {
                return Ok(FALSE);
            }
        }
        let Some(shift) = shift_identity(wparam.0, lparam) else {
            return Ok(FALSE);
        };
        let mode = context.and_then(|context| shared_key_mode(shared, context));
        // Query COM before borrowing activation state. Identity failure
        // invalidates the gesture, but its pending release must still clear.
        let key = context.and_then(|context| context_key(context).ok());
        let Ok(mut state) = shared.try_borrow_mut() else {
            return Ok(FALSE);
        };
        let Some(active) = state.as_mut() else {
            return Ok(FALSE);
        };
        let valid = key.zip(mode).is_some_and(|(key, (epoch, _))| {
            active.foreground
                && !caps_lock_on()
                && !active.processing
                && active.focus_epoch == epoch
                && active.shift.context_generation == active.context_generation.get()
                && active.shift.matches(
                    shift,
                    key,
                    epoch,
                    command_modifiers_down() || other_keys_down(),
                )
        });
        active.shift.pressed = None;
        if !valid {
            return Ok(FALSE);
        }
        let context = context.unwrap();
        let composing = active
            .contexts
            .get(&key.ok_or(Error::from(E_UNEXPECTED))?)
            .is_some_and(|entry| entry.router.is_composing());
        if active.english || !composing {
            active.english = !active.english;
            // The switching frame still releases Shift to the host: this is a
            // modifier release, and the host must see balanced key state.
            return Ok(FALSE);
        }
        drop(state);
        apply_engine_key(shared, context, None, true)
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
                    active.observed_key = None;
                    if let Some(ai) = active.ai.as_mut() {
                        ai.invalidate();
                    }
                    active.foreground = foreground.as_bool();
                    active.shift.pressed = None;
                    active.writing_gesture = WritingGesture::default();
                    if foreground.as_bool() {
                        None
                    } else {
                        active.shown_context = None;
                        Some((active.token, active.owner_thread))
                    }
                })
            };

            if let Some((token, owner_thread)) = popup {
                close_polish_popup(token);
                close_symbol_panel(token);
                if let Some(ui) = activation_ui(&self.get_impl().activation, token) {
                    ui.end();
                }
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
            lparam: LPARAM,
        ) -> Result<BOOL> {
            record(Stage::TestKeyDown, S_OK);
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let Some(context) = context else {
                record(Stage::TestKeyFocus, E_INVALIDARG);
                return Ok(FALSE);
            };
            let Some((_, english)) = self.key_mode(context) else {
                record(Stage::TestKeyFocus, S_FALSE);
                return Ok(FALSE);
            };
            if host_control_key(&self.get_impl().activation, context, wparam.0) {
                return Ok(FALSE);
            }
            if current_writing_shortcut(&self.get_impl().activation, wparam.0).is_some() {
                return Ok(TRUE);
            }
            if current_symbol_shortcut(&self.get_impl().activation, wparam.0) {
                return Ok(TRUE);
            }
            if polish_escape_target(&self.get_impl().activation, context, wparam.0).is_some() {
                return Ok(TRUE);
            }
            if map_key_event(wparam).is_some_and(KeyEvent::is_script_toggle) {
                return Ok(TRUE);
            }
            // English and Caps Lock output belongs to the host, and the actual
            // callback hands those keys straight back. Claiming one here would
            // let a host that trusts prediction drop the whole Shift+key.
            // Only a Shift transition itself still needs its callback: that is
            // how a host without our message preview reports the mode toggle.
            if english || caps_lock_on() {
                return Ok(BOOL::from(
                    shift_identity(wparam.0, lparam).is_some()
                        && needs_physical_key_callback(
                            &self.get_impl().activation,
                            Some(context),
                            wparam,
                            lparam,
                            false,
                        ),
                ));
            }
            if needs_physical_key_callback(
                &self.get_impl().activation,
                Some(context),
                wparam,
                lparam,
                false,
            ) {
                return Ok(TRUE);
            }
            let Some(event) = map_key_event(wparam) else {
                return Ok(FALSE);
            };
            let key = context_key(context)?;

            let Ok(activation) = self.get_impl().activation.try_borrow() else {
                return Ok(FALSE);
            };
            let Some(active) = activation.as_ref().filter(|a| !a.processing) else {
                return Ok(FALSE);
            };
            if active.pending_lexicon.is_some() && starts_pinyin(event) {
                return Ok(TRUE);
            }
            // A terminated COM composition must still be ignored. Release the
            // borrow before calling any host interface. Prediction is pure Rust.
            if let Some(entry) = active
                .contexts
                .get(&key)
                .filter(|e| !e.composition_terminated())
            {
                return Ok(BOOL::from(matches!(
                    entry.router.test_key(event),
                    Ok(true) | Err(crate::EngineError::InputTooLong)
                )));
            }
            // No context yet. Predict from an empty router, never load data.
            let Ok(router) = EngineRouter::from_lexicon(
                active.lexicon.clone(),
                active.settings.candidate_page_size,
            ) else {
                return Ok(FALSE);
            };
            Ok(BOOL::from(router.test_key(event).unwrap_or(false)))
        }

        fn OnTestKeyUp(
            &self,
            context: Option<&ITfContext>,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            if context
                .is_some_and(|ctx| host_control_key(&self.get_impl().activation, ctx, wparam.0))
            {
                return Ok(FALSE);
            }
            Ok(BOOL::from(needs_physical_key_callback(
                &self.get_impl().activation,
                context,
                wparam,
                lparam,
                true,
            )))
        }

        fn OnKeyDown(
            &self,
            context: Option<&ITfContext>,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> Result<BOOL> {
            record(Stage::KeyDown, S_OK);
            struct KeyDone;
            impl Drop for KeyDone {
                fn drop(&mut self) {
                    record(Stage::KeyDone, S_OK);
                }
            }
            let _done = KeyDone;
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let Some(context) = context else {
                record(Stage::KeyFocus, E_INVALIDARG);
                if let Ok(mut state) = self.get_impl().activation.try_borrow_mut() {
                    if let Some(active) = state.as_mut() {
                        active.writing_gesture = WritingGesture::default();
                        active.shift.pressed = None;
                        active.observed_key = None;
                    }
                }
                return Ok(FALSE);
            };
            if host_control_key(&self.get_impl().activation, context, wparam.0) {
                return Ok(FALSE);
            }
            let shift = shift_identity(wparam.0, lparam);
            let _ = observe_physical_key(
                &self.get_impl().activation,
                Some(context),
                wparam,
                lparam,
                false,
                PhysicalKeySource::Tsf,
            )?;
            record(Stage::KeyModeQuery, S_OK);
            let Some((epoch, english)) = self.key_mode(context) else {
                record(Stage::KeyFocus, S_FALSE);
                if let Ok(mut state) = self.get_impl().activation.try_borrow_mut() {
                    if let Some(active) = state.as_mut() {
                        active.writing_gesture = WritingGesture::default();
                        active.shift.pressed = None;
                    }
                }
                return Ok(FALSE);
            };
            record(Stage::KeyModeReady, S_OK);
            if let Some(token) =
                polish_escape_target(&self.get_impl().activation, context, wparam.0)
            {
                close_polish_popup(token);
                return Ok(TRUE);
            }
            if let Some(token) =
                symbol_escape_target(&self.get_impl().activation, context, wparam.0)
            {
                close_symbol_panel(token);
                return Ok(TRUE);
            }
            if let Some(task) = current_writing_shortcut(&self.get_impl().activation, wparam.0) {
                {
                    let Ok(mut state) = self.get_impl().activation.try_borrow_mut() else {
                        return Ok(FALSE);
                    };
                    let Some(active) = state
                        .as_mut()
                        .filter(|a| !a.processing && a.focus_epoch == epoch)
                    else {
                        return Ok(FALSE);
                    };
                    active.shift.pressed = None;
                }
                if lparam.0 as usize & (1 << 30) == 0 {
                    open_writing_panel(&self.get_impl().activation, context, task);
                }
                return Ok(TRUE);
            }
            if current_symbol_shortcut(&self.get_impl().activation, wparam.0) {
                {
                    let Ok(mut state) = self.get_impl().activation.try_borrow_mut() else {
                        return Ok(FALSE);
                    };
                    let Some(active) = state
                        .as_mut()
                        .filter(|a| !a.processing && a.focus_epoch == epoch)
                    else {
                        return Ok(FALSE);
                    };
                    active.shift.pressed = None;
                }
                if lparam.0 as usize & (1 << 30) == 0 {
                    toggle_symbol_panel(&self.get_impl().activation, context);
                }
                return Ok(TRUE);
            }
            let key = context_key(context)?;
            let script_toggle = map_key_event(wparam).is_some_and(KeyEvent::is_script_toggle);
            let repeat = lparam.0 as usize & (1 << 30) != 0;
            {
                let Ok(mut state) = self.get_impl().activation.try_borrow_mut() else {
                    return Ok(FALSE);
                };
                let Some(active) = state
                    .as_mut()
                    .filter(|a| !a.processing && a.focus_epoch == epoch)
                else {
                    return Ok(FALSE);
                };
                if let Some(ai) = active.ai.as_mut() {
                    ai.invalidate();
                }
                if script_toggle {
                    active.shift.pressed = None;
                    if !repeat {
                        // This is activation-local state, never persisted to Settings.
                        active.settings.chinese_script = match active.settings.chinese_script {
                            crate::ChineseScript::Simplified => crate::ChineseScript::Traditional,
                            crate::ChineseScript::Traditional => crate::ChineseScript::Simplified,
                        };
                        for (context, entry) in active.contexts.iter_mut() {
                            entry.popup_model.hide();
                            if *context != key {
                                entry
                                    .router
                                    .project_chinese_script(active.settings.chinese_script);
                            }
                        }
                    }
                }
            }
            if script_toggle {
                if repeat {
                    return Ok(TRUE);
                }
                return self.apply_engine_key(context, map_key_event(wparam));
            }
            // Let native Shift reach the host so normal Shift shortcuts keep working.
            if shift.is_some() || english || caps_lock_on() {
                return Ok(FALSE);
            }
            let Some(event) = map_key_event(wparam) else {
                return Ok(FALSE);
            };
            record(Stage::KeyRoute, S_OK);
            self.apply_engine_key(context, Some(event))
        }

        fn OnKeyUp(
            &self,
            context: Option<&ITfContext>,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> Result<BOOL> {
            if !self.get_impl().owns_current_thread() {
                return Err(E_UNEXPECTED.into());
            }
            let _ = observe_physical_key(
                &self.get_impl().activation,
                context,
                wparam,
                lparam,
                true,
                PhysicalKeySource::Tsf,
            )?;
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
            if let Ok(mut state) = self.get_impl().activation.try_borrow_mut() {
                if let Some(active) = state.as_mut() {
                    active.shift.pressed = None;
                }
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

    #[cfg(test)]
    mod native_tests {
        include!("compatibility_tests.rs");
        use super::*;

        #[test]
        fn writing_lease_failed_reentry_preserves_outer_owner() {
            let token = next_activation_token();
            let first = WritingLease::acquire(token).unwrap();
            assert!(WritingLease::acquire(token).is_none());
            assert!(WritingLease::acquire(token).is_none());
            assert!(WRITING_BUSY.with(|busy| busy.borrow().contains(&token)));
            drop(first);
            let next = WritingLease::acquire(token).unwrap();
            assert!(WritingLease::acquire(token).is_none());
            drop(next);
            assert!(!WRITING_BUSY.with(|busy| busy.borrow().contains(&token)));
        }

        struct LateWritingClose {
            token: ActivationToken,
            result: Arc<Mutex<Option<(bool, bool)>>>,
        }

        impl Drop for LateWritingClose {
            fn drop(&mut self) {
                let maps_destroyed = WRITING_PANELS.try_with(|_| ()).is_err()
                    && POLISH_POPUPS.try_with(|_| ()).is_err();
                let token = self.token;
                let closed_cleanly = catch_unwind(|| close_writing_panel(token)).is_ok();
                *self.result.lock().unwrap() = Some((maps_destroyed, closed_cleanly));
            }
        }

        #[test]
        fn native_writing_close_after_thread_local_teardown_does_not_panic() {
            let result = Arc::new(Mutex::new(None));
            let report = Arc::clone(&result);
            std::thread::spawn(move || {
                // Initialize the later cleanup first so Windows destroys the
                // two panel maps before invoking it on this owned thread.
                LATE_WRITING_CLOSE.with(|state| {
                    *state.borrow_mut() = Some(LateWritingClose {
                        token: next_activation_token(),
                        result: report,
                    });
                });
                WRITING_PANELS.with(|_| ());
                POLISH_POPUPS.with(|_| ());
            })
            .join()
            .unwrap();
            assert_eq!(*result.lock().unwrap(), Some((true, true)));
        }

        thread_local! {
            static LATE_WRITING_CLOSE: RefCell<Option<LateWritingClose>> =
                const { RefCell::new(None) };
            static WRITING_REENTRY: RefCell<Option<Box<dyn FnOnce()>>> =
                const { RefCell::new(None) };
        }

        unsafe extern "system" fn writing_host_subclass(
            hwnd: windows::Win32::Foundation::HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _: usize,
            _: usize,
        ) -> windows::Win32::Foundation::LRESULT {
            use windows::Win32::UI::WindowsAndMessaging::{WA_INACTIVE, WM_ACTIVATE};
            if message == WM_ACTIVATE && wparam.0 as u16 == WA_INACTIVE as u16 {
                let hook = WRITING_REENTRY.with(|slot| slot.borrow_mut().take());
                if let Some(hook) = hook {
                    // No unwind may cross a Win32 callback. The test records
                    // its observations and asserts after returning from Win32.
                    let _ = catch_unwind(AssertUnwindSafe(hook));
                }
            }
            windows::Win32::UI::Shell::DefSubclassProc(hwnd, message, wparam, lparam)
        }

        fn writing_window_count() -> usize {
            unsafe extern "system" fn count(
                hwnd: windows::Win32::Foundation::HWND,
                data: LPARAM,
            ) -> BOOL {
                let mut name = [0u16; 64];
                let length =
                    windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut name);
                if String::from_utf16_lossy(&name[..length as usize]) == "Flower.WritingPanel.050" {
                    *(data.0 as *mut usize) += 1;
                }
                TRUE
            }
            let mut total = 0usize;
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows(
                    windows::Win32::System::Threading::GetCurrentThreadId(),
                    Some(count),
                    LPARAM((&mut total as *mut usize) as isize),
                )
                .unwrap();
            }
            total
        }

        fn writing_pump_owned_messages() {
            use windows::Win32::UI::WindowsAndMessaging::*;
            let mut message = MSG::default();
            for _ in 0..256 {
                if !unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                    return;
                }
                assert_ne!(
                    message.message, WM_QUIT,
                    "panel must not quit the host message loop"
                );
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            panic!("isolated fixture message queue failed to settle");
        }

        struct WritingPanelCleanup(ActivationToken);

        impl Drop for WritingPanelCleanup {
            fn drop(&mut self) {
                close_writing_panel(self.0);
            }
        }

        struct WritingHostWindow {
            root: windows::Win32::Foundation::HWND,
            control: windows::Win32::Foundation::HWND,
            manager: ITfThreadMgr,
            previous_view: windows::Win32::Foundation::HWND,
        }

        impl WritingHostWindow {
            fn new(host: &NativeDocument) -> Self {
                use windows::Win32::UI::WindowsAndMessaging::*;
                unsafe {
                    let root = CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        windows::core::w!("STATIC"),
                        windows::core::w!("Flower isolated writing fixture"),
                        WS_OVERLAPPEDWINDOW,
                        40,
                        40,
                        420,
                        160,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap();
                    let control = CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        windows::core::w!("EDIT"),
                        windows::core::w!("Synthetic fixture only"),
                        WS_CHILD | WS_VISIBLE,
                        10,
                        10,
                        320,
                        40,
                        root,
                        None,
                        None,
                        None,
                    )
                    .unwrap();
                    let fixture = Self {
                        root,
                        control,
                        manager: host.manager.clone(),
                        previous_view: COMPAT_VIEW.with(|view| view.replace(control)),
                    };
                    for hwnd in [root, control] {
                        // windows 0.58 maps S_OK + a null previous document to
                        // Err(S_OK). A first association legitimately has none.
                        if let Err(error) = host.manager.AssociateFocus(hwnd, &host.document) {
                            assert_eq!(error.code(), S_OK);
                        }
                    }
                    windows::Win32::UI::Shell::SetWindowSubclass(
                        root,
                        Some(writing_host_subclass),
                        0x4657,
                        0,
                    )
                    .ok()
                    .unwrap();
                    // Opt in only on an interactive desktop. A background
                    // console may not be allowed to take foreground. Give the
                    // tester time to activate this synthetic host normally.
                    // All focus, TSF and write-back assertions still run.
                    if std::env::var("FLOWER_WRITING_INTERACTIVE").as_deref() == Ok("1") {
                        let _ = ShowWindow(root, SW_SHOWNORMAL);
                        if GetForegroundWindow() != root && !SetForegroundWindow(root).as_bool() {
                            eprintln!("Activate the Flower isolated writing fixture window.");
                            let start = std::time::Instant::now();
                            // Let the activation gesture finish before opening
                            // the panel, so its trailing events cannot redirect
                            // focus back to the host during the test.
                            let mut focused_since = None;
                            loop {
                                if GetForegroundWindow() == root {
                                    let since =
                                        focused_since.get_or_insert_with(std::time::Instant::now);
                                    if since.elapsed() >= std::time::Duration::from_millis(400) {
                                        break;
                                    }
                                } else {
                                    focused_since = None;
                                }
                                assert!(IsWindow(root).as_bool(), "isolated host closed");
                                assert!(
                                    start.elapsed() < std::time::Duration::from_secs(60),
                                    "interactive host did not receive foreground"
                                );
                                writing_pump_owned_messages();
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                        }
                    }
                    fixture.focus(host);
                    fixture
                }
            }

            fn focus(&self, host: &NativeDocument) {
                use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
                use windows::Win32::UI::WindowsAndMessaging::*;
                unsafe {
                    let _ = ShowWindow(self.root, SW_SHOWNORMAL);
                    assert!(
                        SetForegroundWindow(self.root).as_bool(),
                        "system denied foreground for the isolated host"
                    );
                    SetFocus(self.control).unwrap();
                    writing_pump_owned_messages();
                    assert_eq!(GetForegroundWindow(), self.root);
                    assert_eq!(GetFocus(), self.control);
                    // The association, not a manual SetFocus(document) after
                    // panel closure, must restore canonical context identity.
                    assert_eq!(
                        focused_context_key(&host.manager),
                        Some(context_key(&host.context))
                    );
                }
            }
        }

        impl Drop for WritingHostWindow {
            fn drop(&mut self) {
                WRITING_REENTRY.with(|slot| {
                    drop(slot.borrow_mut().take());
                });
                COMPAT_VIEW.with(|view| view.set(self.previous_view));
                unsafe {
                    let _ = self
                        .manager
                        .AssociateFocus(self.control, None::<&ITfDocumentMgr>);
                    let _ = self
                        .manager
                        .AssociateFocus(self.root, None::<&ITfDocumentMgr>);
                    let _ = windows::Win32::UI::Shell::RemoveWindowSubclass(
                        self.root,
                        Some(writing_host_subclass),
                        0x4657,
                    );
                    if windows::Win32::UI::WindowsAndMessaging::IsWindow(self.root).as_bool() {
                        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.root);
                    }
                }
            }
        }

        fn writing_arm_reentry(
            shared: &SharedActivation,
            host: &NativeDocument,
            task: crate::writing::Task,
        ) -> Rc<RefCell<Vec<(bool, usize)>>> {
            let observed = Rc::new(RefCell::new(Vec::new()));
            let results = Rc::clone(&observed);
            let shared = Rc::clone(shared);
            let context = host.context.clone();
            let token = shared.borrow().as_ref().unwrap().token;
            WRITING_REENTRY.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    for _ in 0..2 {
                        open_writing_panel(&shared, &context, task);
                        let busy = WRITING_BUSY.with(|busy| busy.borrow().contains(&token));
                        results.borrow_mut().push((busy, writing_window_count()));
                    }
                }));
            });
            observed
        }

        #[test]
        #[ignore = "requires an interactive desktop; only owns synthetic host/panel windows"]
        fn native_writing_owned_window_foreground_roundtrip_and_cleanup() {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
            use windows::Win32::UI::WindowsAndMessaging::*;
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            // Polish now uses an inline popup. Foreground panels are used by
            // expansion (nonempty range) and drafting (insertion point).
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            enum Case {
                Expand,
                Insert,
                SelectionChanged,
                TextChanged,
                NewActivation,
                ClosedHost,
                Deactivated,
                BackgroundPanel,
            }
            for case in [
                Case::Expand,
                Case::Insert,
                Case::SelectionChanged,
                Case::TextChanged,
                Case::NewActivation,
                Case::ClosedHost,
                Case::Deactivated,
                Case::BackgroundPanel,
            ] {
                let task = if case == Case::Insert {
                    crate::writing::Task::draft()
                } else {
                    crate::writing::Task::expand()
                };
                let scope: IUnknown = TestScope(vec![0]).into();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    calls: Rc::new(Cell::new(0)),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let (_service, shared) = basic_service(&host);
                // This isolated application client is not a registered TIP.
                // Do not register an IME merely to advise its keyboard sink.
                let window = WritingHostWindow::new(&host);
                writing_fixture_edit(&host, Some("隔离原文🙂"), case != Case::Insert);
                let token = shared.borrow().as_ref().unwrap().token;
                let _panel_cleanup = WritingPanelCleanup(token);
                let object_baseline = OBJECT_COUNT.load(Ordering::SeqCst);
                let opening = writing_arm_reentry(&shared, &host, task);
                open_writing_panel(&shared, &host.context, task);
                writing_pump_owned_messages();
                assert_eq!(
                    &*opening.borrow(),
                    &[(true, 1), (true, 1)],
                    "creation must suppress both nested openings without losing its lease"
                );
                assert_eq!(writing_window_count(), 1);
                let panel = WRITING_PANELS
                    .with(|panels| panels.borrow().get(&token).unwrap().window.hwnd());
                assert_eq!(
                    unsafe { GetForegroundWindow() },
                    panel,
                    "real panel must reach foreground; a denied foreground is a test failure"
                );
                assert_eq!(OBJECT_COUNT.load(Ordering::SeqCst), object_baseline + 1);
                let weak =
                    LAST_WRITING_BINDING.with(|last| last.borrow().as_ref().unwrap().clone());
                let binding = weak
                    .upgrade()
                    .expect("production capture must bind the synthetic target");
                let invalid = Rc::downgrade(&binding.invalid);
                assert!(
                    !binding.invalid.get(),
                    "opening the panel must not invalidate the source"
                );

                // Programmatic edit of our own real panel control, no WM_KEY*,
                // generation command, credential access, clipboard or network.
                unsafe {
                    let edit = GetDlgItem(panel, 111).unwrap();
                    SetWindowTextW(edit, windows::core::w!("合成后的测试结果")).unwrap();
                }
                writing_pump_owned_messages();
                assert!(!binding.invalid.get(), "panel editing is not a source edit");
                window.focus(&host);
                assert!(
                    !binding.invalid.get(),
                    "focus-only return cannot revoke the binding"
                );
                let showing = writing_arm_reentry(&shared, &host, task);
                open_writing_panel(&shared, &host.context, task);
                writing_pump_owned_messages();
                assert_eq!(
                    &*showing.borrow(),
                    &[(true, 1), (true, 1)],
                    "show must suppress both nested openings"
                );
                assert_eq!(writing_window_count(), 1);
                assert_eq!(unsafe { GetForegroundWindow() }, panel);
                assert!(!binding.invalid.get());

                match case {
                    Case::SelectionChanged => {
                        writing_fixture_edit(&host, None, false);
                        writing_fixture_edit(&host, None, true);
                        assert!(binding.invalid.get(), "selection restored still invalid");
                    }
                    Case::TextChanged => {
                        writing_fixture_edit(&host, Some("临时更改"), true);
                        writing_fixture_edit(&host, Some("隔离原文🙂"), true);
                        assert!(binding.invalid.get(), "text restored still invalid");
                    }
                    Case::NewActivation => {
                        shared.borrow_mut().as_mut().unwrap().token = next_activation_token();
                    }
                    Case::ClosedHost => {
                        unsafe { DestroyWindow(window.root) }.unwrap();
                    }
                    Case::Deactivated => {
                        // Model the activation removal and panel shutdown at
                        // the beginning of Deactivate without registering a TIP.
                        let active = shared.borrow_mut().take();
                        close_writing_panel(token);
                        drop(active);
                        assert!(shared.borrow().is_none());
                        assert!(WRITING_PANELS.with(|panels| !panels.borrow().contains_key(&token)));
                    }
                    Case::BackgroundPanel => {
                        window.focus(&host);
                        assert!(!binding.invalid.get());
                        assert_eq!(unsafe { GetForegroundWindow() }, window.root);
                    }
                    Case::Expand | Case::Insert => {}
                }
                let applied = apply_writing_binding(
                    Rc::clone(&binding),
                    &Rc::downgrade(&shared),
                    panel,
                    "合成后的测试结果",
                );
                let allowed = matches!(case, Case::Expand | Case::Insert);
                assert_eq!(applied.is_ok(), allowed, "case {case:?}: {applied:?}");
                if allowed {
                    let expected = if case == Case::Insert {
                        "隔离原文🙂合成后的测试结果"
                    } else {
                        "合成后的测试结果"
                    };
                    assert_eq!(unsafe { GetFocus() }, window.control);
                    assert_eq!(unsafe { GetForegroundWindow() }, window.root);
                    assert_eq!(
                        focused_context_key(&host.manager),
                        Some(context_key(&host.context))
                    );
                    assert_eq!(read_document(&host, None), expected);
                    // Even coming back to this same panel cannot reuse authority.
                    let leased = WRITING_PANELS
                        .with(|panels| panels.borrow_mut().remove(&token))
                        .unwrap();
                    leased.window.show(task).unwrap();
                    assert_eq!(unsafe { GetForegroundWindow() }, panel);
                    let old =
                        WRITING_PANELS.with(|panels| panels.borrow_mut().insert(token, leased));
                    drop(old);
                    assert!(apply_writing_binding(
                        Rc::clone(&binding),
                        &Rc::downgrade(&shared),
                        panel,
                        "不应再次写入原文"
                    )
                    .is_err());
                    assert_eq!(read_document(&host, None), expected);
                } else {
                    assert_eq!(read_document(&host, None), "隔离原文🙂");
                }
                assert!(binding.used.get());
                close_writing_panel(token);
                assert_eq!(writing_window_count(), 0);
                assert!(WRITING_PANELS.with(|panels| !panels.borrow().contains_key(&token)));
                assert_eq!(OBJECT_COUNT.load(Ordering::SeqCst), object_baseline);
                drop(binding);
                assert!(weak.upgrade().is_none(), "registry/UI must release binding");
                assert!(
                    invalid.upgrade().is_none(),
                    "UnadviseSink must release observer and its state"
                );
                if case != Case::Deactivated {
                    shared.borrow_mut().as_mut().unwrap().token = token;
                    drop(shared.borrow_mut().take());
                }
                drop(window);
            }
        }

        #[test]
        fn writing_shortcut_exact_main_keyboard_only() {
            let shortcuts = crate::settings::WritingShortcuts::default();
            for key in [0, 0x20, 0x31, 0x32, 0x33, 0x61, 0x62, 0x63] {
                for mask in 0..16 {
                    let modifiers = Modifiers {
                        control: mask & 1 != 0,
                        shift: mask & 2 != 0,
                        alt: mask & 4 != 0,
                        meta: mask & 8 != 0,
                    };
                    assert_eq!(
                        writing_shortcut(key, modifiers, shortcuts).is_some(),
                        matches!(key, 0x31..=0x33) && mask == 3
                    );
                }
            }
            for key in [0x30, 0x33, 0x61, 0x62, 0x70] {
                assert!(writing_shortcut(key, Modifiers::CONTROL, shortcuts).is_none());
            }
            assert_eq!(
                writing_shortcut(0x33, Modifiers::CONTROL.with_shift(), shortcuts),
                Some(crate::writing::Task::expand())
            );
            assert!(writing_shortcut(
                0x33,
                Modifiers::CONTROL.with_shift(),
                crate::settings::WritingShortcuts {
                    expand: None,
                    ..shortcuts
                },
            )
            .is_none());
        }

        #[test]
        fn writing_modifier_gesture_orders_cancellation_and_binding() {
            let shortcuts = legacy_writing_shortcuts();
            let binding = (1, 2, 3, 4);
            for down in [[1, 2], [2, 1]] {
                for up in [[1, 2], [2, 1]] {
                    let mut gesture = WritingGesture::default();
                    gesture.down(down[0], false, false, binding, shortcuts);
                    gesture.down(down[1], false, false, binding, shortcuts);
                    assert!(gesture.up(up[0], Some(binding)).is_none());
                    assert_eq!(
                        gesture.up(up[1], Some(binding)),
                        Some(crate::writing::Task::draft())
                    );
                    assert!(gesture.up(up[1], Some(binding)).is_none());
                }
            }
            for reason in 0..6 {
                let mut gesture = WritingGesture::default();
                gesture.down(1, false, reason == 0, binding, shortcuts);
                gesture.down(2, reason == 1, reason == 2, binding, shortcuts);
                if reason == 3 {
                    gesture.down(0, false, false, binding, shortcuts);
                }
                if reason == 4 {
                    gesture.down(2, true, false, binding, shortcuts);
                }
                let release_binding = if reason == 5 {
                    Some((1, 2, 5, 4))
                } else {
                    Some(binding)
                };
                assert!(gesture.up(1, release_binding).is_none());
                assert!(gesture.up(2, release_binding).is_none());
            }
            let mut gesture = WritingGesture::default();
            gesture.down(1, false, false, binding, shortcuts);
            gesture.down(2, false, false, (2, 2, 3, 4), shortcuts);
            assert!(gesture.up(1, Some(binding)).is_none());
            assert!(gesture.up(2, Some(binding)).is_none());
            let mut gesture = WritingGesture::default();
            gesture.down(1, false, false, binding, shortcuts);
            gesture.down(2, false, false, binding, shortcuts);
            assert!(gesture.up(1, Some((1, 2, 3, 5))).is_none());
            assert!(gesture.up(2, Some(binding)).is_none());
            let mut gesture = WritingGesture::default();
            gesture.down(1, false, false, binding, shortcuts);
            gesture.down(2, false, false, binding, shortcuts);
            assert!(gesture.up(1, Some(binding)).is_none());
            gesture.down(1, false, false, binding, shortcuts);
            assert!(gesture.up(1, Some(binding)).is_none());
            assert!(gesture.up(2, Some(binding)).is_none());
        }

        fn legacy_writing_shortcuts() -> crate::settings::WritingShortcuts {
            crate::settings::WritingShortcuts {
                draft: crate::settings::WritingShortcut::new(0, 3),
                polish: crate::settings::WritingShortcut::new(0x20, 1),
                expand: None,
            }
        }

        #[test]
        fn writing_modifier_snapshot_rejects_preheld_altgr_and_aliases() {
            let mut keys = [0u8; 256];
            keys[0x11] = 0x80;
            assert!(!writing_keyboard_unsafe(&keys, 0, 1, 0x11, LPARAM(0)));
            keys[0x12] = 0x80;
            assert!(writing_keyboard_unsafe(&keys, 0, 1, 0x11, LPARAM(0)));
            assert!(!writing_keyboard_unsafe(&keys, 1, 2, 0x12, LPARAM(0)));
            for key in [0x41, 0xa5] {
                keys[key] = 0x80;
                assert!(writing_keyboard_unsafe(&keys, 1, 2, 0x12, LPARAM(0)));
                keys[key] = 0;
            }
            assert!(writing_keyboard_unsafe(&keys, 1, 2, 0x12, LPARAM(1 << 24)));
            keys[0xa2] = 0x80;
            keys[0xa3] = 0x80;
            assert!(writing_keyboard_unsafe(&keys, 1, 2, 0x12, LPARAM(0)));
        }

        #[test]
        fn writing_shortcut_custom_modifier_masks_are_exact() {
            use crate::settings::{WritingShortcut, WritingShortcuts};
            for mask in 1..16 {
                let shortcuts = WritingShortcuts {
                    draft: WritingShortcut::new(0x41, mask),
                    polish: WritingShortcut::new(0x7b, mask),
                    expand: None,
                };
                for actual in 0..16 {
                    let modifiers = Modifiers {
                        control: actual & 1 != 0,
                        alt: actual & 2 != 0,
                        shift: actual & 4 != 0,
                        meta: actual & 8 != 0,
                    };
                    assert_eq!(
                        writing_shortcut(0x41, modifiers, shortcuts).is_some(),
                        actual == mask
                    );
                    assert_eq!(
                        writing_shortcut(0x7b, modifiers, shortcuts).is_some(),
                        actual == mask
                    );
                }
            }
        }

        #[test]
        #[ignore = "owned HWND and isolated Store; FLOWER_CONSENT_TEST_DIR required"]
        fn native_writing_online_gate_launch_and_focus_recovery() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let dir =
                std::path::PathBuf::from(std::env::var_os("FLOWER_CONSENT_TEST_DIR").unwrap());
            let store = crate::settings::SettingsStore::new(dir.join("writing-online-launch.json"));
            struct ResetStore;
            impl Drop for ResetStore {
                fn drop(&mut self) {
                    WRITING_TEST_STORE.with(|s| *s.borrow_mut() = None);
                }
            }
            let _reset = ResetStore;
            WRITING_TEST_STORE.with(|s| *s.borrow_mut() = Some(store.clone()));
            let token = shared.borrow().as_ref().unwrap().token;
            let mut settings = Settings {
                online_ai_enabled: true,
                writing_shortcuts: legacy_writing_shortcuts(),
                ..Settings::default()
            };
            // Draft needs no model: this fixture cannot accidentally send.
            settings.model_api.active_id = None;
            store.save(&settings).unwrap();
            // Keep the already-active snapshot opted out, as in a browser that
            // was focused before the user saved the checkbox in settings.
            let mut activation_settings = settings.clone();
            activation_settings.online_ai_enabled = false;
            shared.borrow_mut().as_mut().unwrap().settings = activation_settings;
            let down = |vk, mods| {
                let _keys = LocalKeyboard::set(mods);
                let held = shared.borrow().as_ref().unwrap().writing_gesture.held;
                for _ in 0..2 {
                    let _ = unsafe { sink.OnTestKeyDown(&host.context, WPARAM(vk), LPARAM(1)) }
                        .unwrap();
                }
                assert_eq!(shared.borrow().as_ref().unwrap().writing_gesture.held, held);
                assert!(!unsafe {
                    legacy_trace_key_down(&shared, &sink, &host.context, WPARAM(vk), LPARAM(1))
                }
                .unwrap()
                .as_bool());
            };
            let up = |vk, mods| {
                let _keys = LocalKeyboard::set(mods);
                let held = shared.borrow().as_ref().unwrap().writing_gesture.held;
                let lp = LPARAM(0xc0000001u32 as isize);
                for _ in 0..2 {
                    let _ = unsafe { sink.OnTestKeyUp(&host.context, WPARAM(vk), lp) }.unwrap();
                }
                assert_eq!(shared.borrow().as_ref().unwrap().writing_gesture.held, held);
                assert!(!unsafe {
                    legacy_trace_key_up(&shared, &sink, &host.context, WPARAM(vk), lp)
                }
                .unwrap()
                .as_bool());
            };
            let both = Modifiers {
                control: true,
                alt: true,
                shift: false,
                meta: false,
            };
            let alt = Modifiers {
                control: false,
                alt: true,
                shift: false,
                meta: false,
            };
            for reverse in [false, true] {
                let (first, second, first_mod, remaining) = if reverse {
                    (0xa4, 0xa2, alt, Modifiers::CONTROL)
                } else {
                    (0x11, 0x12, Modifiers::CONTROL, alt)
                };
                WRITING_CAPTURE_CALLS.with(|c| c.set(0));
                down(first, first_mod);
                down(second, both);
                up(first, remaining);
                assert!(!WRITING_PANELS.with(|p| p.borrow().contains_key(&token)));
                up(second, Modifiers::NONE);
                WRITING_PANELS.with(|p| {
                    let p = p.borrow();
                    let panel = &p[&token];
                    assert!(panel.window.is_open());
                    assert!(unsafe {
                        windows::Win32::UI::WindowsAndMessaging::IsWindow(panel.window.hwnd())
                    }
                    .as_bool());
                });
                WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 1));
                close_writing_panel(token);
            }
            down(0x11, Modifiers::CONTROL);
            down(0x12, both);
            unsafe { sink.OnSetFocus(FALSE) }.unwrap();
            unsafe { sink.OnSetFocus(TRUE) }.unwrap();
            assert_eq!(shared.borrow().as_ref().unwrap().writing_gesture.held, 0);
            up(0xa2, alt);
            up(0xa4, Modifiers::NONE);
            assert!(!WRITING_PANELS.with(|p| p.borrow().contains_key(&token)));
            down(0xa2, Modifiers::CONTROL);
            down(0xa4, both);
            up(0x11, alt);
            up(0x12, Modifiers::NONE);
            assert!(WRITING_PANELS.with(|p| p.borrow()[&token].window.is_open()));
            close_writing_panel(token);
            // Lose both releases entirely; a new physical chord must recover.
            down(0x11, Modifiers::CONTROL);
            down(0x12, both);
            unsafe { sink.OnSetFocus(FALSE) }.unwrap();
            unsafe { sink.OnSetFocus(TRUE) }.unwrap();
            down(0xa4, alt);
            down(0xa2, both);
            up(0x12, Modifiers::CONTROL);
            up(0x11, Modifiers::NONE);
            assert!(WRITING_PANELS.with(|p| p.borrow()[&token].window.is_open()));
            close_writing_panel(token);
            settings.online_ai_enabled = false;
            store.save(&settings).unwrap();
            WRITING_CAPTURE_CALLS.with(|c| c.set(0));
            WRITING_NOTICES.with(|n| n.borrow_mut().clear());
            down(0x11, Modifiers::CONTROL);
            down(0x12, both);
            up(0x11, alt);
            up(0x12, Modifiers::NONE);
            WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 0));
            assert!(!WRITING_PANELS.with(|p| p.borrow().contains_key(&token)));
            WRITING_NOTICES.with(|n| {
                assert_eq!(
                    n.borrow().last().unwrap(),
                    &crate::writing::WritingError::OnlineDisabled.to_string()
                )
            });
        }

        #[test]
        fn native_writing_modifier_prediction_release_and_stale_focus() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .writing_shortcuts = legacy_writing_shortcuts();
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let _keys = LocalKeyboard::set(Modifiers::NONE);
            send_key(&sink, &host.context, b'N');
            send_key(&sink, &host.context, b'I');
            let before = read_document(&host, None);
            let key = context_key(&host.context);
            let pending = shared.borrow().as_ref().unwrap().contexts[&key]
                .router
                .pending_input()
                .to_owned();
            WRITING_CAPTURE_CALLS.with(|calls| calls.set(0));
            for cancel in 0..5 {
                WRITING_NOTICES.with(|n| n.borrow_mut().clear());
                shared.borrow_mut().as_mut().unwrap().writing_gesture = WritingGesture::default();
                for (vk, mods) in [
                    (0x11, Modifiers::CONTROL),
                    (
                        0x12,
                        Modifiers {
                            control: true,
                            alt: true,
                            shift: false,
                            meta: false,
                        },
                    ),
                ] {
                    let _keys = LocalKeyboard::set(mods);
                    let held = shared.borrow().as_ref().unwrap().writing_gesture.held;
                    for _ in 0..3 {
                        assert!(unsafe {
                            sink.OnTestKeyDown(&host.context, WPARAM(vk), LPARAM(0))
                        }
                        .unwrap()
                        .as_bool());
                    }
                    assert_eq!(shared.borrow().as_ref().unwrap().writing_gesture.held, held);
                    assert!(!unsafe {
                        legacy_trace_key_down(&shared, &sink, &host.context, WPARAM(vk), LPARAM(0))
                    }
                    .unwrap()
                    .as_bool());
                }
                let both = Modifiers {
                    control: true,
                    alt: true,
                    shift: false,
                    meta: false,
                };
                {
                    let _keys = LocalKeyboard::set(both);
                    if cancel == 1 {
                        assert!(!unsafe {
                            legacy_trace_key_down(
                                &shared,
                                &sink,
                                &host.context,
                                WPARAM(0x58),
                                LPARAM(0),
                            )
                        }
                        .unwrap()
                        .as_bool());
                    } else if cancel == 2 {
                        let active = shared.borrow_mut();
                        let active = active.as_ref().unwrap();
                        // Focus away and back has no net context identity change.
                        active
                            .context_generation
                            .set(active.context_generation.get().wrapping_add(2));
                    } else if cancel == 3 {
                        assert!(!unsafe {
                            legacy_trace_key_down(
                                &shared,
                                &sink,
                                &host.context,
                                WPARAM(0x12),
                                LPARAM(1 << 30),
                            )
                        }
                        .unwrap()
                        .as_bool());
                    } else if cancel == 4 {
                        // This manual fixture never advised a key sink. The
                        // real method may report Unadvise failure, but must
                        // still invalidate all pending shortcut work.
                        let _ = unsafe { service.Deactivate() };
                    }
                }
                for (vk, mods) in [
                    (
                        0x11,
                        Modifiers {
                            control: false,
                            alt: true,
                            shift: false,
                            meta: false,
                        },
                    ),
                    (0x12, Modifiers::NONE),
                ] {
                    let _keys = LocalKeyboard::set(mods);
                    if cancel != 4 {
                        let held = shared.borrow().as_ref().unwrap().writing_gesture.held;
                        let predicted =
                            unsafe { sink.OnTestKeyUp(&host.context, WPARAM(vk), LPARAM(0)) }
                                .unwrap();
                        for _ in 0..3 {
                            assert_eq!(
                                unsafe { sink.OnTestKeyUp(&host.context, WPARAM(vk), LPARAM(0)) }
                                    .unwrap(),
                                predicted
                            );
                        }
                        assert_eq!(shared.borrow().as_ref().unwrap().writing_gesture.held, held);
                    }
                    assert!(!unsafe {
                        legacy_trace_key_up(&shared, &sink, &host.context, WPARAM(vk), LPARAM(0))
                    }
                    .unwrap()
                    .as_bool());
                }
                WRITING_NOTICES.with(|n| assert_eq!(n.borrow().len(), usize::from(cancel == 0)));
                WRITING_CAPTURE_CALLS.with(|calls| assert_eq!(calls.get(), 0));
                if cancel != 4 {
                    assert_eq!(read_document(&host, None), before);
                    assert_eq!(
                        shared.borrow().as_ref().unwrap().contexts[&key]
                            .router
                            .pending_input(),
                        pending
                    );
                }
            }
        }

        #[test]
        fn native_writing_default_draft_prediction_launch_repeat_and_disabled() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let _settings = isolated_writing_settings(&shared);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let token = shared.borrow().as_ref().unwrap().token;
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .model_api
                .active_id = None;
            let store = writing_settings_store().unwrap();
            store
                .save(&shared.borrow().as_ref().unwrap().settings)
                .unwrap();
            WRITING_CAPTURE_CALLS.with(|c| c.set(0));
            for modifiers in [
                Modifiers::CONTROL,
                Modifiers::CONTROL.with_shift().with_alt(),
            ] {
                let _keys = LocalKeyboard::set(modifiers);
                assert!(
                    !unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x31), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
                assert!(
                    !unsafe { sink.OnKeyDown(&host.context, WPARAM(0x31), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
            for _ in 0..3 {
                assert!(
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x31), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 0));
            assert!(!WRITING_PANELS.with(|p| p.borrow().contains_key(&token)));
            assert!(
                unsafe { sink.OnKeyDown(&host.context, WPARAM(0x31), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 1));
            assert!(WRITING_PANELS.with(|p| p.borrow()[&token].window.is_open()));
            assert!(
                unsafe { sink.OnKeyDown(&host.context, WPARAM(0x31), LPARAM(1 << 30)) }
                    .unwrap()
                    .as_bool()
            );
            WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 1));
            close_writing_panel(token);
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .online_ai_enabled = false;
            store
                .save(&shared.borrow().as_ref().unwrap().settings)
                .unwrap();
            WRITING_CAPTURE_CALLS.with(|c| c.set(0));
            // Closing a native panel can leave TSF focused on another document.
            let other = unsafe { host.manager.CreateDocumentMgr() }.unwrap();
            unsafe { host.manager.SetFocus(&other) }.unwrap();
            {
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                assert!(
                    !unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x31), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            // Each attempt represents a new shortcut in the original editor.
            for digit in [0x31, 0x32] {
                unsafe { host.manager.SetFocus(&host.document) }.unwrap();
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                assert!(
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(digit), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
                assert!(
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(digit), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 0));
            assert!(!WRITING_PANELS.with(|p| p.borrow().contains_key(&token)));
            assert!(POLISH_POPUPS.with(|p| p.borrow().is_empty()));
        }

        #[test]
        fn native_writing_default_polish_prediction_and_missing_model_capture_nothing() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .model_api
                .active_id = None;
            if let Some(store) = writing_settings_store() {
                store
                    .save(&shared.borrow().as_ref().unwrap().settings)
                    .unwrap();
            }
            assert!(
                shared
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .settings
                    .online_polish
                    .enabled
            );
            let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
            WRITING_CAPTURE_CALLS.with(|calls| calls.set(0));
            WRITING_NOTICES.with(|n| n.borrow_mut().clear());
            for _ in 0..3 {
                assert!(
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x32), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            WRITING_NOTICES.with(|n| assert!(n.borrow().is_empty()));
            assert!(
                unsafe { sink.OnKeyDown(&host.context, WPARAM(0x32), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(
                unsafe { sink.OnKeyDown(&host.context, WPARAM(0x32), LPARAM(1 << 30)) }
                    .unwrap()
                    .as_bool()
            );
            WRITING_NOTICES.with(|n| assert_eq!(n.borrow().len(), 1));
            WRITING_CAPTURE_CALLS.with(|calls| assert_eq!(calls.get(), 0));
            assert!(POLISH_POPUPS.with(|p| p.borrow().is_empty()));
            assert!(WRITING_PANELS.with(|p| p.borrow().is_empty()));
        }

        #[test]
        fn writing_shortcut_custom_keys_and_collisions() {
            use crate::settings::{WritingShortcut, WritingShortcuts};
            let modifiers = Modifiers {
                control: true,
                shift: true,
                alt: false,
                meta: false,
            };
            let shortcuts = WritingShortcuts {
                draft: WritingShortcut::new(0x41, 5),
                polish: WritingShortcut::new(0x7b, 5),
                expand: None,
            };
            assert_eq!(
                writing_shortcut(0x41, modifiers, shortcuts),
                Some(crate::writing::Task::draft())
            );
            assert_eq!(
                writing_shortcut(0x7b, modifiers, shortcuts),
                Some(crate::writing::Task::polish())
            );
            for key in [0x31, 0x32, 0x46, 0x61, 0x62] {
                assert!(writing_shortcut(key, modifiers, shortcuts).is_none());
            }
            for invalid in [
                WritingShortcuts {
                    polish: shortcuts.draft,
                    ..shortcuts
                },
                WritingShortcuts {
                    draft: WritingShortcut::new(0x46, 5),
                    ..shortcuts
                },
                WritingShortcuts {
                    draft: WritingShortcut::new(0x1b, 5),
                    ..shortcuts
                },
            ] {
                for key in [0x41, 0x46, 0x1b, 0x7b] {
                    assert!(writing_shortcut(key, modifiers, invalid).is_none());
                }
            }
        }

        #[implement(ITfEditSession)]
        struct WritingFixtureEdit {
            context: ITfContext,
            text: Option<String>,
            select_all: bool,
        }

        impl ITfEditSession_Impl for WritingFixtureEdit_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                unsafe {
                    let range = self.context.GetStart(cookie)?;
                    let end = self.context.GetEnd(cookie)?;
                    range.ShiftEndToRange(cookie, &end, TF_ANCHOR_END)?;
                    if let Some(text) = &self.text {
                        range.SetText(cookie, 0, &text.encode_utf16().collect::<Vec<_>>())?;
                    }
                    if !self.select_all {
                        range.Collapse(cookie, TF_ANCHOR_END)?;
                    }
                    let mut selection = [TF_SELECTION {
                        range: std::mem::ManuallyDrop::new(Some(range)),
                        style: TF_SELECTIONSTYLE {
                            ase: TF_AE_NONE,
                            fInterimChar: FALSE,
                        },
                    }];
                    let result = self.context.SetSelection(cookie, &selection);
                    std::mem::ManuallyDrop::drop(&mut selection[0].range);
                    result
                }
            }
        }

        fn writing_fixture_edit(host: &NativeDocument, text: Option<&str>, select_all: bool) {
            let session: ITfEditSession = WritingFixtureEdit {
                context: host.context.clone(),
                text: text.map(str::to_owned),
                select_all,
            }
            .into();
            unsafe {
                host.context
                    .RequestEditSession(host.client, &session, TF_ES_SYNC | TF_ES_READWRITE)
            }
            .unwrap()
            .ok()
            .unwrap();
        }

        fn writing_fixture_capture(
            host: &NativeDocument,
            task: crate::writing::Task,
        ) -> Option<CapturedWritingRange> {
            let result = Rc::new(RefCell::new(None));
            let failure = Rc::new(Cell::new(CaptureFailure::Session));
            let session: ITfEditSession = WritingCapture {
                compatible: true,
                require_wps_caret: false,
                context: host.context.clone(),
                task,
                result: Rc::clone(&result),
                failure: Rc::clone(&failure),
            }
            .into();
            let _ = unsafe {
                host.context
                    .RequestEditSession(host.client, &session, TF_ES_SYNC | TF_ES_READ)
            };
            let captured = result.borrow_mut().take();
            captured
        }

        #[implement(ITfEditSession)]
        struct OfficeSelectionProbe(ITfContext);

        impl ITfEditSession_Impl for OfficeSelectionProbe_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                use windows::Win32::UI::TextServices::TS_SS_DISJOINTSEL;
                let (default, style) = writing_selection(&self.0, cookie)?;
                for case in [
                    RangeScopeCase::Safe,
                    RangeScopeCase::TailSensitive(61),
                    RangeScopeCase::Gap,
                    RangeScopeCase::MissingTail,
                    RangeScopeCase::NoSegments,
                    RangeScopeCase::Undeclared,
                    RangeScopeCase::Empty,
                    RangeScopeCase::FailValue,
                    RangeScopeCase::FailEnum,
                ] {
                    let queries = Rc::new(RefCell::new(Vec::new()));
                    let property = RangeScopeProperty {
                        context: self.0.clone(),
                        case,
                        queries: queries.clone(),
                        fail_whole: true,
                    }
                    .into();
                    let check = |compatible, verified| {
                        writing_scope_property(
                            &self.0,
                            cookie,
                            &default,
                            &property,
                            compatible,
                            || verified,
                        )
                    };
                    assert!(check(false, true).is_err());
                    assert!(check(true, false).is_err());
                    assert!(queries.borrow().is_empty());
                    let result = check(true, true);
                    if matches!(case, RangeScopeCase::Safe) {
                        assert!(result.is_ok());
                        assert_eq!(*queries.borrow(), vec![0, 1]);
                    } else if matches!(case, RangeScopeCase::TailSensitive(_)) {
                        assert!(matches!(
                            result,
                            Err(CaptureFailure::Scope(ScopeBlockReason::Sensitive))
                        ));
                    } else {
                        assert!(
                            matches!(result, Err(CaptureFailure::ScopeValue(_))),
                            "{case:?}"
                        );
                    }
                }
                let caret = unsafe { default.Clone()? };
                unsafe { caret.Collapse(cookie, TF_ANCHOR_END)? };
                for (flags, compatible, office, expected) in [
                    (0, true, true, "合成正文"),
                    (0, false, true, ""),
                    (0, true, false, ""),
                    (TS_SS_DISJOINTSEL, true, true, ""),
                ] {
                    let (actual, _) = resolve_writing_selection(
                        &self.0,
                        cookie,
                        (caret.clone(), style),
                        flags,
                        compatible,
                        || office,
                    )?;
                    assert_eq!(writing_range_text(&actual, cookie)?, expected);
                }
                let mut interim = style;
                interim.fInterimChar = TRUE;
                assert!(resolve_writing_selection(
                    &self.0,
                    cookie,
                    (caret, interim),
                    0,
                    true,
                    || panic!()
                )
                .is_err());
                Ok(())
            }
        }

        #[test]
        fn native_writing_capture_office_default_selection_after_indexed_caret() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            writing_fixture_edit(&host, Some("合成正文"), true);
            let session: ITfEditSession = OfficeSelectionProbe(host.context.clone()).into();
            unsafe {
                host.context
                    .RequestEditSession(host.client, &session, TF_ES_SYNC | TF_ES_READ)
            }
            .unwrap()
            .ok()
            .unwrap();
        }

        #[test]
        fn native_writing_capture_privacy_bounds_and_observer() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for scope in [None, Some(31), Some(61), Some(999), Some(0)] {
                let value = scope
                    .map(|s| {
                        let object: IUnknown = TestScope(vec![s]).into();
                        VARIANT::from(object)
                    })
                    .unwrap_or_default();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(value),
                    calls: Rc::new(Cell::new(0)),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                writing_fixture_edit(&host, Some("选中文字🙂"), true);
                // Draft never treats the selected text as an implicit prompt.
                assert!(writing_fixture_capture(&host, crate::writing::Task::draft()).is_none());
                for task in [
                    crate::writing::Task::polish(),
                    crate::writing::Task::expand(),
                ] {
                    let captured = writing_fixture_capture(&host, task);
                    assert_eq!(captured.is_some(), scope == Some(0), "{task:?}");
                    if let Some((_, _, text)) = captured {
                        assert_eq!(text, "选中文字🙂");
                    }
                }
                if scope != Some(0) {
                    continue;
                }
                writing_fixture_edit(&host, Some(" \t　\r"), true);
                assert!(writing_fixture_capture(&host, crate::writing::Task::polish()).is_none());
                writing_fixture_edit(&host, Some(&"🙂".repeat(500)), true);
                assert_eq!(
                    writing_fixture_capture(&host, crate::writing::Task::polish())
                        .unwrap()
                        .2
                        .chars()
                        .count(),
                    500
                );
                writing_fixture_edit(&host, Some(&"字".repeat(501)), true);
                assert!(writing_fixture_capture(&host, crate::writing::Task::polish()).is_none());
                assert!(writing_fixture_capture(&host, crate::writing::Task::expand()).is_none());
                writing_fixture_edit(&host, None, false);
                assert!(writing_fixture_capture(&host, crate::writing::Task::expand()).is_none());
                assert_eq!(
                    writing_fixture_capture(&host, crate::writing::Task::draft())
                        .unwrap()
                        .2,
                    ""
                );
                let invalid = Rc::new(Cell::new(false));
                let observation =
                    WritingObservation::connect(&host.context, Rc::clone(&invalid)).unwrap();
                assert!(!invalid.get());
                writing_fixture_edit(&host, None, true);
                assert!(
                    invalid.get(),
                    "selection-only editing permanently invalidates"
                );
                writing_fixture_edit(&host, None, false);
                assert!(
                    invalid.get(),
                    "restoring selection cannot restore authority"
                );
                drop(observation);
                let invalid = Rc::new(Cell::new(false));
                let _observation =
                    WritingObservation::connect(&host.context, Rc::clone(&invalid)).unwrap();
                let original = read_document(&host, None);
                writing_fixture_edit(&host, Some("更改"), false);
                assert!(invalid.get(), "text editing invalidates");
                writing_fixture_edit(&host, Some(&original), false);
                assert!(invalid.get(), "restoring text cannot restore authority");
            }
        }

        #[test]
        fn writing_selection_rejects_multiple_missing_and_failed_results() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let scope: IUnknown = TestScope(vec![0]).into();
            let owner: IUnknown = ScopeOwner {
                value: RefCell::new(VARIANT::from(scope)),
                calls: Rc::new(Cell::new(0)),
                fail: false,
            }
            .into();
            let host = NativeDocument::with_owner(Some(&owner)).unwrap();
            let range = writing_fixture_capture(&host, crate::writing::Task::draft())
                .unwrap()
                .0;
            for (fetched, failed, populated, allowed) in [
                (0, false, 0, false),
                (1, false, 1, true),
                (1, false, 2, false), // contradictory reply, reject both ranges
                (2, false, 2, false),
                (3, false, 2, false),
                (1, true, 1, false),
                (1, false, 0, false),
            ] {
                let mut selections = [TF_SELECTION::default(), TF_SELECTION::default()];
                for selection in selections.iter_mut().take(populated) {
                    selection.range = std::mem::ManuallyDrop::new(Some(range.clone()));
                }
                let result = single_writing_selection(
                    selections,
                    fetched,
                    if failed {
                        Err(E_UNEXPECTED.into())
                    } else {
                        Ok(())
                    },
                );
                assert_eq!(result.is_ok(), allowed);
            }
        }

        #[test]
        fn polish_request_uses_captured_style_and_script_without_settings_io() {
            use crate::writing::{PolishStyle, Task};
            use crate::ChineseScript::{Simplified, Traditional};
            for style in [
                PolishStyle::Fluent,
                PolishStyle::Formal,
                PolishStyle::Concise,
            ] {
                for active in [Simplified, Traditional] {
                    for script in [None, Some(Simplified), Some(Traditional)] {
                        let mut options = crate::settings::OnlinePolishSettings {
                            enabled: true,
                            style,
                            script,
                        };
                        let request = polish_request(&options, active, "合成原文".into());
                        options.style = PolishStyle::Fluent;
                        options.script = None;
                        options.enabled = false;
                        assert_eq!(options.style, PolishStyle::Fluent);
                        assert_eq!(options.script, None);
                        assert!(!options.enabled);
                        assert_eq!(request.task, Task::Polish { style });
                        assert_eq!(request.script, script.unwrap_or(active));
                        assert_eq!(request.input, "合成原文");
                    }
                }
            }
        }

        #[test]
        #[ignore = "owned nonactivating HWND and isolated TSF; no worker/network/global keys"]
        fn native_polish_owned_single_task_escape_and_deactivation() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let token = shared.borrow().as_ref().unwrap().token;
            // These are explicit custom chords, not the Ctrl+Alt/Ctrl+Space defaults.
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .writing_shortcuts = crate::settings::WritingShortcuts {
                draft: crate::settings::WritingShortcut::new(0x31, 5),
                polish: crate::settings::WritingShortcut::new(0x32, 5),
                expand: None,
            };
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .online_polish
                .enabled = true;
            let _cleanup = WritingPanelCleanup(token);
            let make_popup = || {
                crate::platform::polish_ui::open_test_popup(
                    crate::writing::WritingRequest {
                        id: 1,
                        task: crate::writing::Task::polish(),
                        script: crate::ChineseScript::Simplified,
                        input: "合成选区".into(),
                    },
                    RECT {
                        left: 100,
                        top: 100,
                        right: 101,
                        bottom: 120,
                    },
                    Box::new(|_| panic!("navigation must never apply")),
                    Box::new(|| true),
                )
                .unwrap()
            };
            let window = make_popup();
            let hwnd = window.hwnd();
            POLISH_POPUPS.with(|p| {
                p.borrow_mut().insert(
                    token,
                    ThreadPolishPopup {
                        window,
                        key: context_key(&host.context),
                        _registration: ObjectRegistration::new(),
                    },
                )
            });
            WRITING_CAPTURE_CALLS.with(|calls| calls.set(0));
            open_polish_popup(&shared, &host.context);
            open_writing_panel(&shared, &host.context, crate::writing::Task::draft());
            assert!(WRITING_PANELS.with(|p| p.borrow().is_empty()));
            assert_eq!(
                POLISH_POPUPS.with(|p| p.borrow()[&token].window.hwnd()),
                hwnd
            );
            WRITING_CAPTURE_CALLS.with(|calls| assert_eq!(calls.get(), 0));
            {
                let _ctrl = LocalKeyboard::set(Modifiers {
                    control: true,
                    shift: true,
                    alt: false,
                    meta: false,
                });
                for digit in [0x31, 0x32] {
                    assert!(unsafe {
                        sink.OnKeyDown(&host.context, WPARAM(digit), LPARAM(1 << 30))
                    }
                    .unwrap()
                    .as_bool());
                }
            }
            let _keys = LocalKeyboard::set(Modifiers::NONE);
            assert!(
                unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x1b), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(polish_popup_open(token), "prediction must not close");
            assert!(
                unsafe { sink.OnKeyDown(&host.context, WPARAM(0x1b), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(!polish_popup_open(token));
            assert!(!unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(hwnd) }.as_bool());
            let window = make_popup();
            let hwnd = window.hwnd();
            POLISH_POPUPS.with(|p| {
                p.borrow_mut().insert(
                    token,
                    ThreadPolishPopup {
                        window,
                        key: context_key(&host.context),
                        _registration: ObjectRegistration::new(),
                    },
                )
            });
            let _ = unsafe { service.Deactivate() };
            assert!(!polish_popup_open(token));
            assert!(!unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(hwnd) }.as_bool());
            WRITING_NOTICES.with(|n| n.borrow_mut().clear());
        }

        #[test]
        fn native_polish_disabled_never_captures_or_creates_a_task() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (_service, shared) = basic_service(&host);
            let _settings = isolated_writing_settings(&shared);
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .online_polish
                .enabled = false;
            assert!(
                !shared
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .settings
                    .online_polish
                    .enabled
            );
            WRITING_CAPTURE_CALLS.with(|calls| calls.set(0));
            WRITING_NOTICES.with(|n| n.borrow_mut().clear());
            for _ in 0..2 {
                open_polish_popup(&shared, &host.context);
            }
            WRITING_CAPTURE_CALLS.with(|calls| assert_eq!(calls.get(), 0));
            assert!(POLISH_POPUPS.with(|p| p.borrow().is_empty()));
            assert!(WRITING_PANELS.with(|p| p.borrow().is_empty()));
            WRITING_NOTICES.with(|n| {
                let notices = n.borrow_mut().drain(..).collect::<Vec<_>>();
                assert_eq!(
                    notices,
                    vec![
                        "请先在设置中启用在线润色，保存后重新切换 Flower。";
                        2
                    ]
                );
            });
        }

        #[test]
        #[ignore = "isolated Store and owned TSF; FLOWER_CONSENT_TEST_DIR required"]
        fn native_polish_default_private_and_empty_read_no_body() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for (scope, empty) in [(31, false), (0, true)] {
                let object: IUnknown = TestScope(vec![scope]).into();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(object)),
                    calls: Rc::new(Cell::new(0)),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let (service, shared) = basic_service(&host);
                let sink: ITfKeyEventSink = service.cast().unwrap();
                writing_fixture_edit(&host, Some("合成选区"), !empty);
                let store = writing_settings_store().unwrap();
                let settings = shared.borrow().as_ref().unwrap().settings.clone();
                assert!(settings.online_ai_enabled && settings.online_polish.enabled);
                assert!(crate::writing::config::polish_authorized(
                    &store,
                    &settings.model_api.active().unwrap()
                ));
                WRITING_CAPTURE_CALLS.with(|c| c.set(0));
                WRITING_BODY_READS.with(|c| c.set(0));
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                assert!(
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x32), LPARAM(1)) }
                        .unwrap()
                        .as_bool()
                );
                WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 0));
                assert!(
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(0x32), LPARAM(1)) }
                        .unwrap()
                        .as_bool()
                );
                WRITING_NOTICES.with(|notices| {
                    let text = notices.borrow().last().unwrap().clone();
                    assert!(text.contains(if empty { "1–500" } else { "S10" }), "{text}");
                });
                // One read-only edit session is needed to check scope/selection;
                // neither private nor empty selection may reach GetText.
                WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 1));
                WRITING_BODY_READS.with(|c| assert_eq!(c.get(), 0));
                assert!(POLISH_POPUPS.with(|p| p.borrow().is_empty()));
                assert!(WRITING_PANELS.with(|p| p.borrow().is_empty()));
            }
        }

        #[test]
        #[ignore = "isolated Store; FLOWER_CONSENT_TEST_DIR required"]
        fn native_polish_model_authorization_mismatch_never_captures() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (_service, shared) = basic_service(&host);
            let dir =
                std::path::PathBuf::from(std::env::var_os("FLOWER_CONSENT_TEST_DIR").unwrap());
            let store = crate::settings::SettingsStore::new(dir.join("polish-snapshot.json"));
            let mut settings = crate::settings::Settings {
                online_ai_enabled: true,
                ..crate::settings::Settings::default()
            };
            settings.online_polish.enabled = true;
            shared.borrow_mut().as_mut().unwrap().settings = settings.clone();
            WRITING_CAPTURE_CALLS.with(|calls| calls.set(0));
            // Latest disabled, latest changed and newly reauthorized target all reject
            // the stale activation snapshot before any selection capture.
            for (enabled, model) in [
                (false, "GLM-4.7-Flash"),
                (false, "changed"),
                (true, "changed"),
            ] {
                settings.online_polish.enabled = enabled;
                settings.model_api.profiles[0].model = model.into();
                store.save(&settings).unwrap();
                open_polish_popup_with_store(&shared, &host.context, Some(&store));
            }
            open_polish_popup_with_store(&shared, &host.context, None);
            WRITING_CAPTURE_CALLS.with(|calls| assert_eq!(calls.get(), 0));
            assert!(POLISH_POPUPS.with(|p| p.borrow().is_empty()));
        }

        #[test]
        fn native_writing_key_prediction_repeat_and_composition_preserved() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let _settings = isolated_writing_settings(&shared);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let _keys = LocalKeyboard::set(Modifiers::NONE);
            send_key(&sink, &host.context, b'N');
            send_key(&sink, &host.context, b'I');
            let before = read_document(&host, None);
            let key = context_key(&host.context);
            let pending = shared.borrow().as_ref().unwrap().contexts[&key]
                .router
                .pending_input()
                .to_owned();
            let before_snapshot = format!(
                "{:?}",
                shared.borrow().as_ref().unwrap().contexts[&key]
                    .popup_model
                    .snapshot()
            );
            let before_router = format!(
                "{:?}",
                shared.borrow().as_ref().unwrap().contexts[&key].router
            );
            shared
                .borrow_mut()
                .as_mut()
                .unwrap()
                .settings
                .online_polish
                .enabled = true;
            for shortcuts in [
                crate::settings::WritingShortcuts {
                    draft: crate::settings::WritingShortcut::new(0x31, 5),
                    polish: crate::settings::WritingShortcut::new(0x32, 5),
                    expand: None,
                },
                crate::settings::WritingShortcuts {
                    draft: crate::settings::WritingShortcut::new(0x41, 5),
                    polish: crate::settings::WritingShortcut::new(0x7b, 5),
                    expand: None,
                },
            ] {
                shared
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .settings
                    .writing_shortcuts = shortcuts;
                for english in [false, true] {
                    shared.borrow_mut().as_mut().unwrap().english = english;
                    {
                        let _old = LocalKeyboard::set(Modifiers::CONTROL);
                        for digit in [0x31, 0x32] {
                            assert!(!unsafe {
                                sink.OnTestKeyDown(&host.context, WPARAM(digit), LPARAM(0))
                            }
                            .unwrap()
                            .as_bool());
                            assert!(!unsafe {
                                sink.OnKeyDown(&host.context, WPARAM(digit), LPARAM(0))
                            }
                            .unwrap()
                            .as_bool());
                        }
                    }
                    // Enter the chord only after the Ctrl-only negative cases.
                    // Do not nest an artificial Ctrl state inside a held Shift.
                    let _chord = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                    if shortcuts.draft.key != 0x31 {
                        for digit in [0x31, 0x32] {
                            assert!(!unsafe {
                                sink.OnTestKeyDown(&host.context, WPARAM(digit), LPARAM(0))
                            }
                            .unwrap()
                            .as_bool());
                            assert!(!unsafe {
                                sink.OnKeyDown(&host.context, WPARAM(digit), LPARAM(0))
                            }
                            .unwrap()
                            .as_bool());
                        }
                    }
                    for digit in [
                        usize::from(shortcuts.draft.key),
                        usize::from(shortcuts.polish.key),
                    ] {
                        for _ in 0..3 {
                            assert!(unsafe {
                                sink.OnTestKeyDown(&host.context, WPARAM(digit), LPARAM(0))
                            }
                            .unwrap()
                            .as_bool());
                        }
                        WRITING_NOTICES.with(|n| assert!(n.borrow().is_empty()));
                        assert!(
                            unsafe { sink.OnKeyDown(&host.context, WPARAM(digit), LPARAM(0)) }
                                .unwrap()
                                .as_bool()
                        );
                        WRITING_NOTICES.with(|n| {
                            assert_eq!(
                                n.borrow_mut().drain(..).collect::<Vec<_>>(),
                                [if digit == usize::from(shortcuts.draft.key) {
                                    "请先完成或取消当前拼音输入，再打开 AI 面板。"
                                } else {
                                    "请先完成或取消当前拼音输入，再润色所选文字。"
                                }]
                            );
                        });
                        assert!(unsafe {
                            sink.OnKeyDown(&host.context, WPARAM(digit), LPARAM(1 << 30))
                        }
                        .unwrap()
                        .as_bool());
                        assert!(WRITING_PANELS.with(|p| p.borrow().is_empty()));
                        assert_eq!(read_document(&host, None), before);
                        assert_eq!(
                            shared.borrow().as_ref().unwrap().contexts[&key]
                                .router
                                .pending_input(),
                            pending
                        );
                        assert_eq!(
                            format!(
                                "{:?}",
                                shared.borrow().as_ref().unwrap().contexts[&key]
                                    .popup_model
                                    .snapshot()
                            ),
                            before_snapshot
                        );
                        assert_eq!(
                            format!(
                                "{:?}",
                                shared.borrow().as_ref().unwrap().contexts[&key].router
                            ),
                            before_router
                        );
                    }
                }
            }
            assert!(
                writing_activation_valid(&shared, shared.borrow().as_ref().unwrap().token)
                    .is_none()
            );
        }

        #[test]
        #[ignore = "owned HWND/TSF and isolated Store; FLOWER_CONSENT_TEST_DIR required"]
        fn native_expansion_shortcut_selection_preview_and_safe_replace() {
            use crate::writing::Task;
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            // The fixture owns a real Edit control. With compatibility on,
            // an absent scope is allowed only on that verified native view.
            for (scope, selected, online, compatible, allowed) in [
                (Some(0), true, true, false, true),
                (None, true, true, false, false),
                (None, true, true, true, true),
                (Some(31), true, true, true, false),
                (Some(0), false, true, true, false),
                (Some(0), true, false, true, false),
            ] {
                let value = scope
                    .map(|value| {
                        let object: IUnknown = TestScope(vec![value]).into();
                        VARIANT::from(object)
                    })
                    .unwrap_or_default();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(value),
                    calls: Rc::new(Cell::new(0)),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let (service, shared) = basic_service(&host);
                let window = WritingHostWindow::new(&host);
                writing_fixture_edit(&host, Some("原文🙂"), selected);
                let token = shared.borrow().as_ref().unwrap().token;
                let _cleanup = WritingPanelCleanup(token);
                {
                    let mut state = shared.borrow_mut();
                    let active = state.as_mut().unwrap();
                    active.settings.online_ai_enabled = online;
                    active.settings.ai_undeclared_scope_compatibility = compatible;
                    // Expansion is independently confirmed, not Polish opt-in.
                    active.settings.online_polish.enabled = false;
                    active.settings.model_api.active_id = None;
                }
                writing_settings_store()
                    .unwrap()
                    .save(&shared.borrow().as_ref().unwrap().settings)
                    .unwrap();
                let sink: ITfKeyEventSink = service.cast().unwrap();
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                WRITING_CAPTURE_CALLS.with(|c| c.set(0));
                WRITING_BODY_READS.with(|c| c.set(0));
                for _ in 0..3 {
                    assert!(
                        unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x33), LPARAM(0)) }
                            .unwrap()
                            .as_bool()
                    );
                }
                WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 0));
                assert!(
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(0x33), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
                writing_pump_owned_messages();
                let panel = WRITING_PANELS
                    .with(|panels| panels.borrow().get(&token).map(|p| p.window.hwnd()));
                assert_eq!(
                    panel.is_some(),
                    allowed,
                    "{scope:?}, selected={selected}, online={online}, compatible={compatible}"
                );
                if !allowed {
                    WRITING_BODY_READS.with(|c| assert_eq!(c.get(), 0));
                    assert_eq!(read_document(&host, None), "原文🙂");
                    continue;
                }
                let binding = LAST_WRITING_BINDING
                    .with(|b| b.borrow().as_ref().unwrap().upgrade())
                    .unwrap();
                assert_eq!(binding.original, "原文🙂");
                assert!(matches!(binding.task, Task::Expand { .. }));
                WRITING_BODY_READS.with(|c| assert_eq!(c.get(), 1));
                let _ = unsafe { sink.OnKeyDown(&host.context, WPARAM(0x33), LPARAM(1 << 30)) }
                    .unwrap();
                WRITING_CAPTURE_CALLS.with(|c| assert_eq!(c.get(), 1));
                assert_eq!(read_document(&host, None), "原文🙂");
                let output = "文".repeat(801);
                assert!(
                    !binding.invalid.get(),
                    "viewing the preview must not revoke the selection"
                );
                assert!(!binding.used.get());
                assert_eq!(
                    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() },
                    panel.unwrap(),
                    "preview in foreground"
                );
                assert!(writing_windows_match(&binding));
                assert!(writing_activation_valid(&shared, token).is_some());
                apply_writing_binding(
                    Rc::clone(&binding),
                    &Rc::downgrade(&shared),
                    panel.unwrap(),
                    &output,
                )
                .unwrap();
                assert!(binding.used.get());
                assert_eq!(read_document(&host, None), output);
                assert_eq!(
                    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() },
                    window.control
                );
                assert!(apply_writing_binding(
                    binding,
                    &Rc::downgrade(&shared),
                    panel.unwrap(),
                    "不应再写",
                )
                .is_err());
            }
        }

        #[test]
        fn native_expansion_write_budget_is_checked_before_changing_the_document() {
            use crate::writing::Task;
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for (task, length, allowed) in [
                (Task::draft(), 800, true),
                (Task::draft(), 801, false),
                (Task::polish(), 800, true),
                (Task::polish(), 801, false),
                (Task::expand(), 801, true),
                (Task::expand(), 2400, true),
                (Task::expand(), 2401, false),
                (Task::expand(), 2, false),
            ] {
                let scope: IUnknown = TestScope(vec![0]).into();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    calls: Rc::new(Cell::new(0)),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let (_service, shared) = basic_service(&host);
                let selected = !matches!(task, Task::Draft { .. });
                let source = if selected { "原文🙂" } else { "" };
                writing_fixture_edit(&host, Some(source), selected);
                let (range, style, original) = writing_fixture_capture(&host, task).unwrap();
                let invalid = Rc::new(Cell::new(false));
                let observation =
                    WritingObservation::connect(&host.context, Rc::clone(&invalid)).unwrap();
                let binding = Rc::new(WritingBinding {
                    context: host.context.clone(),
                    range,
                    style,
                    original,
                    task,
                    key: context_key(&host.context),
                    token: shared.borrow().as_ref().unwrap().token,
                    owner: std::thread::current().id(),
                    focus: unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() },
                    root: Default::default(),
                    process: 0,
                    root_owner: WindowOwner::default(),
                    invalid,
                    used: Cell::new(false),
                    polish_guard: None,
                    wps: None,
                    _observation: observation,
                });
                let output = "文".repeat(length);
                let success = Rc::new(Cell::new(false));
                let session: ITfEditSession = WritingApply {
                    binding,
                    shared: Rc::downgrade(&shared),
                    output: output.clone(),
                    success: Rc::clone(&success),
                }
                .into();
                let _ = unsafe {
                    host.context.RequestEditSession(
                        host.client,
                        &session,
                        TF_ES_SYNC | TF_ES_READWRITE,
                    )
                };
                assert_eq!(success.get(), allowed, "{task:?}: {length}");
                assert_eq!(
                    read_document(&host, None),
                    if allowed { output.as_str() } else { source },
                    "{task:?}: {length}"
                );
            }
        }

        #[test]
        fn native_writing_sync_write_revalidation_and_once() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let scope: IUnknown = TestScope(vec![0]).into();
            let owner: IUnknown = ScopeOwner {
                value: RefCell::new(VARIANT::from(scope)),
                calls: Rc::new(Cell::new(0)),
                fail: false,
            }
            .into();
            let host = NativeDocument::with_owner(Some(&owner)).unwrap();
            let (_service, shared) = basic_service(&host);
            for mutation in 0..3 {
                writing_fixture_edit(&host, Some("原文🙂"), true);
                let (range, style, original) =
                    writing_fixture_capture(&host, crate::writing::Task::polish()).unwrap();
                let invalid = Rc::new(Cell::new(false));
                let observation =
                    WritingObservation::connect(&host.context, Rc::clone(&invalid)).unwrap();
                let binding = Rc::new(WritingBinding {
                    context: host.context.clone(),
                    range,
                    style,
                    original,
                    task: crate::writing::Task::polish(),
                    key: context_key(&host.context),
                    token: shared.borrow().as_ref().unwrap().token,
                    owner: std::thread::current().id(),
                    focus: unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() },
                    root: Default::default(),
                    process: 0,
                    root_owner: WindowOwner::default(),
                    invalid,
                    used: Cell::new(false),
                    polish_guard: None,
                    wps: None,
                    _observation: observation,
                });
                if mutation == 1 {
                    writing_fixture_edit(&host, None, false);
                }
                if mutation == 2 {
                    writing_fixture_edit(&host, Some("已更改"), true);
                }
                // Exercise the synchronous write lock independently of foreground
                // restoration. No user host, focus manipulation or injected key.
                let success = Rc::new(Cell::new(false));
                let session: ITfEditSession = WritingApply {
                    binding: Rc::clone(&binding),
                    shared: Rc::downgrade(&shared),
                    output: "结果".into(),
                    success: Rc::clone(&success),
                }
                .into();
                let _ = unsafe {
                    host.context.RequestEditSession(
                        host.client,
                        &session,
                        TF_ES_SYNC | TF_ES_READWRITE,
                    )
                };
                assert_eq!(success.get(), mutation == 0);
                assert_eq!(
                    read_document(&host, None),
                    if mutation == 0 {
                        "结果"
                    } else if mutation == 1 {
                        "原文🙂"
                    } else {
                        "已更改"
                    }
                );
                // Inline application cannot borrow Draft's foreground-restore
                // path. This isolated context has no bound foreground HWND.
                assert!(apply_polish_binding(
                    Rc::clone(&binding),
                    &Rc::downgrade(&shared),
                    "不可写回"
                )
                .is_err());
                assert!(
                    !binding.used.get(),
                    "failed inline focus gate must not start a write"
                );
                assert!(apply_writing_binding(
                    Rc::clone(&binding),
                    &Rc::downgrade(&shared),
                    Default::default(),
                    "再次"
                )
                .is_err());
                assert!(binding.used.get());
                assert!(apply_writing_binding(
                    binding,
                    &Rc::downgrade(&shared),
                    Default::default(),
                    "再次"
                )
                .is_err());
                assert_eq!(
                    read_document(&host, None),
                    if mutation == 0 {
                        "结果"
                    } else if mutation == 1 {
                        "原文🙂"
                    } else {
                        "已更改"
                    }
                );
            }
        }
        // Native fixtures are known-good COM contexts; production callers must
        // propagate QueryInterface failure instead of using this assertion.
        fn context_key(context: &ITfContext) -> ContextKey {
            super::context_key(context).expect("fixture canonical IUnknown")
        }

        struct IsolatedWritingSettings {
            previous: Option<crate::settings::SettingsStore>,
            path: std::path::PathBuf,
        }

        impl Drop for IsolatedWritingSettings {
            fn drop(&mut self) {
                WRITING_TEST_STORE.with(|s| *s.borrow_mut() = self.previous.take());
                let _ = std::fs::remove_file(&self.path);
            }
        }

        fn isolated_writing_settings(shared: &SharedActivation) -> IsolatedWritingSettings {
            let root = std::path::PathBuf::from(
                std::env::var_os("FLOWER_TEST_SCRATCH")
                    .expect("writing tests require an explicitly isolated scratch root"),
            );
            assert!(root.is_absolute());
            let path = root.join(format!(
                "writing-settings-{}-{}.json",
                std::process::id(),
                shared.borrow().as_ref().unwrap().token
            ));
            let store = crate::settings::SettingsStore::new(&path);
            store
                .save(&shared.borrow().as_ref().unwrap().settings)
                .unwrap();
            let previous = WRITING_TEST_STORE.with(|s| s.borrow_mut().replace(store));
            IsolatedWritingSettings { previous, path }
        }

        fn basic_service(host: &NativeDocument) -> (ITfTextInputProcessor, SharedActivation) {
            let service: ITfTextInputProcessor = TextService::new().into();
            let implementation =
                unsafe { <ITfTextInputProcessor as AsImpl<TextService>>::as_impl(&service) };
            let shared = Rc::clone(&implementation.activation);
            let fixture_settings = Settings {
                online_ai_enabled: true,
                ..Settings::default()
            };
            if let Some(directory) = std::env::var_os("FLOWER_CONSENT_TEST_DIR")
                .or_else(|| std::env::var_os("FLOWER_WRITING_FIXTURE_DIR"))
            {
                let store = crate::settings::SettingsStore::new(
                    std::path::PathBuf::from(directory).join(format!(
                        "tsf-writing-authorized-{}-{:?}.json",
                        std::process::id(),
                        std::thread::current().id()
                    )),
                );
                store.save(&fixture_settings).unwrap();
                WRITING_TEST_STORE.with(|s| *s.borrow_mut() = Some(store));
            }
            *shared.borrow_mut() = Some(Activation {
                ui: Rc::new(UiState::default()),
                _activation_flags: 0,
                thread_manager: host.manager.clone(),
                keystroke_manager: host.manager.cast().unwrap(),
                client_id: host.client,
                contexts: HashMap::new(),
                token: next_activation_token(),
                owner_thread: std::thread::current().id(),
                focus_epoch: 0,
                foreground: true,
                shown_context: None,
                processing: false,
                english: false,
                shift: ShiftGesture::default(),
                writing_gesture: WritingGesture::default(),
                settings_worker: None,
                ai_startup: None,
                pending_lexicon: None,
                context_generation: Rc::new(Cell::new(0)),
                _thread_events: None,
                _keyboard_events: None,
                observed_key: None,
                settings: fixture_settings,
                lexicon: Lexicon::from_tsv("ni\t你\t100\nhao\t好\t100\nni'hao\t你好\t200").unwrap(),
                rankings: Arc::new(Vec::new()),
                ranking_data: crate::user_dictionary::UserDictionary::default(),
                ranking_snapshot: Arc::new(crate::engine::RankingSnapshot::default()),
                auto_phrases: Arc::new(Vec::new()),
                auto_phrase_lexicon: None,
                adaptive_ranking_enabled: true,
                learning: None,
                _learning_registration: None,
                local_data_error: false,
                ai: None,
                ai_unavailable: AiStatus::Unavailable,
            });
            (service, shared)
        }

        // Borrowed tear-offs exercise canonical identity and isolated property
        // providers. A scope fixture retains its stack object through the whole
        // synchronous request; every other context operation forwards to TSF.
        #[repr(C)]
        struct IdentityAlias {
            vtable: *const windows::Win32::UI::TextServices::ITfContext_Vtbl,
            identity: IUnknown,
            context: ITfContext,
            fail: bool,
        }

        unsafe extern "system" fn alias_query(
            this: *mut c_void,
            iid: *const GUID,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let alias = unsafe { &*(this as *const IdentityAlias) };
            unsafe { *out = ptr::null_mut() };
            if alias.fail || unsafe { *iid } != IUnknown::IID {
                return windows::Win32::Foundation::E_NOINTERFACE;
            }
            unsafe { *out = alias.identity.clone().into_raw() };
            S_OK
        }

        unsafe extern "system" fn alias_ref(_: *mut c_void) -> u32 {
            1
        }

        // Keep a complete, correctly typed context vtable. Any context call
        // forwards using the real context's `this`, never the tear-off address.
        macro_rules! alias_forward {
            ($name:ident, $field:ident, $($arg:ident: $ty:ty),*) => {
                unsafe extern "system" fn $name(this: *mut c_void, $($arg: $ty),*) -> HRESULT {
                    let context = unsafe { &(*(this as *const IdentityAlias)).context };
                    unsafe { (context.vtable().$field)(context.as_raw(), $($arg),*) }
                }
            };
        }
        alias_forward!(alias_edit, RequestEditSession, client: u32, edit: *mut c_void,
            flags: windows::Win32::UI::TextServices::TF_CONTEXT_EDIT_CONTEXT_FLAGS, result: *mut HRESULT);
        alias_forward!(alias_writing, InWriteSession, client: u32, result: *mut BOOL);
        alias_forward!(alias_get_selection, GetSelection, cookie: u32, index: u32, count: u32,
            selections: *mut TF_SELECTION, fetched: *mut u32);
        alias_forward!(alias_set_selection, SetSelection, cookie: u32, count: u32, selections: *const TF_SELECTION);
        alias_forward!(alias_start, GetStart, cookie: u32, result: *mut *mut c_void);
        alias_forward!(alias_end, GetEnd, cookie: u32, result: *mut *mut c_void);
        alias_forward!(alias_view, GetActiveView, result: *mut *mut c_void);
        alias_forward!(alias_views, EnumViews, result: *mut *mut c_void);
        alias_forward!(alias_status, GetStatus, result: *mut TS_STATUS);
        alias_forward!(alias_property, GetProperty, guid: *const GUID, result: *mut *mut c_void);
        unsafe extern "system" fn alias_app_property(
            this: *mut c_void,
            guid: *const GUID,
            result: *mut *mut c_void,
        ) -> HRESULT {
            if !guid.is_null() && unsafe { *guid } == GUID_PROP_INPUTSCOPE {
                if let Some(property) = RANGE_SCOPE_PROPERTY.with(|slot| slot.borrow().clone()) {
                    unsafe { *result = property.into_raw() };
                    return S_OK;
                }
            }
            let context = unsafe { &(*(this as *const IdentityAlias)).context };
            unsafe { (context.vtable().GetAppProperty)(context.as_raw(), guid, result) }
        }
        alias_forward!(alias_track, TrackProperties, props: *const *const GUID, count: u32,
            apps: *const *const GUID, app_count: u32, result: *mut *mut c_void);
        alias_forward!(alias_properties, EnumProperties, result: *mut *mut c_void);
        alias_forward!(alias_document, GetDocumentMgr, result: *mut *mut c_void);
        alias_forward!(alias_backup, CreateRangeBackup, cookie: u32, range: *mut c_void, result: *mut *mut c_void);

        static ALIAS_VTABLE: windows::Win32::UI::TextServices::ITfContext_Vtbl =
            windows::Win32::UI::TextServices::ITfContext_Vtbl {
                base__: windows::core::IUnknown_Vtbl {
                    QueryInterface: alias_query,
                    AddRef: alias_ref,
                    Release: alias_ref,
                },
                RequestEditSession: alias_edit,
                InWriteSession: alias_writing,
                GetSelection: alias_get_selection,
                SetSelection: alias_set_selection,
                GetStart: alias_start,
                GetEnd: alias_end,
                GetActiveView: alias_view,
                EnumViews: alias_views,
                GetStatus: alias_status,
                GetProperty: alias_property,
                GetAppProperty: alias_app_property,
                TrackProperties: alias_track,
                EnumProperties: alias_properties,
                GetDocumentMgr: alias_document,
                CreateRangeBackup: alias_backup,
            };

        #[test]
        fn native_host_boundary_canonical_identity_and_preflight() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let other: IUnknown = ClassFactory::new().into();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let mut a = IdentityAlias {
                vtable: &ALIAS_VTABLE,
                identity: host.context.cast().unwrap(),
                context: host.context.clone(),
                fail: false,
            };
            let mut b = IdentityAlias {
                vtable: &ALIAS_VTABLE,
                identity: a.identity.clone(),
                context: host.context.clone(),
                fail: false,
            };
            let mut wrong = IdentityAlias {
                vtable: &ALIAS_VTABLE,
                identity: other,
                context: host.context.clone(),
                fail: false,
            };
            let mut failed = IdentityAlias {
                vtable: &ALIAS_VTABLE,
                identity: a.identity.clone(),
                context: host.context.clone(),
                fail: true,
            };
            let as_context = |alias: &mut IdentityAlias| {
                std::mem::ManuallyDrop::new(unsafe {
                    ITfContext::from_raw(alias as *mut IdentityAlias as *mut c_void)
                })
            };
            let a = as_context(&mut a);
            let b = as_context(&mut b);
            let wrong = as_context(&mut wrong);
            let failed = as_context(&mut failed);
            assert_ne!(a.as_raw(), b.as_raw());
            assert_eq!(
                super::context_key(&a).unwrap(),
                super::context_key(&b).unwrap()
            );
            assert_eq!(super::context_key(&a).unwrap(), context_key(&host.context));
            assert_ne!(
                super::context_key(&wrong).unwrap(),
                context_key(&host.context)
            );
            assert!(super::context_key(&failed).is_err());
            for context in [&*a, &*b] {
                assert!(
                    unsafe { sink.OnTestKeyDown(context, WPARAM(b'N' as usize), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            for context in [&*wrong, &*failed] {
                assert!(
                    !unsafe { sink.OnTestKeyDown(context, WPARAM(b'N' as usize), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
                assert!(
                    !unsafe { sink.OnKeyDown(context, WPARAM(b'N' as usize), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            let state = shared.borrow();
            let active = state.as_ref().unwrap();
            let mut target = EditTarget {
                context_generation: Some(active.context_generation.get()),
                switch_to_english: false,
                promotion_claim: Rc::new(Cell::new(false)),
                activation: shared.clone(),
                thread_manager: host.manager.clone(),
                token: active.token,
                owner_thread: active.owner_thread,
                key: context_key(&host.context),
                focus_epoch: active.focus_epoch,
            };
            drop(state);
            assert!(target.is_current());
            target.key = super::context_key(&wrong).unwrap();
            assert!(
                !target.is_current(),
                "edit preflight must reject a different COM identity"
            );
            let mut router =
                EngineRouter::from_lexicon(Lexicon::from_tsv("ni\t你\t100").unwrap(), 9).unwrap();
            let update = router
                .process_key(map_windows_virtual_key(b'N' as u32, Modifiers::NONE).unwrap())
                .unwrap();
            assert!(
                request_checked_key_edit_session(
                    &host.context,
                    host.client,
                    update.clone(),
                    None,
                    CompositionController::new(),
                    Some(target.clone()),
                )
                .is_none(),
                "real edit session must reject wrong-identity preflight"
            );
            assert_eq!(read_document(&host, None), "");
            target.key = super::context_key(&b).unwrap();
            let outcome = request_checked_key_edit_session(
                &host.context,
                host.client,
                update,
                None,
                CompositionController::new(),
                Some(target),
            )
            .expect("same-identity alias must pass real edit preflight");
            assert_eq!(read_document(&host, None), "n");
            read_document(&host, outcome.composition);
            let _keys = LocalKeyboard::set(Modifiers::SHIFT);
            assert!(!unsafe {
                legacy_trace_key_down(&shared, &sink, &host.context, WPARAM(0xA0), LPARAM(0))
            }
            .unwrap()
            .as_bool());
            assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_some());
            assert!(!unsafe {
                legacy_trace_key_up(&shared, &sink, &failed, WPARAM(0xA0), LPARAM(0))
            }
            .unwrap()
            .as_bool());
            assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_none());
            assert!(!shared.borrow().as_ref().unwrap().english);
            assert!(shared.borrow().as_ref().unwrap().contexts.is_empty());
            shared.borrow_mut().take();
        }

        fn selection_offset(context: &ITfContext, cookie: u32) -> Result<usize> {
            let mut selections = [TF_SELECTION::default()];
            let mut fetched = 0;
            unsafe { context.GetSelection(cookie, u32::MAX, &mut selections, &mut fetched) }?;
            if fetched != 1 {
                return Err(E_UNEXPECTED.into());
            }
            let selected =
                std::mem::ManuallyDrop::into_inner(std::mem::take(&mut selections[0].range))
                    .ok_or(Error::from(E_UNEXPECTED))?;
            let start = unsafe { context.GetStart(cookie) }?;
            unsafe { start.ShiftEndToRange(cookie, &selected, TF_ANCHOR_START) }?;
            let mut text = [0u16; 128];
            let mut count = 0;
            unsafe { start.GetText(cookie, 0, &mut text, &mut count) }?;
            assert!(unsafe { selected.IsEmpty(cookie) }?.as_bool());
            Ok(count as usize)
        }

        #[implement(ITfEditSession)]
        struct SelectionProbe {
            context: ITfContext,
            offset: Rc<Cell<usize>>,
        }

        impl ITfEditSession_Impl for SelectionProbe_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                self.offset.set(selection_offset(&self.context, cookie)?);
                Ok(())
            }
        }

        fn read_selection(host: &NativeDocument) -> usize {
            let offset = Rc::new(Cell::new(usize::MAX));
            let session: ITfEditSession = SelectionProbe {
                context: host.context.clone(),
                offset: offset.clone(),
            }
            .into();
            unsafe {
                host.context
                    .RequestEditSession(host.client, &session, TF_ES_SYNC | TF_ES_READ)
            }
            .unwrap()
            .ok()
            .unwrap();
            offset.get()
        }

        #[implement(ITfEditSession)]
        struct CaretProbe {
            context: ITfContext,
        }

        impl ITfEditSession_Impl for CaretProbe_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                let mut host = TfCompositionHost::new(self.context.clone(), None, cookie);
                assert!(host.begin("😀", Some(1)).is_err());
                assert!(host.composition.is_none());
                host.begin("你😀ab", Some(3))?;
                assert_eq!(selection_offset(&self.context, cookie)?, 3);
                // Neither out-of-range nor split-surrogate offsets may mutate
                // text or real selection.
                assert!(host.replace("错😀xx", Some(2)).is_err());
                assert!(host.replace("你😀ab", Some(6)).is_err());
                assert_eq!(selection_offset(&self.context, cookie)?, 3);
                let mut text = [0u16; 32];
                let mut count = 0;
                unsafe { host.text_range()?.GetText(cookie, 0, &mut text, &mut count) }?;
                assert_eq!(
                    String::from_utf16(&text[..count as usize]).unwrap(),
                    "你😀ab"
                );
                host.replace("你😀axb", Some(4))?;
                assert_eq!(selection_offset(&self.context, cookie)?, 4);
                host.replace("你😀ab", Some(3))?;
                assert_eq!(selection_offset(&self.context, cookie)?, 3);
                host.commit("你")?;
                assert_eq!(selection_offset(&self.context, cookie)?, 1);
                Ok(())
            }
        }

        #[test]
        fn native_host_boundary_caret_utf16_and_keys() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            {
                let host = NativeDocument::new().unwrap();
                let session: ITfEditSession = CaretProbe {
                    context: host.context.clone(),
                }
                .into();
                unsafe {
                    host.context.RequestEditSession(
                        host.client,
                        &session,
                        TF_ES_SYNC | TF_ES_READWRITE,
                    )
                }
                .unwrap()
                .ok()
                .unwrap();
                assert_eq!(read_document(&host, None), "你");
            }
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            for key in b"NIHAO" {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(read_selection(&host), 5);
            for (key, text, offset) in [
                (0x25, "nihao", 4),
                (0x25, "nihao", 3),
                (b'X', "nihxao", 4),
                (0x08, "nihao", 3),
                (0x2e, "niho", 3),
                (0x27, "niho", 4),
            ] {
                let before = read_selection(&host);
                assert!(unsafe {
                    sink.OnTestKeyDown(&host.context, WPARAM(key as usize), LPARAM(0))
                }
                .unwrap()
                .as_bool());
                assert_eq!(
                    read_selection(&host),
                    before,
                    "prediction must not move selection"
                );
                send_key(&sink, &host.context, key);
                assert_eq!(read_document(&host, None), text);
                assert_eq!(read_selection(&host), offset);
            }
            send_key(&sink, &host.context, 0x1b);
            shared.borrow_mut().take();
        }
        use windows::core::{BSTR, VARIANT};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::TextServices::{
            CLSID_TF_ThreadMgr, ITfCompositionView, ITfContextOwnerCompositionServices,
            ITfDocumentMgr, TF_ES_READ, TF_POPF_ALL,
        };
        use windows::Win32::UI::TextServices::{
            ITfContextOwner, ITfContextOwner_Impl, ITfInputScope, ITfInputScope_Impl, InputScope,
            GUID_PROP_INPUTSCOPE, TS_STATUS,
        };

        thread_local! {
            static COMPAT_VIEW: Cell<windows::Win32::Foundation::HWND> = const {
                Cell::new(windows::Win32::Foundation::HWND(ptr::null_mut()))
            };
        }

        #[implement(ITfEditSession)]
        struct CompatScopeSession {
            context: ITfContext,
            expected: std::result::Result<(), ScopeBlockReason>,
        }

        impl ITfEditSession_Impl for CompatScopeSession_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                assert!(native_edit_scope(&self.context));
                let (range, _) = writing_selection(&self.context, cookie)?;
                assert_eq!(
                    writing_scope(&self.context, cookie, &range, true, true).map_err(|failure| {
                        match failure {
                            CaptureFailure::Scope(reason) => reason,
                            CaptureFailure::ScopeValue(_) => ScopeBlockReason::Value,
                            _ => panic!("unexpected selection error"),
                        }
                    }),
                    self.expected
                );
                assert!(writing_scope(&self.context, cookie, &range, false, true).is_err());
                assert_eq!(
                    check_scope(&self.context, cookie, ScopePolicy::Ai),
                    self.expected
                );
                assert_eq!(
                    scope_allows_learning(&self.context, cookie),
                    self.expected.is_ok()
                );
                Ok(())
            }
        }

        #[test]
        fn native_compat_context_view_edit_and_richedit() {
            use windows::core::{w, PCWSTR};
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            use windows::Win32::UI::WindowsAndMessaging::*;
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            unsafe {
                let module =
                    windows::Win32::System::LibraryLoader::LoadLibraryW(w!("Msftedit.dll"))
                        .unwrap();
                for class in [w!("Edit"), w!("RICHEDIT50W")] {
                    let window = CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        class,
                        PCWSTR::null(),
                        WS_POPUP,
                        0,
                        0,
                        100,
                        30,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap();
                    let previous = GetFocus();
                    let _ = SetFocus(window);
                    COMPAT_VIEW.with(|v| v.set(window));
                    for private in [false, true] {
                        let value = if private {
                            let scope: IUnknown = TestScope(vec![61]).into();
                            VARIANT::from(scope)
                        } else {
                            VARIANT::default()
                        };
                        let owner: IUnknown = ScopeOwner {
                            value: RefCell::new(value),
                            calls: Rc::new(Cell::new(0)),
                            fail: false,
                        }
                        .into();
                        let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                        let session: ITfEditSession = CompatScopeSession {
                            context: host.context.clone(),
                            expected: if private {
                                Err(ScopeBlockReason::Sensitive)
                            } else {
                                Ok(())
                            },
                        }
                        .into();
                        host.context
                            .RequestEditSession(host.client, &session, TF_ES_SYNC | TF_ES_READWRITE)
                            .unwrap()
                            .ok()
                            .unwrap();
                    }
                    COMPAT_VIEW.with(|v| v.set(Default::default()));
                    let _ = SetFocus(previous);
                    DestroyWindow(window).unwrap();
                }
                windows::Win32::Foundation::FreeLibrary(module).unwrap();
            }
        }

        // Isolated ACP owner: never advises ITfContextOwner or changes the desktop.
        #[test]
        fn native_compat_class_query_bypasses_window_subclass() {
            use windows::core::w;
            use windows::Win32::Foundation::{HWND, LRESULT};
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            use windows::Win32::UI::WindowsAndMessaging::*;
            thread_local! {
                static QUERY_CALLS: Cell<u32> = const { Cell::new(0) };
                static ORIGINAL: Cell<WNDPROC> = const { Cell::new(None) };
            }
            unsafe extern "system" fn subclass(
                window: HWND,
                message: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                if message == 0xD2 {
                    QUERY_CALLS.with(|v| v.set(v.get() + 1));
                    return LRESULT('*' as isize);
                }
                CallWindowProcW(ORIGINAL.with(Cell::get), window, message, wparam, lparam)
            }
            unsafe {
                let module =
                    windows::Win32::System::LibraryLoader::LoadLibraryW(w!("Msftedit.dll"))
                        .unwrap();
                assert!(!native_password_clear(HWND::default()));
                for class in [w!("Edit"), w!("RICHEDIT50W")] {
                    let window = CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        class,
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        100,
                        30,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap();
                    let previous = GetFocus();
                    let _ = SetFocus(window);
                    let original = SetWindowLongPtrW(
                        window,
                        GWLP_WNDPROC,
                        subclass as *const () as crate::platform::WindowLong,
                    );
                    assert_ne!(original, 0);
                    ORIGINAL.with(|v| {
                        v.set(std::mem::transmute::<crate::platform::WindowLong, WNDPROC>(
                            original,
                        ))
                    });
                    // Positive control: normal message dispatch hits the
                    // subclass and observes its deliberately false mask.
                    QUERY_CALLS.with(|v| v.set(0));
                    assert_ne!(SendMessageW(window, 0xD2, WPARAM(0), LPARAM(0)).0, 0);
                    assert_eq!(QUERY_CALLS.with(Cell::get), 1);
                    QUERY_CALLS.with(|v| v.set(0));
                    assert!(native_password_clear(window));
                    assert!(native_edit_window(window, || Some(window)));
                    assert_eq!(QUERY_CALLS.with(Cell::get), 0);
                    SendMessageW(window, 0xCC, WPARAM('*' as usize), LPARAM(0));
                    assert!(!native_password_clear(window));
                    assert!(!native_edit_window(window, || Some(window)));
                    assert_eq!(QUERY_CALLS.with(Cell::get), 0);
                    SetWindowLongPtrW(window, GWLP_WNDPROC, original);
                    ORIGINAL.with(|v| v.set(None));
                    let _ = SetFocus(previous);
                    DestroyWindow(window).unwrap();
                    assert!(!native_password_clear(window));
                }
                windows::Win32::Foundation::FreeLibrary(module).unwrap();
            }
        }

        #[test]
        fn native_compat_edit_window_and_policy() {
            use windows::core::w;
            use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
            use windows::Win32::UI::WindowsAndMessaging::*;
            unsafe {
                let edit = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("Edit"),
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    100,
                    30,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let previous = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus();
                let _ = SetFocus(edit);
                assert_eq!(
                    windows::Win32::UI::Input::KeyboardAndMouse::GetFocus(),
                    edit
                );
                assert!(native_edit_window(edit, || Some(edit)));
                assert!(!native_edit_window(edit, || None));
                assert!(!native_edit_window(Default::default(), || Some(edit)));
                assert!(!native_password_clear(windows::Win32::Foundation::HWND(
                    1usize as *mut c_void,
                )));
                let other = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("Static"),
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    100,
                    30,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                assert!(!native_edit_window(other, || Some(other)));
                let _ = SetFocus(other);
                assert!(!native_edit_window(other, || Some(other)));
                let _ = SetFocus(edit);
                DestroyWindow(other).unwrap();
                for style in [0x20, 0x800, WS_DISABLED.0] {
                    SetWindowLongW(edit, GWL_STYLE, (WS_POPUP.0 | style) as i32);
                    assert!(!native_edit_window(edit, || Some(edit)));
                }
                SetWindowLongW(edit, GWL_STYLE, WS_POPUP.0 as i32);
                SendMessageW(edit, 0xCC, WPARAM('*' as usize), LPARAM(0));
                assert!(!native_edit_window(edit, || Some(edit)));
                SendMessageW(edit, 0xCC, WPARAM(0), LPARAM(0));
                assert!(native_edit_window(edit, || Some(edit)));
                let _ = SetFocus(previous);
                DestroyWindow(edit).unwrap();
            }
            for reason in [
                ScopeBlockReason::Property,
                ScopeBlockReason::Value,
                ScopeBlockReason::Undeclared,
                ScopeBlockReason::Empty,
            ] {
                assert!(native_scope_fallback_allowed(ScopePolicy::Ai, reason));
                assert!(native_scope_fallback_allowed(ScopePolicy::Learning, reason));
            }
            for reason in [
                ScopeBlockReason::Sensitive,
                ScopeBlockReason::Unsupported,
                ScopeBlockReason::InvalidValue,
                ScopeBlockReason::Interface,
                ScopeBlockReason::Read,
                ScopeBlockReason::InvalidList,
                ScopeBlockReason::Selection,
            ] {
                assert!(!native_scope_fallback_allowed(ScopePolicy::Ai, reason));
                assert!(!native_scope_fallback_allowed(
                    ScopePolicy::Learning,
                    reason
                ));
            }
        }

        mod acp_scope_bridge {
            use super::*;
            include!("ui_element_tests.rs");
            use windows::core::{PCWSTR, PWSTR};
            use windows::Win32::Foundation::E_NOTIMPL;
            use windows::Win32::System::Com::{IDataObject, FORMATETC};
            use windows::Win32::UI::TextServices::*;

            #[implement(ITextStoreACP)]
            struct Store {
                sink: RefCell<Option<ITextStoreACPSink>>,
                locked: Cell<bool>,
                requested: Cell<bool>,
                value: VARIANT,
                trace: Rc<RefCell<Vec<&'static str>>>,
                text: RefCell<Vec<u16>>,
                selection: Cell<(i32, i32)>,
                writable: bool,
                reject_selection: Cell<bool>,
            }
            impl ITextStoreACP_Impl for Store_Impl {
                fn AdviseSink(
                    &self,
                    _: *const GUID,
                    sink: Option<&IUnknown>,
                    _: u32,
                ) -> Result<()> {
                    *self.sink.borrow_mut() = Some(sink.ok_or(Error::from(E_POINTER))?.cast()?);
                    Ok(())
                }
                fn UnadviseSink(&self, _: Option<&IUnknown>) -> Result<()> {
                    self.sink.borrow_mut().take();
                    Ok(())
                }
                fn RequestLock(&self, flags: u32) -> Result<HRESULT> {
                    self.trace.borrow_mut().push("lock");
                    if self.locked.replace(true) {
                        return Ok(TS_E_SYNCHRONOUS);
                    }
                    let Some(sink) = self.sink.borrow().clone() else {
                        self.locked.set(false);
                        return Err(E_UNEXPECTED.into());
                    };
                    let result = unsafe { sink.OnLockGranted(TEXT_STORE_LOCK_FLAGS(flags)) };
                    self.locked.set(false);
                    Ok(result.err().map_or(S_OK, |e| e.code()))
                }
                fn GetStatus(&self) -> Result<TS_STATUS> {
                    Ok(TS_STATUS::default())
                }
                fn QueryInsert(
                    &self,
                    start: i32,
                    end: i32,
                    _: u32,
                    a: *mut i32,
                    b: *mut i32,
                ) -> Result<()> {
                    unsafe {
                        *a = start;
                        *b = end;
                    }
                    Ok(())
                }
                fn GetSelection(
                    &self,
                    _: u32,
                    count: u32,
                    selection: *mut TS_SELECTION_ACP,
                    fetched: *mut u32,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("selection");
                    if !self.locked.get() {
                        return Err(TS_E_NOLOCK.into());
                    }
                    unsafe {
                        *fetched = u32::from(count > 0);
                        if count > 0 {
                            *selection = TS_SELECTION_ACP {
                                acpStart: self.selection.get().0,
                                acpEnd: self.selection.get().1,
                                style: TS_SELECTIONSTYLE {
                                    ase: TS_AE_END,
                                    fInterimChar: FALSE,
                                },
                            };
                        }
                    }
                    Ok(())
                }
                fn SetSelection(
                    &self,
                    count: u32,
                    selection: *const TS_SELECTION_ACP,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("set-selection");
                    if !self.locked.get() {
                        return Err(TS_E_NOLOCK.into());
                    }
                    if !self.writable || self.reject_selection.get() {
                        return Err(E_NOTIMPL.into());
                    }
                    if count != 1 || selection.is_null() {
                        return Err(E_INVALIDARG.into());
                    }
                    let selection = unsafe { &*selection };
                    if selection.acpStart < 0
                        || selection.acpEnd < selection.acpStart
                        || selection.acpEnd as usize > self.text.borrow().len()
                    {
                        return Err(E_INVALIDARG.into());
                    }
                    self.selection.set((selection.acpStart, selection.acpEnd));
                    Ok(())
                }
                fn GetText(
                    &self,
                    start: i32,
                    end: i32,
                    text: PWSTR,
                    capacity: u32,
                    copied: *mut u32,
                    runs: *mut TS_RUNINFO,
                    run_capacity: u32,
                    run_count: *mut u32,
                    next: *mut i32,
                ) -> Result<()> {
                    if !self.locked.get() {
                        return Err(TS_E_NOLOCK.into());
                    }
                    let text_value = self.text.borrow();
                    let end = if end == -1 {
                        text_value.len() as i32
                    } else {
                        end
                    };
                    if start < 0 || end < start || end as usize > text_value.len() {
                        return Err(E_INVALIDARG.into());
                    }
                    let count = ((end - start) as u32).min(capacity);
                    unsafe {
                        if !copied.is_null() {
                            *copied = count;
                        }
                        if count > 0 {
                            ptr::copy_nonoverlapping(
                                text_value.as_ptr().add(start as usize),
                                text.0,
                                count as usize,
                            );
                        }
                        if !next.is_null() {
                            *next = start + count as i32;
                        }
                        if !run_count.is_null() {
                            *run_count = u32::from(run_capacity > 0 && count > 0);
                        }
                        if run_capacity > 0 && count > 0 {
                            *runs = TS_RUNINFO {
                                uCount: count,
                                r#type: TS_RT_PLAIN,
                            };
                        }
                    }
                    Ok(())
                }
                fn SetText(
                    &self,
                    _: u32,
                    start: i32,
                    end: i32,
                    text: &PCWSTR,
                    count: u32,
                ) -> Result<TS_TEXTCHANGE> {
                    self.trace.borrow_mut().push("set-text");
                    if !self.locked.get() {
                        return Err(TS_E_NOLOCK.into());
                    }
                    if !self.writable {
                        return Err(E_NOTIMPL.into());
                    }
                    let mut value = self.text.borrow_mut();
                    if start < 0
                        || end < start
                        || end as usize > value.len()
                        || (count > 0 && text.0.is_null())
                    {
                        return Err(E_INVALIDARG.into());
                    }
                    let inserted = if count == 0 {
                        &[]
                    } else {
                        unsafe { std::slice::from_raw_parts(text.0, count as usize) }
                    };
                    value.splice(start as usize..end as usize, inserted.iter().copied());
                    let new_end = start + count as i32;
                    self.selection.set((new_end, new_end));
                    Ok(TS_TEXTCHANGE {
                        acpStart: start,
                        acpOldEnd: end,
                        acpNewEnd: new_end,
                    })
                }
                fn GetFormattedText(&self, _: i32, _: i32) -> Result<IDataObject> {
                    Err(E_NOTIMPL.into())
                }
                fn GetEmbedded(&self, _: i32, _: *const GUID, _: *const GUID) -> Result<IUnknown> {
                    Err(E_NOTIMPL.into())
                }
                fn QueryInsertEmbedded(&self, _: *const GUID, _: *const FORMATETC) -> Result<BOOL> {
                    Ok(FALSE)
                }
                fn InsertEmbedded(
                    &self,
                    _: u32,
                    _: i32,
                    _: i32,
                    _: Option<&IDataObject>,
                ) -> Result<TS_TEXTCHANGE> {
                    Err(E_NOTIMPL.into())
                }
                fn InsertTextAtSelection(
                    &self,
                    flags: u32,
                    text: &PCWSTR,
                    count: u32,
                    start: *mut i32,
                    end: *mut i32,
                    change: *mut TS_TEXTCHANGE,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("insert");
                    if !self.locked.get() {
                        return Err(TS_E_NOLOCK.into());
                    }
                    if !self.writable {
                        return Err(E_NOTIMPL.into());
                    }
                    let (a, b) = self.selection.get();
                    let delta = if flags & TS_IAS_QUERYONLY != 0 {
                        TS_TEXTCHANGE {
                            acpStart: a,
                            acpOldEnd: b,
                            acpNewEnd: a + count as i32,
                        }
                    } else {
                        self.SetText(0, a, b, text, count)?
                    };
                    unsafe {
                        if !start.is_null() {
                            *start = a;
                        }
                        if !end.is_null() {
                            *end = if flags & TS_IAS_QUERYONLY != 0 {
                                b
                            } else {
                                delta.acpNewEnd
                            };
                        }
                        if !change.is_null() {
                            *change = delta;
                        }
                    }
                    Ok(())
                }
                fn InsertEmbeddedAtSelection(
                    &self,
                    _: u32,
                    _: Option<&IDataObject>,
                    _: *mut i32,
                    _: *mut i32,
                    _: *mut TS_TEXTCHANGE,
                ) -> Result<()> {
                    Err(E_NOTIMPL.into())
                }
                fn RequestSupportedAttrs(
                    &self,
                    _: u32,
                    count: u32,
                    attrs: *const GUID,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("supported");
                    self.requested.set(false);
                    if count > 0 && attrs.is_null() {
                        return Err(E_POINTER.into());
                    }
                    for index in 0..count as usize {
                        if unsafe { *attrs.add(index) } == GUID_PROP_INPUTSCOPE {
                            self.requested.set(true);
                        }
                    }
                    Ok(())
                }
                // Chromium main ui/base/ime/win/tsf_text_store.cc: no document attrs.
                fn RequestAttrsAtPosition(
                    &self,
                    _: i32,
                    _: u32,
                    _: *const GUID,
                    _: u32,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("position");
                    Ok(())
                }
                fn RequestAttrsTransitioningAtPosition(
                    &self,
                    _: i32,
                    _: u32,
                    _: *const GUID,
                    _: u32,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("transition");
                    Ok(())
                }
                fn FindNextAttrTransition(
                    &self,
                    _: i32,
                    _: i32,
                    _: u32,
                    _: *const GUID,
                    _: u32,
                    next: *mut i32,
                    found: *mut BOOL,
                    offset: *mut i32,
                ) -> Result<()> {
                    unsafe {
                        *next = 0;
                        *found = FALSE;
                        *offset = 0;
                    }
                    Ok(())
                }
                fn RetrieveRequestedAttrs(
                    &self,
                    count: u32,
                    attrs: *mut TS_ATTRVAL,
                    fetched: *mut u32,
                ) -> Result<()> {
                    self.trace.borrow_mut().push("retrieve");
                    unsafe {
                        *fetched = 0;
                        if count > 0 && self.requested.replace(false) {
                            attrs.write(TS_ATTRVAL {
                                idAttr: GUID_PROP_INPUTSCOPE,
                                dwOverlapId: 0,
                                varValue: std::mem::ManuallyDrop::new(self.value.clone()),
                            });
                            *fetched = 1;
                        }
                    }
                    Ok(())
                }
                fn GetEndACP(&self) -> Result<i32> {
                    Ok(self.text.borrow().len() as i32)
                }
                fn GetActiveView(&self) -> Result<u32> {
                    Ok(0)
                }
                fn GetACPFromPoint(&self, _: u32, _: *const POINT, _: u32) -> Result<i32> {
                    Err(E_NOTIMPL.into())
                }
                fn GetTextExt(
                    &self,
                    _: u32,
                    _: i32,
                    _: i32,
                    rect: *mut RECT,
                    clipped: *mut BOOL,
                ) -> Result<()> {
                    unsafe {
                        *rect = RECT {
                            left: 0,
                            top: 0,
                            right: 100,
                            bottom: 20,
                        };
                        *clipped = FALSE;
                    }
                    Ok(())
                }
                fn GetScreenExt(&self, _: u32) -> Result<RECT> {
                    Ok(RECT {
                        left: 0,
                        top: 0,
                        right: 100,
                        bottom: 20,
                    })
                }
                fn GetWnd(&self, _: u32) -> Result<windows::Win32::Foundation::HWND> {
                    Ok(Default::default())
                }
            }

            fn writable_document() -> (NativeDocument, ITextStoreACP) {
                writable_document_with_scope(VARIANT::default())
            }

            fn writable_document_with_scope(value: VARIANT) -> (NativeDocument, ITextStoreACP) {
                let store: ITextStoreACP = Store {
                    sink: RefCell::new(None),
                    locked: Cell::new(false),
                    requested: Cell::new(false),
                    value,
                    trace: Rc::new(RefCell::new(Vec::new())),
                    text: RefCell::new(Vec::new()),
                    selection: Cell::new((0, 0)),
                    writable: true,
                    reject_selection: Cell::new(false),
                }
                .into();
                let manager: ITfThreadMgr =
                    unsafe { CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER) }
                        .unwrap();
                let client = activate_test_manager(&manager).unwrap();
                let document = unsafe { manager.CreateDocumentMgr() }.unwrap();
                let mut context = None;
                let mut cookie = 0;
                unsafe { document.CreateContext(client, 0, &store, &mut context, &mut cookie) }
                    .unwrap();
                let host = NativeDocument {
                    manager,
                    document,
                    context: context.unwrap(),
                    client,
                    owner_cookie: None,
                };
                unsafe { host.document.Push(&host.context) }.unwrap();
                unsafe { host.manager.SetFocus(&host.document) }.unwrap();
                (host, store)
            }

            #[test]
            fn native_acp_builtin_huiyi_numeric_feedback_in_safe_text_store() {
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                    .ok()
                    .unwrap();
                let _apartment = Apartment;
                let scope: IUnknown = TestScope(vec![0]).into();
                let (host, store) = writable_document_with_scope(VARIANT::from(scope));
                let (service, shared) = basic_service(&host);
                {
                    let mut state = shared.borrow_mut();
                    let active = state.as_mut().unwrap();
                    active.lexicon = Lexicon::builtin().unwrap();
                    active.settings.ai_correction_enabled = false;
                    let data = historical_huiyi_data();
                    active.ranking_snapshot = Arc::new(data.ranking_snapshot());
                    active.ranking_data = data;
                }
                let sink: ITfKeyEventSink = service.cast().unwrap();
                for key in b"HUIYI2" {
                    send_key(&sink, &host.context, *key);
                }
                assert_eq!(read_document(&host, None), "回忆");
                for key in b"HUIYI" {
                    send_key(&sink, &host.context, *key);
                }
                assert_eq!(
                    shared.borrow().as_ref().unwrap().contexts[&context_key(&host.context)]
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .candidates[0]
                        .text,
                    "回忆"
                );
                send_key(&sink, &host.context, b' ');
                let implementation = unsafe { <ITextStoreACP as AsImpl<Store>>::as_impl(&store) };
                assert_eq!(
                    String::from_utf16(&implementation.text.borrow()).unwrap(),
                    "回忆回忆"
                );
                // Host-side deletion, not an IME reset. Notify TSF so its ACP
                // ranges and selection follow the now-empty document.
                let before = shared.borrow().as_ref().unwrap().ranking_data.clone();
                let old_end = implementation.text.borrow().len() as i32;
                implementation.text.borrow_mut().clear();
                implementation.selection.set((0, 0));
                let store_sink = implementation.sink.borrow().clone().unwrap();
                unsafe {
                    store_sink
                        .OnTextChange(
                            TEXT_STORE_TEXT_CHANGE_FLAGS(0),
                            &TS_TEXTCHANGE {
                                acpStart: 0,
                                acpOldEnd: old_end,
                                acpNewEnd: 0,
                            },
                        )
                        .unwrap();
                    store_sink.OnSelectionChange().unwrap();
                }
                assert_eq!(read_document(&host, None), "");
                for key in b"HUIYI" {
                    send_key(&sink, &host.context, *key);
                }
                assert_eq!(
                    shared.borrow().as_ref().unwrap().contexts[&context_key(&host.context)]
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .candidates[0]
                        .text,
                    "回忆"
                );
                send_key(&sink, &host.context, 0x1B);
                assert_eq!(
                    shared.borrow().as_ref().unwrap().ranking_data,
                    before,
                    "host deletion and cancelled input must not rewrite learning"
                );
                assert!(!shared.borrow().as_ref().unwrap().local_data_error);
                shared.borrow_mut().take();
            }

            #[test]
            fn native_host_boundary_writable_acp_keys_and_commit() {
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                    .ok()
                    .unwrap();
                let _apartment = Apartment;
                let (host, store) = writable_document();
                let (service, shared) = basic_service(&host);
                let sink: ITfKeyEventSink = service.cast().unwrap();
                for key in b"NIHAO" {
                    send_key(&sink, &host.context, *key);
                }
                assert_eq!(read_document(&host, None), "nihao");
                assert_eq!(read_selection(&host), 5);
                send_key(&sink, &host.context, 0x25);
                assert_eq!(read_selection(&host), 4);
                send_key(&sink, &host.context, 0x20);
                assert_eq!(read_document(&host, None), "你好");
                assert_eq!(read_selection(&host), 2);
                let implementation = unsafe { <ITextStoreACP as AsImpl<Store>>::as_impl(&store) };
                assert_eq!(
                    String::from_utf16(&implementation.text.borrow()).unwrap(),
                    "你好"
                );
                assert_eq!(implementation.selection.get(), (2, 2));
                assert!(implementation.trace.borrow().contains(&"set-text"));
                assert!(implementation.trace.borrow().contains(&"set-selection"));
                assert!(!implementation.locked.get());
                shared.borrow_mut().take();
            }

            #[test]
            fn native_host_boundary_full_spelling_is_not_forwarded() {
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                    .ok()
                    .unwrap();
                let _apartment = Apartment;
                let (host, store) = writable_document();
                let (service, shared) = basic_service(&host);
                let sink: ITfKeyEventSink = service.cast().unwrap();
                let implementation = unsafe { <ITextStoreACP as AsImpl<Store>>::as_impl(&store) };
                for _ in 0..128 {
                    send_key(&sink, &host.context, b'Z');
                }
                send_key(&sink, &host.context, 0x25);
                assert_eq!(read_selection(&host), 127);
                implementation.trace.borrow_mut().clear();
                for key in [b'X', 0xde] {
                    send_key(&sink, &host.context, key);
                }
                assert!(!implementation.trace.borrow().contains(&"set-text"));
                assert!(!implementation.trace.borrow().contains(&"set-selection"));
                assert_eq!(read_document(&host, None), "z".repeat(128));
                assert_eq!(read_selection(&host), 127);
                send_key(&sink, &host.context, 0x08);
                send_key(&sink, &host.context, b'X');
                send_key(&sink, &host.context, 0x0d);
                assert_eq!(read_document(&host, None), "z".repeat(126) + "xz");
                assert_eq!(read_selection(&host), 128);
                assert!(
                    !shared.borrow().as_ref().unwrap().contexts[&context_key(&host.context)]
                        .router
                        .is_composing()
                );
                shared.borrow_mut().take();
            }

            #[test]
            fn native_host_boundary_acp_lock_and_selection_rejection() {
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                    .ok()
                    .unwrap();
                let _apartment = Apartment;
                let (host, store) = writable_document();
                let implementation = unsafe { <ITextStoreACP as AsImpl<Store>>::as_impl(&store) };
                let (service, shared) = basic_service(&host);
                let sink: ITfKeyEventSink = service.cast().unwrap();
                implementation.locked.set(true);
                assert_eq!(
                    unsafe { store.RequestLock(TS_LF_SYNC) }.unwrap(),
                    TS_E_SYNCHRONOUS
                );
                let denied =
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(b'N' as usize), LPARAM(0)) };
                assert!(
                    !denied.as_ref().is_ok_and(|handled| handled.as_bool()),
                    "denied lock cannot consume input"
                );
                implementation.locked.set(false);
                assert!(implementation.text.borrow().is_empty());
                assert!(!shared.borrow().as_ref().unwrap().processing);
                implementation.reject_selection.set(true);
                let session: ITfEditSession = RejectSelectionProbe {
                    context: host.context.clone(),
                }
                .into();
                let started = Instant::now();
                let status = unsafe {
                    host.context.RequestEditSession(
                        host.client,
                        &session,
                        TF_ES_SYNC | TF_ES_READWRITE,
                    )
                }
                .unwrap();
                assert_eq!(
                    status, E_NOTIMPL,
                    "original selection HRESULT must reach the edit caller"
                );
                assert!(started.elapsed() < Duration::from_secs(2));
                let denied =
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(b'N' as usize), LPARAM(0)) };
                assert!(
                    !denied.as_ref().is_ok_and(|handled| handled.as_bool()),
                    "selection failure cannot be reported as handled"
                );
                assert!(!shared.borrow().as_ref().unwrap().processing);
                assert!(!implementation.locked.get());
                assert!(implementation.trace.borrow().contains(&"set-selection"));
                shared.borrow_mut().take();
            }

            #[implement(ITfEditSession)]
            struct RejectSelectionProbe {
                context: ITfContext,
            }
            impl ITfEditSession_Impl for RejectSelectionProbe_Impl {
                fn DoEditSession(&self, cookie: u32) -> Result<()> {
                    let mut host = TfCompositionHost::new(self.context.clone(), None, cookie);
                    host.begin("n", Some(1))
                }
            }

            #[implement(ITfEditSession)]
            struct Probe {
                context: ITfContext,
                expected: Option<Vec<i32>>,
                trace: Rc<RefCell<Vec<&'static str>>>,
                ran: Rc<Cell<bool>>,
            }
            impl ITfEditSession_Impl for Probe_Impl {
                fn DoEditSession(&self, cookie: u32) -> Result<()> {
                    self.ran.set(true);
                    unsafe {
                        let mut selection = [TF_SELECTION::default()];
                        let mut fetched = 0;
                        let selected = self.context.GetSelection(
                            cookie,
                            u32::MAX,
                            &mut selection,
                            &mut fetched,
                        );
                        eprintln!("ACP selection={selected:?} fetched={fetched}");
                        selected?;
                        assert_eq!(fetched, 1);
                        let range = std::mem::ManuallyDrop::take(&mut selection[0].range)
                            .ok_or(Error::from(E_UNEXPECTED))?;
                        for app in [true, false] {
                            let value = if app {
                                self.context
                                    .GetAppProperty(&GUID_PROP_INPUTSCOPE)
                                    .and_then(|p| p.GetValue(cookie, &range))
                            } else {
                                self.context
                                    .GetProperty(&GUID_PROP_INPUTSCOPE)
                                    .and_then(|p| p.GetValue(cookie, &range))
                            };
                            eprintln!(
                                "ACP app={app} value={value:?} trace={:?}",
                                self.trace.borrow()
                            );
                            if !app {
                                // Observed native document channel result; do not confuse this
                                // with the successful application-attribute bridge above.
                                assert_eq!(
                                    value.unwrap_err().code(),
                                    windows::Win32::Foundation::E_FAIL
                                );
                                continue;
                            }
                            let value = value?;
                            let decoded = IUnknown::try_from(&value)
                                .and_then(|v| v.cast::<ITfInputScope>())
                                .and_then(|scope| {
                                    let mut data = ptr::null_mut();
                                    let mut count = 0;
                                    scope.GetInputScopes(&mut data, &mut count)?;
                                    let values = if count == 0 {
                                        vec![]
                                    } else {
                                        std::slice::from_raw_parts(data, count as usize)
                                            .iter()
                                            .map(|v| v.0)
                                            .collect()
                                    };
                                    windows::Win32::System::Com::CoTaskMemFree(Some(data.cast()));
                                    Ok(values)
                                });
                            eprintln!("ACP app={app} scopes={decoded:?}");
                            match &self.expected {
                                Some(expected) => assert_eq!(&decoded?, expected),
                                None => assert!(
                                    decoded.is_err(),
                                    "VT_EMPTY must not decode as input scope"
                                ),
                            }
                        }
                        let allowed = scope_allows_learning(&self.context, cookie);
                        eprintln!("ACP production_scope_allows_learning={allowed}");
                        let expected_learning = self.expected.as_ref().is_some_and(|s| {
                            !s.is_empty() && s.iter().all(|s| learning_scope_value_is_safe(*s))
                        });
                        assert_eq!(allowed, expected_learning);
                        let expected_ai = match &self.expected {
                            None => Err(ScopeBlockReason::Undeclared),
                            Some(s) if s.is_empty() => Err(ScopeBlockReason::Empty),
                            Some(s) => scope_policy(
                                &s.iter().copied().map(InputScope).collect::<Vec<_>>(),
                                ScopePolicy::Ai,
                            ),
                        };
                        assert_eq!(
                            check_scope(&self.context, cookie, ScopePolicy::Ai),
                            expected_ai
                        );
                    }
                    Ok(())
                }
            }

            #[test]
            fn native_acp_scope_bridge_chromium_isolated() {
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                    .ok()
                    .unwrap();
                let _apartment = Apartment;
                for scopes in [
                    Some(vec![IS_DEFAULT.0]),
                    Some(vec![IS_SEARCH.0]),
                    Some(vec![IS_SEARCH_INCREMENTAL.0]),
                    Some(vec![IS_CHINESE_HALFWIDTH.0]),
                    Some(vec![IS_CHINESE_FULLWIDTH.0]),
                    Some(vec![IS_NATIVE_SCRIPT.0]),
                    Some(vec![IS_TEXT.0]),
                    Some(vec![IS_CHAT.0]),
                    Some(vec![IS_CHAT_WITHOUT_EMOJI.0]),
                    Some(vec![31]),
                    Some(vec![61]),
                    Some(vec![63]),
                    Some(vec![64]),
                    Some(vec![65]),
                    Some(vec![66]),
                    Some(vec![0, 31]),
                    Some(vec![999, 61]),
                    Some(vec![999]),
                    Some(vec![]),
                    None,
                ] {
                    eprintln!("ACP case={scopes:?}");
                    let trace = Rc::new(RefCell::new(Vec::new()));
                    let value = scopes.as_ref().map_or_else(VARIANT::default, |s| {
                        let scope: IUnknown = TestScope(s.clone()).into();
                        VARIANT::from(scope)
                    });
                    let store: IUnknown = Store {
                        sink: RefCell::new(None),
                        locked: Cell::new(false),
                        requested: Cell::new(false),
                        value,
                        trace: trace.clone(),
                        text: RefCell::new(vec![b'x' as u16]),
                        selection: Cell::new((0, 0)),
                        writable: false,
                        reject_selection: Cell::new(false),
                    }
                    .into();
                    // Do not use with_owner: its ITfContextOwner advice is a different bridge.
                    let manager: ITfThreadMgr = unsafe {
                        CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER)
                    }
                    .unwrap();
                    let client = activate_test_manager(&manager).unwrap();
                    let document = unsafe { manager.CreateDocumentMgr() }.unwrap();
                    let mut context = None;
                    let mut cookie = 0;
                    unsafe { document.CreateContext(client, 0, &store, &mut context, &mut cookie) }
                        .unwrap();
                    let context = context.unwrap();
                    let host = NativeDocument {
                        manager,
                        document,
                        context,
                        client,
                        owner_cookie: None,
                    };
                    unsafe { host.document.Push(&host.context) }.unwrap();
                    unsafe { host.manager.SetFocus(&host.document) }.unwrap();
                    let ran = Rc::new(Cell::new(false));
                    let session: ITfEditSession = Probe {
                        context: host.context.clone(),
                        expected: scopes,
                        trace: trace.clone(),
                        ran: ran.clone(),
                    }
                    .into();
                    let result = unsafe {
                        host.context
                            .RequestEditSession(client, &session, TF_ES_SYNC | TF_ES_READ)
                    };
                    eprintln!(
                        "ACP request={result:?} ran={} trace={:?}",
                        ran.get(),
                        trace.borrow()
                    );
                    result.unwrap().ok().unwrap();
                    assert!(ran.get(), "real TSF edit callback must run");
                    assert!(trace.borrow().contains(&"supported"));
                    assert!(trace.borrow().contains(&"retrieve"));
                    assert!(trace.borrow().contains(&"selection"));
                }
            }
        }

        #[implement(ITfInputScope)]
        struct TestScope(Vec<i32>);

        impl ITfInputScope_Impl for TestScope_Impl {
            fn GetInputScopes(&self, values: *mut *mut InputScope, count: *mut u32) -> Result<()> {
                unsafe {
                    *count = self.0.len() as u32;
                    *values = windows::Win32::System::Com::CoTaskMemAlloc(
                        self.0.len().max(1) * std::mem::size_of::<InputScope>(),
                    )
                    .cast();
                    if (*values).is_null() {
                        return Err(E_UNEXPECTED.into());
                    }
                    for (index, value) in self.0.iter().enumerate() {
                        (*values).add(index).write(InputScope(*value));
                    }
                }
                Ok(())
            }
            fn GetPhrase(&self, _: *mut *mut BSTR, _: *mut u32) -> Result<()> {
                Err(E_UNEXPECTED.into())
            }
            fn GetRegularExpression(&self) -> Result<BSTR> {
                Err(E_UNEXPECTED.into())
            }
            fn GetSRGS(&self) -> Result<BSTR> {
                Err(E_UNEXPECTED.into())
            }
            fn GetXML(&self) -> Result<BSTR> {
                Err(E_UNEXPECTED.into())
            }
        }

        #[implement(ITfInputScope)]
        struct BrokenScope {
            returned_count: u32,
            allocate: bool,
            fail: bool,
        }
        impl ITfInputScope_Impl for BrokenScope_Impl {
            fn GetInputScopes(&self, values: *mut *mut InputScope, count: *mut u32) -> Result<()> {
                unsafe {
                    *count = self.returned_count;
                    // Only one initialized item: production must never slice an oversized
                    // or failed response, but must free even these hostile out parameters.
                    *values = if self.allocate {
                        let p = windows::Win32::System::Com::CoTaskMemAlloc(std::mem::size_of::<
                            InputScope,
                        >(
                        ))
                        .cast::<InputScope>();
                        if p.is_null() {
                            return Err(E_UNEXPECTED.into());
                        }
                        p.write(InputScope(0));
                        p
                    } else {
                        ptr::null_mut()
                    };
                }
                if self.fail {
                    Err(E_UNEXPECTED.into())
                } else {
                    Ok(())
                }
            }
            fn GetPhrase(&self, _: *mut *mut BSTR, _: *mut u32) -> Result<()> {
                Err(E_UNEXPECTED.into())
            }
            fn GetRegularExpression(&self) -> Result<BSTR> {
                Err(E_UNEXPECTED.into())
            }
            fn GetSRGS(&self) -> Result<BSTR> {
                Err(E_UNEXPECTED.into())
            }
            fn GetXML(&self) -> Result<BSTR> {
                Err(E_UNEXPECTED.into())
            }
        }

        #[test]
        fn native_ai_scope_invalid_com_responses() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let mut cases = vec![
                (VARIANT::from(42i32), ScopeBlockReason::InvalidValue),
                (VARIANT::default(), ScopeBlockReason::Undeclared),
            ];
            let unknown: IUnknown = ClassFactory::new().into();
            cases.push((VARIANT::from(unknown), ScopeBlockReason::Interface));
            // A correctly tagged null IUnknown is not a scope interface.
            let mut raw = *VARIANT::default().as_raw();
            raw.Anonymous.Anonymous.vt = 13;
            cases.push((
                unsafe { VARIANT::from_raw(raw) },
                ScopeBlockReason::InvalidValue,
            ));
            for (count, allocate, fail, reason) in [
                (1, true, true, ScopeBlockReason::Read),
                (257, true, true, ScopeBlockReason::Read),
                (257, true, false, ScopeBlockReason::InvalidList),
                (1, false, false, ScopeBlockReason::InvalidList),
                (0, true, false, ScopeBlockReason::Empty),
                (0, false, false, ScopeBlockReason::Empty),
            ] {
                let scope: IUnknown = BrokenScope {
                    returned_count: count,
                    allocate,
                    fail,
                }
                .into();
                cases.push((VARIANT::from(scope), reason));
            }
            for (value, reason) in cases {
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(value),
                    calls: calls.clone(),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (_service, shared) = ai_fixture(&host, &capture, &calls);
                tick_ai(&shared);
                pump_ai(&shared);
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    AiStatus::ScopeBlocked(reason)
                );
                assert!(capture.requests.borrow().is_empty());
                drop(shared.borrow_mut().take());
            }
        }

        #[implement(ITfContextOwner)]
        struct ScopeOwner {
            value: RefCell<VARIANT>,
            calls: Rc<Cell<u32>>,
            fail: bool,
        }

        impl ITfContextOwner_Impl for ScopeOwner_Impl {
            fn GetACPFromPoint(&self, _: *const POINT, _: u32) -> Result<i32> {
                Ok(0)
            }
            fn GetTextExt(
                &self,
                _: i32,
                _: i32,
                rect: *mut RECT,
                clipped: *mut BOOL,
            ) -> Result<()> {
                unsafe {
                    *rect = self.GetScreenExt()?;
                    *clipped = FALSE;
                }
                Ok(())
            }
            fn GetScreenExt(&self) -> Result<RECT> {
                Ok(RECT {
                    left: 0,
                    top: 0,
                    right: 100,
                    bottom: 20,
                })
            }
            fn GetStatus(&self) -> Result<TS_STATUS> {
                Ok(TS_STATUS::default())
            }
            fn GetWnd(&self) -> Result<windows::Win32::Foundation::HWND> {
                Ok(COMPAT_VIEW.with(Cell::get))
            }
            fn GetAttribute(&self, guid: *const GUID) -> Result<VARIANT> {
                if unsafe { *guid } != GUID_PROP_INPUTSCOPE {
                    return Err(E_INVALIDARG.into());
                }
                self.calls.set(self.calls.get() + 1);
                if self.fail {
                    return Err(E_UNEXPECTED.into());
                }
                Ok(self.value.borrow().clone())
            }
        }

        #[implement(ITfEditSession)]
        struct CompareScope {
            context: ITfContext,
            calls: Rc<Cell<u32>>,
        }
        impl ITfEditSession_Impl for CompareScope_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                unsafe {
                    fn status<T>(stage: &str, result: &Result<T>, calls: u32) {
                        eprintln!(
                            "stage={stage} hr=0x{:08X} owner_calls={calls}",
                            result.as_ref().err().map_or(0, |e| e.code().0 as u32)
                        );
                    }
                    let mut selection = [TF_SELECTION::default()];
                    let mut fetched = 0;
                    let selected =
                        self.context
                            .GetSelection(cookie, u32::MAX, &mut selection, &mut fetched);
                    status("selection", &selected, self.calls.get());
                    let _range = std::mem::ManuallyDrop::take(&mut selection[0].range);
                    let start = self.context.GetStart(cookie);
                    status("start", &start, self.calls.get());
                    let range = start?;
                    range.SetText(cookie, 0, &[b'x' as u16])?;
                    let range = self.context.GetStart(cookie)?;
                    let end = self.context.GetEnd(cookie)?;
                    range.ShiftEndToRange(cookie, &end, TF_ANCHOR_END)?;
                    let property = self.context.GetProperty(&GUID_PROP_INPUTSCOPE);
                    status("document_property", &property, self.calls.get());
                    let document = property.and_then(|p| p.GetValue(cookie, &range));
                    status("document_value", &document, self.calls.get());
                    assert_eq!(self.calls.get(), 0, "document channel must not query owner");
                    let property = self.context.GetAppProperty(&GUID_PROP_INPUTSCOPE);
                    status("app_property", &property, self.calls.get());
                    let app = property.and_then(|p| p.GetValue(cookie, &range));
                    status("app_value", &app, self.calls.get());
                    let app = app?;
                    let scope: ITfInputScope = IUnknown::try_from(&app)?.cast()?;
                    assert!(
                        self.calls.get() > 0,
                        "application property must query owner"
                    );
                    let mut values = std::ptr::null_mut();
                    let mut count = 0;
                    scope.GetInputScopes(&mut values, &mut count)?;
                    assert_eq!(count, 1);
                    assert_eq!((*values).0, 0);
                    windows::Win32::System::Com::CoTaskMemFree(Some(values.cast()));
                }
                Ok(())
            }
        }

        fn historical_huiyi_data() -> crate::user_dictionary::UserDictionary {
            use crate::user_dictionary::{LearnedEntry, UserDictionary};
            let mut data = UserDictionary::default();
            for (text, count) in [("会议", 6), ("回忆", 20)] {
                data.learned.push(LearnedEntry {
                    pinyin: "hui'yi".into(),
                    text: text.into(),
                    count,
                });
            }
            for text in ["回忆", "会议"] {
                data.remember_selection(
                    &[crate::engine::LearningEvent {
                        pinyin: "hui'yi".into(),
                        text: text.into(),
                    }],
                    "",
                )
                .unwrap();
            }
            data
        }

        #[test]
        fn native_builtin_huiyi_numeric_feedback_is_immediate_and_durable() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let root = std::path::PathBuf::from(
                std::env::var_os("FLOWER_TEST_SCRATCH").expect("isolated scratch"),
            );
            let path = root.join(format!(
                "huiyi-{}-{}.json",
                std::process::id(),
                next_activation_token()
            ));
            assert!(!path.exists());
            let store = DictionaryStore::new(&path);
            // Failed queue admission must leave a successful host commit
            // visible without publishing an unpersisted personal preference.
            for (restored, stopped) in [(false, true), (false, false), (true, false)] {
                let scope: IUnknown = TestScope(vec![0]).into();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: Rc::new(Cell::new(0)),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                unsafe { host.manager.SetFocus(&host.document) }.unwrap();
                let (service, shared) = basic_service(&host);
                {
                    let data = store.load().unwrap();
                    let mut state = shared.borrow_mut();
                    let active = state.as_mut().unwrap();
                    active.lexicon = Lexicon::builtin().unwrap();
                    active.settings.ai_correction_enabled = false;
                    active.rankings = Arc::new(data.rankings.clone());
                    active.ranking_snapshot = Arc::new(data.ranking_snapshot());
                    active.ranking_data = data.clone();
                    active.learning =
                        Some(LearningWorker::start(store.clone(), data.generation).unwrap());
                    if stopped {
                        active.learning.as_mut().unwrap().shutdown().unwrap();
                    }
                }
                let sink: ITfKeyEventSink = service.cast().unwrap();
                for key in b"HUIYI" {
                    send_key(&sink, &host.context, *key);
                }
                let candidates = || {
                    shared.borrow().as_ref().unwrap().contexts[&context_key(&host.context)]
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .candidates
                        .clone()
                };
                assert_eq!(candidates()[0].text, if restored { "回忆" } else { "会议" });
                if !restored {
                    assert_eq!(candidates()[1].text, "回忆");
                    send_key(&sink, &host.context, b'2');
                    assert_eq!(read_document(&host, None), "回忆");
                    for key in b"HUIYI" {
                        send_key(&sink, &host.context, *key);
                    }
                    assert_eq!(
                        candidates()[0].text,
                        if stopped { "会议" } else { "回忆" },
                        "next input in the same context"
                    );
                }
                send_key(&sink, &host.context, 0x1B);
                let mut active = shared.borrow_mut().take().unwrap();
                active.learning.as_mut().unwrap().shutdown().unwrap();
                assert_eq!(active.local_data_error, stopped);
                if stopped {
                    assert!(active.ranking_data.learned.is_empty());
                    assert!(active.rankings.is_empty());
                    assert!(!path.exists());
                }
            }
            let persisted = store.load().unwrap();
            assert_eq!(
                persisted
                    .learned
                    .iter()
                    .find(|word| word.text == "回忆")
                    .unwrap()
                    .count,
                1
            );
            assert!(persisted
                .recent_words
                .iter()
                .any(|word| word.pinyin == "hui'yi" && word.text == "回忆"));
            std::fs::remove_file(path).unwrap();
        }

        #[test]
        fn native_scope_commit_publishes_rankings_and_worker() {
            // Keep the scope/commit fixture in the current builtin homophone band.
            // HUIYI's 会议/回忆 pair is independently covered by the numeric feedback test.
            use crate::engine::{Key, PinyinSession};
            use windows::core::w;
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE,
                WNDCLASSW, WS_POPUP,
            };
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let custom_class = w!("FlowerLearningCompatibilityTest");
            unsafe extern "system" fn custom_proc(
                window: windows::Win32::Foundation::HWND,
                message: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> windows::Win32::Foundation::LRESULT {
                DefWindowProcW(window, message, wparam, lparam)
            }
            let class = WNDCLASSW {
                lpfnWndProc: Some(custom_proc),
                lpszClassName: custom_class,
                ..Default::default()
            };
            assert_ne!(unsafe { RegisterClassW(&class) }, 0);
            let rich =
                unsafe { windows::Win32::System::LibraryLoader::LoadLibraryW(w!("Msftedit.dll")) }
                    .unwrap();
            let root = std::path::PathBuf::from(
                std::env::var_os("FLOWER_TEST_SCRATCH")
                    .expect("native learning test requires an explicitly isolated scratch root"),
            );
            assert!(root.is_absolute());
            for (index, (scopes, fail, allowed)) in [
                (Some(vec![0]), false, true),
                (Some(vec![57]), false, true),
                (Some(vec![58]), false, true),
                (Some(vec![3]), false, true),
                (Some(vec![50]), false, true),
                (Some(vec![52]), false, true),
                (Some(vec![53]), false, true),
                (Some(vec![54]), false, true),
                (Some(vec![55]), false, true),
                (Some(vec![68]), false, true),
                (Some(vec![31]), false, false),
                (Some(vec![61]), false, false),
                (Some(vec![0, 31]), false, false),
                (Some(vec![999]), false, false),
                (Some(vec![]), false, true),
                (None, false, true),
                (Some(vec![0]), true, true),
                (Some(vec![0]), false, false), // adaptive ranking explicitly disabled
                (Some(vec![0]), false, false), // learning disabled, with no worker
                (None, false, true),           // custom S04, AI remains unavailable
                (Some(vec![]), false, true),   // custom S08
                (None, false, false),          // compatibility explicitly disabled
                (Some(vec![]), false, false),  // compatibility explicitly disabled
                (Some(vec![31]), false, false), // custom password
                (Some(vec![61]), false, false), // custom private
                (Some(vec![999]), false, false), // custom unsupported
                (Some(vec![0]), true, false),  // custom failed property
                (None, false, false),          // custom focus identity lost
            ]
            .into_iter()
            .enumerate()
            {
                eprintln!("native learning scope case {index}");
                let value = scopes.map_or_else(VARIANT::default, |s| {
                    let scope: IUnknown = TestScope(s).into();
                    VARIANT::from(scope)
                });
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(value),
                    fail,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let window = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        if index >= 19 {
                            custom_class
                        } else if index % 2 == 0 {
                            w!("Edit")
                        } else {
                            w!("RICHEDIT50W")
                        },
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        100,
                        30,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .unwrap();
                let previous = unsafe { GetFocus() };
                let _ = unsafe { SetFocus(window) };
                COMPAT_VIEW.with(|v| v.set(window));
                if index == 27 {
                    let _ = unsafe { SetFocus(previous) };
                }
                unsafe { host.manager.SetFocus(&host.document) }.unwrap();
                assert_eq!(
                    focused_context_key(&host.manager),
                    Some(context_key(&host.context))
                );
                let path = root.join(format!(
                    "native-learning-{index}-{}-{}.json",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                assert!(!path.exists(), "test never reuses an existing store");
                let store = DictionaryStore::new(&path);
                let data = store.load().unwrap();
                let service: ITfTextInputProcessor = TextService::new().into();
                let implementation =
                    unsafe { <ITfTextInputProcessor as AsImpl<TextService>>::as_impl(&service) };
                *implementation.activation.borrow_mut() = Some(Activation {
                    ui: Rc::new(UiState::default()),
                    _activation_flags: 0,
                    thread_manager: host.manager.clone(),
                    keystroke_manager: host.manager.cast().unwrap(),
                    client_id: host.client,
                    contexts: HashMap::new(),
                    token: next_activation_token(),
                    owner_thread: std::thread::current().id(),
                    focus_epoch: 0,
                    foreground: true,
                    shown_context: None,
                    processing: false,
                    english: false,
                    shift: ShiftGesture::default(),
                    writing_gesture: WritingGesture::default(),
                    settings_worker: None,
                    ai_startup: None,
                    pending_lexicon: None,
                    context_generation: Rc::new(Cell::new(0)),
                    _thread_events: None,
                    _keyboard_events: None,
                    observed_key: None,
                    settings: Settings {
                        ai_correction_enabled: index < 19,
                        ai_undeclared_scope_compatibility: !matches!(index, 21 | 22),
                        ..Settings::default()
                    },
                    lexicon: Lexicon::builtin().unwrap(),
                    rankings: Arc::new(Vec::new()),
                    ranking_data: crate::user_dictionary::UserDictionary::default(),
                    ranking_snapshot: Arc::new(crate::engine::RankingSnapshot::default()),
                    auto_phrases: Arc::new(Vec::new()),
                    auto_phrase_lexicon: None,
                    adaptive_ranking_enabled: !matches!(index, 17 | 18),
                    learning: if index == 18 {
                        None
                    } else {
                        Some(LearningWorker::start(store, data.generation).unwrap())
                    },
                    _learning_registration: None,
                    local_data_error: false,
                    ai: None,
                    ai_unavailable: AiStatus::Unavailable,
                });
                let sink: ITfKeyEventSink = service.cast().unwrap();
                for key in b"HUIYI" {
                    send_key(&sink, &host.context, *key);
                }
                send_key(&sink, &host.context, 0x1B);
                assert!(implementation
                    .activation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .rankings
                    .is_empty());
                assert_eq!(read_document(&host, None), "");
                for key in b"HUIYI" {
                    send_key(&sink, &host.context, *key);
                }
                // An actual TSF write with no valid edit cookie must fail and
                // must not produce the successful outcome needed for publication.
                let rejected: ITfEditSession = {
                    let state = implementation.activation.borrow();
                    let entry = &state.as_ref().unwrap().contexts[&context_key(&host.context)];
                    let mut router = entry.router.clone();
                    EditSession::new(
                        host.context.clone(),
                        router.select_candidate(1).unwrap(),
                        entry.composition.clone(),
                        entry.controller,
                    )
                    .into()
                };
                assert!(unsafe { rejected.DoEditSession(u32::MAX) }.is_err());
                assert!(unsafe {
                    <ITfEditSession as AsImpl<EditSession>>::as_impl(&rejected).take_outcome()
                }
                .is_none());
                assert!(implementation
                    .activation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .rankings
                    .is_empty());
                match index % 4 {
                    0 => send_key(&sink, &host.context, b'2'),
                    1 => {
                        send_key(&sink, &host.context, 0x27);
                        send_key(&sink, &host.context, 0x0D);
                    }
                    2 => {
                        send_key(&sink, &host.context, 0x27);
                        send_key(&sink, &host.context, b' ');
                    }
                    _ => {
                        // Exercise the production mouse-action acceptance/TSF path.
                        // Geometry and successful-frame authorization live in popup.rs;
                        // this test begins at its emitted revision-bearing action,
                        // including the popup's shown-context publication.
                        implementation
                            .activation
                            .borrow_mut()
                            .as_mut()
                            .unwrap()
                            .shown_context = Some(context_key(&host.context));
                        let (token, thread, snapshot) = {
                            let state = implementation.activation.borrow();
                            let active = state.as_ref().unwrap();
                            (
                                active.token,
                                active.owner_thread,
                                active.contexts[&context_key(&host.context)]
                                    .popup_model
                                    .snapshot()
                                    .unwrap()
                                    .clone(),
                            )
                        };
                        implementation
                            .activation
                            .borrow_mut()
                            .as_mut()
                            .unwrap()
                            .foreground = false;
                        dispatch_popup_action(
                            &implementation.activation,
                            token,
                            thread,
                            CandidatePopupAction::Select {
                                revision: snapshot.revision,
                                page: snapshot.page,
                                index: 1,
                            },
                        );
                        assert!(implementation
                            .activation
                            .borrow()
                            .as_ref()
                            .unwrap()
                            .rankings
                            .is_empty());
                        implementation
                            .activation
                            .borrow_mut()
                            .as_mut()
                            .unwrap()
                            .foreground = true;
                        dispatch_popup_action(
                            &implementation.activation,
                            token,
                            thread,
                            CandidatePopupAction::Select {
                                revision: snapshot.revision,
                                page: snapshot.page,
                                index: 1,
                            },
                        );
                        let deadline = Instant::now() + Duration::from_secs(2);
                        while implementation
                            .activation
                            .borrow()
                            .as_ref()
                            .unwrap()
                            .processing
                        {
                            use windows::Win32::UI::WindowsAndMessaging::{
                                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
                            };
                            assert!(
                                Instant::now() < deadline,
                                "mouse edit session did not finish"
                            );
                            let mut message = MSG::default();
                            unsafe {
                                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                                    let _ = TranslateMessage(&message);
                                    DispatchMessageW(&message);
                                }
                            }
                            std::thread::yield_now();
                        }
                    }
                }
                assert_eq!(read_document(&host, None), "回忆");
                assert!(calls.get() > 0);
                let orders = implementation
                    .activation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .rankings
                    .clone();
                assert_eq!(!orders.is_empty(), allowed, "scope case {index}");
                if allowed {
                    assert_eq!(orders[0].candidates[0].text, "回忆");
                    assert_eq!(orders[0].candidates[0].pinyin, "hui'yi");
                    assert_eq!(orders[0].candidates[0].consumed, 5);
                }
                for key in b"HUIYI " {
                    send_key(&sink, &host.context, *key);
                }
                assert_eq!(
                    read_document(&host, None),
                    if allowed {
                        "回忆回忆"
                    } else {
                        "回忆会议"
                    },
                    "only a safe successful selection may gain the independent recent preference"
                );
                // A newly created TSF context must inherit the activation's orders,
                // not the stale snapshot of the context that committed the word.
                let mut fresh = None;
                let mut cookie = 0;
                let fresh_document = unsafe { host.manager.CreateDocumentMgr() }.unwrap();
                unsafe {
                    fresh_document
                        .CreateContext(host.client, 0, Some(&owner), &mut fresh, &mut cookie)
                        .unwrap();
                }
                let fresh = fresh.unwrap();
                let source: windows::Win32::UI::TextServices::ITfSource = fresh.cast().unwrap();
                let advice = unsafe { source.AdviseSink(&ITfContextOwner::IID, &owner) }.unwrap();
                unsafe {
                    fresh_document.Push(&fresh).unwrap();
                    host.manager.SetFocus(&fresh_document).unwrap();
                }
                for key in b"HUIYI" {
                    send_key(&sink, &fresh, *key);
                }
                {
                    let state = implementation.activation.borrow();
                    let entry = &state.as_ref().unwrap().contexts[&context_key(&fresh)];
                    assert_eq!(
                        entry.popup_model.snapshot().unwrap().candidates[0].text,
                        if allowed { "回忆" } else { "会议" },
                    );
                }
                send_key(&sink, &fresh, 0x1B);
                unsafe {
                    source.UnadviseSink(advice).unwrap();
                    fresh_document.Pop(TF_POPF_ALL).unwrap();
                    host.manager.SetFocus(&host.document).unwrap();
                }
                let mut active = implementation.activation.borrow_mut().take().unwrap();
                assert!(!active.local_data_error);
                if let Some(worker) = active.learning.as_mut() {
                    worker.shutdown().unwrap();
                }
                drop(active);
                let persisted = DictionaryStore::new(&path).load().unwrap();
                assert_eq!(!persisted.rankings.is_empty(), allowed);
                assert_eq!(persisted.selection_sequence, if allowed { 2 } else { 0 });
                assert_eq!(persisted.learned.len(), if allowed { 1 } else { 0 });
                if allowed {
                    assert!(persisted.learned.iter().any(|word| word.pinyin == "hui'yi"
                        && word.text == "回忆"
                        && word.count == 2));
                    assert_eq!(persisted.rankings[0].candidates[0].text, "回忆");
                    let mut restarted =
                        PinyinSession::from_lexicon(Lexicon::builtin().unwrap(), 9).unwrap();
                    restarted.set_ranking_snapshot(Arc::new(persisted.ranking_snapshot()));
                    restarted.set_ranking_orders(Arc::new(persisted.rankings));
                    for letter in "huiyi".chars() {
                        restarted
                            .process_key(KeyEvent::plain(Key::Char(letter)))
                            .unwrap();
                    }
                    assert_eq!(restarted.candidates_on_current_page()[0].text, "回忆");
                }
                COMPAT_VIEW.with(|v| v.set(Default::default()));
                let _ = unsafe { SetFocus(previous) };
                unsafe { DestroyWindow(window) }.unwrap();
            }
            unsafe { windows::Win32::Foundation::FreeLibrary(rich) }.unwrap();
        }

        #[test]
        fn native_auto_phrase_commit_is_safe_immediate_cross_context_and_durable() {
            use windows::core::w;
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
            };

            struct OwnedView(HWND, HWND);
            impl Drop for OwnedView {
                fn drop(&mut self) {
                    COMPAT_VIEW.with(|v| v.set(HWND::default()));
                    unsafe {
                        let _ = SetFocus(self.1);
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
            fn choose(
                shared: &SharedActivation,
                sink: &ITfKeyEventSink,
                context: &ITfContext,
                text: &str,
            ) {
                let pages = shared.borrow().as_ref().unwrap().contexts[&context_key(context)]
                    .popup_model
                    .snapshot()
                    .unwrap()
                    .page_count;
                for _ in 0..pages {
                    let index = shared.borrow().as_ref().unwrap().contexts[&context_key(context)]
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .candidates
                        .iter()
                        .position(|c| c.text == text && !c.is_ai() && !c.is_spelling());
                    if let Some(index) = index {
                        send_key(sink, context, b'1' + index as u8);
                        return;
                    }
                    send_key(sink, context, 0x22);
                }
                panic!("missing ordinary candidate {text}");
            }
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let root = std::path::PathBuf::from(
                std::env::var_os("FLOWER_TEST_SCRATCH")
                    .expect("native phrase test requires isolated scratch"),
            );
            assert!(root.is_absolute());
            let base = Lexicon::builtin().unwrap();
            for (index, (scopes, fail, compat, adaptive, allowed)) in [
                (Some(vec![0]), false, true, true, true),
                (Some(vec![61]), false, true, true, false),
                (Some(vec![999]), false, true, true, false),
                (None, false, true, true, true),
                (Some(vec![]), false, true, true, true),
                (None, false, false, true, false),
                (Some(vec![0]), false, true, false, false),
                (Some(vec![0]), true, true, true, false),
            ]
            .into_iter()
            .enumerate()
            {
                eprintln!("native auto phrase case {index}");
                let _keyboard = LocalKeyboard::set(Modifiers::NONE);
                let value = scopes.map_or_else(VARIANT::default, |scopes| {
                    let scope: IUnknown = TestScope(scopes).into();
                    VARIANT::from(scope)
                });
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(value),
                    fail,
                    calls: Rc::new(Cell::new(0)),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let previous = unsafe { GetFocus() };
                let window = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("Static"),
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        100,
                        30,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .unwrap();
                let _view = OwnedView(window, previous);
                COMPAT_VIEW.with(|v| v.set(window));
                let _ = unsafe { SetFocus(window) };
                unsafe { host.manager.SetFocus(&host.document) }.unwrap();
                let path = root.join(format!(
                    "native-auto-{}-{index}-{}.json",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                assert!(!path.exists());
                let store = DictionaryStore::new(&path);
                let data = store.load().unwrap();
                let service: ITfTextInputProcessor = TextService::new().into();
                let implementation =
                    unsafe { <ITfTextInputProcessor as AsImpl<TextService>>::as_impl(&service) };
                let shared = implementation.activation.clone();
                *shared.borrow_mut() = Some(Activation {
                    ui: Rc::new(UiState::default()),
                    _activation_flags: 0,
                    thread_manager: host.manager.clone(),
                    keystroke_manager: host.manager.cast().unwrap(),
                    client_id: host.client,
                    contexts: HashMap::new(),
                    token: next_activation_token(),
                    owner_thread: std::thread::current().id(),
                    focus_epoch: 0,
                    foreground: true,
                    shown_context: None,
                    processing: false,
                    english: false,
                    shift: ShiftGesture::default(),
                    writing_gesture: WritingGesture::default(),
                    settings_worker: None,
                    ai_startup: None,
                    pending_lexicon: None,
                    context_generation: Rc::new(Cell::new(0)),
                    _thread_events: None,
                    _keyboard_events: None,
                    observed_key: None,
                    settings: Settings {
                        ai_correction_enabled: false,
                        ai_undeclared_scope_compatibility: compat,
                        ..Settings::default()
                    },
                    lexicon: base.clone(),
                    rankings: Arc::new(Vec::new()),
                    ranking_data: crate::user_dictionary::UserDictionary::default(),
                    ranking_snapshot: Arc::new(crate::engine::RankingSnapshot::default()),
                    auto_phrases: Arc::new(Vec::new()),
                    auto_phrase_lexicon: None,
                    adaptive_ranking_enabled: adaptive,
                    learning: Some(LearningWorker::start(store.clone(), data.generation).unwrap()),
                    _learning_registration: None,
                    local_data_error: false,
                    ai: None,
                    ai_unavailable: AiStatus::Disabled,
                });
                let sink: ITfKeyEventSink = service.cast().unwrap();
                for key in b"XINJIAJUAN" {
                    send_key(&sink, &host.context, *key);
                }
                choose(&shared, &sink, &host.context, "新");
                choose(&shared, &sink, &host.context, "加");
                assert!(shared.borrow().as_ref().unwrap().auto_phrases.is_empty());
                choose(&shared, &sink, &host.context, "卷");
                assert_eq!(read_document(&host, None), "新加卷");
                assert_eq!(
                    shared.borrow().as_ref().unwrap().auto_phrases.len(),
                    usize::from(allowed),
                    "case {index}"
                );
                if allowed {
                    // Same activation, no disk reload or base index rebuild.
                    for key in b"XINJIAJUAN" {
                        send_key(&sink, &host.context, *key);
                    }
                    {
                        let state = shared.borrow();
                        let candidate = &state.as_ref().unwrap().contexts
                            [&context_key(&host.context)]
                            .popup_model
                            .snapshot()
                            .unwrap()
                            .candidates[0];
                        assert_eq!(candidate.text, "新加卷");
                        assert!(!candidate.is_ai() && !candidate.is_spelling());
                    }
                    send_key(&sink, &host.context, b'1');
                    assert_eq!(read_document(&host, None), "新加卷新加卷");
                    let mut fresh = None;
                    let mut cookie = 0;
                    let document = unsafe { host.manager.CreateDocumentMgr() }.unwrap();
                    unsafe {
                        document.CreateContext(
                            host.client,
                            0,
                            Some(&owner),
                            &mut fresh,
                            &mut cookie,
                        )
                    }
                    .unwrap();
                    let fresh = fresh.unwrap();
                    let source: windows::Win32::UI::TextServices::ITfSource = fresh.cast().unwrap();
                    let advice =
                        unsafe { source.AdviseSink(&ITfContextOwner::IID, &owner) }.unwrap();
                    unsafe {
                        document.Push(&fresh).unwrap();
                        host.manager.SetFocus(&document).unwrap();
                    }
                    for key in b"XJJ" {
                        send_key(&sink, &fresh, *key);
                    }
                    assert_eq!(
                        shared.borrow().as_ref().unwrap().contexts[&context_key(&fresh)]
                            .popup_model
                            .snapshot()
                            .unwrap()
                            .candidates[0]
                            .text,
                        "新加卷"
                    );
                    send_key(&sink, &fresh, 0x1B);
                    unsafe {
                        source.UnadviseSink(advice).unwrap();
                        document.Pop(TF_POPF_ALL).unwrap();
                        host.manager.SetFocus(&host.document).unwrap();
                    }
                }
                let mut active = shared.borrow_mut().take().unwrap();
                assert!(!active.local_data_error);
                active.learning.as_mut().unwrap().shutdown().unwrap();
                drop(active);
                let saved = store.load().unwrap();
                assert_eq!(saved.auto_phrases.len(), usize::from(allowed));
                if allowed {
                    assert_eq!(saved.auto_phrases[0].pinyin, "xin'jia'juan");
                    assert_eq!(saved.auto_phrases[0].text, "新加卷");
                }
                if path.exists() {
                    std::fs::remove_file(&path).unwrap();
                }
            }
        }

        #[test]
        fn native_owner_application_scope_path() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let calls = Rc::new(Cell::new(0));
            let scope: IUnknown = TestScope(vec![0]).into();
            let owner: IUnknown = ScopeOwner {
                value: RefCell::new(VARIANT::from(scope)),
                calls: calls.clone(),
                fail: false,
            }
            .into();
            let host = NativeDocument::with_owner(Some(&owner)).unwrap();
            let session: ITfEditSession = CompareScope {
                context: host.context.clone(),
                calls,
            }
            .into();
            unsafe {
                host.context
                    .RequestEditSession(host.client, &session, TF_ES_SYNC | TF_ES_READWRITE)
            }
            .unwrap()
            .ok()
            .unwrap();
        }

        #[test]
        fn native_ranking_prefix_is_fresh_bounded_and_scope_gated() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for (scope, allowed) in [(0, true), (31, false)] {
                let calls = Rc::new(Cell::new(0));
                let declared: IUnknown = TestScope(vec![scope]).into();
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(declared)),
                    calls: calls.clone(),
                    fail: false,
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let (service, shared) = ai_fixture(&host, &Rc::new(CapturedAi::default()), &calls);
                // ai_fixture starts a sample composition. Cancel that owned
                // sample before replacing its document with ranking probes.
                let sink: ITfKeyEventSink = service.cast().unwrap();
                send_key(&sink, &host.context, 0x1B);
                let target = {
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    EditTarget {
                        context_generation: Some(active.context_generation.get()),
                        switch_to_english: false,
                        promotion_claim: Rc::new(Cell::new(false)),
                        activation: shared.clone(),
                        thread_manager: host.manager.clone(),
                        token: active.token,
                        owner_thread: active.owner_thread,
                        key: super::context_key(&host.context).unwrap(),
                        focus_epoch: active.focus_epoch,
                    }
                };
                for (text, expected) in [
                    ("甲".repeat(40), "甲".repeat(32)),
                    ("𠀀".repeat(40), "𠀀".repeat(32)),
                    ("𠀀".to_owned() + &"甲".repeat(63), String::new()),
                    ("原文。新的位置".into(), "新的位置".into()),
                    ("另一个位置".into(), "另一个位置".into()),
                ] {
                    writing_fixture_edit(&host, Some(&text), false);
                    let before = RANKING_BODY_READS.with(Cell::get);
                    let prefix = capture_ranking_prefix(
                        &host.context,
                        host.client,
                        None,
                        target.clone(),
                        false,
                    );
                    assert_eq!(prefix, if allowed { expected } else { String::new() });
                    assert_eq!(
                        RANKING_BODY_READS.with(Cell::get) - before,
                        usize::from(allowed)
                    );
                }
                writing_fixture_edit(&host, None, true);
                let before = RANKING_BODY_READS.with(Cell::get);
                assert!(capture_ranking_prefix(
                    &host.context,
                    host.client,
                    None,
                    target.clone(),
                    false
                )
                .is_empty());
                assert_eq!(
                    RANKING_BODY_READS.with(Cell::get),
                    before,
                    "noncollapsed selection must not read text"
                );
                if allowed {
                    writing_fixture_edit(&host, Some("宿主前文"), false);
                    shared.borrow_mut().as_mut().unwrap().lexicon =
                        Lexicon::from_tsv("shi\t市\t1024").unwrap();
                    let sink: ITfKeyEventSink = service.cast().unwrap();
                    for key in b"SHI" {
                        send_key(&sink, &host.context, *key);
                    }
                    let composition = shared.borrow().as_ref().unwrap().contexts
                        [&super::context_key(&host.context).unwrap()]
                        .composition
                        .clone();
                    assert!(composition.is_some());
                    assert_eq!(
                        read_document(&host, None),
                        "宿主前文shi",
                        "ranking capture must never mutate host selection or text"
                    );
                    assert!(
                        target.is_current(),
                        "fixture target must still match the current activation and focus"
                    );
                    assert_eq!(
                        capture_ranking_prefix(
                            &host.context,
                            host.client,
                            composition,
                            target.clone(),
                            false
                        ),
                        "宿主前文",
                        "preedit must not be mistaken for host text"
                    );
                    send_key(&sink, &host.context, 0x1B);
                }
                let before = RANKING_BODY_READS.with(Cell::get);
                shared.borrow_mut().as_mut().unwrap().focus_epoch += 1;
                assert!(
                    capture_ranking_prefix(&host.context, host.client, None, target, false)
                        .is_empty()
                );
                assert_eq!(
                    RANKING_BODY_READS.with(Cell::get),
                    before,
                    "stale focus must not read text"
                );
                shared.borrow_mut().take();
            }
        }

        #[implement(ITfEditSession)]
        struct ReadDocument {
            context: ITfContext,
            terminate: Option<ActiveComposition>,
            text: Rc<RefCell<String>>,
        }

        impl ITfEditSession_Impl for ReadDocument_Impl {
            fn DoEditSession(&self, cookie: u32) -> Result<()> {
                if let Some(composition) = &self.terminate {
                    let owner: ITfContextOwnerCompositionServices = self.context.cast()?;
                    let view: ITfCompositionView = composition.handle.cast()?;
                    unsafe { owner.TerminateComposition(&view) }?;
                }
                let range = unsafe { self.context.GetStart(cookie) }?;
                let end = unsafe { self.context.GetEnd(cookie) }?;
                unsafe { range.ShiftEndToRange(cookie, &end, TF_ANCHOR_END) }?;
                // Owned test documents now include expansion results above
                // 800 characters; read the entire bounded fixture for assertions.
                let mut buffer = [0u16; 8192];
                let mut fetched = 0;
                unsafe { range.GetText(cookie, 0, &mut buffer, &mut fetched) }?;
                *self.text.borrow_mut() = String::from_utf16(&buffer[..fetched as usize])
                    .map_err(|_| Error::from(E_UNEXPECTED))?;
                Ok(())
            }
        }

        fn read_document(host: &NativeDocument, terminate: Option<ActiveComposition>) -> String {
            let flags = if terminate.is_some() {
                TF_ES_READWRITE
            } else {
                TF_ES_READ
            };
            let text = Rc::new(RefCell::new(String::new()));
            let session: ITfEditSession = ReadDocument {
                context: host.context.clone(),
                terminate,
                text: Rc::clone(&text),
            }
            .into();
            unsafe {
                host.context
                    .RequestEditSession(host.client, &session, TF_ES_SYNC | flags)
            }
            .unwrap()
            .ok()
            .unwrap();
            let result = text.borrow().clone();
            result
        }

        include!("keyboard_trace_tests.rs");
        include!("ranking_scope_tests.rs");

        fn send_key(sink: &ITfKeyEventSink, context: &ITfContext, key: u8) {
            let reads_before = RANKING_BODY_READS.with(Cell::get);
            assert!(
                unsafe { sink.OnTestKeyDown(context, WPARAM(key as usize), LPARAM(0)) }
                    .unwrap()
                    .as_bool(),
                "native TSF prediction for key {key:#x} must succeed"
            );
            assert_eq!(
                RANKING_BODY_READS.with(Cell::get),
                reads_before,
                "OnTest must not read ranking context"
            );
            assert!(
                unsafe { sink.OnKeyDown(context, WPARAM(key as usize), LPARAM(0)) }
                    .unwrap()
                    .as_bool(),
                "native TSF key {key:#x} must apply successfully"
            );
        }

        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }

        #[test]
        fn native_local_completion_commits_only_explicit_selection() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                active.lexicon = Lexicon::from_tsv(
                    "jun'bu'jian'huang'he\t君不见黄河\t1000\njun'bu'jian'huang'he'zhi'shui'tian'shang'lai\t君不见黄河之水天上来\t100\njun\t君\t100",
                ).unwrap();
                active.ai = None;
            }
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let _keys = LocalKeyboard::set(Modifiers::NONE);
            for key in b"JUNBUJIANHUANGHE" {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(read_document(&host, None), "junbujianhuanghe");
            let key = context_key(&host.context);
            let index = shared.borrow().as_ref().unwrap().contexts[&key]
                .router
                .session()
                .candidates_on_current_page()
                .iter()
                .position(|c| c.is_completion())
                .unwrap();
            assert!(index < 9);
            send_key(&sink, &host.context, b'1' + index as u8);
            assert_eq!(read_document(&host, None), "君不见黄河之水天上来");
            assert!(shared.borrow().as_ref().unwrap().contexts[&key]
                .router
                .pending_learning()
                .is_empty());
            assert!(shared.borrow().as_ref().unwrap().contexts[&key]
                .router
                .pending_promotions()
                .is_empty());
        }

        #[test]
        fn native_dormant_lexicon_prediction_and_first_real_input() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let _keys = LocalKeyboard::set(Modifiers::NONE);
            {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                active.lexicon = Lexicon::dormant();
                active.settings.ai_correction_enabled = false;
                active.pending_lexicon = Some("ni\t拟\t4294967295".into());
            }
            for vk in [0x09, 0x31, 0x11, 0x12, b'N' as usize] {
                let _ =
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(vk), LPARAM(1)) }.unwrap();
                assert!(shared.borrow().as_ref().unwrap().pending_lexicon.is_some());
                assert!(shared.borrow().as_ref().unwrap().lexicon.is_empty());
            }
            {
                let _shift = LocalKeyboard::set(Modifiers::SHIFT);
                send_key(&sink, &host.context, 0xde);
            }
            assert_eq!(read_document(&host, None), "“");
            assert!(shared.borrow().as_ref().unwrap().pending_lexicon.is_some());
            send_key(&sink, &host.context, b'N');
            assert!(shared.borrow().as_ref().unwrap().pending_lexicon.is_none());
            assert_eq!(
                shared.borrow().as_ref().unwrap().lexicon.lookup("ni")[0].text,
                "拟"
            );
            send_key(&sink, &host.context, b'I');
            send_key(&sink, &host.context, 0x20);
            assert_eq!(read_document(&host, None), "“拟");
            {
                let _shift = LocalKeyboard::set(Modifiers::SHIFT);
                send_key(&sink, &host.context, 0xde);
            }
            assert_eq!(read_document(&host, None), "“拟”");
            assert!(shared.borrow().as_ref().unwrap().pending_lexicon.is_none());
            assert!(shared.borrow().as_ref().unwrap().ai_startup.is_none());
        }

        #[test]
        #[ignore = "isolated activation resource measurement; FLOWER_CONSENT_TEST_DIR required"]
        fn native_activation_resource_probe() {
            assert!(
                !Lexicon::builtin_initialized(),
                "run this probe alone in a fresh process"
            );
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let dir = std::path::PathBuf::from(
                std::env::var_os("FLOWER_CONSENT_TEST_DIR").expect("isolated directory"),
            );
            let settings = SettingsStore::new(dir.join("activation-settings.json"));
            settings
                .save(&Settings {
                    ai_correction_enabled: false,
                    ..Settings::default()
                })
                .unwrap();
            let dictionary = DictionaryStore::new(dir.join("activation-dictionary.json"));
            let host = NativeDocument::new().unwrap();
            let mut object = TextService::new();
            object.stores = Some((settings, dictionary));
            let shared = Rc::clone(&object.activation);
            let processor: ITfTextInputProcessor = object.into();
            let now = std::time::Instant::now();
            let ids: windows::Win32::UI::TextServices::ITfClientId = host.manager.cast().unwrap();
            let service_client = unsafe { ids.GetClientId(&FLOWER_TEXT_SERVICE_CLSID) }.unwrap();
            assert_ne!(service_client, host.client);
            let activated = unsafe { processor.Activate(&host.manager, service_client) };
            println!("activation_elapsed_ms={}", now.elapsed().as_millis());
            // This unregistered service may not be accepted as a key sink by
            // the system manager. Measure only initialization before advise,
            // never claim this fixture proves registered-host activation.
            match activated {
                Ok(()) => {
                    assert!(shared.borrow().as_ref().unwrap().pending_lexicon.is_some());
                    unsafe { processor.Deactivate() }.unwrap();
                }
                Err(error) => {
                    assert_eq!(error.code(), E_INVALIDARG);
                    assert!(shared.borrow().is_none(), "failed advise must roll back");
                    println!("unregistered_advise_rejected=true");
                }
            }
            assert!(
                !Lexicon::builtin_initialized(),
                "activation must not load the input table"
            );
        }

        // The tests supply their own service and keyboard state. Starting
        // the installed TIP here can load an older Flower into the test
        // process and block repeated activation on the same apartment.
        fn activate_test_manager(manager: &ITfThreadMgr) -> Result<u32> {
            use windows::Win32::UI::TextServices::{
                ITfThreadMgrEx, TF_TMAE_NOACTIVATEKEYBOARDLAYOUT, TF_TMAE_NOACTIVATETIP,
            };
            let manager: ITfThreadMgrEx = manager.cast()?;
            let mut client = 0;
            unsafe {
                manager.ActivateEx(
                    &mut client,
                    TF_TMAE_NOACTIVATETIP | TF_TMAE_NOACTIVATEKEYBOARDLAYOUT,
                )?;
            }
            Ok(client)
        }

        struct NativeDocument {
            manager: ITfThreadMgr,
            document: ITfDocumentMgr,
            context: ITfContext,
            client: u32,
            owner_cookie: Option<u32>,
        }

        impl NativeDocument {
            fn new() -> Result<Self> {
                Self::with_owner(None)
            }

            fn with_owner(owner: Option<&IUnknown>) -> Result<Self> {
                let manager: ITfThreadMgr =
                    unsafe { CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER) }?;
                let client = activate_test_manager(&manager)?;
                let document = unsafe { manager.CreateDocumentMgr() }?;
                let mut context = None;
                let mut cookie = 0;
                unsafe {
                    document.CreateContext(client, 0, owner, &mut context, &mut cookie)?;
                }
                let context = context.ok_or_else(|| Error::from(E_UNEXPECTED))?;
                let owner_cookie = if let Some(owner) = owner {
                    let source: windows::Win32::UI::TextServices::ITfSource = context.cast()?;
                    Some(unsafe { source.AdviseSink(&ITfContextOwner::IID, owner) }?)
                } else {
                    None
                };
                unsafe {
                    document.Push(&context)?;
                    manager.SetFocus(&document)?;
                }
                Ok(Self {
                    manager,
                    document,
                    context,
                    client,
                    owner_cookie,
                })
            }
        }

        impl Drop for NativeDocument {
            fn drop(&mut self) {
                unsafe {
                    if let Some(cookie) = self.owner_cookie {
                        if let Ok(source) = self
                            .context
                            .cast::<windows::Win32::UI::TextServices::ITfSource>()
                        {
                            let _ = source.UnadviseSink(cookie);
                        }
                    }
                    let _ = self.manager.SetFocus(None::<&ITfDocumentMgr>);
                    let _ = self.document.Pop(TF_POPF_ALL);
                    let _ = self.manager.Deactivate();
                }
            }
        }

        #[test]
        fn native_context_entry_follows_emoji_candidate_setting() {
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            }
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let lexicon = Lexicon::builtin().unwrap();
            let page = |entry: &ContextEntry| {
                entry
                    .router
                    .session()
                    .candidates_on_current_page()
                    .iter()
                    .map(|candidate| candidate.text.clone())
                    .collect::<Vec<_>>()
            };
            let chinese = |page: &[String]| {
                page.iter()
                    .filter(|text| text.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
                    .count()
            };
            let disabled = Settings {
                emoji_candidates: false,
                ..Settings::default()
            };
            let mut entry = ContextEntry::new(&host.context, &disabled, &lexicon).unwrap();
            assert!(!entry.router.session().emoji_candidates());
            for character in "xixi".chars() {
                entry
                    .router
                    .process_key(KeyEvent::plain(crate::engine::Key::Char(character)))
                    .unwrap();
            }
            let without = page(&entry);
            assert!(
                !without.iter().any(|text| text.starts_with('(')),
                "emoticon offered while the switch is off: {without:?}"
            );
            assert!(chinese(&without) > 0, "{without:?}");

            // A settings reload (reactivation) reaches the live session through
            // the same sync the key path runs.
            let enabled = Settings {
                emoji_candidates: true,
                ..disabled.clone()
            };
            sync_emoji_candidates(&mut entry.router, &enabled);
            assert!(entry.router.session().emoji_candidates());
            let with = page(&entry);
            assert!(
                with.iter().any(|text| text == "(●'◡'●)"),
                "emoticon missing after enabling: {with:?}"
            );
            // The emoticon takes one slot of the page; every ordinary word still
            // shown was already offered before, only shifted by that slot.
            let with_chinese: Vec<&String> = with
                .iter()
                .filter(|text| text.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
                .collect();
            assert!(!with_chinese.is_empty(), "{with:?}");
            for word in &with_chinese {
                assert!(
                    without.iter().any(|text| text == *word),
                    "{word} appeared only after enabling emoticons: {with:?}"
                );
            }

            let fresh = ContextEntry::new(&host.context, &enabled, &lexicon).unwrap();
            assert!(fresh.router.session().emoji_candidates());
            let fresh_off = ContextEntry::new(&host.context, &disabled, &lexicon).unwrap();
            assert!(!fresh_off.router.session().emoji_candidates());
        }

        #[test]
        fn symbol_shortcut_matching_respects_settings_and_collisions() {
            let shortcuts = crate::settings::WritingShortcuts::default();
            let chord = Some(crate::settings::DEFAULT_SYMBOL_SHORTCUT);
            let control_shift = Modifiers {
                control: true,
                shift: true,
                alt: false,
                meta: false,
            };
            assert!(symbol_shortcut_matches(
                shortcuts,
                chord,
                0x48,
                control_shift
            ));
            // Disabled chords never fire.
            assert!(!symbol_shortcut_matches(
                shortcuts,
                None,
                0x48,
                control_shift
            ));
            // A chord colliding with a writing shortcut is ignored instead of
            // shadowing it.
            assert!(!symbol_shortcut_matches(
                shortcuts,
                Some(shortcuts.draft),
                0x31,
                control_shift
            ));
            // Wrong key or bare modifiers never match.
            assert!(!symbol_shortcut_matches(
                shortcuts,
                chord,
                0x48,
                Modifiers::NONE
            ));
            assert!(!symbol_shortcut_matches(
                shortcuts,
                chord,
                0x4b,
                control_shift
            ));
        }

        #[derive(Default)]
        struct CapturedAi {
            requests: RefCell<Vec<Request>>,
            response: RefCell<Option<Response>>,
            cancellations: Cell<usize>,
            stopped: Cell<bool>,
        }

        struct CapturingTransport {
            capture: Rc<CapturedAi>,
            scope_calls: Rc<Cell<u32>>,
        }

        impl AiTransport for CapturingTransport {
            fn submit(&self, request: Request) -> bool {
                assert!(
                    self.scope_calls.get() > 0,
                    "submit requires a real scope query"
                );
                self.capture.requests.borrow_mut().push(request);
                true
            }
            fn try_result(&self) -> Option<Response> {
                self.capture.response.borrow_mut().take()
            }
            fn cancel(&self) {
                self.capture
                    .cancellations
                    .set(self.capture.cancellations.get() + 1);
                self.capture.response.borrow_mut().take();
            }
            fn shutdown(&mut self) {
                self.capture.stopped.set(true);
            }
        }

        fn ai_fixture(
            host: &NativeDocument,
            capture: &Rc<CapturedAi>,
            calls: &Rc<Cell<u32>>,
        ) -> (ITfTextInputProcessor, SharedActivation) {
            let service: ITfTextInputProcessor = TextService::new().into();
            let implementation =
                unsafe { <ITfTextInputProcessor as AsImpl<TextService>>::as_impl(&service) };
            let shared = implementation.activation.clone();
            let generation = Rc::new(Cell::new(0));
            let events = ThreadEvents::subscribe(&host.manager, generation.clone()).unwrap();
            *shared.borrow_mut() = Some(Activation {
                ui: Rc::new(UiState::default()),
                _activation_flags: 0,
                thread_manager: host.manager.clone(),
                keystroke_manager: host.manager.cast().unwrap(),
                client_id: host.client,
                contexts: HashMap::new(),
                token: next_activation_token(),
                owner_thread: std::thread::current().id(),
                focus_epoch: 0,
                foreground: true,
                shown_context: None,
                processing: false,
                english: false,
                shift: ShiftGesture::default(),
                writing_gesture: WritingGesture::default(),
                settings_worker: None,
                ai_startup: None,
                pending_lexicon: None,
                context_generation: generation,
                _thread_events: Some(events),
                _keyboard_events: None,
                observed_key: None,
                settings: Settings::default(),
                lexicon: Lexicon::from_tsv("jin'tian'xin'qing\t今天新情\t100").unwrap(),
                rankings: Arc::new(Vec::new()),
                ranking_data: crate::user_dictionary::UserDictionary::default(),
                ranking_snapshot: Arc::new(crate::engine::RankingSnapshot::default()),
                auto_phrases: Arc::new(Vec::new()),
                auto_phrase_lexicon: None,
                adaptive_ranking_enabled: true,
                learning: None,
                _learning_registration: None,
                local_data_error: false,
                ai: Some(AiScheduler::new(Box::new(CapturingTransport {
                    capture: capture.clone(),
                    scope_calls: calls.clone(),
                }))),
                ai_unavailable: AiStatus::Unavailable,
            });
            let sink: ITfKeyEventSink = service.cast().unwrap();
            for key in b"JINTIANXINQING" {
                send_key(&sink, &host.context, *key);
            }
            {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                // No window is required for this owned document fixture.
                active.shown_context = Some(context_key(&host.context));
                let ai = active.ai.as_mut().unwrap();
                ai.last_input = Instant::now() - Duration::from_millis(300);
                assert!(!ai.attempted);
            }
            (service, shared)
        }

        /// Changes only this test thread's keyboard table; never injects input.
        struct LocalKeyboard([u8; 256]);
        impl LocalKeyboard {
            fn set(modifiers: Modifiers) -> Self {
                #[link(name = "user32")]
                extern "system" {
                    fn SetKeyboardState(state: *const u8) -> BOOL;
                }
                let mut old = [0; 256];
                unsafe {
                    GetKeyboardState(&mut old).unwrap();
                }
                let mut keys = [0; 256];
                for (vk, down) in [
                    (0x10, modifiers.shift),
                    (0x11, modifiers.control),
                    (0x12, modifiers.alt),
                    (0x5B, modifiers.meta),
                ] {
                    if down {
                        keys[vk] = 0x80;
                    }
                }
                assert!(unsafe { SetKeyboardState(keys.as_ptr()) }.as_bool());
                Self(old)
            }
        }
        impl Drop for LocalKeyboard {
            fn drop(&mut self) {
                #[link(name = "user32")]
                extern "system" {
                    fn SetKeyboardState(state: *const u8) -> BOOL;
                }
                assert!(unsafe { SetKeyboardState(self.0.as_ptr()) }.as_bool());
            }
        }

        #[test]
        fn native_keyboard_symbols_and_script_toggle() {
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            }
            let _apartment = Apartment;
            let _keyboard = LocalKeyboard::set(Modifiers::NONE);
            let host = NativeDocument::new().unwrap();
            let (service, shared) = ai_fixture(
                &host,
                &Rc::new(CapturedAi::default()),
                &Rc::new(Cell::new(0)),
            );
            let sink: ITfKeyEventSink = service.cast().unwrap();
            send_key(&sink, &host.context, 0x1B);
            shared.borrow_mut().as_mut().unwrap().lexicon =
                Lexicon::from_tsv("zhong'guo\t中国\t100").unwrap();
            // Start fresh so its router uses this small fixed lexicon.
            shared.borrow_mut().as_mut().unwrap().contexts.clear();
            for key in b"ZHONGGUO" {
                send_key(&sink, &host.context, *key);
            }
            let context = context_key(&host.context);
            let old = shared.borrow().as_ref().unwrap().contexts[&context]
                .popup_model
                .snapshot()
                .unwrap()
                .clone();
            let stale_ai = {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                let ticket = AiTicket {
                    id: 700,
                    token: active.token,
                    owner: active.owner_thread,
                    epoch: active.focus_epoch,
                    generation: active.context_generation.get(),
                    key: context,
                    revision: old.revision,
                };
                active.ai.as_mut().unwrap().pending = Some(AiPending {
                    ticket: ticket.clone(),
                    queued: Instant::now(),
                    dispatched: Some(Instant::now()),
                    input: None,
                    reading: false,
                });
                ticket
            };
            {
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                for _ in 0..3 {
                    assert!(
                        unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x46), LPARAM(0)) }
                            .unwrap()
                            .as_bool()
                    );
                }
                assert_eq!(
                    shared.borrow().as_ref().unwrap().settings.chinese_script,
                    crate::ChineseScript::Simplified
                );
                assert!(shared
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .ai
                    .as_ref()
                    .unwrap()
                    .pending
                    .is_some());
                assert!(
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(0x46), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
                assert!(
                    unsafe { sink.OnKeyDown(&host.context, WPARAM(0x46), LPARAM(1 << 30)) }
                        .unwrap()
                        .as_bool()
                );
                let state = shared.borrow();
                let active = state.as_ref().unwrap();
                assert_eq!(
                    active.settings.chinese_script,
                    crate::ChineseScript::Traditional
                );
                assert!(active.shift.pressed.is_none());
                assert!(active.ai.as_ref().unwrap().pending.is_none());
                assert!(!ai_ticket_valid(active, &stale_ai));
                let entry = &active.contexts[&context];
                assert_eq!(entry.router.pending_input(), "zhongguo");
                assert_eq!(
                    entry.router.session().candidates_on_current_page()[0].text,
                    "中國"
                );
                assert!(entry.popup_model.snapshot().unwrap().revision > old.revision);
                assert!(entry
                    .popup_model
                    .accept_action(&CandidatePopupAction::Select {
                        revision: old.revision,
                        page: old.page,
                        index: 0,
                    })
                    .is_err());
                assert!(entry.router.pending_learning().is_empty());
                assert!(entry.router.pending_promotions().is_empty());
            }
            let mut extra = None;
            let mut cookie = 0;
            unsafe {
                host.document
                    .CreateContext(host.client, 0, None, &mut extra, &mut cookie)
                    .unwrap();
                host.document.Push(extra.as_ref().unwrap()).unwrap();
            }
            let extra = extra.unwrap();
            for key in b"ZHONGGUO" {
                send_key(&sink, &extra, *key);
            }
            assert_eq!(
                shared.borrow().as_ref().unwrap().contexts[&context_key(&extra)]
                    .router
                    .session()
                    .candidates_on_current_page()[0]
                    .text,
                "中國"
            );
            {
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                send_key(&sink, &extra, 0x46);
                assert_eq!(
                    shared.borrow().as_ref().unwrap().contexts[&context]
                        .router
                        .session()
                        .candidates_on_current_page()[0]
                        .text,
                    "中国"
                );
                send_key(&sink, &extra, 0x46);
            }
            unsafe {
                host.document.Pop(0).unwrap();
            }
            assert_eq!(read_document(&host, None), "zhongguo");
            send_key(&sink, &host.context, 0x1B);
            let mut expected = String::new();
            for (vk, output) in (0x30..=0x39)
                .zip(["）", "！", "@", "#", "$", "%", "……", "&", "*", "（"])
                .chain(std::iter::once((0xBB, "+")))
            {
                for composing in [false, true] {
                    if composing {
                        for key in b"ZHONGGUO" {
                            send_key(&sink, &host.context, *key);
                        }
                        expected.push_str("中國");
                    }
                    {
                        let _keys = LocalKeyboard::set(Modifiers::SHIFT);
                        send_key(&sink, &host.context, vk);
                    }
                    expected.push_str(output);
                    assert_eq!(read_document(&host, None), expected);
                }
            }
            shared.borrow_mut().as_mut().unwrap().english = true;
            {
                let _keys = LocalKeyboard::set(Modifiers::CONTROL.with_shift());
                send_key(&sink, &host.context, 0x46);
            }
            assert!(shared.borrow().as_ref().unwrap().english);
            assert_eq!(
                shared.borrow().as_ref().unwrap().settings.chinese_script,
                crate::ChineseScript::Simplified
            );
            for modifiers in [
                Modifiers::CONTROL,
                Modifiers::CONTROL.with_shift().with_alt(),
                Modifiers::CONTROL.with_shift().with_meta(),
            ] {
                let _keys = LocalKeyboard::set(modifiers);
                assert!(
                    !unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x46), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
                assert!(
                    !unsafe { sink.OnKeyDown(&host.context, WPARAM(0x46), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            assert_eq!(read_document(&host, None), expected);
            shared.borrow_mut().take();
        }

        #[test]
        fn native_ai_startup_does_not_block_first_input_or_retry_failure() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (service, shared) = basic_service(&host);
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let _keys = LocalKeyboard::set(Modifiers::NONE);
            let (release, blocked) = std::sync::mpsc::channel();
            let (entered, started) = std::sync::mpsc::channel();
            let (token, owner) = {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                active.lexicon = Lexicon::dormant();
                active.pending_lexicon = Some("ni\t拟\t4294967295".into());
                active.settings.ai_correction_enabled = true;
                AI_STARTUP_TEST_INITIALIZER.with(|s| {
                    *s.borrow_mut() = Some(Box::new(move || {
                        entered.send(()).unwrap();
                        blocked.recv_timeout(Duration::from_secs(10)).unwrap();
                        Err(AiStatus::UnsafeDirectory)
                    }));
                });
                (active.token, active.owner_thread)
            };
            // The initializer cannot finish until explicitly released, yet the
            // production first-key/edit path must complete and retain overlay.
            send_key(&sink, &host.context, b'N');
            started.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(AI_STARTUP_TEST_INITIALIZER.with(|s| s.borrow().is_none()));
            send_key(&sink, &host.context, b'I');
            send_key(&sink, &host.context, 0x20);
            assert_eq!(read_document(&host, None), "拟");
            poll_ai_startup(&shared, token, owner);
            assert!(shared.borrow().as_ref().unwrap().ai_startup.is_some());
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while shared.borrow().as_ref().unwrap().ai_startup.is_some() {
                assert!(Instant::now() < deadline);
                poll_ai_startup(&shared, token, owner);
                std::thread::yield_now();
            }
            assert_eq!(
                shared.borrow().as_ref().unwrap().ai_unavailable,
                AiStatus::UnsafeDirectory
            );
            send_key(&sink, &host.context, b'N');
            send_key(&sink, &host.context, b'I');
            send_key(&sink, &host.context, 0x20);
            assert_eq!(read_document(&host, None), "拟拟");
            assert!(shared.borrow().as_ref().unwrap().ai_startup.is_none());
        }

        #[test]
        fn native_ai_startup_timer_identity_exit_gate_and_cancel_join() {
            use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
            };
            struct StartupTransport(Arc<AtomicBool>);
            impl AiTransport for StartupTransport {
                fn submit(&self, _: Request) -> bool {
                    false
                }
                fn try_result(&self) -> Option<Response> {
                    None
                }
                fn cancel(&self) {}
                fn shutdown(&mut self) {
                    self.0.store(true, AtomicOrdering::Release);
                }
            }
            impl Drop for StartupTransport {
                fn drop(&mut self) {
                    self.shutdown();
                }
            }
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (_service, shared) = basic_service(&host);
            let stopped = Arc::new(AtomicBool::new(false));
            let (release, blocked) = std::sync::mpsc::channel();
            let (sent, received) = std::sync::mpsc::channel();
            let (sender, result) = std::sync::mpsc::channel();
            let transport_stopped = stopped.clone();
            // Deliberately send before thread exit to test the nonblocking gate.
            let worker = AiStartupWorker {
                cancel: Arc::new(AtomicBool::new(false)),
                result,
                thread: Some(std::thread::spawn(move || {
                    let transport: Box<dyn AiTransport + Send> =
                        Box::new(StartupTransport(transport_stopped));
                    sender.send(Ok(transport)).ok().unwrap();
                    sent.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(10)).unwrap();
                })),
                _registration: ObjectRegistration::new(),
            };
            let (token, owner) = {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                active.ai = None;
                active.settings.ai_correction_enabled = true;
                active.ai_startup = Some(worker);
                (active.token, active.owner_thread)
            };
            received.recv_timeout(Duration::from_secs(2)).unwrap();
            poll_ai_startup(&shared, token, owner);
            assert!(shared.borrow().as_ref().unwrap().ai.is_none());
            assert!(shared.borrow().as_ref().unwrap().ai_startup.is_some());
            release.send(()).unwrap();
            {
                let mut state = shared.borrow_mut();
                // Startup belongs to the activation, not to its original context.
                state.as_mut().unwrap().context_generation.set(10);
                state.as_mut().unwrap().focus_epoch += 1;
            }
            poll_ai_startup(&shared, token.wrapping_add(1), owner);
            assert!(shared.borrow().as_ref().unwrap().ai_startup.is_some());
            let mut popup = CandidatePopupWindow::new().unwrap();
            let weak = Rc::downgrade(&shared);
            popup
                .set_idle_sink(Some(Rc::new(move || {
                    if let Some(shared) = weak.upgrade() {
                        ai_idle(&shared, token, owner);
                    }
                })))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while shared.borrow().as_ref().unwrap().ai_startup.is_some() {
                assert!(Instant::now() < deadline);
                let mut message = MSG::default();
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                std::thread::yield_now();
            }
            assert!(shared.borrow().as_ref().unwrap().ai.is_some());
            assert!(!stopped.load(AtomicOrdering::Acquire));
            shared.borrow_mut().as_mut().unwrap().ai = None;
            assert!(stopped.load(AtomicOrdering::Acquire));

            // Drop signals cancellation, waits for the in-flight initializer,
            // and destroys a late successful transport before releasing its pin.
            let stopped = Arc::new(AtomicBool::new(false));
            let transport_stopped = stopped.clone();
            let (release, blocked) = std::sync::mpsc::channel();
            let (entered, started) = std::sync::mpsc::channel();
            let worker = AiStartupWorker::start(move || {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(2)).unwrap();
                Ok(Box::new(StartupTransport(transport_stopped)))
            })
            .unwrap();
            started.recv_timeout(Duration::from_secs(2)).unwrap();
            let cancelled = worker.cancel.clone();
            let releaser = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !cancelled.load(AtomicOrdering::Acquire) {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                release.send(()).unwrap();
            });
            drop(worker);
            releaser.join().unwrap();
            assert!(stopped.load(AtomicOrdering::Acquire));
        }

        #[test]
        fn native_settings_worker_delay_coalesce_refocus_and_ai_off() {
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            }
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let (_service, shared) = ai_fixture(
                &host,
                &Rc::new(CapturedAi::default()),
                &Rc::new(Cell::new(0)),
            );
            let (token, owner) = {
                let mut state = shared.borrow_mut();
                let active = state.as_mut().unwrap();
                active.ai = None;
                active.settings.ai_correction_enabled = false;
                (active.token, active.owner_thread)
            };
            for refocus in [false, true] {
                let (release, blocked) = std::sync::mpsc::channel();
                let (entered, started) = std::sync::mpsc::channel();
                let started_at = Instant::now();
                queue_settings_check(shared.borrow_mut().as_mut().unwrap(), move || {
                    entered.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(2)).unwrap();
                    Ok(())
                })
                .unwrap();
                started.recv_timeout(Duration::from_secs(2)).unwrap();
                queue_settings_check(shared.borrow_mut().as_mut().unwrap(), || {
                    panic!("duplicate click must coalesce")
                })
                .unwrap();
                assert!(poll_settings_result(&shared, token, owner).is_none());
                println!(
                    "settings fixture queue+worker-start handshake: {:?}",
                    started_at.elapsed()
                );
                assert!(started_at.elapsed() < Duration::from_millis(500));
                if refocus {
                    shared.borrow_mut().as_mut().unwrap().focus_epoch += 1;
                }
                release.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                let mut result = None;
                while shared.borrow().as_ref().unwrap().settings_worker.is_some() {
                    result = poll_settings_result(&shared, token, owner).or(result);
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert_eq!(result, Some(Ok(())));
                assert!(shared.borrow().as_ref().unwrap().ai.is_none());
            }
            // Real 50ms popup timer, AI disabled, with a fake owner publisher.
            // Use a simulated launch, without executing an external program.
            let published = Rc::new(RefCell::new(Vec::new()));
            let mut popup = CandidatePopupWindow::new().unwrap();
            let weak = Rc::downgrade(&shared);
            let results = published.clone();
            popup
                .set_idle_sink(Some(Rc::new(move || {
                    if let Some(shared) = weak.upgrade() {
                        if let Some(result) = poll_settings_result(&shared, token, owner) {
                            results.borrow_mut().push(result);
                        }
                    }
                })))
                .unwrap();
            for fail in [false, true] {
                let before = Instant::now();
                queue_settings_check(shared.borrow_mut().as_mut().unwrap(), move || {
                    std::thread::sleep(Duration::from_millis(120));
                    if fail {
                        Err(AiStatus::UnsafeDirectory)
                    } else {
                        Ok(())
                    }
                })
                .unwrap();
                println!(
                    "settings fixture queue (120ms validator): {:?}",
                    before.elapsed()
                );
                assert!(before.elapsed() < Duration::from_millis(100));
                // The production idle entry itself must return while AI is off.
                ai_idle(&shared, token, owner);
                let deadline = Instant::now() + Duration::from_secs(2);
                while shared.borrow().as_ref().unwrap().settings_worker.is_some() {
                    use windows::Win32::UI::WindowsAndMessaging::{
                        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
                    };
                    let mut message = MSG::default();
                    unsafe {
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(published.borrow().last().unwrap().is_err(), fail);
            }
            assert_eq!(published.borrow().len(), 2);
            popup.set_idle_sink(None).unwrap();
            popup.destroy().unwrap();
            // Drop must wait for the validator and release no detached worker.
            let (entered, started) = std::sync::mpsc::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let (finished, done) = std::sync::mpsc::channel();
            queue_settings_check(shared.borrow_mut().as_mut().unwrap(), move || {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(2)).unwrap();
                finished.send(()).unwrap();
                Err(AiStatus::UnsafeDirectory)
            })
            .unwrap();
            started.recv_timeout(Duration::from_secs(2)).unwrap();
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                release.send(()).unwrap();
            });
            let before = Instant::now();
            shared.borrow_mut().take();
            println!(
                "settings fixture activation drop+join (80ms release): {:?}",
                before.elapsed()
            );
            assert!(before.elapsed() >= Duration::from_millis(60));
            done.try_recv().unwrap();
            releaser.join().unwrap();
        }

        fn tick_ai(shared: &SharedActivation) {
            let (token, owner) = {
                let state = shared.borrow();
                let active = state.as_ref().unwrap();
                (active.token, active.owner_thread)
            };
            ai_idle(shared, token, owner);
        }

        fn pump_ai(shared: &SharedActivation) {
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let reading = shared
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .ai
                    .as_ref()
                    .unwrap()
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.reading);
                if !reading {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "TSF did not deliver the asynchronous read session"
                );
                let mut message = MSG::default();
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                std::thread::yield_now();
            }
        }

        fn captured_reply(capture: &CapturedAi) {
            let id = capture.requests.borrow().last().unwrap().id;
            *capture.response.borrow_mut() = Some(Response {
                reading: String::new(),
                id,
                corrected: Some("今天心情".into()),
            });
        }

        #[test]
        fn native_ai_real_timer_reports_scope_no_suggestion_and_slow_result() {
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
            };
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for case in 0..3 {
                let scope: IUnknown = TestScope(vec![if case == 0 { 31 } else { 0 }]).into();
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (_service, shared) = ai_fixture(&host, &capture, &calls);
                let (token, thread) = {
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    (active.token, active.owner_thread)
                };
                struct PopupGuard(ActivationToken, ThreadId);
                impl Drop for PopupGuard {
                    fn drop(&mut self) {
                        close_thread_popup(self.0, self.1);
                    }
                }
                let mut popup = CandidatePopupWindow::new().unwrap();
                let weak = Rc::downgrade(&shared);
                popup
                    .set_idle_sink(Some(Rc::new(move || {
                        if let Some(shared) = weak.upgrade() {
                            ai_idle(&shared, token, thread);
                        }
                    })))
                    .unwrap();
                assert!(register_thread_popup(token, popup));
                let _popup_guard = PopupGuard(token, thread);
                let before = read_document(&host, None);
                let mut replied = false;
                let expected = [
                    AiStatus::ScopeBlocked(ScopeBlockReason::Sensitive),
                    AiStatus::NoSuggestion,
                    AiStatus::Suggested,
                ][case];
                let deadline = Instant::now() + Duration::from_secs(3);
                // This loop dispatches real WM_TIMER messages; it never calls tick_ai.
                while ai_status(shared.borrow().as_ref().unwrap()) != expected {
                    assert!(Instant::now() < deadline, "timer status case {case}");
                    let mut message = MSG::default();
                    unsafe {
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                    if case != 0 && !replied && !capture.requests.borrow().is_empty() {
                        if case == 2 {
                            shared
                                .borrow_mut()
                                .as_mut()
                                .unwrap()
                                .ai
                                .as_mut()
                                .unwrap()
                                .pending
                                .as_mut()
                                .unwrap()
                                .dispatched = Some(Instant::now() - Duration::from_millis(1200));
                            captured_reply(&capture);
                        } else {
                            *capture.response.borrow_mut() = Some(Response {
                                reading: String::new(),
                                id: capture.requests.borrow().last().unwrap().id,
                                corrected: None,
                            });
                        }
                        replied = true;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(capture.requests.borrow().len(), usize::from(case != 0));
                assert_eq!(
                    read_document(&host, None),
                    before,
                    "timer never writes preedit"
                );
                if case == 2 {
                    assert!(shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .contexts
                        .get(&context_key(&host.context))
                        .unwrap()
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .candidates[1]
                        .is_ai());
                }
                shared
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .ai
                    .as_mut()
                    .unwrap()
                    .input();
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    AiStatus::Waiting
                );
                if case == 1 {
                    shared
                        .borrow_mut()
                        .as_mut()
                        .unwrap()
                        .ai
                        .as_mut()
                        .unwrap()
                        .last_input =
                        Instant::now() - Duration::from_millis(crate::ai::DEBOUNCE_MS + 1);
                    tick_ai(&shared);
                    pump_ai(&shared);
                    {
                        let mut state = shared.borrow_mut();
                        let pending = state
                            .as_mut()
                            .unwrap()
                            .ai
                            .as_mut()
                            .unwrap()
                            .pending
                            .as_mut()
                            .unwrap();
                        // Model an accepted read session that has not delivered
                        // its cookie: no source is retained or sent by that gate.
                        pending.dispatched = None;
                        pending.input = None;
                        pending.reading = true;
                        pending.queued = Instant::now()
                            - Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS + 1);
                    }
                    tick_ai(&shared);
                    assert_eq!(
                        ai_status(shared.borrow().as_ref().unwrap()),
                        AiStatus::EditFailed
                    );
                    assert!(shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .ai
                        .as_ref()
                        .unwrap()
                        .pending
                        .is_none());
                }
                shared
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .settings
                    .ai_correction_enabled = false;
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    AiStatus::Disabled
                );
                shared
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .settings
                    .ai_correction_enabled = true;
                shared.borrow_mut().as_mut().unwrap().ai = None;
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    AiStatus::Unavailable
                );
                drop(shared.borrow_mut().take());
            }
        }

        #[test]
        fn native_ai_late_read_callbacks_enforce_their_own_deadlines() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for publication in [false, true] {
                let scope: IUnknown = TestScope(vec![0]).into();
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (_service, shared) = ai_fixture(&host, &capture, &calls);
                tick_ai(&shared);
                pump_ai(&shared);
                let ticket = {
                    let mut state = shared.borrow_mut();
                    let pending = state
                        .as_mut()
                        .unwrap()
                        .ai
                        .as_mut()
                        .unwrap()
                        .pending
                        .as_mut()
                        .unwrap();
                    let past =
                        Instant::now() - Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS + 1);
                    pending.reading = true;
                    if publication {
                        pending.dispatched = Some(past);
                    } else {
                        pending.queued = past;
                        pending.dispatched = None;
                        pending.input = None;
                    }
                    pending.ticket.clone()
                };
                capture.requests.borrow_mut().clear();
                let session: ITfEditSession = AiReadSession {
                    activation: Rc::downgrade(&shared),
                    ticket: ticket.clone(),
                    context: host.context.clone(),
                    manager: host.manager.clone(),
                    response: publication.then(|| Response {
                        reading: String::new(),
                        id: ticket.id,
                        corrected: Some("今天心情".into()),
                    }),
                    _registration: ObjectRegistration::new(),
                }
                .into();
                let hr = unsafe {
                    host.context
                        .RequestEditSession(host.client, &session, TF_ES_ASYNC | TF_ES_READ)
                }
                .unwrap();
                assert!(hr.is_ok());
                pump_ai(&shared); // No timer tick can clean pending first.
                assert!(capture.requests.borrow().is_empty());
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    if publication {
                        AiStatus::Failed
                    } else {
                        AiStatus::EditFailed
                    }
                );
                assert!(shared
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .ai
                    .as_ref()
                    .unwrap()
                    .pending
                    .is_none());
                assert_eq!(
                    shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .contexts
                        .get(&context_key(&host.context))
                        .unwrap()
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .candidates
                        .len(),
                    1
                );
                drop(shared.borrow_mut().take());
            }
        }

        #[test]
        fn native_ai_read_scope_matrix_and_source() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            use windows::Win32::UI::TextServices::*;
            use ScopeBlockReason::*;
            for (scopes, fail, expected_reason) in [
                (Some(vec![IS_DEFAULT.0]), false, None),
                (Some(vec![IS_TEXT.0]), false, None),
                (Some(vec![IS_CHAT.0]), false, None),
                (Some(vec![IS_SEARCH.0]), false, None),
                (Some(vec![IS_SEARCH_INCREMENTAL.0]), false, None),
                (Some(vec![IS_CHINESE_HALFWIDTH.0]), false, None),
                (Some(vec![IS_CHINESE_FULLWIDTH.0]), false, None),
                (Some(vec![IS_NATIVE_SCRIPT.0]), false, None),
                (Some(vec![IS_CHAT_WITHOUT_EMOJI.0]), false, None),
                (Some(vec![0, 57, 58]), false, None),
                (Some(vec![31]), false, Some(Sensitive)),
                (Some(vec![61]), false, Some(Sensitive)),
                (Some(vec![63]), false, Some(Sensitive)),
                (Some(vec![64]), false, Some(Sensitive)),
                (Some(vec![65]), false, Some(Sensitive)),
                (Some(vec![66]), false, Some(Sensitive)),
                (Some(vec![0, 31]), false, Some(Sensitive)),
                (Some(vec![999, 61]), false, Some(Sensitive)),
                (Some(vec![999]), false, Some(Unsupported)),
                (Some(vec![]), false, Some(Empty)),
                (None, false, Some(Undeclared)),
                (Some(vec![0]), true, Some(Value)),
            ] {
                let allowed = expected_reason.is_none();
                let value = scopes.map_or_else(VARIANT::default, |s| {
                    let scope: IUnknown = TestScope(s).into();
                    VARIANT::from(scope)
                });
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(value),
                    fail,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (service, shared) = ai_fixture(&host, &capture, &calls);
                assert!(capture.requests.borrow().is_empty());
                let calls_before_ai = calls.get();
                tick_ai(&shared);
                pump_ai(&shared);
                assert!(calls.get() > calls_before_ai);
                assert_eq!(capture.requests.borrow().len(), usize::from(allowed));
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    if allowed {
                        AiStatus::Checking
                    } else {
                        AiStatus::ScopeBlocked(expected_reason.unwrap())
                    }
                );
                if allowed {
                    assert_eq!(capture.requests.borrow()[0].text, "今天新情");
                    let raw = shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .contexts
                        .get(&context_key(&host.context))
                        .unwrap()
                        .router
                        .ai_input()
                        .unwrap()
                        .raw;
                    assert_eq!(raw, "jintianxinqing");
                }
                let active = shared.borrow_mut().take();
                drop(active);
                assert!(capture.stopped.get());
                drop(service);
            }
        }

        #[test]
        fn native_ai_publication_rechecks_privacy_and_selects_without_learning() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for sensitive in [true, false] {
                let scope: IUnknown = TestScope(vec![0]).into();
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (service, shared) = ai_fixture(&host, &capture, &calls);
                tick_ai(&shared);
                pump_ai(&shared);
                assert_eq!(capture.requests.borrow().len(), 1);
                let before = read_document(&host, None);
                let previous_calls = calls.get();
                if sensitive {
                    let scope: IUnknown = TestScope(vec![31]).into();
                    let owner_interface: ITfContextOwner = owner.cast().unwrap();
                    let implementation = unsafe {
                        <ITfContextOwner as AsImpl<ScopeOwner>>::as_impl(&owner_interface)
                    };
                    *implementation.value.borrow_mut() = VARIANT::from(scope);
                }
                captured_reply(&capture);
                tick_ai(&shared);
                pump_ai(&shared);
                assert!(calls.get() > previous_calls);
                assert_eq!(
                    read_document(&host, None),
                    before,
                    "AI must not write preedit"
                );
                let snapshot = shared
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .contexts
                    .get(&context_key(&host.context))
                    .unwrap()
                    .popup_model
                    .snapshot()
                    .unwrap()
                    .clone();
                assert_eq!(snapshot.candidates.len(), if sensitive { 1 } else { 2 });
                assert_eq!(
                    ai_status(shared.borrow().as_ref().unwrap()),
                    if sensitive {
                        AiStatus::ScopeBlocked(ScopeBlockReason::Sensitive)
                    } else {
                        AiStatus::Suggested
                    }
                );
                if !sensitive {
                    captured_reply(&capture);
                    tick_ai(&shared);
                    pump_ai(&shared);
                    assert_eq!(
                        shared
                            .borrow()
                            .as_ref()
                            .unwrap()
                            .contexts
                            .get(&context_key(&host.context))
                            .unwrap()
                            .popup_model
                            .snapshot()
                            .unwrap()
                            .revision,
                        snapshot.revision,
                        "a duplicate result must not republish"
                    );
                    let sink: ITfKeyEventSink = service.cast().unwrap();
                    send_key(&sink, &host.context, b'2');
                    assert_eq!(read_document(&host, None), "今天心情");
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    assert!(active.rankings.is_empty());
                    assert!(active
                        .contexts
                        .get(&context_key(&host.context))
                        .unwrap()
                        .router
                        .pending_promotions()
                        .is_empty());
                }
                drop(shared.borrow_mut().take());
                drop(service);
            }
        }

        #[test]
        fn native_builtin_spelling_suggestions_commit_without_learning() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for (raw, gold) in [("xuexo", "学习"), ("xueerunishuixingzhou", "学如逆水行舟")]
            {
                eprintln!("native ordinary spelling case: {raw}");
                let scope: IUnknown = TestScope(vec![0]).into();
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (service, shared) = ai_fixture(&host, &capture, &calls);
                let sink: ITfKeyEventSink = service.cast().unwrap();
                send_key(&sink, &host.context, 0x1B);
                {
                    let mut state = shared.borrow_mut();
                    let active = state.as_mut().unwrap();
                    active.contexts.clear();
                    active.lexicon = Lexicon::builtin().unwrap();
                }
                for key in raw.bytes() {
                    send_key(&sink, &host.context, key.to_ascii_uppercase());
                }
                let (index, rankings) = {
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    let snapshot = active.contexts[&context_key(&host.context)]
                        .popup_model
                        .snapshot()
                        .unwrap();
                    let index = snapshot
                        .candidates
                        .iter()
                        .position(|c| c.text == gold)
                        .unwrap();
                    assert!(snapshot.candidates[index].is_spelling());
                    assert!(!snapshot.candidates[index].is_ai());
                    assert_ne!(read_document(&host, None), gold);
                    (index, active.rankings.clone())
                };
                send_key(&sink, &host.context, b'1' + index as u8);
                assert_eq!(read_document(&host, None), gold);
                {
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    let router = &active.contexts[&context_key(&host.context)].router;
                    assert!(router.pending_learning().is_empty());
                    assert!(router.pending_promotions().is_empty());
                    assert_eq!(active.rankings, rankings);
                }
                drop(shared.borrow_mut().take());
                drop(service);
            }
        }

        #[test]
        fn native_ai_builtin_spelling_real_timer_response_proof_and_commit() {
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_TIMER,
            };
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for accepted in [true, false] {
                let scope: IUnknown = TestScope(vec![0]).into();
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (service, shared) = ai_fixture(&host, &capture, &calls);
                let sink: ITfKeyEventSink = service.cast().unwrap();
                send_key(&sink, &host.context, 0x1B);
                {
                    let mut state = shared.borrow_mut();
                    let active = state.as_mut().unwrap();
                    active.contexts.clear();
                    active.lexicon = Lexicon::builtin().unwrap();
                }
                for key in b"XUANZAIZAINALISHANGBAN" {
                    send_key(&sink, &host.context, *key);
                }
                let (token, thread, original) = {
                    let mut state = shared.borrow_mut();
                    let active = state.as_mut().unwrap();
                    active.shown_context = Some(context_key(&host.context));
                    active.ai.as_mut().unwrap().last_input =
                        Instant::now() - Duration::from_millis(300);
                    let snapshot = active.contexts[&context_key(&host.context)]
                        .popup_model
                        .snapshot()
                        .unwrap()
                        .clone();
                    // Spoken ranking retains 悬在 and now prefers 那.
                    // The positive response repairs only the edited first syllable.
                    assert_eq!(snapshot.candidates[0].text, "悬在在那里上班");
                    (active.token, active.owner_thread, snapshot)
                };
                struct PopupGuard(ActivationToken, ThreadId);
                impl Drop for PopupGuard {
                    fn drop(&mut self) {
                        close_thread_popup(self.0, self.1);
                    }
                }
                let mut popup = CandidatePopupWindow::new().unwrap();
                let weak = Rc::downgrade(&shared);
                popup
                    .set_idle_sink(Some(Rc::new(move || {
                        if let Some(shared) = weak.upgrade() {
                            ai_idle(&shared, token, thread);
                        }
                    })))
                    .unwrap();
                assert!(register_thread_popup(token, popup));
                let _popup_guard = PopupGuard(token, thread);
                let before = read_document(&host, None);
                let initial_rankings = shared.borrow().as_ref().unwrap().rankings.clone();
                let mut replied = false;
                let mut timers = 0;
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    assert!(
                        Instant::now() < deadline,
                        "spelling timer response accepted={accepted}"
                    );
                    let mut message = MSG::default();
                    unsafe {
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            timers += usize::from(message.message == WM_TIMER);
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                    if !replied && !capture.requests.borrow().is_empty() {
                        let requests = capture.requests.borrow();
                        assert_eq!(requests.len(), 1);
                        let request = &requests[0];
                        assert_eq!(request.text, "悬在在那里上班");
                        assert_eq!(request.raw, "xuanzaizainalishangban");
                        assert_eq!(request.reading, "xuan'zai'zai'na'li'shang'ban");
                        *capture.response.borrow_mut() = Some(Response {
                            id: request.id,
                            corrected: Some(
                                if accepted {
                                    "现在在那里上班"
                                } else {
                                    // A valid first repair cannot authorize an unrelated 那→哪.
                                    "现在在哪里上班"
                                }
                                .into(),
                            ),
                            reading: "xian'zai'zai'na'li'shang'ban".into(),
                        });
                        replied = true;
                    }
                    if replied
                        && shared
                            .borrow()
                            .as_ref()
                            .unwrap()
                            .ai
                            .as_ref()
                            .unwrap()
                            .pending
                            .is_none()
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(timers > 0, "only real WM_TIMER dispatch drives this test");
                assert_eq!(capture.requests.borrow().len(), 1);
                assert_eq!(
                    read_document(&host, None),
                    before,
                    "AI publication is read-only"
                );
                {
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    let snapshot = active.contexts[&context_key(&host.context)]
                        .popup_model
                        .snapshot()
                        .unwrap();
                    assert_eq!(snapshot.candidates[0], original.candidates[0]);
                    if accepted {
                        assert_eq!(snapshot.candidates[1].text, "现在在那里上班");
                        assert!(snapshot.candidates[1].is_ai());
                        assert_eq!(ai_status(active), AiStatus::Suggested);
                    } else {
                        assert_eq!(snapshot, &original);
                        assert!(snapshot.candidates.iter().all(|c| !c.is_ai()));
                    }
                }
                if accepted {
                    send_key(&sink, &host.context, b'2');
                    assert_eq!(read_document(&host, None), "现在在那里上班");
                }
                {
                    let state = shared.borrow();
                    let active = state.as_ref().unwrap();
                    let router = &active.contexts[&context_key(&host.context)].router;
                    assert!(router.pending_learning().is_empty());
                    assert!(router.pending_promotions().is_empty());
                    assert_eq!(active.rankings, initial_rankings);
                }
                if !accepted {
                    assert_eq!(
                        read_document(&host, None),
                        before,
                        "rejected proof must not commit"
                    );
                    send_key(&sink, &host.context, 0x1B);
                    assert_eq!(read_document(&host, None), "");
                }
                drop(shared.borrow_mut().take());
                drop(service);
            }
        }

        #[test]
        #[ignore = "requires FLOWER_AI_TEST_HELPER and FLOWER_AI_TEST_PIPE for a verified packaged helper; isolated TSF, no installation"]
        fn native_ai_builtin_packaged_real_timer_model_and_commit() {
            use std::os::windows::ffi::OsStrExt;
            use std::process::{Child, Command, Stdio};
            use windows::core::PCWSTR;
            use windows::Win32::System::Pipes::WaitNamedPipeW;
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_TIMER,
            };
            struct Broker(Child);
            impl Drop for Broker {
                fn drop(&mut self) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
            // Observe the production transport without fabricating or changing any payload.
            struct ObservedClient {
                client: crate::ai::ipc::AiClient,
                requests: Rc<RefCell<Vec<Request>>>,
                responses: Rc<RefCell<Vec<Response>>>,
                calls: Rc<Cell<u32>>,
            }
            impl AiTransport for ObservedClient {
                fn submit(&self, request: Request) -> bool {
                    assert!(
                        self.calls.get() > 0,
                        "real read-cookie scope query required"
                    );
                    if !self.client.submit(request.clone()) {
                        return false;
                    }
                    println!(
                        "request id={} raw={} source={} reading={}",
                        request.id, request.raw, request.text, request.reading
                    );
                    self.requests.borrow_mut().push(request);
                    true
                }
                fn try_result(&self) -> Option<Response> {
                    let response = self.client.try_result()?;
                    println!(
                        "response id={} corrected={:?} reading={}",
                        response.id, response.corrected, response.reading
                    );
                    self.responses.borrow_mut().push(response.clone());
                    Some(response)
                }
                fn cancel(&self) {
                    self.client.cancel();
                }
                fn shutdown(&mut self) {
                    self.client.shutdown();
                }
            }
            struct PopupGuard(ActivationToken, ThreadId);
            impl Drop for PopupGuard {
                fn drop(&mut self) {
                    close_thread_popup(self.0, self.1);
                }
            }
            fn pump_for(duration: Duration, timers: &mut usize) {
                let until = Instant::now() + duration;
                loop {
                    let mut message = MSG::default();
                    unsafe {
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            *timers += usize::from(message.message == WM_TIMER);
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                    if Instant::now() >= until {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let helper = std::path::PathBuf::from(
                std::env::var_os("FLOWER_AI_TEST_HELPER")
                    .expect("explicit verified helper required"),
            );
            assert!(helper.is_absolute());
            let pipe = std::env::var_os("FLOWER_AI_TEST_PIPE")
                .expect("explicit canonical helper/version/SID pipe required");
            let wide: Vec<u16> = pipe.encode_wide().chain(Some(0)).collect();
            // Refuse an already running endpoint: never borrow or stop somebody else's broker.
            assert!(
                !unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 1) }.as_bool(),
                "endpoint already occupied"
            );
            let mut broker = Broker(
                Command::new(&helper)
                    .arg("--ai-server")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while !unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 50) }.as_bool() {
                assert!(
                    broker.0.try_wait().unwrap().is_none(),
                    "owned broker exited"
                );
                assert!(Instant::now() < deadline, "owned broker did not bind");
                std::thread::sleep(Duration::from_millis(5));
            }
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let builtin = Lexicon::builtin().unwrap();
            // Allows reusing the already established fast/completed-pause evidence.
            let overlap_only = std::env::var_os("FLOWER_AI_TEST_OVERLAP_ONLY").is_some();
            for (slow, overlap) in [(false, true), (false, false), (true, false)] {
                if overlap_only && !overlap {
                    continue;
                }
                for (raw, source, expected) in [
                    // The TSF fixture uses spoken ranking. A repair at the
                    // beginning must preserve an unrelated 那 later on.
                    (
                        "xuanzaizainalishangban",
                        "悬在在那里上班",
                        Some("现在在那里上班"),
                    ),
                    (
                        "xainzaizainalishangban",
                        "喜爱内在在那里上班",
                        Some("现在在那里上班"),
                    ),
                    // Changing 再/栽 as well is outside the spelling edit.
                    // Require the local spelling fallback to remain selectable.
                    ("xiaanzaizainalishangban", "下岸再在那里上班", None),
                    ("xinzaizainalishangban", "新栽在哪里上班", None),
                    ("xianzaizainalishangban", "现在在哪里上班", None),
                    ("womenxuanzainalijianmian", "我们选在哪里见面", None),
                ] {
                    if overlap
                        && ![
                            "xuanzaizainalishangban",
                            "xainzaizainalishangban",
                            "xiaanzaizainalishangban",
                        ]
                        .contains(&raw)
                    {
                        continue;
                    }
                    println!("case slow={slow} overlap={overlap} raw={raw}");
                    let scope: IUnknown = TestScope(vec![0]).into();
                    let calls = Rc::new(Cell::new(0));
                    let owner: IUnknown = ScopeOwner {
                        value: RefCell::new(VARIANT::from(scope)),
                        fail: false,
                        calls: calls.clone(),
                    }
                    .into();
                    let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                    let capture = Rc::new(CapturedAi::default());
                    let (service, shared) = ai_fixture(&host, &capture, &calls);
                    let sink: ITfKeyEventSink = service.cast().unwrap();
                    send_key(&sink, &host.context, 0x1B);
                    let requests = Rc::new(RefCell::new(Vec::new()));
                    let responses = Rc::new(RefCell::new(Vec::new()));
                    let (token, thread) = {
                        let mut state = shared.borrow_mut();
                        let active = state.as_mut().unwrap();
                        active.contexts.clear();
                        active.lexicon = builtin.clone();
                        active.ai = Some(AiScheduler::new(Box::new(ObservedClient {
                            client: crate::ai::ipc::AiClient::start(helper.clone()).unwrap(),
                            requests: requests.clone(),
                            responses: responses.clone(),
                            calls: calls.clone(),
                        })));
                        (active.token, active.owner_thread)
                    };
                    let mut popup = CandidatePopupWindow::new().unwrap();
                    let weak = Rc::downgrade(&shared);
                    popup
                        .set_idle_sink(Some(Rc::new(move || {
                            if let Some(shared) = weak.upgrade() {
                                ai_idle(&shared, token, thread);
                            }
                        })))
                        .unwrap();
                    assert!(register_thread_popup(token, popup));
                    let _popup_guard = PopupGuard(token, thread);
                    let mut timers = 0;
                    for (index, key) in raw.bytes().enumerate() {
                        send_key(&sink, &host.context, key.to_ascii_uppercase());
                        shared.borrow_mut().as_mut().unwrap().shown_context =
                            Some(context_key(&host.context));
                        if overlap && index == 10 {
                            let deadline = Instant::now() + Duration::from_secs(7);
                            // Stop on the exact dispatch that submitted the prefix, rather
                            // than draining messages until a response might also be polled.
                            while requests.borrow().is_empty() {
                                assert!(Instant::now() < deadline, "prefix dispatch missing");
                                let mut message = MSG::default();
                                if unsafe {
                                    PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool()
                                } {
                                    timers += usize::from(message.message == WM_TIMER);
                                    unsafe {
                                        let _ = TranslateMessage(&message);
                                        DispatchMessageW(&message);
                                    }
                                } else {
                                    std::thread::yield_now();
                                }
                            }
                            assert_eq!(requests.borrow().len(), 1);
                            assert!(responses.borrow().is_empty(), "prefix already delivered");
                            {
                                let state = shared.borrow();
                                let ai = state.as_ref().unwrap().ai.as_ref().unwrap();
                                let pending =
                                    ai.pending.as_ref().expect("prefix must be in flight");
                                assert!(pending.dispatched.is_some());
                                assert_eq!(ai.status, AiStatus::Checking);
                                println!(
                                    "overlap prefix_id={} responses=0 dispatched=true status={:?}",
                                    requests.borrow()[0].id,
                                    ai.status
                                );
                            }
                            // No further pump or wait: immediately deliver remaining keys.
                        } else if slow && index == 10 {
                            // A real pause, not a backdated scheduler timestamp.
                            let deadline = Instant::now() + Duration::from_secs(7);
                            while requests.borrow().is_empty()
                                || shared
                                    .borrow()
                                    .as_ref()
                                    .unwrap()
                                    .ai
                                    .as_ref()
                                    .unwrap()
                                    .pending
                                    .is_some()
                            {
                                assert!(
                                    Instant::now() < deadline,
                                    "mid-input dispatch/completion missing"
                                );
                                pump_for(Duration::from_millis(5), &mut timers);
                            }
                            println!(
                                "mid-input status={:?} responses={}",
                                ai_status(shared.borrow().as_ref().unwrap()),
                                responses.borrow().len()
                            );
                        }
                    }
                    let before = read_document(&host, None);
                    let deadline = Instant::now() + Duration::from_secs(7);
                    loop {
                        pump_for(Duration::from_millis(5), &mut timers);
                        let complete = requests.borrow().last().is_some_and(|r| r.raw == raw)
                            && shared
                                .borrow()
                                .as_ref()
                                .unwrap()
                                .ai
                                .as_ref()
                                .unwrap()
                                .pending
                                .is_none();
                        if complete {
                            break;
                        }
                        assert!(Instant::now() < deadline,
                            "final request/publication missing raw={raw} requests={} responses={} status={:?}",
                            requests.borrow().len(), responses.borrow().len(),
                            ai_status(shared.borrow().as_ref().unwrap()));
                    }
                    assert!(timers > 0);
                    assert!(calls.get() > 0);
                    let request = requests.borrow().last().unwrap().clone();
                    assert_eq!(request.raw, raw);
                    assert_eq!(request.text, source);
                    assert!(!request.reading.is_empty());
                    if slow || overlap {
                        assert!(
                            requests.borrow().iter().any(|r| r.raw != raw),
                            "pause must actually dispatch a different prefix request"
                        );
                        if overlap {
                            assert_eq!(request.id, 2, "final request must replace prefix id=1");
                            assert!(
                                responses.borrow().iter().all(|r| r.id == request.id),
                                "a cancelled prefix must never reach the input thread"
                            );
                        }
                    } else {
                        assert_eq!(requests.borrow().len(), 1);
                    }
                    let response = responses
                        .borrow()
                        .iter()
                        .find(|r| r.id == request.id)
                        .expect("real final response")
                        .clone();
                    assert_eq!(response.corrected.as_deref(), expected);
                    assert_eq!(
                        read_document(&host, None),
                        before,
                        "publication is read-only"
                    );
                    {
                        let state = shared.borrow();
                        let active = state.as_ref().unwrap();
                        println!("final status={:?} timers={timers}", ai_status(active));
                        let snapshot = active.contexts[&context_key(&host.context)]
                            .popup_model
                            .snapshot()
                            .unwrap();
                        assert_eq!(snapshot.candidates[0].text, source);
                        if let Some(text) = expected {
                            assert_eq!(ai_status(active), AiStatus::Suggested);
                            assert_eq!(snapshot.candidates[1].text, text);
                            assert!(snapshot.candidates[1].is_ai());
                        } else {
                            assert_eq!(ai_status(active), AiStatus::NoSuggestion);
                            assert!(snapshot.candidates.iter().all(|c| !c.is_ai()));
                        }
                    }
                    if let Some(text) = expected {
                        send_key(&sink, &host.context, b'2');
                        assert_eq!(read_document(&host, None), text);
                        println!("digit2_commit={text}");
                    } else if matches!(raw, "xiaanzaizainalishangban" | "xinzaizainalishangban") {
                        let second = shared.borrow().as_ref().unwrap().contexts
                            [&context_key(&host.context)]
                            .popup_model
                            .snapshot()
                            .unwrap()
                            .candidates[1]
                            .clone();
                        assert!(second.is_spelling());
                        assert_eq!(second.text, "现在在哪里上班");
                        send_key(&sink, &host.context, b'2');
                        assert_eq!(read_document(&host, None), "现在在哪里上班");
                        println!("digit2_local_commit=现在在哪里上班");
                    } else {
                        send_key(&sink, &host.context, 0x1B);
                        assert_eq!(read_document(&host, None), "");
                    }
                    {
                        let state = shared.borrow();
                        let active = state.as_ref().unwrap();
                        let router = &active.contexts[&context_key(&host.context)].router;
                        assert!(router.pending_learning().is_empty());
                        assert!(router.pending_promotions().is_empty());
                        assert!(active.rankings.is_empty());
                    }
                    drop(shared.borrow_mut().take()); // production shutdown joins client
                    drop(service);
                }
            }
            broker.0.kill().unwrap();
            println!("owned_broker_exit_observed={}", broker.0.wait().unwrap());
        }

        #[test]
        fn native_ai_stale_tickets_and_deadline() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            for case in 0..9 {
                let scope: IUnknown = TestScope(vec![0]).into();
                let calls = Rc::new(Cell::new(0));
                let owner: IUnknown = ScopeOwner {
                    value: RefCell::new(VARIANT::from(scope)),
                    fail: false,
                    calls: calls.clone(),
                }
                .into();
                let host = NativeDocument::with_owner(Some(&owner)).unwrap();
                let capture = Rc::new(CapturedAi::default());
                let (service, shared) = ai_fixture(&host, &capture, &calls);
                tick_ai(&shared);
                pump_ai(&shared);
                assert_eq!(capture.requests.borrow().len(), 1);
                captured_reply(&capture);
                match case {
                    0 => {
                        let sink: ITfKeyEventSink = service.cast().unwrap();
                        send_key(&sink, &host.context, 0x1b); // cancel
                    }
                    1 => {
                        let sink: ITfKeyEventSink = service.cast().unwrap();
                        send_key(&sink, &host.context, b'N');
                    }
                    2 | 8 => {
                        // SetFocus(NULL) can succeed while TSF still reports
                        // the previous document. Empty that owned document
                        // to establish an observable missing top context.
                        // Detach notifications to exercise timer-side cleanup.
                        let events = shared.borrow_mut().as_mut().unwrap()._thread_events.take();
                        drop(events);
                        unsafe { host.manager.SetFocus(None::<&ITfDocumentMgr>) }.unwrap();
                        unsafe { host.document.Pop(TF_POPF_ALL) }.unwrap();
                        assert!(
                            focused_context_key(&host.manager).is_none(),
                            "the focused empty document must have no top context"
                        );
                        if case == 8 {
                            *capture.response.borrow_mut() = None;
                        }
                    }
                    3 => {
                        let mut state = shared.borrow_mut();
                        let ai = state.as_mut().unwrap().ai.as_mut().unwrap();
                        ai.pending.as_mut().unwrap().dispatched = Some(
                            Instant::now()
                                - Duration::from_millis(crate::ai::RESULT_TIMEOUT_MS + 1),
                        );
                    }
                    4 => {
                        let mut state = shared.borrow_mut();
                        let entry = state
                            .as_mut()
                            .unwrap()
                            .contexts
                            .get_mut(&context_key(&host.context))
                            .unwrap();
                        let update = entry.router.set_candidate_width(Some(480));
                        entry.popup_model.apply_update(&update);
                    }
                    5 => {
                        let generation =
                            shared.borrow().as_ref().unwrap().context_generation.clone();
                        let before = generation.get();
                        unsafe {
                            host.document.Pop(TF_POPF_ALL).unwrap();
                            host.document.Push(&host.context).unwrap();
                        }
                        assert!(
                            generation.get() > before,
                            "real Push/Pop must invalidate the ticket"
                        );
                    }
                    6 => {
                        let mut response = capture.response.borrow_mut();
                        response.as_mut().unwrap().id += 1;
                    }
                    7 => {
                        let sink: ITfKeyEventSink = service.cast().unwrap();
                        let _ = unsafe {
                            sink.OnKeyDown(&host.context, WPARAM(VK_SHIFT.0 as usize), LPARAM(0))
                        }
                        .unwrap();
                    }
                    _ => unreachable!(),
                }
                tick_ai(&shared);
                pump_ai(&shared);
                assert!(
                    shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .ai
                        .as_ref()
                        .unwrap()
                        .pending
                        .is_none(),
                    "stale case {case} must release its pending source"
                );
                assert!(
                    shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .contexts
                        .values()
                        .all(|entry| {
                            entry
                                .popup_model
                                .snapshot()
                                .map_or(true, |s| s.candidates.iter().all(|c| c.text != "今天心情"))
                        }),
                    "stale case {case}"
                );
                assert_eq!(
                    capture.cancellations.get(),
                    1,
                    "stale case {case} must invalidate the transport"
                );
                // A duplicate response cannot publish after the rejected result.
                captured_reply(&capture);
                tick_ai(&shared);
                pump_ai(&shared);
                assert!(
                    shared
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .contexts
                        .values()
                        .all(|entry| {
                            entry
                                .popup_model
                                .snapshot()
                                .map_or(true, |s| s.candidates.iter().all(|c| c.text != "今天心情"))
                        }),
                    "duplicate stale case {case}"
                );
                drop(shared.borrow_mut().take());
                drop(service);
            }
        }

        #[test]
        fn native_shift_commits_original_spelling_and_switches_only_after_success() {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let service: ITfTextInputProcessor = TextService::new().into();
            let implementation =
                unsafe { <ITfTextInputProcessor as AsImpl<TextService>>::as_impl(&service) };
            *implementation.activation.borrow_mut() = Some(Activation {
                ui: Rc::new(UiState::default()),
                _activation_flags: 0,
                thread_manager: host.manager.clone(),
                keystroke_manager: host.manager.cast().unwrap(),
                client_id: host.client,
                contexts: HashMap::new(),
                token: next_activation_token(),
                owner_thread: std::thread::current().id(),
                focus_epoch: 0,
                foreground: true,
                shown_context: None,
                processing: false,
                english: false,
                shift: ShiftGesture::default(),
                writing_gesture: WritingGesture::default(),
                settings_worker: None,
                ai_startup: None,
                pending_lexicon: None,
                context_generation: Rc::new(Cell::new(0)),
                _thread_events: None,
                _keyboard_events: None,
                observed_key: None,
                settings: Settings::default(),
                lexicon: Lexicon::from_tsv("ni\t你\t100\nhao\t好\t100\nni'hao\t你好\t200").unwrap(),
                rankings: Arc::new(Vec::new()),
                ranking_data: crate::user_dictionary::UserDictionary::default(),
                ranking_snapshot: Arc::new(crate::engine::RankingSnapshot::default()),
                auto_phrases: Arc::new(Vec::new()),
                auto_phrase_lexicon: None,
                adaptive_ranking_enabled: true,
                learning: None,
                _learning_registration: None,
                local_data_error: false,
                ai: None,
                ai_unavailable: AiStatus::Unavailable,
            });
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let down = |key| {
                unsafe {
                    legacy_trace_key_down(
                        &implementation.activation,
                        &sink,
                        &host.context,
                        WPARAM(key),
                        LPARAM(0),
                    )
                }
                .unwrap()
                .as_bool()
            };
            let test_down = |key| {
                unsafe { sink.OnTestKeyDown(&host.context, WPARAM(key), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            };
            let test_up = || {
                unsafe { sink.OnTestKeyUp(&host.context, WPARAM(0xA0), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            };
            let up = || {
                unsafe {
                    legacy_trace_key_up(
                        &implementation.activation,
                        &sink,
                        &host.context,
                        WPARAM(0xA0),
                        LPARAM(0),
                    )
                }
                .unwrap()
                .as_bool()
            };
            let generation = Rc::clone(
                &implementation
                    .activation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .context_generation,
            );
            let events = ThreadEvents::subscribe(&host.manager, Rc::clone(&generation)).unwrap();
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                ._thread_events = Some(events);
            for key in b"NIHAO" {
                send_key(&sink, &host.context, *key);
            }
            let partial = implementation
                .activation
                .borrow()
                .as_ref()
                .unwrap()
                .contexts
                .get(&context_key(&host.context))
                .unwrap()
                .router
                .session()
                .candidates_on_current_page()
                .iter()
                .position(|c| c.text == "你")
                .unwrap();
            send_key(&sink, &host.context, b'1' + partial as u8);
            assert_eq!(read_document(&host, None), "你hao");
            assert!(test_down(0xA0));
            assert!(test_down(0xA0)); // Request observation without arming or toggling.
            assert!(!test_up());
            assert!(!down(0xA0));
            assert!(test_up());
            assert!(test_up()); // Request the release callback without committing.
            assert_eq!(read_document(&host, None), "你hao");
            assert!(!implementation.activation.borrow().as_ref().unwrap().english);
            assert!(up());
            assert_eq!(read_document(&host, None), "nihao");
            {
                let state = implementation.activation.borrow();
                let active = state.as_ref().unwrap();
                assert!(active.english);
                assert!(active.rankings.is_empty());
                let router = &active
                    .contexts
                    .get(&context_key(&host.context))
                    .unwrap()
                    .router;
                assert!(router.pending_learning().is_empty());
                assert!(router.pending_promotions().is_empty());
            }
            assert!(!test_down(b'N' as usize));
            assert!(!down(b'N' as usize)); // Host handles English; test never injects keys.
            assert_eq!(read_document(&host, None), "nihao");
            assert!(!down(0xA0));
            // English output belongs to the host; prediction never claims it.
            assert!(!test_down(b'A' as usize));
            assert!(!down(b'A' as usize));
            assert!(!up());
            assert!(implementation.activation.borrow().as_ref().unwrap().english);
            assert!(!down(0xA0));
            // The mode-switching frame still hands the Shift release to the host.
            assert!(!up());
            assert!(!implementation.activation.borrow().as_ref().unwrap().english);

            // A context can leave and return without key-sink OnSetFocus.
            // The real ThreadMgr event subscription must still invalidate Shift.
            assert!(!down(0xA0));
            let before = generation.get();
            let mut extra = None;
            let mut cookie = 0;
            unsafe {
                host.document
                    .CreateContext(host.client, 0, None, &mut extra, &mut cookie)
                    .unwrap();
                host.document.Push(extra.as_ref().unwrap()).unwrap();
                host.document.Pop(0).unwrap();
            }
            assert!(generation.get() > before);
            assert_eq!(
                focused_context_key(&host.manager),
                Some(context_key(&host.context))
            );
            assert!(!unsafe {
                legacy_trace_key_down(
                    &implementation.activation,
                    &sink,
                    &host.context,
                    WPARAM(0xA0),
                    LPARAM(1 << 30),
                )
            }
            .unwrap()
            .as_bool());
            assert!(!up());
            assert!(!implementation.activation.borrow().as_ref().unwrap().english);

            // Invalid edit client fails before committing; mode and engine are restored.
            for key in b"NIHAO" {
                send_key(&sink, &host.context, *key);
            }
            for stale_generation in [false, true] {
                let (mut entry, target) = {
                    let state = implementation.activation.borrow();
                    let active = state.as_ref().unwrap();
                    (
                        active
                            .contexts
                            .get(&context_key(&host.context))
                            .unwrap()
                            .clone(),
                        EditTarget {
                            context_generation: Some(
                                generation.get() + u64::from(stale_generation),
                            ),
                            switch_to_english: true,
                            promotion_claim: Rc::new(Cell::new(false)),
                            activation: Rc::clone(&implementation.activation),
                            thread_manager: host.manager.clone(),
                            token: active.token,
                            owner_thread: active.owner_thread,
                            key: context_key(&host.context),
                            focus_epoch: active.focus_epoch + u64::from(!stale_generation),
                        },
                    )
                };
                let update = entry.router.commit_raw();
                assert!(request_checked_key_edit_session(
                    &host.context,
                    host.client,
                    update,
                    entry.composition.take(),
                    entry.controller,
                    Some(target),
                )
                .is_none());
                assert_eq!(read_document(&host, None), "nihaonihao");
                assert!(!implementation.activation.borrow().as_ref().unwrap().english);
            }
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .client_id = u32::MAX;
            assert!(!down(0xA0));
            assert!(!up());
            assert_eq!(read_document(&host, None), "nihaonihao");
            {
                let state = implementation.activation.borrow();
                let active = state.as_ref().unwrap();
                assert!(!active.english);
                assert_eq!(
                    active
                        .contexts
                        .get(&context_key(&host.context))
                        .unwrap()
                        .router
                        .preedit(),
                    "nihao"
                );
            }
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .client_id = host.client;
            assert!(!down(0xA0));
            unsafe { sink.OnSetFocus(FALSE) }.unwrap();
            assert!(!test_up());
            assert!(!up());
            assert!(!implementation.activation.borrow().as_ref().unwrap().english);
            unsafe { sink.OnSetFocus(TRUE) }.unwrap();
            assert!(!down(0xA0));
            assert!(up());
            assert!(implementation.activation.borrow().as_ref().unwrap().english);
            assert_eq!(read_document(&host, None), "nihaonihao");
            implementation.activation.borrow_mut().take();
        }

        #[test]
        fn native_context_accepts_pinyin_in_write_edit_session() {
            // Only a new, TSF-owned empty document is used. This never reads a
            // user document, injects global keys, or changes profile selection.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();
            let _apartment = Apartment;
            let host = NativeDocument::new().unwrap();
            let service: ITfTextInputProcessor = TextService::new().into();
            let implementation =
                unsafe { <ITfTextInputProcessor as AsImpl<TextService>>::as_impl(&service) };
            let token = next_activation_token();
            *implementation.activation.borrow_mut() = Some(Activation {
                ui: Rc::new(UiState::default()),
                _activation_flags: 0,
                thread_manager: host.manager.clone(),
                keystroke_manager: host.manager.cast().unwrap(),
                client_id: host.client,
                contexts: HashMap::new(),
                token,
                owner_thread: std::thread::current().id(),
                focus_epoch: 0,
                foreground: true,
                shown_context: None,
                processing: false,
                english: false,
                shift: ShiftGesture::default(),
                writing_gesture: WritingGesture::default(),
                settings_worker: None,
                ai_startup: None,
                pending_lexicon: None,
                context_generation: Rc::new(Cell::new(0)),
                _thread_events: None,
                _keyboard_events: None,
                observed_key: None,
                settings: Settings::default(),
                lexicon: Lexicon::builtin().unwrap(),
                rankings: Arc::new(Vec::new()),
                ranking_data: crate::user_dictionary::UserDictionary::default(),
                ranking_snapshot: Arc::new(crate::engine::RankingSnapshot::default()),
                auto_phrases: Arc::new(Vec::new()),
                auto_phrase_lexicon: None,
                adaptive_ranking_enabled: false,
                learning: None,
                _learning_registration: None,
                local_data_error: false,
                ai: None,
                ai_unavailable: AiStatus::Unavailable,
            });
            let sink: ITfKeyEventSink = service.cast().unwrap();
            let tested =
                unsafe { sink.OnTestKeyDown(&host.context, WPARAM(b'N' as usize), LPARAM(0)) };
            let handled =
                unsafe { sink.OnKeyDown(&host.context, WPARAM(b'N' as usize), LPARAM(0)) };
            assert!(
                tested.unwrap().as_bool(),
                "engine must accept a plain letter"
            );
            assert!(
                handled.unwrap().as_bool(),
                "native TSF edit must apply before eating the letter"
            );
            assert_eq!(read_document(&host, None), "n");
            for key in b"IHAO" {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(read_document(&host, None), "nihao");
            send_key(&sink, &host.context, b' ');
            assert_eq!(read_document(&host, None), "你好");
            for key in b"SHI" {
                send_key(&sink, &host.context, *key);
            }
            send_key(&sink, &host.context, 0x1B);
            assert_eq!(read_document(&host, None), "你好");
            for key in b"NI HAO " {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(
                read_document(&host, None),
                "你好你好",
                "commits must follow the caret"
            );
            for key in b"SHI" {
                send_key(&sink, &host.context, *key);
            }
            let entry = implementation
                .activation
                .borrow()
                .as_ref()
                .unwrap()
                .contexts
                .get(&context_key(&host.context))
                .unwrap()
                .clone();
            let revision = entry.popup_model.snapshot().unwrap().revision;
            let composition = entry.composition.unwrap();
            assert_eq!(
                read_document(&host, Some(composition.clone())),
                "你好你好shi"
            );
            assert!(
                composition.terminated.get(),
                "TSF must notify the real sink"
            );
            send_key(&sink, &host.context, b'N');
            assert!(
                implementation
                    .activation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .contexts
                    .get(&context_key(&host.context))
                    .unwrap()
                    .popup_model
                    .snapshot()
                    .unwrap()
                    .revision
                    > revision,
                "old popup actions must stay invalid"
            );
            send_key(&sink, &host.context, b'I');
            send_key(&sink, &host.context, b' ');
            assert_eq!(read_document(&host, None), "你好你好shi你");
            // A minimal source isolates UTF-16 edit behavior from candidate rank.
            // The full dictionary's supplementary lookup is verified separately.
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .contexts
                .get_mut(&context_key(&host.context))
                .unwrap()
                .router = EngineRouter::from_lexicon_tsv("he\t𠀀\t1", 9).unwrap();
            for key in b"HE " {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(read_document(&host, None), "你好你好shi你𠀀");
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .contexts
                .get_mut(&context_key(&host.context))
                .unwrap()
                .router = EngineRouter::from_lexicon_tsv("ni\t你\t1000\nhao\t好\t1000", 9).unwrap();
            for key in b"NIHAO2" {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(read_document(&host, None), "你好你好shi你𠀀你hao");
            send_key(&sink, &host.context, b' ');
            assert_eq!(read_document(&host, None), "你好你好shi你𠀀你好");
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .contexts
                .get_mut(&context_key(&host.context))
                .unwrap()
                .router = EngineRouter::from_lexicon_tsv("ni'hao\t你好\t1000", 9).unwrap();
            for key in b"NH" {
                send_key(&sink, &host.context, *key);
            }
            assert_eq!(read_document(&host, None), "你好你好shi你𠀀你好nh");
            send_key(&sink, &host.context, b' ');
            assert_eq!(read_document(&host, None), "你好你好shi你𠀀你好你好");
            // Real TSF writes, not global keyboard injection: punctuation works
            // while idle and confirms the complete composition before appending.
            let prefix = read_document(&host, None);
            send_key(&sink, &host.context, 0xBC);
            assert_eq!(read_document(&host, None), format!("{prefix}，"));
            for key in b"NIHAO" {
                send_key(&sink, &host.context, *key);
            }
            send_key(&sink, &host.context, 0xBE);
            assert_eq!(read_document(&host, None), format!("{prefix}，你好。"));
            for _ in 0..2 {
                assert!(
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0xDE), LPARAM(0)) }
                        .unwrap()
                        .as_bool()
                );
            }
            send_key(&sink, &host.context, 0xDE);
            send_key(&sink, &host.context, 0xDE);
            assert_eq!(read_document(&host, None), format!("{prefix}，你好。‘’"));
            implementation
                .activation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .english = true;
            assert!(
                !unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0xBC), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(
                !unsafe { sink.OnKeyDown(&host.context, WPARAM(0xBC), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert_eq!(read_document(&host, None), format!("{prefix}，你好。‘’"));
            implementation.activation.borrow_mut().take();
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
        assert_eq!(TEXT_SERVICE_DESCRIPTION, "Flower");
    }
}
