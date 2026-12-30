//! Win32 verified clipboard paste, Unicode SendInput live-typing, and
//! in-memory 2-minute recovery / edit-receipt tracking.

use std::time::{Duration, Instant};

use crate::win32;

const RECOVERY_TTL: Duration = Duration::from_secs(120);

#[derive(Clone, Debug)]
pub struct LastDelivery {
    pub text: String,
    pub target_hwnd: usize,
    pub delivered_at: Instant,
    pub char_len: usize,
    /// Whether the text before this delivery still needed a separating space.
    pub space_before: bool,
}

impl LastDelivery {
    pub fn is_valid(&self) -> bool {
        self.delivered_at.elapsed() <= RECOVERY_TTL && !self.text.is_empty()
    }
}

pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if !open_clipboard_retry() {
            return None;
        }
        let handle = win32::GetClipboardData(win32::CF_UNICODETEXT);
        let result = if !handle.is_null() {
            let ptr = win32::GlobalLock(handle) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 1_000_000 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let s = String::from_utf16_lossy(slice);
                win32::GlobalUnlock(handle);
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        win32::CloseClipboard();
        result
    }
}

pub fn write_clipboard_text(text: &str) -> bool {
    let wide = win32::to_wide(text);
    let bytes = wide.len() * 2;
    unsafe {
        if !open_clipboard_retry() {
            return false;
        }
        if win32::EmptyClipboard() == 0 {
            win32::CloseClipboard();
            return false;
        }
        let hmem = win32::GlobalAlloc(win32::GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            win32::CloseClipboard();
            return false;
        }
        let dst = win32::GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            win32::GlobalFree(hmem);
            win32::CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        win32::GlobalUnlock(hmem);
        if win32::SetClipboardData(win32::CF_UNICODETEXT, hmem).is_null() {
            win32::GlobalFree(hmem);
            win32::CloseClipboard();
            return false;
        }
        win32::CloseClipboard();
        true
    }
}

