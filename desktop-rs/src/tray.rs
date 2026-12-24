//! Native Win32 system tray icon (`Shell_NotifyIconW`) with procedurally drawn
//! anti-aliased Utterleaf leaf icons and zero-dependency context menu.

use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::win32::{self, HICON, HWND, NOTIFYICONDATAW, POINT, Surface};

const WM_TRAY_CALLBACK: u32 = win32::WM_APP + 10;
const WM_TRAY_UPDATE: u32 = win32::WM_APP + 11;
const WM_TRAY_QUIT: u32 = win32::WM_APP + 12;
pub const WM_TRAY_IPC_CMD: u32 = win32::WM_APP + 20;

pub const IPC_TOGGLE: usize = 1;
pub const IPC_SETTINGS: usize = 2;
pub const IPC_COPY_LAST: usize = 3;
pub const IPC_FORGET_LAST: usize = 4;
pub const IPC_QUIT: usize = 5;

const TRAY_CLASS_NAME: &str = "UtterleafRustTrayV1";
const TRAY_WINDOW_TITLE: &str = "UtterleafRustControl";

/// Send a zero-dependency Win32 IPC command to an already-running Utterleaf Rust instance.
pub fn send_ipc_command(cmd: usize) -> bool {
    unsafe {
        let cls = win32::to_wide(TRAY_CLASS_NAME);
        let title = win32::to_wide(TRAY_WINDOW_TITLE);
        let hwnd = win32::FindWindowW(cls.as_ptr(), title.as_ptr());
        if hwnd.is_null() {
            return false;
        }
        win32::PostMessageW(hwnd, WM_TRAY_IPC_CMD, cmd, 0) != 0
    }
}

const CMD_TOGGLE_DICTATION: usize = 1001;
const CMD_MODE_HOLD: usize = 1002;
const CMD_MODE_HYBRID: usize = 1003;
const CMD_MODE_TOGGLE: usize = 1004;
const CMD_TOGGLE_LIVE_TYPING: usize = 1005;
const CMD_COPY_LAST: usize = 1006;
const CMD_FORGET_LAST: usize = 1007;
const CMD_SETTINGS: usize = 1008;
const CMD_QUIT: usize = 1009;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStatus {
    Ready,
    Listening,
    Locked,
    Processing,
    Error,
}

#[derive(Clone, Debug)]
pub enum TrayAction {
    ToggleDictation,
    SetMode(&'static str),
    ToggleLiveTyping,
    CopyLast,
    ForgetLast,
    OpenSettings,
    Quit,
}

#[derive(Clone, Debug)]
pub struct TrayView {
    pub status: TrayStatus,
    pub tooltip: String,
    pub mode: String,
    pub live_typing: bool,
    pub has_recovery: bool,
}

impl Default for TrayView {
    fn default() -> Self {
        Self {
            status: TrayStatus::Ready,
            tooltip: "Utterleaf (Rust) · Ready".to_string(),
            mode: "hybrid".to_string(),
            live_typing: false,
            has_recovery: false,
        }
    }
}

pub struct TrayController {
    view: Arc<Mutex<TrayView>>,
    hwnd: Arc<Mutex<usize>>,
    handle: Option<JoinHandle<()>>,
}

impl TrayController {
    pub fn start(initial: TrayView, action_tx: mpsc::Sender<TrayAction>) -> Self {
        let view = Arc::new(Mutex::new(initial));
        let hwnd = Arc::new(Mutex::new(0usize));
        let view_c = Arc::clone(&view);
        let hwnd_c = Arc::clone(&hwnd);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);

        let handle = thread::Builder::new()
            .name("utterleaf-tray".to_string())
            .spawn(move || tray_thread(view_c, hwnd_c, action_tx, ready_tx))
            .ok();
        let _ = ready_rx.recv_timeout(Duration::from_secs(2));

        Self { view, hwnd, handle }
    }

