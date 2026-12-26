use flower::engine::{keymap::map_windows_virtual_key, Key, KeyEvent, Modifiers, PinyinSession};

#[test]
fn paging_keys_keep_shortcuts_while_plus_commits_symbol() {
    let mut session =
        PinyinSession::from_lexicon_tsv("shi\t是\t100\nshi\t时\t90\nshi\t事\t80", 1).unwrap();
    for key in [Key::Char('-'), Key::Char('=')] {
        assert!(!session.process_key(KeyEvent::plain(key)).unwrap().handled);
    }
    assert_eq!(
        session
            .process_key(KeyEvent::plain(Key::Char('+')))
            .unwrap()
            .commit
            .as_deref(),
        Some("+")
    );
    for letter in "shi".chars() {
        session
            .process_key(KeyEvent::plain(Key::Char(letter)))
            .unwrap();
    }
    assert_eq!(session.page(), 0);
    let mut symbol = session.clone();
    assert_eq!(
        symbol
            .process_key(KeyEvent::plain(Key::Char('+')))
            .unwrap()
            .commit
            .as_deref(),
        Some("是+")
    );
    assert!(!symbol.is_composing());
    session.process_key(KeyEvent::plain(Key::PageDown)).unwrap();
    assert_eq!(session.page(), 1);
    session
        .process_key(KeyEvent::plain(Key::Char('=')))
        .unwrap();
    assert_eq!(session.page(), 2);
    for modifiers in [Modifiers::CONTROL, Modifiers::ALT, Modifiers::META] {
        let before = session.preedit().to_owned();
        for key in [Key::Char('+'), Key::Char('-')] {
            assert!(
                !session
                    .process_key(KeyEvent::new(key, modifiers))
                    .unwrap()
                    .handled
            );
            assert_eq!(session.page(), 2);
            assert_eq!(session.preedit(), before);
        }
    }
    session
        .process_key(KeyEvent::plain(Key::Char('-')))
        .unwrap();
    assert_eq!(session.page(), 1);
    let commit = session.process_key(KeyEvent::plain(Key::Space)).unwrap();
    assert_eq!(commit.commit.as_deref(), Some("时"));
}

#[test]
fn windows_punctuation_and_numpad_preserve_modifiers() {
    for (vk, modifiers, key) in [
        (0xBB, Modifiers::NONE, Key::PageDown),
        (0xBB, Modifiers::SHIFT, Key::Char('+')),
        (0x6B, Modifiers::NONE, Key::PageDown),
        (0xBD, Modifiers::NONE, Key::PageUp),
        (0x6D, Modifiers::NONE, Key::PageUp),
    ] {
        assert_eq!(
            map_windows_virtual_key(vk, modifiers),
            Some(KeyEvent::new(key, modifiers))
        );
    }
    assert_eq!(
        map_windows_virtual_key(0xBD, Modifiers::SHIFT),
        Some(KeyEvent::new(Key::Char('_'), Modifiers::SHIFT))
    );
    let ctrl_plus = map_windows_virtual_key(0xBB, Modifiers::CONTROL).unwrap();
    assert!(ctrl_plus.is_passthrough());
}

#[path = "../src/bin/ibus/input.rs"]
mod ibus_input;

fn ibus_key(
    router: &mut flower::EngineRouter,
    keyval: u32,
    state: u32,
) -> Option<flower::CompositionUpdate> {
    ibus_input::process_key(router, keyval, state).unwrap()
}

fn composing_ni(page_size: usize) -> PinyinSession {
    let mut session =
        PinyinSession::from_lexicon_tsv("ni\t你\t100\nni\t泥\t90", page_size).unwrap();
    for c in "ni".chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    session
}

#[test]
fn numpad_digits_select_only_during_composition() {
    for d in 0..=9 {
        let event = Some(KeyEvent::plain(Key::Char((b'0' + d as u8) as char)));
        assert_eq!(map_windows_virtual_key(0x60 + d, Modifiers::NONE), event);
        assert_eq!(ibus_input::map_key(0xffb0 + d, 0), event);
        assert_eq!(map_windows_virtual_key(0x60 + d, Modifiers::SHIFT), None);
        assert_eq!(ibus_input::map_key(0xffb0 + d, 1), None);
    }
    let mut session = composing_ni(9);
    for modifiers in [Modifiers::CONTROL, Modifiers::ALT, Modifiers::META] {
        let shortcut = map_windows_virtual_key(0x62, modifiers).unwrap();
        assert!(!session.process_key(shortcut).unwrap().handled);
    }
    let second = map_windows_virtual_key(0x62, Modifiers::NONE).unwrap();
    assert_eq!(
        session.process_key(second).unwrap().commit.as_deref(),
        Some("泥")
    );
    assert!(!session.process_key(second).unwrap().handled);
}

