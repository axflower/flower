// Included in native_tests. Owned TSF documents, this thread's queue/keyboard table.

fn remove_key_message(
    message: u32,
    vk: usize,
    lparam: LPARAM,
) -> windows::Win32::UI::WindowsAndMessaging::MSG {
    use windows::Win32::UI::WindowsAndMessaging::{
        PeekMessageW, PostThreadMessageW, MSG, PM_REMOVE,
    };
    let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    unsafe { PostThreadMessageW(thread, message, WPARAM(vk), lparam) }.unwrap();
    let mut removed = MSG::default();
    assert!(unsafe { PeekMessageW(&mut removed, None, message, message, PM_REMOVE) }.as_bool());
    // The observer must leave the host's native message untouched.
    assert_eq!(removed.message, message);
    assert_eq!(removed.wParam, WPARAM(vk));
    assert_eq!(removed.lParam, lparam);
    removed
}

struct RoutedKeys {
    _events: KeyboardEvents,
    sink: ITfKeyEventSink,
    shared: SharedActivation,
}
impl RoutedKeys {
    fn new(
        _host: &NativeDocument,
        service: &ITfTextInputProcessor,
        shared: &SharedActivation,
    ) -> Self {
        let token = shared.borrow().as_ref().unwrap().token;
        Self {
            _events: KeyboardEvents::subscribe(shared, token).unwrap(),
            sink: service.cast().unwrap(),
            shared: shared.clone(),
        }
    }
    fn keyboard(modifiers: Modifiers, caps: bool) -> LocalKeyboard {
        let guard = LocalKeyboard::set(modifiers);
        let mut keys = [0u8; 256];
        unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardState(&mut keys) }
            .unwrap();
        keys[0x14] = u8::from(caps);
        unsafe { windows::Win32::UI::Input::KeyboardAndMouse::SetKeyboardState(&keys) }.unwrap();
        guard
    }
    fn down(&self, context: &ITfContext, vk: usize, modifiers: Modifiers, caps: bool) -> bool {
        let _keyboard = Self::keyboard(modifiers, caps);
        remove_key_message(
            windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN,
            vk,
            LPARAM(0),
        );
        let before = self
            .shared
            .borrow()
            .as_ref()
            .map(|a| (a.english, a.writing_gesture.held, a.shift.pressed));
        let expected = unsafe { self.sink.OnTestKeyDown(context, WPARAM(vk), LPARAM(0)) }.unwrap();
        for _ in 0..2 {
            assert_eq!(
                unsafe { self.sink.OnTestKeyDown(context, WPARAM(vk), LPARAM(0)) }.unwrap(),
                expected
            );
        }
        assert_eq!(
            self.shared.borrow().as_ref().map(|a| (
                a.english,
                a.writing_gesture.held,
                a.shift.pressed
            )),
            before
        );
        if expected.as_bool() {
            assert!(
                unsafe { self.sink.OnKeyDown(context, WPARAM(vk), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
        }
        expected.as_bool()
    }
    fn up(&self, context: &ITfContext, vk: usize, modifiers: Modifiers, caps: bool) {
        let _keyboard = Self::keyboard(modifiers, caps);
        remove_key_message(
            windows::Win32::UI::WindowsAndMessaging::WM_KEYUP,
            vk,
            LPARAM(0),
        );
        // An application must receive balanced native modifier releases.
        assert!(
            !unsafe { self.sink.OnTestKeyUp(context, WPARAM(vk), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
    }
}

#[test]
fn native_trace_commands_and_english_symbols_are_never_claimed() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    for composing in [false, true] {
        if composing {
            assert!(keys.down(&host.context, b'N' as usize, Modifiers::NONE, false));
            assert!(keys.down(&host.context, b'I' as usize, Modifiers::NONE, false));
        }
        let before = read_document(&host, None);
        for caps in [false, true] {
            for vk in b"CVXAZY" {
                assert!(!keys.down(&host.context, 0xA2, Modifiers::CONTROL, caps));
                assert!(!keys.down(&host.context, *vk as usize, Modifiers::CONTROL, caps));
                keys.up(&host.context, *vk as usize, Modifiers::CONTROL, caps);
                keys.up(&host.context, 0xA2, Modifiers::NONE, caps);
                assert_eq!(read_document(&host, None), before);
                assert!(!shared.borrow().as_ref().unwrap().english);
            }
        }
    }
    // Flush only the test's current spelling before testing a base-English state.
    assert!(apply_engine_key(&shared, &host.context, None, false)
        .unwrap()
        .as_bool());
    shared.borrow_mut().as_mut().unwrap().english = true;
    let before = read_document(&host, None);
    let native: Vec<usize> = (0x30..=0x5a)
        .chain(0x60..=0x6f)
        .chain([
            0x20, 0x08, 0x0d, 0x25, 0x26, 0x27, 0x28, 0x2e, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf,
            0xc0, 0xdb, 0xdc, 0xdd, 0xde,
        ])
        .collect();
    for caps in [false, true] {
        for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
            for vk in &native {
                if modifiers.shift {
                    assert!(!keys.down(&host.context, 0xa0, modifiers, caps));
                }
                assert!(
                    !keys.down(&host.context, *vk, modifiers, caps),
                    "native vk={vk:x}"
                );
                keys.up(&host.context, *vk, modifiers, caps);
                if modifiers.shift {
                    keys.up(&host.context, 0xa0, Modifiers::NONE, caps);
                }
                assert!(shared.borrow().as_ref().unwrap().english);
                assert_eq!(read_document(&host, None), before);
            }
        }
    }
}

#[test]
fn native_trace_english_shift_combinations_belong_to_the_host() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    // A Shift tap switches to English and still releases Shift to the host.
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(!unsafe {
            legacy_trace_key_up(&shared, &keys.sink, &host.context, WPARAM(0xa0), LPARAM(0))
        }
        .unwrap()
        .as_bool());
    }
    assert!(shared.borrow().as_ref().unwrap().english);
    // English Shift output belongs to the host. Prediction must not claim it:
    // the actual callback hands it back, so a claiming host drops the key.
    for caps in [false, true] {
        assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, caps));
        for vk in [b'A' as usize, 0x31, 0xde] {
            assert!(
                !keys.down(&host.context, vk, Modifiers::SHIFT, caps),
                "English Shift+{vk:#x} with caps={caps} belongs to the host"
            );
            keys.up(&host.context, vk, Modifiers::SHIFT, caps);
        }
        keys.up(&host.context, 0xa0, Modifiers::NONE, caps);
        assert!(shared.borrow().as_ref().unwrap().english);
        assert_eq!(read_document(&host, None), "");
    }
    // A second tap returns to Chinese and again keeps the release host-owned.
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(!unsafe {
            legacy_trace_key_up(&shared, &keys.sink, &host.context, WPARAM(0xa0), LPARAM(0))
        }
        .unwrap()
        .as_bool());
    }
    assert!(!shared.borrow().as_ref().unwrap().english);
    // Chinese mode keeps every Shift+key inside the input method.
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    assert!(keys.down(&host.context, b'A' as usize, Modifiers::SHIFT, false));
    keys.up(&host.context, b'A' as usize, Modifiers::SHIFT, false);
    keys.up(&host.context, 0xa0, Modifiers::NONE, false);
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    assert!(keys.down(&host.context, 0xde, Modifiers::SHIFT, false));
    keys.up(&host.context, 0xde, Modifiers::SHIFT, false);
    keys.up(&host.context, 0xa0, Modifiers::NONE, false);
    let output = read_document(&host, None);
    assert!(
        output.starts_with('A'),
        "Chinese Shift+A must stay with the input method: {output:?}"
    );
    assert!(
        !output["A".len()..].is_ascii(),
        "Chinese Shift+' must stay with the input method: {output:?}"
    );
    assert!(!shared.borrow().as_ref().unwrap().english);
}

