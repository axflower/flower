//! Rust side of the libibus bridge. IBus owns each engine object; the engine
//! object owns its router and calls this module on the IBus main-loop thread.

use std::ffi::{c_char, c_int, c_void};
use std::process::ExitCode;
use std::ptr;

use flower::{CompositionUpdate, EngineRouter, SettingsStore};

#[path = "input.rs"]
mod input;
use input::{new_router, process_key, LookupView};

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
    match new_router(&settings) {
        Ok(router) => Box::into_raw(Box::new(router)),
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
    if let Some(router) = unsafe { router.as_mut() } {
        match process_key(router, keyval, state) {
            Ok(Some(update)) => {
                publish(engine, router, &update);
                return 1;
            }
            // Keep the current preedit intact. Returning 0 would let the
            // application insert a stray character ahead of it.
            Err(flower::EngineError::InputTooLong) => return 1,
            Ok(None) | Err(_) => {}
        }
    }
    0
}

#[no_mangle]
unsafe extern "C" fn flower_ibus_reset(router: *mut EngineRouter, engine: *mut c_void) {
    // SAFETY: The owning IBus object may also pass null after failed init.
    if let Some(router) = unsafe { router.as_mut() } {
        if let Some(update) = router.reset_context() {
            publish(engine, router, &update);
        }
    }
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