#[test]
fn ibus_punctuation_zero_and_paging_reach_the_engine() {
    let key = |c: char| ibus_input::map_key(c.into(), 0).unwrap();
    for (c, expected) in [(',', "你，"), ('0', "ni0"), ('?', "你？")] {
        let mut session = composing_ni(1);
        assert_eq!(
            session.process_key(key(c)).unwrap().commit.as_deref(),
            Some(expected)
        );
        assert!(!session.is_composing());
    }
    let mut session = composing_ni(1);
    session.process_key(key('=')).unwrap();
    assert_eq!(session.page(), 1);
    session.process_key(key('-')).unwrap();
    assert_eq!(session.page(), 0);
    assert_eq!(
        ibus_input::map_key(0xffab, 0),
        Some(KeyEvent::plain(Key::PageDown))
    );
    assert_eq!(
        ibus_input::map_key(0xffad, 0),
        Some(KeyEvent::plain(Key::PageUp))
    );
    assert_eq!(ibus_input::map_key(0xff0d, 1), None);
}

#[test]
fn shifted_keypad_paging_shortcuts_stay_with_the_host() {
    for (vk, keysym) in [(0x6b, 0xffab), (0x6d, 0xffad)] {
        assert_eq!(map_windows_virtual_key(vk, Modifiers::SHIFT), None);
        assert_eq!(ibus_input::map_key(keysym, 1), None);
        assert_eq!(
            map_windows_virtual_key(vk, Modifiers::NONE),
            ibus_input::map_key(keysym, 0)
        );
    }
}

#[test]
fn ibus_full_composition_keeps_selected_prefix_and_edits_in_order() {
    let mut r = flower::EngineRouter::from_lexicon_tsv("ni\t你\t100", 7).unwrap();
    for c in "niz".chars() {
        ibus_key(&mut r, c.into(), 0).unwrap();
    }
    assert!(ibus_key(&mut r, '1'.into(), 0).unwrap().commit.is_none());
    for _ in 1..126 {
        ibus_key(&mut r, 'z'.into(), 0).unwrap();
    }
    let original = "你".to_owned() + &"z".repeat(126);
    assert_eq!(r.preedit(), original);
    for c in ['x', '\''] {
        assert_eq!(
            ibus_input::process_key(&mut r, c.into(), 0),
            Err(flower::EngineError::InputTooLong)
        );
        assert_eq!(r.preedit(), original);
    }
    assert!(ibus_key(&mut r, 'x'.into(), 1 << 2).is_none());
    assert!(r.pending_learning().is_empty());
    let mut caps = r.clone();
    let literal = ibus_key(&mut caps, 'X'.into(), 2).unwrap();
    assert_eq!(
        literal.commit,
        Some("ni".to_owned() + &"z".repeat(126) + "X")
    );
    assert!(caps.pending_learning().is_empty());
    ibus_key(&mut r, 0xff08, 0).unwrap();
    let edited = ibus_key(&mut r, 'x'.into(), 0).unwrap();
    assert_eq!(edited.preedit, "你".to_owned() + &"z".repeat(125) + "x");
    let commit = ibus_key(&mut r, 0xff0d, 0).unwrap();
    assert_eq!(commit.commit, Some(edited.preedit));
    assert!(r.pending_learning().is_empty());
}

#[test]
fn ibus_layout_resolved_digits_and_symbols_are_not_shifted_twice() {
    for (symbol, expected) in [('2', "泥"), ('@', "你@"), ('!', "你！")] {
        let mut r = flower::EngineRouter::from_lexicon_tsv("ni\t你\t100\nni\t泥\t90", 7).unwrap();
        for c in "ni".chars() {
            ibus_key(&mut r, c.into(), 0).unwrap();
        }
        let event = ibus_key(&mut r, symbol.into(), 1).unwrap();
        assert_eq!(event.commit.as_deref(), Some(expected));
        assert!(!r.is_composing());
    }
}