#[test]
fn native_tsf_direct_english_shift_combinations_belong_to_the_host() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let sink: ITfKeyEventSink = service.cast().unwrap();
    let shift_down = LPARAM(0x2a0001);
    let shift_up = LPARAM(0xc02a0001u32 as isize);
    let test_down = |vk, lp| {
        unsafe { sink.OnTestKeyDown(&host.context, WPARAM(vk), lp) }
            .unwrap()
            .as_bool()
    };
    let down = |vk, lp| {
        unsafe { sink.OnKeyDown(&host.context, WPARAM(vk), lp) }
            .unwrap()
            .as_bool()
    };
    let test_up = |vk, lp| {
        unsafe { sink.OnTestKeyUp(&host.context, WPARAM(vk), lp) }
            .unwrap()
            .as_bool()
    };
    let up = |vk, lp| {
        unsafe { sink.OnKeyUp(&host.context, WPARAM(vk), lp) }
            .unwrap()
            .as_bool()
    };
    // No message preview: the toggle rides on the TSF callbacks alone.
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
        assert!(
            test_down(0xa0, shift_down),
            "a TSF-only Shift needs its actual callback"
        );
        assert!(!down(0xa0, shift_down));
        assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_some());
    }
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(test_up(0xa0, shift_up));
        assert!(!up(0xa0, shift_up));
    }
    assert!(shared.borrow().as_ref().unwrap().english);
    for caps in [false, true] {
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, caps);
            assert!(test_down(0xa0, shift_down));
            assert!(!down(0xa0, shift_down));
            for vk in [b'A' as usize, 0x31, 0xde] {
                for lp in [LPARAM(1), LPARAM(1 << 30)] {
                    assert!(
                        !test_down(vk, lp),
                        "English Shift+{vk:#x} with caps={caps} must not be claimed"
                    );
                }
            }
        }
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, caps);
        assert!(test_up(0xa0, shift_up));
        // Whichever mode the frame ends in, the host receives the release.
        assert!(!up(0xa0, shift_up));
    }
    // A TSF-only host sends no message for the key it handled itself, so the
    // release is indistinguishable from a standalone tap and toggles.
    assert!(!shared.borrow().as_ref().unwrap().english);
    assert_eq!(read_document(&host, None), "");
}