    pub fn update(&self, f: impl FnOnce(&mut TrayView)) {
        {
            let mut v = self.view.lock().unwrap();
            f(&mut v);
        }
        let raw = *self.hwnd.lock().unwrap();
        if raw != 0 {
            unsafe {
                let _ = win32::PostMessageW(raw as HWND, WM_TRAY_UPDATE, 0, 0);
            }
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        let raw = *self.hwnd.lock().unwrap();
        if raw != 0 {
            unsafe {
                let _ = win32::PostMessageW(raw as HWND, WM_TRAY_QUIT, 0, 0);
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Procedurally render a crisp 32x32 anti-aliased Utterleaf leaf HICON for a given accent color.
pub fn create_leaf_icon(accent: (u8, u8, u8)) -> HICON {
    let size = 32i32;
    let Some(mut surf) = Surface::new(size, size) else {
        return std::ptr::null_mut();
    };
    surf.clear(0);
    // Dark rounded obsidian badge + glowing emerald/state leaf silhouette
    surf.fill_round_rect(1.0, 1.0, 30.0, 30.0, 9.0, (14, 21, 25, 255), Some((accent.0, accent.1, accent.2, 160)), 1.4);

    // Parametric stylized leaf inside the badge
    let pix = surf.pixels_mut();
    for py in 4..28 {
        for px in 4..28 {
            // Rotate coordinates 45 deg for classic leaf tilt
            let ux = (px as f32 - 16.0) / 11.0;
            let uy = (py as f32 - 16.0) / 11.0;
            let rx = (ux + uy) * std::f32::consts::FRAC_1_SQRT_2;
            let ry = (-ux + uy) * std::f32::consts::FRAC_1_SQRT_2;
            // Vesica piscis leaf shape: |ry| <= 0.62 * (1 - rx^2)
            let edge = 0.62 * (1.0 - rx * rx) - ry.abs();
            if rx.abs() <= 1.0 && edge > -0.08 {
                let cov = ((edge + 0.06) * 8.0).clamp(0.0, 1.0);
                // Subtle central leaf vein cutout
                let vein = if rx > -0.65 && rx < 0.78 && ry.abs() < 0.08 { 0.45 } else { 1.0 };
                let a = (cov * 255.0) as u8;
                let r = ((accent.0 as f32) * vein) as u8;
                let g = ((accent.1 as f32) * vein) as u8;
                let b = ((accent.2 as f32) * vein) as u8;
                // Alpha blend onto dark badge
                let idx = (py * size + px) as usize;
                let dst = pix[idx];
                let dr = (dst >> 16) & 0xFF;
                let dg = (dst >> 8) & 0xFF;
                let db = dst & 0xFF;
                let sa = a as u32;
                let inv = 255 - sa;
                let nr = (r as u32 * sa + dr * inv + 127) / 255;
                let ng = (g as u32 * sa + dg * inv + 127) / 255;
                let nb = (b as u32 * sa + db * inv + 127) / 255;
                pix[idx] = (255u32 << 24) | (nr << 16) | (ng << 8) | nb;
            }
        }
    }

    unsafe {
        let mask_bytes = vec![0u8; ((size * size) / 8) as usize];
        let hbm_mask = win32::CreateBitmap(size, size, 1, 1, mask_bytes.as_ptr() as *const _);
        let ii = win32::ICONINFO {
            f_icon: 1,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask,
            hbm_color: surf.hbm,
        };
        let icon = win32::CreateIconIndirect(&ii);
        win32::DeleteObject(hbm_mask);
        icon
    }
}

struct TrayWindowState {
    view: Arc<Mutex<TrayView>>,
    tx: mpsc::Sender<TrayAction>,
    icons: [HICON; 5],
    current_status: TrayStatus,
}

impl TrayWindowState {
    fn icon_for(&self, status: TrayStatus) -> HICON {
        match status {
            TrayStatus::Ready => self.icons[0],
            TrayStatus::Listening => self.icons[1],
            TrayStatus::Locked => self.icons[2],
            TrayStatus::Processing => self.icons[3],
            TrayStatus::Error => self.icons[4],
        }
    }

    fn apply_notify(&mut self, hwnd: HWND, msg: u32) {
        let v = self.view.lock().unwrap().clone();
        self.current_status = v.status;
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cb_size = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.h_wnd = hwnd;
        nid.u_id = 1;
        nid.u_flags = win32::NIF_MESSAGE | win32::NIF_ICON | win32::NIF_TIP;
        nid.u_callback_message = WM_TRAY_CALLBACK;
        nid.h_icon = self.icon_for(v.status);
        let tip = win32::to_wide(&v.tooltip);
        let n = tip.len().min(nid.sz_tip.len() - 1);
        nid.sz_tip[..n].copy_from_slice(&tip[..n]);
        unsafe {
            let _ = win32::Shell_NotifyIconW(msg, &nid);
        }
    }

    fn show_menu(&self, hwnd: HWND) {
        let v = self.view.lock().unwrap().clone();
        unsafe {
            let menu = win32::CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let append = |m: win32::HMENU, flags: u32, id: usize, text: &str| {
                let w = win32::to_wide(text);
                win32::AppendMenuW(m, flags, id, w.as_ptr());
            };

            append(menu, win32::MF_STRING | win32::MF_GRAYED, 0, &v.tooltip);
            win32::AppendMenuW(menu, win32::MF_SEPARATOR, 0, std::ptr::null());

            let dict_label = if matches!(v.status, TrayStatus::Listening | TrayStatus::Locked) {
                "Stop dictation"
            } else {
                "Start dictation"
            };
            append(menu, win32::MF_STRING, CMD_TOGGLE_DICTATION, dict_label);

            let mode_sub = win32::CreatePopupMenu();
            let check = |cond: bool| {
                win32::MF_STRING | if cond { win32::MF_CHECKED } else { 0 }
            };
            append(mode_sub, check(v.mode == "hold"), CMD_MODE_HOLD, "Hold to talk");
            append(mode_sub, check(v.mode == "hybrid"), CMD_MODE_HYBRID, "Hold or tap to lock");
            append(mode_sub, check(v.mode == "toggle"), CMD_MODE_TOGGLE, "Press to start / stop");
            let sub_label = win32::to_wide("Activation mode");
            win32::AppendMenuW(menu, win32::MF_POPUP, mode_sub as usize, sub_label.as_ptr());

            append(menu, check(v.live_typing), CMD_TOGGLE_LIVE_TYPING, "Live typing while speaking");
            win32::AppendMenuW(menu, win32::MF_SEPARATOR, 0, std::ptr::null());

            let rec_flag = win32::MF_STRING | if v.has_recovery { 0 } else { win32::MF_GRAYED };
            append(menu, rec_flag, CMD_COPY_LAST, "Copy last dictation");
            append(menu, rec_flag, CMD_FORGET_LAST, "Forget last dictation");
            win32::AppendMenuW(menu, win32::MF_SEPARATOR, 0, std::ptr::null());

            append(menu, win32::MF_STRING, CMD_SETTINGS, "Settings…");
            append(menu, win32::MF_STRING, CMD_QUIT, "Quit Utterleaf");

            let mut pt = POINT::default();
            win32::GetCursorPos(&mut pt);
            win32::SetForegroundWindow(hwnd);
            let cmd = win32::TrackPopupMenu(
                menu,
                win32::TPM_LEFTALIGN | win32::TPM_BOTTOMALIGN | win32::TPM_RETURNCMD | win32::TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            ) as usize;
            win32::DestroyMenu(menu);

            let action = match cmd {
                CMD_TOGGLE_DICTATION => Some(TrayAction::ToggleDictation),
                CMD_MODE_HOLD => Some(TrayAction::SetMode("hold")),
                CMD_MODE_HYBRID => Some(TrayAction::SetMode("hybrid")),
                CMD_MODE_TOGGLE => Some(TrayAction::SetMode("toggle")),
                CMD_TOGGLE_LIVE_TYPING => Some(TrayAction::ToggleLiveTyping),
                CMD_COPY_LAST => Some(TrayAction::CopyLast),
                CMD_FORGET_LAST => Some(TrayAction::ForgetLast),
                CMD_SETTINGS => Some(TrayAction::OpenSettings),
                CMD_QUIT => Some(TrayAction::Quit),
                _ => None,
            };
            if let Some(a) = action {
                let _ = self.tx.send(a);
            }
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: win32::WPARAM,
    lparam: win32::LPARAM,
) -> win32::LRESULT {
    let ptr = unsafe { win32::GetWindowLongPtrW(hwnd, win32::GWLP_USERDATA) } as *mut TrayWindowState;
    if !ptr.is_null() {
        let st = unsafe { &mut *ptr };
        match msg {
            WM_TRAY_CALLBACK => {
                let ev = (lparam as u32) & 0xFFFF;
                if ev == win32::WM_RBUTTONUP {
                    st.show_menu(hwnd);
                } else if ev == win32::WM_LBUTTONUP {
                    let _ = st.tx.send(TrayAction::OpenSettings);
                }
                return 0;
            }
            WM_TRAY_UPDATE => {
                st.apply_notify(hwnd, win32::NIM_MODIFY);
                return 0;
            }
            WM_TRAY_IPC_CMD => {
                let action = match wparam {
                    IPC_TOGGLE => Some(TrayAction::ToggleDictation),
                    IPC_SETTINGS => Some(TrayAction::OpenSettings),
                    IPC_COPY_LAST => Some(TrayAction::CopyLast),
                    IPC_FORGET_LAST => Some(TrayAction::ForgetLast),
                    IPC_QUIT => Some(TrayAction::Quit),
                    _ => None,
                };
                if let Some(a) = action {
                    let _ = st.tx.send(a);
                }
                return 0;
            }
            WM_TRAY_QUIT => {
                let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
                nid.cb_size = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.h_wnd = hwnd;
                nid.u_id = 1;
                unsafe {
                    let _ = win32::Shell_NotifyIconW(win32::NIM_DELETE, &nid);
                    win32::DestroyWindow(hwnd);
                }
                return 0;
            }
            win32::WM_DESTROY => {
                unsafe {
                    win32::PostQuitMessage(0);
                }
                return 0;
            }
            _ => {}
        }
    }
    unsafe { win32::DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn tray_thread(
    view: Arc<Mutex<TrayView>>,
    hwnd_out: Arc<Mutex<usize>>,
    tx: mpsc::Sender<TrayAction>,
    ready_tx: mpsc::SyncSender<()>,
) {
    unsafe {
        let hinst = win32::GetModuleHandleW(std::ptr::null());
        let cls_name = win32::to_wide(TRAY_CLASS_NAME);
        let wnd_title = win32::to_wide(TRAY_WINDOW_TITLE);
        let wc = win32::WNDCLASSEXW {
            cb_size: std::mem::size_of::<win32::WNDCLASSEXW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(tray_wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: std::ptr::null_mut(),
            h_cursor: std::ptr::null_mut(),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: cls_name.as_ptr(),
            h_icon_sm: std::ptr::null_mut(),
        };
        let _ = win32::RegisterClassExW(&wc);

        let hwnd = win32::CreateWindowExW(
            0,
            cls_name.as_ptr(),
            wnd_title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready_tx.send(());
            return;
        }
        let icons = [
            create_leaf_icon((57, 217, 138)),  // Ready emerald
            create_leaf_icon((248, 113, 113)), // Listening coral
            create_leaf_icon((45, 212, 191)),  // Locked teal
            create_leaf_icon((245, 158, 11)),  // Processing amber
            create_leaf_icon((148, 163, 184)), // Error/muted slate
        ];
        let mut state = Box::new(TrayWindowState {
            view,
            tx,
            icons,
            current_status: TrayStatus::Ready,
        });
        win32::SetWindowLongPtrW(hwnd, win32::GWLP_USERDATA, (&mut *state as *mut TrayWindowState) as isize);
        state.apply_notify(hwnd, win32::NIM_ADD);
        *hwnd_out.lock().unwrap() = hwnd as usize;
        let _ = ready_tx.send(());

        let mut msg = win32::MSG::default();
        while win32::GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            win32::TranslateMessage(&msg);
            win32::DispatchMessageW(&msg);
        }
        win32::SetWindowLongPtrW(hwnd, win32::GWLP_USERDATA, 0);
        for ic in state.icons {
            if !ic.is_null() {
                win32::DestroyIcon(ic);
            }
        }
        *hwnd_out.lock().unwrap() = 0;
    }
}
