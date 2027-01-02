//! Dedicated Win32 WH_KEYBOARD_LL global hotkey watcher with ordered worker dispatch,
//! Hold / Hybrid (hold or quick-tap to lock) / Toggle modes, Esc cancel, and
//! deterministic Ctrl+Win Start-Menu suppression (never leaves Win stuck).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::win32;

const HYBRID_TAP_THRESHOLD: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyMode {
    Hold,
    Hybrid,
    Toggle,
}

impl HotkeyMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "toggle" => Self::Toggle,
            "hybrid" => Self::Hybrid,
            _ => Self::Hold,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    Start,
    StartFromTray(usize),
    Lock,
    Stop,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub groups: Vec<Vec<u16>>, // each group is a set of acceptable VKs (e.g. LCONTROL | RCONTROL)
    pub uses_win: bool,
}

pub fn parse_hotkey(spec: &str) -> Result<ParsedHotkey, String> {
    let cleaned = spec.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return Err("Shortcut cannot be empty.".to_string());
    }
    let mut groups = Vec::new();
    let mut uses_win = false;
    for part in cleaned.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        let vks: Vec<u16> = match part {
            "ctrl" | "control" => vec![win32::VK_LCONTROL, win32::VK_RCONTROL, win32::VK_CONTROL],
            "left ctrl" | "lctrl" => vec![win32::VK_LCONTROL],
            "right ctrl" | "rctrl" => vec![win32::VK_RCONTROL],
            "win" | "super" | "cmd" | "meta" => {
                uses_win = true;
                vec![win32::VK_LWIN, win32::VK_RWIN]
            }
            "left win" | "lwin" => {
                uses_win = true;
                vec![win32::VK_LWIN]
            }
            "right win" | "rwin" => {
                uses_win = true;
                vec![win32::VK_RWIN]
            }
            "alt" | "option" => vec![win32::VK_LMENU, win32::VK_RMENU, win32::VK_MENU],
            "left alt" | "lalt" => vec![win32::VK_LMENU],
            "right alt" | "ralt" => vec![win32::VK_RMENU],
            "shift" => vec![win32::VK_LSHIFT, win32::VK_RSHIFT, win32::VK_SHIFT],
            "left shift" | "lshift" => vec![win32::VK_LSHIFT],
            "right shift" | "rshift" => vec![win32::VK_RSHIFT],
            "space" => vec![win32::VK_SPACE],
            "tab" => vec![win32::VK_TAB],
            "enter" | "return" => vec![win32::VK_RETURN],
            "backspace" => vec![win32::VK_BACK],
            "caps lock" | "capslock" => vec![0x14],
            "insert" => vec![0x2D],
            "delete" => vec![0x2E],
            "home" => vec![0x24],
            "end" => vec![0x23],
            "page up" => vec![0x21],
            "page down" => vec![0x22],
            "`" | "grave" => vec![0xC0],
            "-" | "minus" => vec![0xBD],
            "=" | "equal" => vec![0xBB],
            "[" => vec![0xDB],
            "]" => vec![0xDD],
            ";" => vec![0xBA],
            "'" => vec![0xDE],
            "," => vec![0xBC],
            "." => vec![0xBE],
            "/" => vec![0xBF],
            "\\" => vec![0xDC],
            other => {
                if let Some(num) = other.strip_prefix('f')
                    && let Ok(n) = num.parse::<u16>()
                    && (1..=24).contains(&n)
                {
                    vec![0x6F + n]
                } else if other.len() == 1 {
                    let b = other.as_bytes()[0].to_ascii_uppercase();
                    if b.is_ascii_alphanumeric() {
                        vec![b as u16]
                    } else {
                        return Err(format!("Unsupported shortcut key: '{part}'."));
                    }
                } else {
                    return Err(format!("Unsupported shortcut key: '{part}'."));
                }
            }
        };
        groups.push(vks);
    }
    if groups.is_empty() {
        return Err("Shortcut cannot be empty.".to_string());
    }
    Ok(ParsedHotkey { groups, uses_win })
}

impl ParsedHotkey {
    fn is_satisfied(&self, pressed: &HashSet<u16>) -> bool {
        self.groups
            .iter()
            .all(|g| g.iter().any(|vk| pressed.contains(vk)))
    }

    fn non_win_satisfied(&self, pressed: &HashSet<u16>) -> bool {
        self.groups
            .iter()
            .filter(|g| !g.contains(&win32::VK_LWIN) && !g.contains(&win32::VK_RWIN))
            .all(|g| g.iter().any(|vk| pressed.contains(vk)))
    }
}