#[test]
fn native_trace_shift_uppercase_and_caps_restore_base_mode() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    assert!(keys.down(&host.context, b'V' as usize, Modifiers::SHIFT, false));
    keys.up(&host.context, b'V' as usize, Modifiers::SHIFT, false);
    keys.up(&host.context, 0xa0, Modifiers::NONE, false);
    assert_eq!(read_document(&host, None), "V");
    assert!(!shared.borrow().as_ref().unwrap().english);
    for c in b"NI" {
        assert!(keys.down(&host.context, *c as usize, Modifiers::NONE, false));
    }
    assert!(!keys.down(&host.context, 0x14, Modifiers::NONE, true));
    assert_eq!(read_document(&host, None), "Vni");
    let key = context_key(&host.context);
    assert!(!shared.borrow().as_ref().unwrap().contexts[&key]
        .router
        .is_composing());
    assert!(shared.borrow().as_ref().unwrap().contexts[&key]
        .router
        .pending_learning()
        .is_empty());
    assert!(!keys.down(&host.context, b'A' as usize, Modifiers::NONE, true));
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, true));
    keys.up(&host.context, 0xa0, Modifiers::NONE, true);
    assert!(!shared.borrow().as_ref().unwrap().english);
    assert!(!keys.down(&host.context, 0x14, Modifiers::NONE, false));
    assert!(keys.down(&host.context, b'N' as usize, Modifiers::NONE, false));
    assert_eq!(read_document(&host, None), "Vnin");
    assert!(apply_engine_key(&shared, &host.context, None, false)
        .unwrap()
        .as_bool());
    shared.borrow_mut().as_mut().unwrap().english = true;
    assert!(!keys.down(&host.context, 0x14, Modifiers::NONE, true));
    assert!(!keys.down(&host.context, 0x14, Modifiers::NONE, false));
    assert!(shared.borrow().as_ref().unwrap().english);
}

#[test]
fn native_tsf_shift_enter_never_claims_a_line_break_or_toggles_english() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    for composing in [false, true] {
        if composing { assert!(keys.down(&host.context, 0x4e, Modifiers::NONE, false)); }
        let before = read_document(&host, None);
        assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
        assert!(!keys.down(&host.context, 13, Modifiers::SHIFT, false));
        keys.up(&host.context, 13, Modifiers::SHIFT, false);
        keys.up(&host.context, 0xa0, Modifiers::NONE, false);
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
            let sink = &keys.sink;
            unsafe {
                assert!(!sink.OnKeyDown(&host.context, WPARAM(0xa0), LPARAM(0x2a0001)).unwrap().as_bool());
                for lp in [LPARAM(1), LPARAM(1 << 30)] {
                    assert!(!sink.OnTestKeyDown(&host.context, WPARAM(13), lp).unwrap().as_bool());
                    assert!(!sink.OnKeyDown(&host.context, WPARAM(13), lp).unwrap().as_bool());
                }
            }
        }
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(!unsafe { keys.sink.OnKeyUp(&host.context, WPARAM(0xa0), LPARAM(0x2a0001)) }.unwrap().as_bool());
        assert!(!shared.borrow().as_ref().unwrap().english);
        assert_eq!(read_document(&host, None), before);
    }
}

