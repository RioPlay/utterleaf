//! HIToolbox CarbonEvents.h, CarbonEventsCore.h and Events.h. Register only
//! Control-Shift-Space. No event tap, global key stream or Input Monitoring.
use super::{Id, shortcut};
use std::ptr;

#[repr(C, packed(2))]
#[derive(Clone, Copy, PartialEq)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C, packed(2))]
struct EventType {
    class: u32,
    kind: u32,
}

const KEY: HotKeyId = HotKeyId {
    signature: u32::from_be_bytes(*b"UtLf"),
    id: 1,
};
const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const PRESSED: u32 = 5;
const RELEASED: u32 = 6;
type Handler = extern "C" fn(Id, Id, Id) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Id;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: HotKeyId,
        target: Id,
        options: u32,
        key: *mut Id,
    ) -> i32;
    fn UnregisterEventHotKey(key: Id) -> i32;
    fn InstallEventHandler(
        target: Id,
        handler: Handler,
        count: usize,
        events: *const EventType,
        context: Id,
        token: *mut Id,
    ) -> i32;
    fn RemoveEventHandler(token: Id) -> i32;
    fn GetEventKind(event: Id) -> u32;
    fn GetEventParameter(
        event: Id,
        name: u32,
        desired: u32,
        actual: *mut u32,
        size: usize,
        actual_size: *mut usize,
        data: Id,
    ) -> i32;
}

extern "C" fn handle(_: Id, event: Id, _: Id) -> i32 {
    let mut key = HotKeyId {
        signature: 0,
        id: 0,
    };
    // HIToolbox owns the event. Read only the registered hotkey identifier.
    unsafe {
        if GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            ptr::null_mut(),
            size_of::<HotKeyId>(),
            ptr::null_mut(),
            ptr::from_mut(&mut key).cast(),
        ) != 0
            || key != KEY
        {
            return -9874; // eventNotHandledErr
        }
        shortcut(GetEventKind(event) == PRESSED);
    }
    0
}

pub struct Registration {
    key: Id,
    handler: Id,
}

impl Registration {
    pub fn install() -> Option<Self> {
        let events = [PRESSED, RELEASED].map(|kind| EventType {
            class: KEYBOARD,
            kind,
        });
        let mut handler = ptr::null_mut();
        let mut key = ptr::null_mut();
        // The application target lives through the event loop. The callback
        // has static lifetime and the event list is copied at installation.
        unsafe {
            let target = GetApplicationEventTarget();
            if InstallEventHandler(
                target,
                handle,
                events.len(),
                events.as_ptr(),
                ptr::null_mut(),
                &mut handler,
            ) != 0
            {
                return None;
            }
            if RegisterEventHotKey(0x31, (1 << 12) | (1 << 9), KEY, target, 0, &mut key) != 0 {
                RemoveEventHandler(handler);
                return None;
            }
        }
        Some(Self { key, handler })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // Both tokens came from successful installation on this main thread.
        unsafe {
            UnregisterEventHotKey(self.key);
            RemoveEventHandler(self.handler);
        }
    }
}
