//! Rust side of the libibus bridge. IBus owns each engine object; the engine
//! object owns its router and calls this module on the IBus main-loop thread.

use std::ffi::{c_char, c_int, c_void, CString};
use std::process::ExitCode;
use std::ptr;

use flower::{CompositionUpdate, EngineRouter, Key, KeyEvent, Modifiers, SettingsStore};

extern "C" {
    fn flower_ibus_run() -> c_int;
    fn flower_ibus_publish(
        engine: *mut c_void,
        preedit: *const c_char,
        preedit_cursor: u32,
        candidates: *const *const c_char,
        count: u32,
        page_size: u32,
        cursor: u32,
        commit: *const c_char,
    );
}

pub(super) fn run() -> ExitCode {
    // SAFETY: Runs the native IBus loop on the process's main thread.
    if unsafe { flower_ibus_run() } == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[no_mangle]
extern "C" fn flower_ibus_session_new() -> *mut EngineRouter {
    let settings = SettingsStore::for_current_user()
        .and_then(|store| store.load())
        .unwrap_or_default();
    match EngineRouter::with_page_size(settings.candidate_page_size.min(9)) {
        Ok(mut router) => {
            router.set_chinese_script(settings.chinese_script);
            Box::into_raw(Box::new(router))
        }
        Err(error) => {
            eprintln!("Flower: could not initialize Pinyin engine: {error}");
            ptr::null_mut()
        }
    }
}

#[no_mangle]
unsafe extern "C" fn flower_ibus_session_free(router: *mut EngineRouter) {
    if !router.is_null() {
        // SAFETY: The owning IBus object passes its Box pointer once at destruction.
        drop(unsafe { Box::from_raw(router) });
    }
}

#[no_mangle]
unsafe extern "C" fn flower_ibus_key(
    router: *mut EngineRouter,
    engine: *mut c_void,
    keyval: u32,
    state: u32,
) -> c_int {
    // SAFETY: This is the owning IBus object's live router or null on init failure.
    if let (Some(router), Some(event)) = (unsafe { router.as_mut() }, map_key(keyval, state)) {
        if let Ok(update) = router.process_key(event) {
            if update.handled {
                publish(engine, router, &update);
                return 1;
            }
        }
    }
    0
}

#[no_mangle]
unsafe extern "C" fn flower_ibus_select(
    router: *mut EngineRouter,
    engine: *mut c_void,
    index_in_page: u32,
) {
    // SAFETY: This is the owning IBus object's live router or null on init failure.
    if let Some(router) = unsafe { router.as_mut() } {
        if let Ok(update) = router.select_candidate(index_in_page as usize) {
            publish(engine, router, &update);
        }
    }
}

fn publish(engine: *mut c_void, router: &EngineRouter, update: &CompositionUpdate) {
    let Some(view) = LookupView::new(router, update) else {
        return;
    };
    let pointers: Vec<_> = view.candidates.iter().map(|text| text.as_ptr()).collect();
    // SAFETY: IBus supplies the live engine pointer. C consumes the entire
    // pointer array synchronously and copies each UTF-8 string into IBusText.
    unsafe {
        flower_ibus_publish(
            engine,
            view.preedit.as_ptr(),
            view.preedit_cursor,
            pointers.as_ptr(),
            pointers.len() as u32,
            view.page_size,
            view.cursor,
            view.commit
                .as_ref()
                .map_or(ptr::null(), |text| text.as_ptr()),
        );
    }
}

struct LookupView {
    preedit: CString,
    preedit_cursor: u32,
    candidates: Vec<CString>,
    page_size: u32,
    cursor: u32,
    commit: Option<CString>,
}

impl LookupView {
    fn new(router: &EngineRouter, update: &CompositionUpdate) -> Option<Self> {
        let session = router.session();
        // An IBus cursor is indexed across all pages, unlike our per-page
        // highlight. Sending the full table also lets IBus show its page controls.
        let page_size = session.page_size();
        let cursor = session.page() * page_size + session.highlighted().unwrap_or_default();
        Some(Self {
            preedit: CString::new(update.preedit.as_str()).ok()?,
            preedit_cursor: ibus_cursor(&update.preedit, update.preedit_caret_utf16),
            candidates: session
                .candidates()
                .iter()
                .map(|candidate| CString::new(candidate.text.as_str()))
                .collect::<Result<_, _>>()
                .ok()?,
            page_size: page_size as u32,
            cursor: cursor as u32,
            commit: update.committed_text().map(CString::new).transpose().ok()?,
        })
    }
}

fn ibus_cursor(preedit: &str, utf16_offset: Option<usize>) -> u32 {
    let mut remaining = utf16_offset.unwrap_or(usize::MAX);
    preedit
        .chars()
        .take_while(|ch| match remaining.checked_sub(ch.len_utf16()) {
            Some(next) => {
                remaining = next;
                true
            }
            None => false,
        })
        .count() as u32
}

// IBus keysyms follow X11. Map the layout-resolved keyval, not the hardware
// keycode. The mask positions come from IBusModifierType.
fn map_key(keyval: u32, state: u32) -> Option<KeyEvent> {
    const HANDLED: u32 = 1 << 24;
    const FORWARD: u32 = 1 << 25;
    const RELEASE: u32 = 1 << 30;
    if state & (HANDLED | FORWARD | RELEASE) != 0 {
        return None;
    }
    let modifiers = Modifiers {
        shift: state & (1 << 0) != 0,
        control: state & (1 << 2) != 0,
        alt: state & (1 << 3) != 0,
        meta: state & ((1 << 6) | (1 << 26) | (1 << 27) | (1 << 28)) != 0,
    };
    if modifiers.is_command() {
        return None;
    }

    let key = match keyval {
        0x31..=0x39 | 0x41..=0x5a | 0x61..=0x7a => Key::Char(keyval as u8 as char),
        0x27 => Key::Char('\''),
        0xffb1..=0xffb9 => Key::candidate_digit((keyval - 0xffb0) as u8)?,
        0x20 | 0xff80 => Key::Space,
        0xff08 => Key::Backspace,
        0xffff | 0xff9f => Key::Delete,
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Escape,
        0xff51 | 0xff96 => Key::Left,
        0xff52 | 0xff97 => Key::Up,
        0xff53 | 0xff98 => Key::Right,
        0xff54 | 0xff99 => Key::Down,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        _ => return None,
    };
    Some(KeyEvent::new(key, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_caret_is_converted_from_utf16_to_ibus_characters() {
        assert_eq!(ibus_cursor("你𠮷hao", Some(4)), 3);
        assert_eq!(ibus_cursor("你𠮷hao", Some(2)), 1);
        assert_eq!(ibus_cursor("你𠮷hao", None), 5);
    }

    #[test]
    fn maps_ibus_keyvals_and_leaves_shortcuts_and_releases_unhandled() {
        assert_eq!(
            map_key(b'N'.into(), 1),
            Some(KeyEvent::new(Key::Char('N'), Modifiers::SHIFT))
        );
        assert_eq!(map_key(0xffb2, 0), Some(KeyEvent::plain(Key::Char('2'))));
        assert_eq!(map_key(0xff8d, 0), Some(KeyEvent::plain(Key::Enter)));
        assert_eq!(map_key(0xff56, 0), Some(KeyEvent::plain(Key::PageDown)));
        for mask in [2, 3, 6, 24, 25, 26, 27, 28, 30] {
            assert_eq!(map_key(b'n'.into(), 1 << mask), None);
        }
        assert_eq!(map_key('你' as u32, 0), None);
    }

    #[test]
    fn lookup_view_tracks_absolute_cursor_and_clears_after_commit() {
        let mut router =
            EngineRouter::from_lexicon_tsv("ni\t你\t3\nni\t尼\t2\nni\t呢\t1", 2).unwrap();
        for letter in "ni".chars() {
            router
                .process_key(KeyEvent::plain(Key::Char(letter)))
                .unwrap();
        }
        let update = router.next_page().unwrap();
        let view = LookupView::new(&router, &update).unwrap();
        assert_eq!(view.preedit.to_str().unwrap(), "ni");
        assert_eq!(view.candidates.len(), 3);
        assert_eq!(view.page_size, 2);
        assert_eq!(view.cursor, 2);
        assert!(view.commit.is_none());

        let update = router.select_candidate(0).unwrap();
        let view = LookupView::new(&router, &update).unwrap();
        assert!(view.candidates.is_empty());
        assert!(view.preedit.to_bytes().is_empty());
        assert_eq!(view.commit.unwrap().to_str().unwrap(), "呢");
    }
}