#[test]
fn native_tsf_clipboard_is_never_claimed_even_with_late_keyboard_state() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let sink: ITfKeyEventSink = service.cast().unwrap();
    for (ctrl, modifiers) in [(0x11, Modifiers::CONTROL), (0xa2, Modifiers::NONE), (0xa3, Modifiers::NONE)] {
        let _keyboard = RoutedKeys::keyboard(modifiers, false);
        assert!(!unsafe { sink.OnKeyDown(&host.context, WPARAM(ctrl), LPARAM(1)) }.unwrap().as_bool());
        // Direct TSF hosts can suppress an accelerator as soon as TestKeyDown
        // claims it. Include navigation, digits, function keys and OEM keys.
        for vk in (0x41..=0x5a).chain(0x30..=0x39).chain([0x08, 0x09, 0x0d, 0x20, 0x24, 0x25, 0x27, 0x2e, 0x70, 0xbb, 0xbd]) {
            let key = WPARAM(vk);
            for lp in [LPARAM(1), LPARAM(1 << 30)] {
                assert!(!unsafe { sink.OnTestKeyDown(&host.context, key, lp) }.unwrap().as_bool(), "prediction claimed {vk:X} with Ctrl {ctrl:X}");
                assert!(!unsafe { sink.OnKeyDown(&host.context, key, lp) }.unwrap().as_bool());
            }
            assert!(!unsafe { sink.OnTestKeyUp(&host.context, key, LPARAM(0)) }.unwrap().as_bool());
            assert!(!unsafe { sink.OnKeyUp(&host.context, key, LPARAM(0)) }.unwrap().as_bool());
        }
        drop(_keyboard);
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(!unsafe { sink.OnKeyUp(&host.context, WPARAM(ctrl), LPARAM(0)) }.unwrap().as_bool());
        assert_eq!(read_document(&host, None), "");
        assert!(!shared.borrow().as_ref().unwrap().english);
    }
    let keys = RoutedKeys::new(&host, &service, &shared);
    shared.borrow_mut().as_mut().unwrap().settings.script_shortcut = false;
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::CONTROL.with_shift(), false);
        assert!(!unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x46), LPARAM(1)) }.unwrap().as_bool());
        assert!(!unsafe { sink.OnKeyDown(&host.context, WPARAM(0x46), LPARAM(1)) }.unwrap().as_bool());
        assert_eq!(shared.borrow().as_ref().unwrap().settings.chinese_script, crate::ChineseScript::Simplified);
    }
    assert!(keys.down(&host.context, 0x43, Modifiers::NONE, false));
    assert_eq!(read_document(&host, None), "c");
}

#[test]
fn native_tsf_direct_shift_switches_without_window_messages() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let sink: ITfKeyEventSink = service.cast().unwrap();
    for (vk, scan, expected_english) in [(0x10, 0x2a, true), (0xa1, 0x36, false)] {
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
            let lp = LPARAM((scan << 16) | 1);
            for _ in 0..3 {
                assert!(
                    unsafe { sink.OnTestKeyDown(&host.context, WPARAM(vk), lp) }
                        .unwrap()
                        .as_bool(),
                    "a TSF-only Shift needs its actual callback"
                );
                assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_none());
                assert_eq!(shared.borrow().as_ref().unwrap().english, !expected_english);
            }
            assert!(!unsafe { sink.OnKeyDown(&host.context, WPARAM(vk), lp) }
                .unwrap()
                .as_bool());
        }
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
            let lp = LPARAM(0xc0000001u32 as isize | (scan << 16));
            for _ in 0..3 {
                assert!(unsafe { sink.OnTestKeyUp(&host.context, WPARAM(vk), lp) }
                    .unwrap()
                    .as_bool());
                assert_eq!(shared.borrow().as_ref().unwrap().english, !expected_english);
            }
            assert!(!unsafe { sink.OnKeyUp(&host.context, WPARAM(vk), lp) }
                .unwrap()
                .as_bool());
        }
        assert_eq!(shared.borrow().as_ref().unwrap().english, expected_english);
    }
    assert_eq!(read_document(&host, None), "");
}

