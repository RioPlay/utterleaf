//! 60 FPS dark-glass floating waveform pill rendered via Win32 UpdateLayeredWindow.
//! - Zero idle CPU: stops its WM_TIMER completely when hidden and wakes via PostMessageW(WM_APP).
//! - Active-monitor aware: anchors to bottom-center of the focused window's work area.
//! - Compact pure-animation pill by default; expands smoothly only when showing live preview or error text.

use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::win32::{self, BLENDFUNCTION, HWND, POINT, RECT, SIZE, Surface};

const WM_PILL_SYNC: u32 = win32::WM_APP + 1;
const WM_PILL_QUIT: u32 = win32::WM_APP + 2;
const TIMER_ANIM: usize = 1;
const FRAME_MS: u32 = 16; // ~60 FPS while visible

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillKind {
    Hidden,
    Listening,
    Locked,
    Processing,
    Pasted,
    Error,
}

#[derive(Clone, Debug)]
struct DesiredState {
    kind: PillKind,
    caption: String,
    bars: [f32; 9],
    hide_at: Option<Instant>,
}

impl Default for DesiredState {
    fn default() -> Self {
        Self {
            kind: PillKind::Hidden,
            caption: String::new(),
            bars: [0.0; 9],
            hide_at: None,
        }
    }
}

pub struct PillController {
    shared: Arc<Mutex<DesiredState>>,
    hwnd: Arc<Mutex<usize>>,
    enabled: Arc<Mutex<bool>>,
    handle: Option<JoinHandle<()>>,
}

impl PillController {
    pub fn start(enabled: bool) -> Self {
        let shared = Arc::new(Mutex::new(DesiredState::default()));
        let hwnd = Arc::new(Mutex::new(0usize));
        let enabled_arc = Arc::new(Mutex::new(enabled));

        let shared_c = Arc::clone(&shared);
        let hwnd_c = Arc::clone(&hwnd);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);

        let handle = thread::Builder::new()
            .name("utterleaf-pill".to_string())
            .spawn(move || pill_thread(shared_c, hwnd_c, ready_tx))
            .ok();
        let _ = ready_rx.recv_timeout(Duration::from_secs(2));

        Self {
            shared,
            hwnd,
            enabled: enabled_arc,
            handle,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        *self.enabled.lock().unwrap() = enabled;
        if !enabled {
            self.hide();
        }
    }

    pub fn show(&self, kind: PillKind, caption: &str) {
        if !*self.enabled.lock().unwrap() && kind != PillKind::Hidden {
            return;
        }
        {
            let mut st = self.shared.lock().unwrap();
            st.kind = kind;
            st.caption = caption.to_string();
            st.hide_at = None;
            if kind == PillKind::Hidden {
                st.bars = [0.0; 9];
            }
        }
        self.wake();
    }

    pub fn flash(&self, kind: PillKind, caption: &str, duration: Duration) {
        if !*self.enabled.lock().unwrap() {
            return;
        }
        {
            let mut st = self.shared.lock().unwrap();
            st.kind = kind;
            st.caption = caption.to_string();
            st.hide_at = Some(Instant::now() + duration);
        }
        self.wake();
    }

    pub fn hide(&self) {
        self.show(PillKind::Hidden, "");
    }

    pub fn update_bars(&self, bars: [f32; 9], caption: Option<&str>) {
        if !*self.enabled.lock().unwrap() {
            return;
        }
        let mut st = self.shared.lock().unwrap();
        if matches!(st.kind, PillKind::Listening | PillKind::Locked) {
            st.bars = bars;
            if let Some(c) = caption {
                st.caption = c.to_string();
            }
        }
    }

    fn wake(&self) {
        let raw = *self.hwnd.lock().unwrap();
        if raw != 0 {
            unsafe {
                let _ = win32::PostMessageW(raw as HWND, WM_PILL_SYNC, 0, 0);
            }
        }
    }
}

