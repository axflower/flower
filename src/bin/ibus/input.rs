use flower::{CompositionUpdate, EngineError, EngineRouter, Key, KeyEvent, Modifiers, Settings};

pub(super) fn new_router(settings: &Settings) -> Result<EngineRouter, EngineError> {
    let mut router = EngineRouter::with_page_size(settings.candidate_page_size.min(9))?;
    router.set_chinese_script(settings.chinese_script);
    router.set_input_options(settings.enter_literal, settings.arrows_edit);
    router.set_emoji_candidates(settings.emoji_candidates);
    Ok(router)
}

pub(super) fn process_key(
    router: &mut EngineRouter,
    keyval: u32,
    state: u32,
) -> Option<CompositionUpdate> {
    let event = map_key(keyval, state)?;
    // Without surrounding text we cannot distinguish a period from a decimal
    // point. Keep idle punctuation in the host, except the existing quote key.
    if !router.is_composing()
        && matches!(event.key, Key::Char(c) if c.is_ascii_punctuation() && c != '\'')
    {
        return None;
    }
    router
        .process_key(event)
        .ok()
        .filter(|update| update.handled)
}

// IBus keysyms follow X11. Map the layout-resolved keyval, not the hardware
// keycode. The mask positions come from IBusModifierType.
pub(super) fn map_key(keyval: u32, state: u32) -> Option<KeyEvent> {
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
        0x21..=0x7e => Key::Char(keyval as u8 as char),
        0xffb0..=0xffb9 if !modifiers.shift => Key::Char((b'0' + (keyval - 0xffb0) as u8) as char),
        0xffab if !modifiers.shift => Key::PageDown,
        0xffad if !modifiers.shift => Key::PageUp,
        0x20 | 0xff80 => Key::Space,
        0xff08 => Key::Backspace,
        0xffff | 0xff9f => Key::Delete,
        0xff0d | 0xff8d if !modifiers.shift => Key::Enter,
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