struct HookState {
    hotkey: ParsedHotkey,
    mode: HotkeyMode,
    pressed: HashSet<u16>,
    combo_down: bool,
    recording: bool,
    locked: bool,
    pressed_at: Option<Instant>,
    /// Tracks exact Win VKs whose KeyDown was suppressed so KeyUp is ONLY swallowed if KeyDown was!
    swallowed_win: HashSet<u16>,
    win_masked_for_combo: bool,
    // Keep the release paired with a consumed press across cancellation and reconfiguration.
    swallowed_right_ctrl: bool,
    tx: mpsc::Sender<HotkeyEvent>,
}

impl HookState {
    fn reserves_right_ctrl(&self) -> bool {
        self.mode == HotkeyMode::Hold
            && matches!(self.hotkey.groups.as_slice(), [group] if group.as_slice() == [win32::VK_RCONTROL])
    }

    fn handle_key(&mut self, vk: u16, is_down: bool, own_window: bool) -> bool {
        let is_win = vk == win32::VK_LWIN || vk == win32::VK_RWIN;

        // Global Esc cancels an active take immediately
        if is_down && vk == win32::VK_ESCAPE && self.recording {
            self.recording = false;
            self.locked = false;
            self.combo_down = false;
            self.pressed_at = None;
            let _ = self.tx.send(HotkeyEvent::Cancel);
            return false;
        }

        let mut suppress = false;
        if vk == win32::VK_RCONTROL {
            if is_down {
                if !self.pressed.contains(&vk) && self.reserves_right_ctrl() {
                    self.swallowed_right_ctrl = !own_window;
                }
                suppress = self.swallowed_right_ctrl;
            } else {
                suppress = std::mem::take(&mut self.swallowed_right_ctrl);
            }
        }

        if is_down {
            let was_pressed = !self.pressed.insert(vk);

            // Suppress Win KeyDown when it completes or holds a Ctrl+Win combo (prevents Start Menu!).
            // Never suppress Win during locked hands-free recording when non-Win modifiers aren't held
            // so Win+E / Win+V keep working while hands-free!
            if is_win && self.hotkey.uses_win {
                let holding_combo = self.hotkey.non_win_satisfied(&self.pressed)
                    && (self.combo_down || !self.locked);
                if holding_combo || self.swallowed_win.contains(&vk) {
                    self.swallowed_win.insert(vk);
                    suppress = true;
                }
            }

            if !was_pressed
                && !self.combo_down
                && self.hotkey.is_satisfied(&self.pressed)
                && (!self.reserves_right_ctrl() || self.swallowed_right_ctrl)
            {
                self.combo_down = true;
                // If Win was pressed FIRST (not swallowed), inject a synthetic 0xE8 mask key
                // so Windows cancels the pending Start Menu tap cleanly without sticking Win!
                if self.hotkey.uses_win && !self.win_masked_for_combo {
                    let any_unswallowed_win = [win32::VK_LWIN, win32::VK_RWIN]
                        .iter()
                        .any(|w| self.pressed.contains(w) && !self.swallowed_win.contains(w));
                    if any_unswallowed_win {
                        mask_win_start_menu();
                        self.win_masked_for_combo = true;
                    }
                }
                match self.mode {
                    HotkeyMode::Hold => {
                        if !self.recording {
                            self.recording = true;
                            self.locked = false;
                            self.pressed_at = Some(Instant::now());
                            let _ = self.tx.send(HotkeyEvent::Start);
                        }
                    }
                    HotkeyMode::Toggle => {
                        if self.recording {
                            self.recording = false;
                            self.locked = false;
                            let _ = self.tx.send(HotkeyEvent::Stop);
                        } else {
                            self.recording = true;
                            self.locked = true;
                            let _ = self.tx.send(HotkeyEvent::Start);
                        }
                    }
                    HotkeyMode::Hybrid => {
                        if self.recording && self.locked {
                            self.recording = false;
                            self.locked = false;
                            self.pressed_at = None;
                            let _ = self.tx.send(HotkeyEvent::Stop);
                        } else if !self.recording {
                            self.recording = true;
                            self.locked = false;
                            self.pressed_at = Some(Instant::now());
                            let _ = self.tx.send(HotkeyEvent::Start);
                        }
                    }
                }
            }
        } else {
            self.pressed.remove(&vk);

            // Swallow Win KeyUp ONLY if we swallowed its KeyDown! Never strand Win held.
            if is_win && self.swallowed_win.remove(&vk) {
                suppress = true;
            }
            if is_win && !self.pressed.contains(&win32::VK_LWIN) && !self.pressed.contains(&win32::VK_RWIN) {
                self.win_masked_for_combo = false;
            }

            if self.combo_down && !self.hotkey.is_satisfied(&self.pressed) {
                self.combo_down = false;
                if self.recording && !self.locked {
                    match self.mode {
                        HotkeyMode::Hold => {
                            self.recording = false;
                            self.pressed_at = None;
                            let _ = self.tx.send(HotkeyEvent::Stop);
                        }
                        HotkeyMode::Hybrid => {
                            let held = self.pressed_at.map(|t| t.elapsed()).unwrap_or(HYBRID_TAP_THRESHOLD);
                            self.pressed_at = None;
                            if held < HYBRID_TAP_THRESHOLD {
                                // Quick tap -> lock hands-free!
                                self.locked = true;
                                let _ = self.tx.send(HotkeyEvent::Lock);
                            } else {
                                self.recording = false;
                                let _ = self.tx.send(HotkeyEvent::Stop);
                            }
                        }
                        HotkeyMode::Toggle => {}
                    }
                }
            }
        }

        suppress
    }
}

