//! Names of the inputs that the sound server offers. PipeWire answers the same
//! interface. The library is optional: without it only the default is offered.
//! Listing never opens a microphone.
use std::{
    ffi::{CStr, c_char, c_void},
    mem::transmute,
    ptr,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Microphone {
    pub name: String,
    pub description: String,
}

/// The start of pa_source_info (pulse/introspect.h).
#[repr(C)]
struct SourceInfo {
    name: *const c_char,
    index: u32,
    description: *const c_char,
}

struct Found {
    list: Vec<Microphone>,
    done: bool,
}

extern "C" fn source(_: *mut c_void, info: *const SourceInfo, end: i32, found: *mut c_void) {
    // `list` passes its own Found and outlives every callback.
    let found = unsafe { &mut *found.cast::<Found>() };
    if end != 0 || info.is_null() {
        found.done = true;
        return;
    }
    let text = |pointer: *const c_char| {
        if pointer.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    };
    let (name, description) = unsafe { (text((*info).name), text((*info).description)) };
    // A monitor records what the computer plays, not a microphone.
    if !name.is_empty() && !name.ends_with(".monitor") {
        found.list.push(Microphone { name, description });
    }
}

type Pointer = *mut c_void;

pub fn list() -> Vec<Microphone> {
    unsafe { ask() }.unwrap_or_default()
}

/// Signatures follow pulse/mainloop.h, context.h and introspect.h.
unsafe fn ask() -> Option<Vec<Microphone>> {
    const RTLD_NOW: i32 = 2;
    const NO_AUTOSPAWN: u32 = 1;
    const READY: i32 = 4;
    unsafe {
        let library = dlopen(c"libpulse.so.0".as_ptr(), RTLD_NOW);
        if library.is_null() {
            return None;
        }
        let find = |name: &CStr| Some(dlsym(library, name.as_ptr())).filter(|f| !f.is_null());
        let new_loop: extern "C" fn() -> Pointer = transmute(find(c"pa_mainloop_new")?);
        let api: extern "C" fn(Pointer) -> Pointer = transmute(find(c"pa_mainloop_get_api")?);
        let iterate: extern "C" fn(Pointer, i32, *mut i32) -> i32 =
            transmute(find(c"pa_mainloop_iterate")?);
        let free_loop: extern "C" fn(Pointer) = transmute(find(c"pa_mainloop_free")?);
        let new: extern "C" fn(Pointer, *const c_char) -> Pointer =
            transmute(find(c"pa_context_new")?);
        let connect: extern "C" fn(Pointer, *const c_char, u32, *const c_void) -> i32 =
            transmute(find(c"pa_context_connect")?);
        let state: extern "C" fn(Pointer) -> i32 = transmute(find(c"pa_context_get_state")?);
        let disconnect: extern "C" fn(Pointer) = transmute(find(c"pa_context_disconnect")?);
        let unref: extern "C" fn(Pointer) = transmute(find(c"pa_context_unref")?);
        type Callback = extern "C" fn(Pointer, *const SourceInfo, i32, Pointer);
        let sources: extern "C" fn(Pointer, Callback, Pointer) -> Pointer =
            transmute(find(c"pa_context_get_source_info_list")?);
        let unref_operation: extern "C" fn(Pointer) = transmute(find(c"pa_operation_unref")?);

        let events = new_loop();
        if events.is_null() {
            return None;
        }
        let context = new(api(events), c"Utterleaf settings".as_ptr());
        if context.is_null() {
            free_loop(events);
            return None;
        }
        let mut found = Found {
            list: Vec::new(),
            done: false,
        };
        let until = Instant::now() + Duration::from_secs(1);
        let mut asked = false;
        let mut alive = connect(context, ptr::null(), NO_AUTOSPAWN, ptr::null()) >= 0;
        while alive && !found.done && Instant::now() < until {
            alive = iterate(events, 0, ptr::null_mut()) >= 0 && state(context) <= READY;
            if !asked && state(context) == READY {
                let operation = sources(context, source, (&raw mut found).cast());
                asked = true;
                if operation.is_null() {
                    break;
                }
                unref_operation(operation);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        disconnect(context);
        unref(context);
        free_loop(events);
        Some(found.list)
    }
}
