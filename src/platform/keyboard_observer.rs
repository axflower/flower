// Included in windows_exports: observe only messages removed on this STA.
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, MSG, PM_REMOVE, WH_GETMESSAGE,
    WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PhysicalKeySource {
    Message,
    Tsf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PhysicalKeyStamp {
    token: ActivationToken,
    context: ContextKey,
    epoch: u64,
    generation: u64,
    key: (usize, u32),
    repeat: bool,
    up: bool,
}

struct ObservedPhysicalKey {
    stamp: PhysicalKeyStamp,
    source: PhysicalKeySource,
}

fn physical_key_stamp(
    shared: &SharedActivation,
    context: Option<&ITfContext>,
    wparam: WPARAM,
    lparam: LPARAM,
    up: bool,
) -> Option<PhysicalKeyStamp> {
    let context = context?;
    let token = shared.try_borrow().ok()?.as_ref()?.token;
    let (epoch, _) = shared_key_mode(shared, context)?;
    let key = context_key(context).ok()?;
    let state = shared.try_borrow().ok()?;
    let active = state.as_ref().filter(|active| {
        active.token == token && active.focus_epoch == epoch && !active.processing
    })?;
    Some(PhysicalKeyStamp {
        token,
        context: key,
        epoch,
        generation: active.context_generation.get(),
        key: shift_identity(wparam.0, lparam)
            .map(|scan| (0x10, scan))
            .unwrap_or((wparam.0, ((lparam.0 as usize >> 16) & 0x1ff) as u32)),
        repeat: lparam.0 as usize & (1 << 30) != 0,
        up,
    })
}

// Some hosts dispatch their accelerator only if the TSF test itself declines.
// A direct TSF callback can arrive before the thread's keyboard table catches up.
fn host_control_key(shared: &SharedActivation, context: &ITfContext, vk: usize) -> bool {
    // Modifier transitions must still reach both gesture state machines.
    if writing_modifier(vk) != 0 {
        return false;
    }
    let control = [VK_CONTROL, VIRTUAL_KEY(0xa2), VIRTUAL_KEY(0xa3)]
        .into_iter().any(virtual_key_is_down);
    // Some hosts suppress line breaks on TestKeyDown alone. Also account for
    // a Shift transition received before the keyboard snapshot catches up.
    let enter = vk == 0x0d;
    let newline = enter && [VK_SHIFT, VIRTUAL_KEY(0xa0), VIRTUAL_KEY(0xa1)]
        .into_iter().any(virtual_key_is_down);
    let mask = if enter { 1 | 4 } else { 1 };
    if !control && !newline && !shared.try_borrow().ok().is_some_and(|s| s.as_ref().is_some_and(|a| a.writing_gesture.held & mask != 0 || (enter && a.shift.pressed.is_some()))) {
        return false;
    }
    // An explicit multi-modifier binding remains an IME command. Never claim
    // a plain Ctrl accelerator, including older writing bindings on Ctrl+C/V.
    if control && [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(virtual_key_is_down)
        && (current_writing_shortcut(shared, vk).is_some()
            // The symbol panel chord is an IME command too: without this the
            // host control key branch swallows it before OnKeyDown ever asks.
            || current_symbol_shortcut(shared, vk)
            || (vk == 0x46 && map_key_event(WPARAM(vk)).is_some_and(KeyEvent::is_script_toggle)
                && shared.try_borrow().ok().is_some_and(|s| s.as_ref().is_some_and(|a| a.settings.script_shortcut))))
    {
        return false;
    }
    let key = context_key(context).ok();
    let Ok(mut state) = shared.try_borrow_mut() else { return control || newline };
    let Some(active) = state.as_mut() else { return control || newline };
    let gesture = &mut active.writing_gesture;
    let held = gesture.held & mask != 0 && gesture.binding.is_some_and(|(ctx, epoch, generation, token)| {
        Some(ctx) == key && epoch == active.focus_epoch && generation == active.context_generation.get() && token == active.token
    });
    if !(control || held || newline || (enter && active.shift.pressed.is_some())) {
        return false;
    }
    // No actual callback is guaranteed after FALSE. Disarm a pending modifier
    // tap idempotently so releasing Ctrl+Shift+V cannot open a writing panel.
    gesture.invalid = true;
    gesture.task = None;
    active.shift.pressed = None;
    true
}

fn needs_physical_key_callback(
    shared: &SharedActivation,
    context: Option<&ITfContext>,
    wparam: WPARAM,
    lparam: LPARAM,
    up: bool,
) -> bool {
    let Some(stamp) = physical_key_stamp(shared, context, wparam, lparam, up) else {
        return false;
    };
    let Ok(state) = shared.try_borrow() else {
        return false;
    };
    let Some(active) = state.as_ref() else {
        return false;
    };
    if active
        .observed_key
        .as_ref()
        .is_some_and(|seen| seen.stamp == stamp && seen.source == PhysicalKeySource::Message)
    {
        return false;
    }
    let bit = writing_modifier(wparam.0);
    if up {
        let closes_observed_down = active.observed_key.as_ref().is_some_and(|seen| {
            !seen.stamp.up
                && seen.stamp.key == stamp.key
                && seen.stamp.token == stamp.token
                && seen.stamp.context == stamp.context
                && seen.stamp.epoch == stamp.epoch
                && seen.stamp.generation == stamp.generation
        });
        closes_observed_down
            || (bit != 0
                && (active.writing_gesture.held & bit != 0
                    || (bit == 4 && active.shift.pressed.is_some())))
    } else {
        bit != 0
            || wparam.0 == 0x14
            || active.shift.pressed.is_some()
            || active.writing_gesture.held != 0
    }
}

fn observe_physical_key(
    shared: &SharedActivation,
    context: Option<&ITfContext>,
    wparam: WPARAM,
    lparam: LPARAM,
    up: bool,
    source: PhysicalKeySource,
) -> Result<BOOL> {
    let stamp = physical_key_stamp(shared, context, wparam, lparam, up);
    {
        let Ok(mut state) = shared.try_borrow_mut() else {
            return Ok(FALSE);
        };
        let Some(active) = state.as_mut() else {
            return Ok(FALSE);
        };
        if let Some(stamp) = stamp {
            if active
                .observed_key
                .as_ref()
                .is_some_and(|seen| seen.stamp == stamp && seen.source != source)
            {
                return Ok(FALSE);
            }
            active.observed_key = Some(ObservedPhysicalKey { stamp, source });
        } else {
            active.observed_key = None;
        }
    }
    if up {
        observe_key_up(shared, context, wparam, lparam)
    } else {
        observe_key_down(shared, context, wparam, lparam)?;
        Ok(FALSE)
    }
}

struct PhysicalKeyObserver {
    shared: std::rc::Weak<RefCell<Option<Activation>>>,
    token: ActivationToken,
    owner: ThreadId,
    _registration: ObjectRegistration,
}

impl PhysicalKeyObserver {
    fn target(&self) -> Option<(SharedActivation, Option<ITfContext>)> {
        if self.owner != std::thread::current().id() {
            return None;
        }
        let shared = self.shared.upgrade()?;
        let manager = {
            let state = shared.try_borrow().ok()?;
            let active = state.as_ref().filter(|a| {
                a.token == self.token && a.owner_thread == self.owner && !a.processing
            })?;
            active.thread_manager.clone()
        };
        let context = unsafe { manager.GetFocus().and_then(|doc| doc.GetTop()) }.ok();
        Some((shared, context))
    }

    fn down(&self, wparam: WPARAM, lparam: LPARAM) -> Result<()> {
        record(Stage::ObserveKeyboardDown, S_OK);
        if let Some((shared, context)) = self.target() {
            let _ = observe_physical_key(
                &shared,
                context.as_ref(),
                wparam,
                lparam,
                false,
                PhysicalKeySource::Message,
            )?;
        }
        Ok(())
    }

    fn up(&self, wparam: WPARAM, lparam: LPARAM) -> Result<()> {
        record(Stage::ObserveKeyboardUp, S_OK);
        if let Some((shared, context)) = self.target() {
            let _ = observe_physical_key(
                &shared,
                context.as_ref(),
                wparam,
                lparam,
                true,
                PhysicalKeySource::Message,
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct KeyboardHookState {
    hook: Option<HHOOK>,
    observers: Vec<std::rc::Weak<PhysicalKeyObserver>>,
    registration: Option<ObjectRegistration>,
}

impl Drop for KeyboardHookState {
    fn drop(&mut self) {
        if let Some(hook) = self.hook.take() {
            if unsafe { UnhookWindowsHookEx(hook) }.is_err() {
                // Intentionally pin this process's DLL for its remaining lifetime
                // rather than permit unloading while an OS callback may survive.
                if let Some(registration) = self.registration.take() {
                    std::mem::forget(registration);
                }
            }
        }
    }
}

thread_local! {
    static KEYBOARD_HOOK: RefCell<KeyboardHookState> = RefCell::new(KeyboardHookState::default());
}

unsafe extern "system" fn keyboard_message_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    // A preview (PM_NOREMOVE) can be repeated arbitrarily. Only removal is an
    // observation; do not mutate the MSG or consume the host's modifier keys.
    if code == 0 && wparam.0 == PM_REMOVE.0 as usize && lparam.0 != 0 {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let message = unsafe { &*(lparam.0 as *const MSG) };
            let down = match message.message {
                WM_KEYDOWN | WM_SYSKEYDOWN => true,
                WM_KEYUP | WM_SYSKEYUP => false,
                _ => return,
            };
            // Never retain the registry borrow across COM, editing or a nested
            // message pump. Strong references keep observers/DLL alive in flight.
            let observers = KEYBOARD_HOOK.try_with(|registry| {
                registry.try_borrow().ok().map(|state| {
                    state
                        .observers
                        .iter()
                        .filter_map(|weak| weak.upgrade())
                        .collect::<Vec<_>>()
                })
            });
            if let Ok(Some(observers)) = observers {
                for observer in observers {
                    let _ = if down {
                        observer.down(message.wParam, message.lParam)
                    } else {
                        observer.up(message.wParam, message.lParam)
                    };
                }
            }
        }));
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

struct KeyboardEvents {
    observer: Rc<PhysicalKeyObserver>,
}

impl KeyboardEvents {
    fn subscribe(shared: &SharedActivation, token: ActivationToken) -> Result<Self> {
        let observer = Rc::new(PhysicalKeyObserver {
            shared: Rc::downgrade(shared),
            token,
            owner: std::thread::current().id(),
            _registration: ObjectRegistration::new(),
        });
        KEYBOARD_HOOK
            .try_with(|registry| -> Result<()> {
                let mut state = registry
                    .try_borrow_mut()
                    .map_err(|_| Error::from(E_UNEXPECTED))?;
                if state.hook.is_none() {
                    // Current process/current thread only; never a global hook.
                    state.hook = Some(unsafe {
                        SetWindowsHookExW(
                            WH_GETMESSAGE,
                            Some(keyboard_message_hook),
                            None,
                            windows::Win32::System::Threading::GetCurrentThreadId(),
                        )?
                    });
                    state.registration = Some(ObjectRegistration::new());
                }
                state.observers.push(Rc::downgrade(&observer));
                Ok(())
            })
            .map_err(|_| Error::from(E_UNEXPECTED))??;
        Ok(Self { observer })
    }
}

impl Drop for KeyboardEvents {
    fn drop(&mut self) {
        let _ = KEYBOARD_HOOK.try_with(|registry| {
            let mut state = registry.borrow_mut();
            state.observers.retain(|weak| {
                weak.strong_count() != 0 && weak.as_ptr() != Rc::as_ptr(&self.observer)
            });
            if state.observers.is_empty() {
                if let Some(hook) = state.hook {
                    if unsafe { UnhookWindowsHookEx(hook) }.is_ok() {
                        state.hook = None;
                        state.registration = None;
                    }
                    // On failure retain the hook and DLL registration for a
                    // later retry or thread teardown, even without observers.
                }
            }
        });
    }
}