/// Inject an unassigned virtual key (0xE8) so Windows suppresses the Start Menu on Win key-up.
fn mask_win_start_menu() {
    let inputs = crate::inject::win_mask();
    unsafe {
        let _ = win32::SendInput(2, inputs.as_ptr(), std::mem::size_of::<win32::INPUT>() as i32);
    }
}

static ACTIVE_HOOK_STATE: Mutex<Option<Arc<Mutex<HookState>>>> = Mutex::new(None);

unsafe extern "system" fn ll_keyboard_proc(
    n_code: i32,
    wparam: win32::WPARAM,
    lparam: win32::LPARAM,
) -> win32::LRESULT {
    if n_code >= 0 && lparam != 0 {
        let kb = unsafe { &*(lparam as *const win32::KBDLLHOOKSTRUCT) };
        // Ignore our own synthetic SendInput events so live typing / paste never re-triggers hotkeys!
        if kb.dw_extra_info != crate::inject::INPUT_TAG && (kb.flags & win32::LLKHF_INJECTED) == 0 {
            let msg = wparam as u32;
            let is_down = msg == win32::WM_KEYDOWN || msg == win32::WM_SYSKEYDOWN;
            let is_up = msg == win32::WM_KEYUP || msg == win32::WM_SYSKEYUP;
            if is_down || is_up {
                let suppress = if let Ok(guard) = ACTIVE_HOOK_STATE.lock()
                    && let Some(state_arc) = guard.as_ref()
                    && let Ok(mut st) = state_arc.lock()
                {
                    let vk = kb.vk_code as u16;
                    // The Settings recorder needs the physical key when our own window has focus.
                    let own_window = vk == win32::VK_RCONTROL && is_down && st.reserves_right_ctrl() && {
                        let mut pid = 0;
                        // The foreground HWND may disappear. In that case pid stays zero.
                        unsafe { win32::GetWindowThreadProcessId(win32::GetForegroundWindow(), &mut pid) };
                        pid == std::process::id()
                    };
                    st.handle_key(vk, is_down, own_window)
                } else {
                    false
                };
                if suppress {
                    return 1;
                }
            }
        }
    }
    unsafe { win32::CallNextHookEx(std::ptr::null_mut(), n_code, wparam, lparam) }
}