fn open_clipboard_retry() -> bool {
    for _ in 0..8 {
        if unsafe { win32::OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    false
}

pub(crate) const INPUT_TAG: usize = 0x554C_4546;

pub(crate) fn win_mask() -> [win32::INPUT; 2] {
    [key_vk_input(0xE8, 0), key_vk_input(0xE8, win32::KEYEVENTF_KEYUP)]
}

fn modifier_inputs(held: impl Fn(u16) -> bool) -> Vec<win32::INPUT> {
    let mods = [
        win32::VK_LCONTROL,
        win32::VK_RCONTROL,
        win32::VK_LMENU,
        win32::VK_RMENU,
        win32::VK_LSHIFT,
        win32::VK_RSHIFT,
        win32::VK_LWIN,
        win32::VK_RWIN,
    ];
    let mut inputs = Vec::new();
    for vk in mods.into_iter().filter(|&vk| held(vk)) {
        let mut flags = win32::KEYEVENTF_KEYUP;
        if matches!(
            vk,
            win32::VK_RCONTROL | win32::VK_RMENU | win32::VK_LWIN | win32::VK_RWIN
        ) {
            flags |= win32::KEYEVENTF_EXTENDEDKEY;
        }
        if matches!(vk, win32::VK_LWIN | win32::VK_RWIN) {
            inputs.extend(win_mask());
        }
        inputs.push(key_vk_input(vk, flags));
    }
    inputs
}

fn send_inputs(inputs: &[win32::INPUT]) -> bool {
    let Ok(count) = u32::try_from(inputs.len()) else {
        return false;
    };
    count == 0
        || unsafe { win32::SendInput(count, inputs.as_ptr(), std::mem::size_of::<win32::INPUT>() as i32) == count }
}

// Win32 serializes one SendInput batch. Put the modifier releases in the same
// batch as delivery so physical key events cannot land between them.
fn delivery_inputs(
    payload: &[win32::INPUT],
    held: impl Fn(u16) -> bool,
) -> Vec<win32::INPUT> {
    let mut inputs = modifier_inputs(held);
    inputs.extend_from_slice(payload);
    inputs
}

fn os_delivery_inputs(payload: &[win32::INPUT]) -> Vec<win32::INPUT> {
    // Each vk is a Win32 virtual-key constant from modifier_inputs.
    delivery_inputs(payload, |vk| unsafe { win32::GetAsyncKeyState(i32::from(vk)) < 0 })
}

// Clipboard I/O may block, so recheck focus after publication.
fn paste_if_focused(
    focused: impl Fn() -> bool,
    publish: impl FnOnce() -> bool,
    send: impl FnOnce() -> bool,
) -> bool {
    focused() && publish() && focused() && send()
}

fn target_is_foreground(expected_hwnd: usize) -> bool {
    // GetForegroundWindow takes no arguments and returns a handle or null.
    expected_hwnd != 0 && unsafe { win32::GetForegroundWindow() as usize == expected_hwnd }
}

/// Paste into the window captured at the start of the take.
pub fn paste_text(text: &str, restore_clipboard: bool, expected_hwnd: usize) -> bool {
    if text.is_empty() {
        return true;
    }

    let focused = || target_is_foreground(expected_hwnd);
    let paste_keys = [
        key_vk_input(win32::VK_CONTROL, 0),
        key_vk_input(b'V' as u16, 0),
        key_vk_input(b'V' as u16, win32::KEYEVENTF_KEYUP),
        key_vk_input(win32::VK_CONTROL, win32::KEYEVENTF_KEYUP),
    ];
    let mut restore = None;
    let pasted = paste_if_focused(
        focused,
        || {
            let previous = if restore_clipboard { read_clipboard_text() } else { None };
            if !focused() || !write_clipboard_text(text) {
                return false;
            }
            if let Some(previous) = previous {
                // Take the sequence number for the clipboard content just published.
                restore = Some((previous, unsafe { win32::GetClipboardSequenceNumber() }));
            }
            true
        },
        || {
            let batch = os_delivery_inputs(&paste_keys);
            focused() && send_inputs(&batch)
        },
    );

    if let Some((previous, sequence)) = restore {
        std::thread::spawn(move || {
            // A partial batch may already have queued Ctrl+V.
            std::thread::sleep(Duration::from_millis(140));
            // Only restore if nobody else modified the clipboard since our write.
            let current = unsafe { win32::GetClipboardSequenceNumber() };
            if current == sequence {
                let _ = write_clipboard_text(&previous);
            }
        });
    }
    pasted
}

/// Stream confirmed Unicode text directly into the verified foreground window via `SendInput`.
/// Refuses to type if the user switched focus away from `expected_hwnd`.
pub fn type_text_live(text: &str, expected_hwnd: usize) -> bool {
    replace_tail(0, text, expected_hwnd)
}

// Slice on a shared UTF-8 boundary. Count Backspace events in scalars,
// independently of the UTF-16 units needed to type the replacement.
fn tail_edit<'a>(typed: &str, final_text: &'a str) -> (usize, &'a str) {
    let shared: usize = typed
        .chars()
        .zip(final_text.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (typed[shared..].chars().count(), &final_text[shared..])
}

pub fn reconcile_live(typed: &str, final_text: &str, expected_hwnd: usize) -> bool {
    let (delete, suffix) = tail_edit(typed, final_text);
    replace_tail(delete, suffix, expected_hwnd)
}

pub fn send_backspaces(count: usize, expected_hwnd: usize) -> bool {
    replace_tail(count, "", expected_hwnd)
}

fn replace_tail(delete: usize, text: &str, expected_hwnd: usize) -> bool {
    if delete > 4000 || expected_hwnd == 0 {
        return false;
    }
    let focused = || target_is_foreground(expected_hwnd);
    if !focused() {
        return false;
    }
    let mut inputs = Vec::with_capacity((delete + text.len()) * 2);
    for _ in 0..delete {
        inputs.push(key_vk_input(win32::VK_BACK, 0));
        inputs.push(key_vk_input(win32::VK_BACK, win32::KEYEVENTF_KEYUP));
    }
    for unit in text.encode_utf16() {
        if unit == b'\n' as u16 {
            // Send Shift+Enter for newlines so chat apps insert a newline instead of submitting!
            inputs.push(key_vk_input(win32::VK_SHIFT, 0));
            inputs.push(key_vk_input(win32::VK_RETURN, 0));
            inputs.push(key_vk_input(win32::VK_RETURN, win32::KEYEVENTF_KEYUP));
            inputs.push(key_vk_input(win32::VK_SHIFT, win32::KEYEVENTF_KEYUP));
        } else if unit != b'\r' as u16 {
            inputs.push(key_unicode_input(unit, 0));
            inputs.push(key_unicode_input(unit, win32::KEYEVENTF_KEYUP));
        }
    }
    if inputs.is_empty() {
        return true;
    }
    let batch = os_delivery_inputs(&inputs);
    focused() && send_inputs(&batch)
}

fn key_vk_input(vk: u16, flags: u32) -> win32::INPUT {
    win32::INPUT {
        r#type: win32::INPUT_KEYBOARD,
        u: win32::INPUT_UNION {
            ki: win32::KEYBDINPUT {
                w_vk: vk,
                w_scan: 0,
                dw_flags: flags,
                time: 0,
                dw_extra_info: INPUT_TAG,
            },
        },
    }
}

fn key_unicode_input(unit: u16, flags: u32) -> win32::INPUT {
    win32::INPUT {
        r#type: win32::INPUT_KEYBOARD,
        u: win32::INPUT_UNION {
            ki: win32::KEYBDINPUT {
                w_vk: 0,
                w_scan: unit,
                dw_flags: win32::KEYEVENTF_UNICODE | flags,
                time: 0,
                dw_extra_info: INPUT_TAG,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_checks_focus_before_clipboard_and_before_dispatch() {
        use std::cell::Cell;

        assert!(!paste_if_focused(|| false, || panic!("unexpected clipboard write"), || {
            panic!("unexpected paste")
        }));

        let focused = Cell::new(true);
        assert!(!paste_if_focused(
            || focused.get(),
            || {
                focused.set(false);
                true
            },
            || panic!("paste after focus moved"),
        ));

        let sent = Cell::new(false);
        assert!(paste_if_focused(
            || true,
            || true,
            || {
                sent.set(true);
                true
            },
        ));
        assert!(sent.get());
    }

    #[test]
    fn tail_keeps_shared_utf8_prefix_and_counts_scalars() {
        assert_eq!(tail_edit("hello", "hello"), (0, ""));
        assert_eq!(tail_edit("hello", "hello world"), (0, " world"));
        assert_eq!(tail_edit("café 🚀!", "café 🚀."), (1, "."));
        assert_eq!(tail_edit("e\u{301} 🚀", "e\u{301}"), (2, ""));
        assert_eq!(tail_edit("test", "Test"), (4, "Test"));
        assert!(!replace_tail(4001, "x", 1));
        assert!(!replace_tail(1, "x", 0));
    }

    #[test]
    fn delivery_releases_ctrl_before_unicode_or_paste_in_the_same_batch() {
        let unicode = [
            key_unicode_input(u16::from(b's'), 0),
            key_unicode_input(u16::from(b's'), win32::KEYEVENTF_KEYUP),
        ];
        let paste = [
            key_vk_input(win32::VK_CONTROL, 0),
            key_vk_input(u16::from(b'V'), 0),
            key_vk_input(u16::from(b'V'), win32::KEYEVENTF_KEYUP),
            key_vk_input(win32::VK_CONTROL, win32::KEYEVENTF_KEYUP),
        ];
        for payload in [&unicode[..], &paste[..]] {
            let batch = delivery_inputs(payload, |vk| vk == win32::VK_RCONTROL);
            assert_eq!(batch.len(), payload.len() + 1);
            // Both constructors initialize the keyboard member of INPUT.
            let release = unsafe { batch[0].u.ki };
            assert_eq!(release.w_vk, win32::VK_RCONTROL);
            assert_eq!(release.dw_flags, win32::KEYEVENTF_KEYUP | win32::KEYEVENTF_EXTENDEDKEY);
            for (input, expected) in batch[1..].iter().zip(payload) {
                // Both events were built as keyboard inputs above.
                let (input, expected) = unsafe { (input.u.ki, expected.u.ki) };
                assert_eq!((input.w_vk, input.w_scan, input.dw_flags),
                           (expected.w_vk, expected.w_scan, expected.dw_flags));
            }
            assert_eq!(delivery_inputs(payload, |_| false).len(), payload.len());
        }
    }

    #[test]
    fn only_windows_keys_get_masked_and_all_events_are_tagged() {
        assert!(modifier_inputs(|_| false).is_empty());
        for vk in [win32::VK_LWIN, win32::VK_RWIN] {
            let keys = modifier_inputs(|key| key == vk || key == win32::VK_LCONTROL);
            let events: Vec<_> = keys.iter().map(|key| unsafe { key.u.ki }).collect();
            assert_eq!(
                events.iter().map(|k| k.w_vk).collect::<Vec<_>>(),
                [win32::VK_LCONTROL, 0xE8, 0xE8, vk]
            );
            assert_eq!(events[1].dw_flags, 0);
            assert_eq!(events[2].dw_flags, win32::KEYEVENTF_KEYUP);
            assert_eq!(
                events[3].dw_flags,
                win32::KEYEVENTF_KEYUP | win32::KEYEVENTF_EXTENDEDKEY
            );
            assert!(events.iter().all(|key| key.dw_extra_info == INPUT_TAG));
        }
        assert_eq!(unsafe { key_unicode_input(65, 0).u.ki.dw_extra_info }, INPUT_TAG);
    }
}