#[test]
fn native_tsf_direct_chords_caps_and_focus_preserve_mode() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let sink: ITfKeyEventSink = service.cast().unwrap();
    shared.borrow_mut().as_mut().unwrap().english = true;
    let key = |down, vk, modifiers, caps, lp| {
        let _keyboard = RoutedKeys::keyboard(modifiers, caps);
        let predicted = if down {
            unsafe { sink.OnTestKeyDown(&host.context, WPARAM(vk), LPARAM(lp)) }
        } else {
            unsafe { sink.OnTestKeyUp(&host.context, WPARAM(vk), LPARAM(lp)) }
        }
        .unwrap();
        if !predicted.as_bool() {
            return false;
        }
        if down {
            unsafe { sink.OnKeyDown(&host.context, WPARAM(vk), LPARAM(lp)) }
        } else {
            unsafe { sink.OnKeyUp(&host.context, WPARAM(vk), LPARAM(lp)) }
        }
        .unwrap()
        .as_bool()
    };
    // English Shift+key belongs to the host, so prediction never claims it.
    // With no WM_KEY the IME cannot see the key the host took, so the release
    // below is indistinguishable from a standalone tap and switches modes.
    assert!(!key(true, 0xa0, Modifiers::SHIFT, false, 0));
    assert!(!key(true, b'A' as usize, Modifiers::SHIFT, false, 0));
    assert!(!key(false, b'A' as usize, Modifiers::SHIFT, false, 0));
    assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_some());
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!key(false, 0xa0, Modifiers::NONE, false, 0));
    assert!(!shared.borrow().as_ref().unwrap().english);
    // The same tap on a quiet thread returns to English.
    assert!(!key(true, 0xa0, Modifiers::SHIFT, false, 0));
    assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_some());
    assert!(!key(false, 0xa0, Modifiers::NONE, false, 0));
    assert!(shared.borrow().as_ref().unwrap().english);
    let control_shift = Modifiers {
        control: true,
        ..Modifiers::SHIFT
    };
    for (down, vk, modifiers) in [
        (true, 0xa2, Modifiers::CONTROL),
        (true, 0xa0, control_shift),
        (true, b'V' as usize, control_shift),
        (false, b'V' as usize, control_shift),
        (false, 0xa0, Modifiers::CONTROL),
        (false, 0xa2, Modifiers::NONE),
    ] {
        assert!(!key(down, vk, modifiers, false, 0));
    }
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!key(true, 0x14, Modifiers::NONE, true, 0));
    assert!(!key(true, 0xa0, Modifiers::SHIFT, true, 0));
    assert!(!key(false, 0xa0, Modifiers::NONE, true, 0));
    assert!(!key(true, 0x14, Modifiers::NONE, false, 0));
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!key(true, 0xa0, Modifiers::SHIFT, false, 0));
    unsafe { sink.OnSetFocus(FALSE) }.unwrap();
    unsafe { sink.OnSetFocus(TRUE) }.unwrap();
    assert!(!key(true, 0xa0, Modifiers::SHIFT, false, 1 << 30));
    assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_none());
    assert!(!key(false, 0xa0, Modifiers::NONE, false, 0));
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!key(true, 0xa0, Modifiers::SHIFT, false, 0));
    assert!(!key(false, 0xa0, Modifiers::NONE, false, 0));
    assert!(!shared.borrow().as_ref().unwrap().english);
    assert!(!key(true, 0xa0, Modifiers::SHIFT, false, 0));
    assert!(key(true, b'V' as usize, Modifiers::SHIFT, false, 0));
    assert!(!key(false, b'V' as usize, Modifiers::SHIFT, false, 0));
    assert!(!key(false, 0xa0, Modifiers::NONE, false, 0));
    assert!(!shared.borrow().as_ref().unwrap().english);
    assert_eq!(read_document(&host, None), "V");
}