pub struct HotkeyWatcher {
    state: Arc<Mutex<HookState>>,
    thread_id: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl HotkeyWatcher {
    pub fn start(
        hotkey_spec: &str,
        mode: HotkeyMode,
        tx: mpsc::Sender<HotkeyEvent>,
    ) -> Result<Self, String> {
        let hotkey = parse_hotkey(hotkey_spec)?;
        let state = Arc::new(Mutex::new(HookState {
            hotkey,
            mode,
            pressed: HashSet::new(),
            combo_down: false,
            recording: false,
            locked: false,
            pressed_at: None,
            swallowed_win: HashSet::new(),
            win_masked_for_combo: false,
            swallowed_right_ctrl: false,
            tx,
        }));
        *ACTIVE_HOOK_STATE.lock().unwrap() = Some(Arc::clone(&state));

        let thread_id = Arc::new(AtomicU32::new(0));
        let running = Arc::new(AtomicBool::new(true));
        let tid_clone = Arc::clone(&thread_id);
        let run_clone = Arc::clone(&running);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let handle = thread::Builder::new()
            .name("utterleaf-hotkey".to_string())
            .spawn(move || unsafe {
                let tid = win32::GetCurrentThreadId();
                tid_clone.store(tid, Ordering::Release);
                let hmod = win32::GetModuleHandleW(std::ptr::null());
                let hook = win32::SetWindowsHookExW(win32::WH_KEYBOARD_LL, ll_keyboard_proc, hmod, 0);
                if hook.is_null() {
                    let _ = ready_tx.send(Err(format!(
                        "Could not register global keyboard hook (Win32 error {}).",
                        win32::GetLastError()
                    )));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let mut msg = win32::MSG::default();
                while run_clone.load(Ordering::Acquire)
                    && win32::GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0
                {
                    win32::TranslateMessage(&msg);
                    win32::DispatchMessageW(&msg);
                }
                win32::UnhookWindowsHookEx(hook);
            })
            .map_err(|e| format!("Could not spawn hotkey thread: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                state,
                thread_id,
                running,
                handle: Some(handle),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("Hotkey thread exited before hook registration.".to_string()),
        }
    }

    pub fn reconfigure(&self, hotkey_spec: &str, mode: HotkeyMode) -> Result<(), String> {
        let hotkey = parse_hotkey(hotkey_spec)?;
        let mut st = self.state.lock().unwrap();
        if st.hotkey == hotkey && st.mode == mode {
            return Ok(());
        }
        if st.swallowed_right_ctrl && st.recording && !st.locked {
            st.recording = false;
            st.pressed_at = None;
            let _ = st.tx.send(HotkeyEvent::Stop);
        }
        st.hotkey = hotkey;
        st.mode = mode;
        st.pressed.retain(|&vk| vk == win32::VK_RCONTROL);
        st.swallowed_win.clear();
        st.combo_down = false;
        st.win_masked_for_combo = false;
        Ok(())
    }

    pub fn notify_idle(&self) {
        let mut st = self.state.lock().unwrap();
        st.recording = false;
        st.locked = false;
        st.pressed_at = None;
    }

    pub fn toggle_manual(&self, target: Option<usize>) {
        let mut st = self.state.lock().unwrap();
        if st.recording {
            st.recording = false;
            st.locked = false;
            let _ = st.tx.send(HotkeyEvent::Stop);
        } else {
            st.recording = true;
            st.locked = true;
            let event = target.map_or(HotkeyEvent::Start, HotkeyEvent::StartFromTray);
            let _ = st.tx.send(event);
        }
    }
}

impl Drop for HotkeyWatcher {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = win32::PostThreadMessageW(tid, win32::WM_QUIT, 0, 0);
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        *ACTIVE_HOOK_STATE.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn right_ctrl_state(mode: HotkeyMode) -> (HookState, mpsc::Receiver<HotkeyEvent>) {
        let (tx, rx) = mpsc::channel();
        let state = HookState {
            hotkey: parse_hotkey("right ctrl").unwrap(),
            mode,
            pressed: HashSet::new(),
            combo_down: false,
            recording: false,
            locked: false,
            pressed_at: None,
            swallowed_win: HashSet::new(),
            win_masked_for_combo: false,
            swallowed_right_ctrl: false,
            tx,
        };
        (state, rx)
    }

    #[test]
    fn manual_toggle_carries_tray_target_and_keeps_ipc_start() {
        let (state, rx) = right_ctrl_state(HotkeyMode::Hold);
        let watcher = HotkeyWatcher {
            state: Arc::new(Mutex::new(state)),
            thread_id: Arc::new(AtomicU32::new(0)),
            running: Arc::new(AtomicBool::new(false)),
            handle: None,
        };

        watcher.toggle_manual(Some(42));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::StartFromTray(42)));
        watcher.toggle_manual(Some(99));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Stop));
        watcher.toggle_manual(None);
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Start));
        watcher.toggle_manual(None);
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Stop));
        watcher.toggle_manual(Some(0));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::StartFromTray(0)));
    }

    #[test]
    fn right_ctrl_hold_consumes_press_repeat_and_release_with_left_ctrl_available() {
        let (mut st, rx) = right_ctrl_state(HotkeyMode::Hold);
        assert!(st.handle_key(win32::VK_RCONTROL, true, false));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Start));
        assert!(st.handle_key(win32::VK_RCONTROL, true, false));
        assert!(!st.handle_key(win32::VK_LCONTROL, true, false));
        assert!(!st.handle_key(b'S' as u16, true, false));
        assert!(!st.handle_key(b'S' as u16, false, false));
        assert!(!st.handle_key(win32::VK_LCONTROL, false, false));
        // Release also completes a non-live take; the hook never depends on delivery mode.
        assert!(st.handle_key(win32::VK_RCONTROL, false, false));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Stop));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn right_ctrl_hold_keeps_release_paired_across_focus_change_and_cancel() {
        let (mut st, rx) = right_ctrl_state(HotkeyMode::Hold);
        assert!(!st.handle_key(win32::VK_RCONTROL, true, true));
        assert!(!st.handle_key(win32::VK_RCONTROL, true, false));
        assert!(!st.handle_key(win32::VK_RCONTROL, false, false));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));

        assert!(st.handle_key(win32::VK_RCONTROL, true, false));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Start));
        assert!(!st.handle_key(win32::VK_ESCAPE, true, false));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Cancel));
        assert!(st.handle_key(win32::VK_RCONTROL, false, true));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn right_ctrl_passes_through_for_toggle_and_other_shortcuts() {
        let (mut st, rx) = right_ctrl_state(HotkeyMode::Toggle);
        assert!(!st.handle_key(win32::VK_RCONTROL, true, false));
        assert_eq!(rx.try_recv(), Ok(HotkeyEvent::Start));
        assert!(!st.handle_key(win32::VK_RCONTROL, false, false));

        st.mode = HotkeyMode::Hold;
        st.hotkey = parse_hotkey("right ctrl+space").unwrap();
        assert!(!st.handle_key(win32::VK_RCONTROL, true, false));
        assert!(!st.handle_key(win32::VK_RCONTROL, false, false));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn win_then_ctrl_never_swallows_unswallowed_win_up() {
        let (tx, rx) = mpsc::channel();
        let mut st = HookState {
            hotkey: parse_hotkey("ctrl+win").unwrap(),
            mode: HotkeyMode::Hold,
            pressed: HashSet::new(),
            combo_down: false,
            recording: false,
            locked: false,
            pressed_at: None,
            swallowed_win: HashSet::new(),
            win_masked_for_combo: false,
            swallowed_right_ctrl: false,
            tx,
        };
        // Press Win FIRST -> Win down passes through (not suppressed)
        assert!(!st.handle_key(win32::VK_LWIN, true, false));
        // Press Ctrl -> starts recording
        assert!(!st.handle_key(win32::VK_LCONTROL, true, false));
        assert_eq!(rx.try_recv().ok(), Some(HotkeyEvent::Start));
        // Release Win -> MUST NOT be swallowed since Win down reached OS!
        assert!(!st.handle_key(win32::VK_LWIN, false, false));
        assert_eq!(rx.try_recv().ok(), Some(HotkeyEvent::Stop));
        assert!(!st.handle_key(win32::VK_LCONTROL, false, false));
    }

    #[test]
    fn ctrl_then_win_suppresses_win_down_and_up_and_hybrid_tap_locks() {
        let (tx, rx) = mpsc::channel();
        let mut st = HookState {
            hotkey: parse_hotkey("ctrl+win").unwrap(),
            mode: HotkeyMode::Hybrid,
            pressed: HashSet::new(),
            combo_down: false,
            recording: false,
            locked: false,
            pressed_at: None,
            swallowed_win: HashSet::new(),
            win_masked_for_combo: false,
            swallowed_right_ctrl: false,
            tx,
        };
        assert!(!st.handle_key(win32::VK_LCONTROL, true, false));
        assert!(st.handle_key(win32::VK_LWIN, true, false));
        assert_eq!(rx.try_recv().ok(), Some(HotkeyEvent::Start));
        // Immediate release (<300ms) -> locks hands-free and swallows Win up
        assert!(st.handle_key(win32::VK_LWIN, false, false));
        assert_eq!(rx.try_recv().ok(), Some(HotkeyEvent::Lock));
        assert!(!st.handle_key(win32::VK_LCONTROL, false, false));
        // While locked, standalone Win press passes through (Win+E/V still work!)
        assert!(!st.handle_key(win32::VK_LWIN, true, false));
        assert!(!st.handle_key(win32::VK_LWIN, false, false));
        // Esc cancels
        assert!(!st.handle_key(win32::VK_ESCAPE, true, false));
        assert_eq!(rx.try_recv().ok(), Some(HotkeyEvent::Cancel));
    }
}