#[test]
fn ibus_caps_lock_preserves_case_and_unfinished_spelling() {
    let mut r = flower::EngineRouter::from_lexicon_tsv("ni\t你\t100", 7).unwrap();
    for (symbol, mask) in [('N', 2), ('n', 3), ('N', 0)] {
        assert!(ibus_key(&mut r, symbol.into(), mask).is_none());
        assert!(!r.is_composing());
        for c in "ni".chars() {
            ibus_key(&mut r, c.into(), 0).unwrap();
        }
        for flag in [1 << 2, 1 << 3, 1 << 6, 1 << 30] {
            assert!(ibus_key(&mut r, symbol.into(), mask | flag).is_none());
            assert_eq!(r.pending_input(), "ni");
        }
        let event = ibus_key(&mut r, symbol.into(), mask).unwrap();
        assert_eq!(event.commit, Some(format!("ni{symbol}")));
        assert!(!r.is_composing());
        assert!(r.pending_learning().is_empty() && r.pending_promotions().is_empty());
    }
}

#[test]
fn ibus_leaves_idle_separators_in_the_host() {
    let mut router = flower::EngineRouter::from_lexicon_tsv("ni\t你\t100", 9).unwrap();
    for c in "3.14 12:30 // \\ _".chars() {
        assert!(ibus_key(&mut router, c.into(), 0).is_none());
    }
    for c in "https".chars() {
        ibus_key(&mut router, c.into(), 0).unwrap();
    }
    let prefix = ibus_key(&mut router, ':'.into(), 1).unwrap();
    assert_eq!(prefix.commit.as_deref(), Some("https:"));
    assert!(ibus_key(&mut router, '/'.into(), 0).is_none());
    for c in "ni".chars() {
        ibus_key(&mut router, c.into(), 0).unwrap();
    }
    let update = ibus_key(&mut router, '.'.into(), 0).unwrap();
    assert_eq!(update.commit.as_deref(), Some("你。"));
}

#[test]
fn ibus_ranks_offline_words_and_commits_the_displayed_choice() {
    for size in [2, 7] {
        let mut router = ibus_input::new_router(&flower::Settings {
            candidate_page_size: size,
            ..Default::default()
        })
        .unwrap();
        for (raw, expected) in [
            ("womenxuanzainalijianmian", "我们选在哪里见面"),
            ("xexie", "谢谢"),
            ("wzadh", "无障碍导航"),
        ] {
            let mut last = None;
            for c in raw.chars() {
                last = ibus_key(&mut router, c.into(), 0);
            }
            let view = ibus_input::LookupView::new(&router, &last.unwrap()).unwrap();
            assert_eq!(view.cursor, 0);
            assert_eq!(view.page_size as usize, size);
            assert_eq!(
                view.candidates[0].to_str().unwrap(),
                expected,
                "{raw}/{size}"
            );
            let committed = ibus_key(&mut router, 0x20, 0).unwrap();
            assert_eq!(committed.commit.as_deref(), Some(expected), "{raw}/{size}");
            assert!(!router.is_composing());
        }
    }
}

#[test]
fn ibus_applies_input_preferences_on_session_creation() {
    let mut router = ibus_input::new_router(&flower::Settings {
        candidate_page_size: 10,
        enter_literal: true,
        arrows_edit: true,
        emoji_candidates: false,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(router.session().page_size(), 9);
    assert!(!router.session().emoji_candidates());
    for c in "ni".chars() {
        router.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    router.process_key(KeyEvent::plain(Key::Right)).unwrap();
    assert_eq!(router.session().highlighted(), Some(0));
    let moved = router.process_key(KeyEvent::plain(Key::Left)).unwrap();
    assert_eq!(moved.preedit_caret_utf16, Some(1));
    let literal = router.process_key(KeyEvent::plain(Key::Enter)).unwrap();
    assert_eq!(literal.commit.as_deref(), Some("ni"));
}

#[test]
fn maps_ibus_keyvals_and_leaves_shortcuts_and_releases_unhandled() {
    assert_eq!(
        ibus_input::map_key(b'N'.into(), 1),
        Some(KeyEvent::new(Key::Char('N'), Modifiers::SHIFT))
    );
    assert_eq!(
        ibus_input::map_key(0xffb2, 0),
        Some(KeyEvent::plain(Key::Char('2')))
    );
    assert_eq!(
        ibus_input::map_key(0xff8d, 0),
        Some(KeyEvent::plain(Key::Enter))
    );
    assert_eq!(
        ibus_input::map_key(0xff56, 0),
        Some(KeyEvent::plain(Key::PageDown))
    );
    for mask in [2, 3, 6, 24, 25, 26, 27, 28, 30] {
        assert_eq!(ibus_input::map_key(b'n'.into(), 1 << mask), None);
    }
    assert_eq!(ibus_input::map_key('你' as u32, 0), None);
}