#[test]
fn native_tsf_and_message_observers_share_each_shift_once() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    use windows::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_KEYUP};
    for (tsf_first, expected_english) in [(false, true), (true, false)] {
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
            let lp = LPARAM(0x2a0001);
            if !tsf_first {
                remove_key_message(WM_KEYDOWN, 0x10, lp);
            }
            assert_eq!(
                unsafe { keys.sink.OnTestKeyDown(&host.context, WPARAM(0x10), lp) }
                    .unwrap()
                    .as_bool(),
                tsf_first
            );
            assert!(
                !unsafe { keys.sink.OnKeyDown(&host.context, WPARAM(0x10), lp) }
                    .unwrap()
                    .as_bool()
            );
            if tsf_first {
                remove_key_message(WM_KEYDOWN, 0x10, lp);
            }
            assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_some());
            assert_eq!(shared.borrow().as_ref().unwrap().english, !expected_english);
        }
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
            let lp = LPARAM(0xc02a0001u32 as isize);
            if !tsf_first {
                remove_key_message(WM_KEYUP, 0x10, lp);
            }
            assert_eq!(
                unsafe { keys.sink.OnTestKeyUp(&host.context, WPARAM(0x10), lp) }
                    .unwrap()
                    .as_bool(),
                tsf_first
            );
            assert!(
                !unsafe { keys.sink.OnKeyUp(&host.context, WPARAM(0x10), lp) }
                    .unwrap()
                    .as_bool()
            );
            if tsf_first {
                remove_key_message(WM_KEYUP, 0x10, lp);
            }
        }
        assert_eq!(shared.borrow().as_ref().unwrap().english, expected_english);
        assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_none());
        assert_eq!(shared.borrow().as_ref().unwrap().writing_gesture.held, 0);
    }
}