impl Drop for PillController {
    fn drop(&mut self) {
        let raw = *self.hwnd.lock().unwrap();
        if raw != 0 {
            unsafe {
                let _ = win32::PostMessageW(raw as HWND, WM_PILL_QUIT, 0, 0);
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct PillWindowState {
    shared: Arc<Mutex<DesiredState>>,
    surface: Option<Surface>,
    font: win32::HFONT,
    alpha: f32,
    display_bars: [f32; 9],
    phase: f32,
    visible: bool,
    timer_active: bool,
    last_kind: PillKind,
    last_caption: String,
    last_tick: Instant,
}

impl PillWindowState {
    fn ensure_timer(&mut self, hwnd: HWND, active: bool) {
        if active && !self.timer_active {
            unsafe {
                win32::SetTimer(hwnd, TIMER_ANIM, FRAME_MS, std::ptr::null());
            }
            self.timer_active = true;
            self.last_tick = Instant::now();
        } else if !active && self.timer_active {
            unsafe {
                win32::KillTimer(hwnd, TIMER_ANIM);
            }
            self.timer_active = false;
        }
    }

    fn tick(&mut self, hwnd: HWND) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.004, 0.05);
        self.last_tick = now;

        let desired = {
            let mut st = self.shared.lock().unwrap();
            if let Some(hide_at) = st.hide_at
                && now >= hide_at
            {
                st.kind = PillKind::Hidden;
                st.caption.clear();
                st.hide_at = None;
            }
            st.clone()
        };

        let target_alpha = if desired.kind == PillKind::Hidden { 0.0 } else { 1.0 };
        let speed = if target_alpha > self.alpha { 14.0 } else { 11.0 };
        self.alpha += (target_alpha - self.alpha) * (speed * dt).min(1.0);
        if (self.alpha - target_alpha).abs() < 0.015 {
            self.alpha = target_alpha;
        }

        if desired.kind != PillKind::Hidden {
            self.last_kind = desired.kind;
            self.last_caption = desired.caption.clone();
        }

        // Smooth bar interpolation
        for i in 0..9 {
            let target = desired.bars[i];
            let k = if target > self.display_bars[i] { 26.0 } else { 14.0 };
            self.display_bars[i] += (target - self.display_bars[i]) * (k * dt).min(1.0);
        }
        self.phase = (self.phase + dt * 4.2) % (std::f32::consts::TAU * 4.0);

        if self.alpha <= 0.005 && desired.kind == PillKind::Hidden {
            if self.visible {
                unsafe {
                    win32::ShowWindow(hwnd, win32::SW_HIDE);
                }
                self.visible = false;
            }
            self.ensure_timer(hwnd, false);
            return;
        }

        // Keep timer running while animating, fading, or waiting for flash hide_at
        let needs_anim = matches!(
            desired.kind,
            PillKind::Listening | PillKind::Locked | PillKind::Processing
        ) || (self.alpha - target_alpha).abs() > 0.01
            || desired.hide_at.is_some();
        self.ensure_timer(hwnd, needs_anim);

        let kind = if desired.kind == PillKind::Hidden {
            self.last_kind
        } else {
            desired.kind
        };
        let caption = if desired.kind == PillKind::Hidden {
            self.last_caption.as_str()
        } else {
            desired.caption.as_str()
        };

        let (w, h) = pill_dimensions(kind, caption);
        if self.surface.as_ref().map(|s| (s.width, s.height)) != Some((w, h)) {
            self.surface = Surface::new(w, h);
        }
        let Some(surf) = self.surface.as_mut() else {
            return;
        };
        draw_pill_frame(surf, self.font, kind, &self.display_bars, self.phase, caption);

        let work = win32::active_monitor_work_area();
        let x = work.left + (work.width() - w) / 2;
        let lift = ((1.0 - self.alpha) * 7.0) as i32;
        let y = work.bottom - h - 22 + lift;

        unsafe {
            let dst_pt = POINT { x, y };
            let src_pt = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                blend_op: win32::AC_SRC_OVER,
                blend_flags: 0,
                source_constant_alpha: (self.alpha.clamp(0.0, 1.0) * 255.0) as u8,
                alpha_format: win32::AC_SRC_ALPHA,
            };
            if !self.visible {
                win32::SetWindowPos(
                    hwnd,
                    win32::HWND_TOPMOST,
                    x,
                    y,
                    w,
                    h,
                    win32::SWP_NOACTIVATE | win32::SWP_SHOWWINDOW,
                );
                self.visible = true;
            }
            let screen_dc = win32::GetDC(std::ptr::null_mut());
            win32::UpdateLayeredWindow(
                hwnd,
                screen_dc,
                &dst_pt,
                &sz,
                surf.hdc,
                &src_pt,
                0,
                &blend,
                win32::ULW_ALPHA,
            );
            win32::ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
    }
}

fn pill_dimensions(kind: PillKind, caption: &str) -> (i32, i32) {
    let trimmed = caption.trim();
    if trimmed.is_empty() && matches!(kind, PillKind::Listening | PillKind::Locked | PillKind::Processing) {
        // Ultra-compact, pure-animation floating capsule (zero visual clutter!)
        return (116, 36);
    }
    if trimmed.is_empty() {
        return (124, 36);
    }
    // Expand smoothly to fit concise draft / error caption without ever clipping
    let est_text_w = (trimmed.chars().count() as i32 * 7 + 16).clamp(56, 320);
    let base = match kind {
        PillKind::Listening | PillKind::Locked => 106,
        PillKind::Processing => 64,
        PillKind::Pasted | PillKind::Error | PillKind::Hidden => 42,
    };
    ((base + est_text_w).clamp(116, 440), 38)
}

pub fn draw_pill_frame(
    surf: &mut Surface,
    font: win32::HFONT,
    kind: PillKind,
    bars: &[f32; 9],
    phase: f32,
    caption: &str,
) {
    let w = surf.width as f32;
    let h = surf.height as f32;
    surf.clear(0);

    let (accent, border_alpha): ((u8, u8, u8), u8) = match kind {
        PillKind::Listening => ((57, 217, 138), 165),   // Utterleaf Emerald #39D98A
        PillKind::Locked => ((45, 212, 191), 175),      // Hands-free Teal #2DD4BF
        PillKind::Processing => ((245, 158, 11), 155),  // Warm Amber #F59E0B
        PillKind::Pasted => ((57, 217, 138), 145),      // Emerald confirm
        PillKind::Error => ((248, 113, 113), 180),      // Soft Coral Error #F87171
        PillKind::Hidden => ((57, 217, 138), 0),
    };

    // Subtle soft drop glow + dark-glass capsule
    surf.fill_round_rect(
        1.0,
        1.0,
        w - 2.0,
        h - 2.0,
        (h - 2.0) * 0.5,
        (13, 19, 23, 236), // deep translucent obsidian glass
        Some((accent.0, accent.1, accent.2, border_alpha)),
        1.25,
    );
    // Subtle top inner glass specular highlight
    surf.fill_round_rect(
        12.0,
        2.5,
        w - 24.0,
        1.5,
        0.75,
        (255, 255, 255, 24),
        None,
        0.0,
    );

    let cy = h * 0.5;
    let trimmed = caption.trim();

    match kind {
        PillKind::Listening | PillKind::Locked => {
            // 9 reactive capsule bars centered when compact, or left-aligned when caption is shown
            let bar_w = 3.6f32;
            let gap = 4.6f32;
            let total_bars_w = 9.0 * bar_w + 8.0 * gap;
            let start_x = if trimmed.is_empty() {
                (w - total_bars_w) * 0.5
            } else {
                18.0
            };
            for i in 0..9 {
                let env_shape = match i {
                    0 | 8 => 0.55,
                    1 | 7 => 0.78,
                    2 | 6 => 0.92,
                    3 | 5 => 1.0,
                    _ => 1.08,
                };
                // Subtle alive breathing wave even during quiet pauses
                let idle_breath = 0.14 + 0.08 * (phase + i as f32 * 0.65).sin().abs();
                let amp = (bars[i].max(idle_breath) * env_shape).clamp(0.12, 1.0);
                let bh = (4.5 + amp * (h - 14.0)).min(h - 10.0);
                let bx = start_x + i as f32 * (bar_w + gap);
                let by = cy - bh * 0.5;
                let glow_a = (155.0 + amp * 100.0).min(255.0) as u8;
                surf.fill_round_rect(
                    bx,
                    by,
                    bar_w,
                    bh,
                    bar_w * 0.5,
                    (accent.0, accent.1, accent.2, glow_a),
                    None,
                    0.0,
                );
            }
            if !trimmed.is_empty() {
                let text_x = (start_x + total_bars_w + 12.0) as i32;
                let rc = RECT {
                    left: text_x,
                    top: 0,
                    right: surf.width - 14,
                    bottom: surf.height,
                };
                surf.draw_text(
                    trimmed,
                    rc,
                    font,
                    (230, 240, 236),
                    win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS,
                    false,
                );
            }
        }
        PillKind::Processing => {
            // Smooth 3-dot fluid wave spinner
            let start_x = if trimmed.is_empty() { w * 0.5 - 16.0 } else { 18.0 };
            for i in 0..3 {
                let pulse = ((phase * 1.3 - i as f32 * 0.85).sin() * 0.5 + 0.5).powf(1.6);
                let r = 2.6 + pulse * 1.8;
                let a = (110.0 + pulse * 145.0) as u8;
                surf.fill_circle(start_x + i as f32 * 16.0, cy, r, (accent.0, accent.1, accent.2, a));
            }
            if !trimmed.is_empty() {
                let rc = RECT {
                    left: 62,
                    top: 0,
                    right: surf.width - 14,
                    bottom: surf.height,
                };
                surf.draw_text(
                    trimmed,
                    rc,
                    font,
                    (236, 224, 200),
                    win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS,
                    false,
                );
            }
        }
        PillKind::Pasted | PillKind::Error => {
            surf.fill_circle(18.0, cy, 4.5, (accent.0, accent.1, accent.2, 245));
            let label = if trimmed.is_empty() {
                if kind == PillKind::Pasted { "Done" } else { "Error" }
            } else {
                trimmed
            };
            let rc = RECT {
                left: 30,
                top: 0,
                right: surf.width - 14,
                bottom: surf.height,
            };
            surf.draw_text(
                label,
                rc,
                font,
                (234, 242, 238),
                win32::DT_LEFT | win32::DT_VCENTER | win32::DT_SINGLELINE | win32::DT_END_ELLIPSIS,
                false,
            );
        }
        PillKind::Hidden => {}
    }
}

/// Render a standalone composite preview of all pill states onto a dark backdrop for visual verification.
pub fn render_pill_showcase_bmp(path: &std::path::Path) -> std::io::Result<()> {
    let mut canvas = Surface::new(520, 260).ok_or_else(|| std::io::Error::other("DIB failed"))?;
    canvas.clear((255 << 24) | (16 << 16) | (21 << 8) | 25); // #101519 backdrop
    let font = win32::create_ui_font(13, false);
    let rows: &[(PillKind, [f32; 9], &str)] = &[
        (PillKind::Listening, [0.25, 0.55, 0.85, 0.65, 0.95, 0.72, 0.48, 0.35, 0.22], ""),
        (PillKind::Locked, [0.30, 0.60, 0.45, 0.88, 0.75, 0.90, 0.52, 0.40, 0.25], "Hands-free locked…"),
        (PillKind::Processing, [0.0; 9], ""),
        (PillKind::Pasted, [0.0; 9], "Pasted cleanly"),
    ];
    for (idx, &(kind, bars, cap)) in rows.iter().enumerate() {
        let (pw, ph) = pill_dimensions(kind, cap);
        if let Some(mut pill) = Surface::new(pw, ph) {
            draw_pill_frame(&mut pill, font, kind, &bars, 1.1, cap);
            let ox = (canvas.width - pw) / 2;
            let oy = 22 + idx as i32 * 58;
            // Alpha-composite premultiplied pill onto opaque preview canvas
            let src = pill.pixels().to_vec();
            for y in 0..ph {
                for x in 0..pw {
                    let sp = src[(y * pw + x) as usize];
                    let sa = (sp >> 24) & 0xFF;
                    if sa == 0 {
                        continue;
                    }
                    let inv = 255 - sa;
                    let di = ((oy + y) * canvas.width + (ox + x)) as usize;
                    let dp = canvas.pixels()[di];
                    let sr = (sp >> 16) & 0xFF;
                    let sg = (sp >> 8) & 0xFF;
                    let sb = sp & 0xFF;
                    let dr = (dp >> 16) & 0xFF;
                    let dg = (dp >> 8) & 0xFF;
                    let db = dp & 0xFF;
                    let r = (sr + (dr * inv + 127) / 255).min(255);
                    let g = (sg + (dg * inv + 127) / 255).min(255);
                    let b = (sb + (db * inv + 127) / 255).min(255);
                    canvas.pixels_mut()[di] = (255 << 24) | (r << 16) | (g << 8) | b;
                }
            }
        }
    }
    unsafe {
        win32::DeleteObject(font);
    }
    canvas.save_bmp(path)
}

unsafe extern "system" fn pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: win32::WPARAM,
    lparam: win32::LPARAM,
) -> win32::LRESULT {
    let ptr = unsafe { win32::GetWindowLongPtrW(hwnd, win32::GWLP_USERDATA) } as *mut PillWindowState;
    if !ptr.is_null() {
        let st = unsafe { &mut *ptr };
        match msg {
            WM_PILL_SYNC | win32::WM_TIMER => {
                st.tick(hwnd);
                return 0;
            }
            WM_PILL_QUIT => {
                st.ensure_timer(hwnd, false);
                unsafe {
                    win32::DestroyWindow(hwnd);
                }
                return 0;
            }
            win32::WM_DESTROY => {
                st.ensure_timer(hwnd, false);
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

fn pill_thread(
    shared: Arc<Mutex<DesiredState>>,
    hwnd_out: Arc<Mutex<usize>>,
    ready_tx: std::sync::mpsc::SyncSender<()>,
) {
    unsafe {
        let hinst = win32::GetModuleHandleW(std::ptr::null());
        let cls_name = win32::to_wide("UtterleafRustPillV1");
        let wc = win32::WNDCLASSEXW {
            cb_size: std::mem::size_of::<win32::WNDCLASSEXW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(pill_wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: std::ptr::null_mut(),
            h_cursor: win32::LoadCursorW(std::ptr::null_mut(), win32::IDC_ARROW as *const u16),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: cls_name.as_ptr(),
            h_icon_sm: std::ptr::null_mut(),
        };
        let _ = win32::RegisterClassExW(&wc);

        let ex_style = win32::WS_EX_LAYERED
            | win32::WS_EX_TOPMOST
            | win32::WS_EX_NOACTIVATE
            | win32::WS_EX_TRANSPARENT
            | win32::WS_EX_TOOLWINDOW;
        let hwnd = win32::CreateWindowExW(
            ex_style,
            cls_name.as_ptr(),
            std::ptr::null(),
            win32::WS_POPUP,
            0,
            0,
            116,
            36,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready_tx.send(());
            return;
        }
        let mut state = Box::new(PillWindowState {
            shared,
            surface: None,
            font: win32::create_ui_font(13, false),
            alpha: 0.0,
            display_bars: [0.0; 9],
            phase: 0.0,
            visible: false,
            timer_active: false,
            last_kind: PillKind::Listening,
            last_caption: String::new(),
            last_tick: Instant::now(),
        });
        win32::SetWindowLongPtrW(hwnd, win32::GWLP_USERDATA, (&mut *state as *mut PillWindowState) as isize);
        *hwnd_out.lock().unwrap() = hwnd as usize;
        let _ = ready_tx.send(());

        let mut msg = win32::MSG::default();
        while win32::GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            win32::TranslateMessage(&msg);
            win32::DispatchMessageW(&msg);
        }
        win32::SetWindowLongPtrW(hwnd, win32::GWLP_USERDATA, 0);
        win32::DeleteObject(state.font);
        *hwnd_out.lock().unwrap() = 0;
    }
}