#[test]
fn native_tsf_direct_shift_commits_raw_composition_without_learning() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let sink: ITfKeyEventSink = service.cast().unwrap();
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        for vk in b"NI" {
            assert!(
                unsafe { sink.OnTestKeyDown(&host.context, WPARAM(*vk as usize), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(
                unsafe { sink.OnKeyDown(&host.context, WPARAM(*vk as usize), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
        }
    }
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
        assert!(
            unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0xa0), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
        assert!(
            !unsafe { sink.OnKeyDown(&host.context, WPARAM(0xa0), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
    }
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(
            unsafe { sink.OnTestKeyUp(&host.context, WPARAM(0xa0), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
        assert!(
            !unsafe { sink.OnKeyUp(&host.context, WPARAM(0xa0), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
    }
    assert!(shared.borrow().as_ref().unwrap().english);
    assert_eq!(read_document(&host, None), "ni");
    let state = shared.borrow();
    let router = &state.as_ref().unwrap().contexts[&context_key(&host.context)].router;
    assert!(!router.is_composing());
    assert!(router.pending_learning().is_empty());
    assert!(router.pending_promotions().is_empty());
}

#[test]
fn native_tsf_direct_key_releases_expire_observation_history() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let sink: ITfKeyEventSink = service.cast().unwrap();
    // Caps Lock off: the callback is still needed so a pending composition
    // commits before the host switches layout.
    for _ in 0..2 {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        assert!(
            unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x14), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
        assert!(
            !unsafe { sink.OnKeyDown(&host.context, WPARAM(0x14), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
        assert!(
            unsafe { sink.OnTestKeyUp(&host.context, WPARAM(0x14), LPARAM(1 << 31)) }
                .unwrap()
                .as_bool()
        );
        assert!(
            !unsafe { sink.OnKeyUp(&host.context, WPARAM(0x14), LPARAM(1 << 31)) }
                .unwrap()
                .as_bool()
        );
        assert!(!shared.borrow().as_ref().unwrap().english);
    }
    // Caps Lock on: every key, Caps Lock itself included, belongs to the host.
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, true);
        assert!(
            !unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0x14), LPARAM(0)) }
                .unwrap()
                .as_bool()
        );
        assert!(
            !unsafe { sink.OnTestKeyUp(&host.context, WPARAM(0x14), LPARAM(1 << 31)) }
                .unwrap()
                .as_bool()
        );
        assert!(!shared.borrow().as_ref().unwrap().english);
    }
    assert_eq!(read_document(&host, None), "");
}

#[test]
fn native_tsf_direct_context_roundtrip_accepts_new_tap_but_not_repeat() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    for repeat in [false, true] {
        let host = NativeDocument::new().unwrap();
        let (service, shared) = basic_service(&host);
        let sink: ITfKeyEventSink = service.cast().unwrap();
        let generation = shared.borrow().as_ref().unwrap().context_generation.clone();
        let _events = ThreadEvents::subscribe(&host.manager, generation.clone()).unwrap();
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
            assert!(
                unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0xa0), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(
                !unsafe { sink.OnKeyDown(&host.context, WPARAM(0xa0), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
        }
        let before = generation.get();
        let mut extra = None;
        let mut cookie = 0;
        unsafe {
            host.document
                .CreateContext(host.client, 0, None::<&IUnknown>, &mut extra, &mut cookie)
                .unwrap();
            host.document.Push(extra.as_ref().unwrap()).unwrap();
            host.document.Pop(0).unwrap();
        }
        assert!(generation.get() > before);
        assert_eq!(
            focused_context_key(&host.manager),
            Some(context_key(&host.context))
        );
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
            let lp = LPARAM(if repeat { 1 << 30 } else { 0 });
            assert!(
                unsafe { sink.OnTestKeyDown(&host.context, WPARAM(0xa0), lp) }
                    .unwrap()
                    .as_bool()
            );
            assert!(!unsafe { sink.OnKeyDown(&host.context, WPARAM(0xa0), lp) }
                .unwrap()
                .as_bool());
            assert_eq!(
                shared.borrow().as_ref().unwrap().shift.pressed.is_some(),
                !repeat
            );
        }
        {
            let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
            assert!(
                unsafe { sink.OnTestKeyUp(&host.context, WPARAM(0xa0), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
            assert!(
                !unsafe { sink.OnKeyUp(&host.context, WPARAM(0xa0), LPARAM(0)) }
                    .unwrap()
                    .as_bool()
            );
        }
        assert_eq!(shared.borrow().as_ref().unwrap().english, !repeat);
    }
}

#[test]
fn native_message_queue_standalone_shift_roundtrip() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    use windows::Win32::UI::WindowsAndMessaging::{
        PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, PM_REMOVE, WM_KEYDOWN, WM_KEYUP,
    };
    let mut message = MSG::default();
    let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
    unsafe { PostThreadMessageW(thread, WM_KEYDOWN, WPARAM(0x10), LPARAM(0x2a0001)) }.unwrap();
    assert!(
        unsafe { PeekMessageW(&mut message, None, WM_KEYDOWN, WM_KEYUP, PM_NOREMOVE) }.as_bool()
    );
    assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_none());
    assert!(unsafe { PeekMessageW(&mut message, None, WM_KEYDOWN, WM_KEYUP, PM_REMOVE) }.as_bool());
    assert!(
        shared.borrow().as_ref().unwrap().shift.pressed.is_some(),
        "a removed Shift message must reach the gesture observer"
    );
    assert!(!unsafe {
        keys.sink
            .OnTestKeyDown(&host.context, message.wParam, message.lParam)
    }
    .unwrap()
    .as_bool());
    drop(_keyboard);
    let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
    unsafe { PostThreadMessageW(thread, WM_KEYUP, WPARAM(0x10), LPARAM(0xc02a0001u32 as isize)) }.unwrap();
    assert!(unsafe { PeekMessageW(&mut message, None, WM_KEYDOWN, WM_KEYUP, PM_REMOVE) }.as_bool());
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!unsafe {
        keys.sink
            .OnTestKeyUp(&host.context, message.wParam, message.lParam)
    }
    .unwrap()
    .as_bool());
}

#[test]
fn native_trace_standalone_shift_and_focus_invalidation() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    keys.up(&host.context, 0xa0, Modifiers::NONE, false);
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    assert!(!keys.down(&host.context, b'V' as usize, Modifiers::SHIFT, false));
    keys.up(&host.context, b'V' as usize, Modifiers::SHIFT, false);
    keys.up(&host.context, 0xa0, Modifiers::NONE, false);
    assert!(shared.borrow().as_ref().unwrap().english);
    assert!(!keys.down(&host.context, 0xa0, Modifiers::SHIFT, false));
    unsafe { keys.sink.OnSetFocus(FALSE) }.unwrap();
    unsafe { keys.sink.OnSetFocus(TRUE) }.unwrap();
    keys.up(&host.context, 0xa0, Modifiers::NONE, false);
    assert!(shared.borrow().as_ref().unwrap().english);
}

#[test]
fn native_trace_subscription_releases_observer_and_stale_token_is_inert() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (_service, shared) = basic_service(&host);
    let token = shared.borrow().as_ref().unwrap().token;
    let before = OBJECT_COUNT.load(Ordering::SeqCst);
    let events = KeyboardEvents::subscribe(&shared, token).unwrap();
    assert_eq!(OBJECT_COUNT.load(Ordering::SeqCst), before + 2);
    shared.borrow_mut().as_mut().unwrap().token = next_activation_token();
    let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
    remove_key_message(
        windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN,
        0xa0,
        LPARAM(0),
    );
    assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_none());
    let current =
        KeyboardEvents::subscribe(&shared, shared.borrow().as_ref().unwrap().token).unwrap();
    remove_key_message(
        windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN,
        0xa0,
        LPARAM(0),
    );
    assert!(shared.borrow().as_ref().unwrap().shift.pressed.is_some());
    drop(events);
    assert!(KEYBOARD_HOOK.with(|registry| registry.borrow().hook.is_some()));
    drop(_keyboard);
    let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
    remove_key_message(
        windows::Win32::UI::WindowsAndMessaging::WM_KEYUP,
        0xa0,
        LPARAM(0),
    );
    assert!(shared.borrow().as_ref().unwrap().english);
    drop(current);
    assert!(KEYBOARD_HOOK.with(|registry| registry.borrow().hook.is_none()));
    assert_eq!(OBJECT_COUNT.load(Ordering::SeqCst), before);
}

#[test]
fn native_message_queue_right_shift_restores_mode_and_flushes_raw_spelling() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    let host = NativeDocument::new().unwrap();
    let (service, shared) = basic_service(&host);
    let keys = RoutedKeys::new(&host, &service, &shared);
    for vk in b"NI" {
        assert!(keys.down(&host.context, *vk as usize, Modifiers::NONE, false));
    }
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::SHIFT, false);
        remove_key_message(
            windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN,
            0x10,
            LPARAM(0x360001),
        );
        // Repeated predictions cannot cancel or execute the physical gesture.
        for _ in 0..3 {
            assert!(!unsafe {
                keys.sink
                    .OnTestKeyDown(&host.context, WPARAM(0x10), LPARAM(0x360001))
            }
            .unwrap()
            .as_bool());
        }
    }
    {
        let _keyboard = RoutedKeys::keyboard(Modifiers::NONE, false);
        remove_key_message(
            windows::Win32::UI::WindowsAndMessaging::WM_KEYUP,
            0x10,
            LPARAM(0xc0360001u32 as isize),
        );
    }
    assert!(shared.borrow().as_ref().unwrap().english);
    assert_eq!(read_document(&host, None), "ni");
    let key = context_key(&host.context);
    {
        let state = shared.borrow();
        let router = &state.as_ref().unwrap().contexts[&key].router;
        assert!(!router.is_composing());
        assert!(router.pending_learning().is_empty());
    }
    assert!(!keys.down(&host.context, 0xa1, Modifiers::SHIFT, false));
    keys.up(&host.context, 0xa1, Modifiers::NONE, false);
    assert!(!shared.borrow().as_ref().unwrap().english);
    assert!(keys.down(&host.context, b'N' as usize, Modifiers::NONE, false));
    assert_eq!(read_document(&host, None), "nin");
}
// Legacy low-level tests explicitly drive observation before their old direct
// callbacks. Return value for release records the action, NOT native consumption.
unsafe fn legacy_trace_key_down(
    shared: &SharedActivation,
    sink: &ITfKeyEventSink,
    context: &ITfContext,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Result<BOOL> {
    let _ = observe_physical_key(
        shared,
        Some(context),
        wparam,
        lparam,
        false,
        PhysicalKeySource::Message,
    )?;
    sink.OnKeyDown(context, wparam, lparam)
}
unsafe fn legacy_trace_key_up(
    shared: &SharedActivation,
    sink: &ITfKeyEventSink,
    context: &ITfContext,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Result<BOOL> {
    let action = observe_physical_key(
        shared,
        Some(context),
        wparam,
        lparam,
        true,
        PhysicalKeySource::Message,
    )?;
    assert!(!sink.OnKeyUp(context, wparam, lparam)?.as_bool());
    Ok(action)
}
#[test]
fn writing_modifier_expansion_preserves_release_order_and_cancellation() {
    let shortcuts = crate::settings::WritingShortcuts {
        expand: Some(crate::settings::WritingShortcut {
            key: 0,
            modifiers: 5,
        }),
        ..Default::default()
    };
    let binding = (7, 1, 2, 3);
    for order in [[1, 4], [4, 1]] {
        for cancel in [false, true] {
            let mut gesture = WritingGesture::default();
            gesture.down(order[0], false, false, binding, shortcuts);
            gesture.down(order[1], false, false, binding, shortcuts);
            if cancel {
                gesture.down(0, false, false, binding, shortcuts);
            }
            assert_eq!(gesture.up(order[0], Some(binding)), None);
            assert_eq!(
                gesture.up(order[1], Some(binding)),
                if cancel {
                    None
                } else {
                    Some(crate::writing::Task::expand())
                }
            );
            assert_eq!(gesture.held, 0);
        }
    }
}
