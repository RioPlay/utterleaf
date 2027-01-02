//! The on-screen indicator: a small bar above the panel that never takes focus
//! or clicks. An ordinary GTK window cannot promise that on Wayland, so this is
//! a layer-shell surface, painted with the libraries GTK draws with.
//! Nothing runs and no connection is open while it is hidden.
use super::{
    audio,
    wayland::{self, Client, DISPLAY, Event, FIRST, bad, string, words},
};
use std::{
    ffi::{CString, c_char, c_void},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::FileExt,
    },
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Hidden,
    /// Live microphone level, and how to finish.
    Listening(&'static str),
    Processing,
    /// A result that disappears by itself.
    Done(&'static str),
    Failed(&'static str),
}

impl Look {
    fn lasts(&self) -> Option<Duration> {
        match self {
            Look::Done(_) => Some(Duration::from_secs(4)),
            Look::Failed(_) => Some(Duration::from_secs(6)),
            _ => None,
        }
    }
}

struct State {
    look: Look,
    since: Instant,
    /// A thread is showing the indicator and will notice changes.
    running: bool,
}

pub struct Overlay {
    state: Arc<Mutex<State>>,
    enabled: bool,
}

impl Overlay {
    pub fn new(enabled: bool) -> Self {
        let state = State {
            look: Look::Hidden,
            since: Instant::now(),
            running: false,
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            enabled,
        }
    }

    pub fn show(&self, look: Look) {
        if !self.enabled {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let start = !state.running && look != Look::Hidden;
        (state.look, state.since) = (look, Instant::now());
        if start {
            let shared = Arc::clone(&self.state);
            let thread = std::thread::Builder::new().name("indicator".into());
            state.running = thread.spawn(move || present(&shared)).is_ok();
        }
    }
}

fn present(shared: &Mutex<State>) {
    if let Err(error) = Surface::open().and_then(|mut surface| surface.run(shared)) {
        eprintln!("Indicator: {error}");
        if let Ok(mut state) = shared.lock() {
            state.running = false;
        }
    }
}

/// The surface is larger than any bar drawn in it, so it never has to resize.
const WIDTH: u32 = 520;
const HEIGHT: u32 = 44;
const MARGIN: u32 = 20;
const FRAME: Duration = Duration::from_millis(33);
/// Fractional scales count in 120ths.
const UNIT: u32 = 120;

// Object ids, which Wayland requires to be allocated in order.
const COMPOSITOR: u32 = FIRST;
const SHM: u32 = 5;
const SHELL: u32 = 6;
const SURFACE: u32 = 7;
const REGION: u32 = 8;
const LAYER: u32 = 9;
const VIEWPORTER: u32 = 10;
const VIEWPORT: u32 = 11;
const SCALES: u32 = 12;
const SCALE: u32 = 13;

struct Surface {
    client: Client,
    /// The next unused object id.
    next: u32,
    scale: u32,
    configured: bool,
    memory: Option<Memory>,
}

/// Two frames in one shared file: one on screen while the other is painted.
struct Memory {
    file: File,
    pool: u32,
    buffers: [u32; 2],
    busy: [bool; 2],
    scale: u32,
}

fn pixels(length: u32, scale: u32) -> u32 {
    (length * scale).div_ceil(UNIT)
}

impl Surface {
    fn open() -> io::Result<Self> {
        let mut client = Client::new(wayland::connect()?);
        let globals = client.globals()?;
        let find = |wanted: &str| {
            let found = globals.iter().find(|(_, interface)| interface == wanted);
            found.map(|(name, _)| *name)
        };
        let need = |name| find(name).ok_or_else(|| bad("this desktop has no overlay layer"));
        client.bind(need("wl_compositor")?, "wl_compositor", COMPOSITOR)?;
        client.bind(need("wl_shm")?, "wl_shm", SHM)?;
        client.bind(need("zwlr_layer_shell_v1")?, "zwlr_layer_shell_v1", SHELL)?;
        client.send(COMPOSITOR, 0, &words(&[SURFACE]))?;
        // An empty input region lets every click through.
        client.send(COMPOSITOR, 1, &words(&[REGION]))?;
        client.send(SURFACE, 5, &words(&[REGION]))?;
        const ANY_OUTPUT: u32 = 0;
        const OVERLAY: u32 = 3;
        const BOTTOM: u32 = 2;
        let mut body = words(&[LAYER, SURFACE, ANY_OUTPUT, OVERLAY]);
        string(&mut body, "utterleaf-indicator");
        client.send(SHELL, 0, &body)?;
        client.send(LAYER, 0, &words(&[WIDTH, HEIGHT]))?;
        client.send(LAYER, 1, &words(&[BOTTOM]))?;
        client.send(LAYER, 3, &words(&[0, 0, MARGIN, 0]))?;
        // Never take the keyboard from the window being dictated into.
        client.send(LAYER, 4, &words(&[0]))?;
        let mut next = VIEWPORTER;
        if let (Some(viewporter), Some(scales)) = (
            find("wp_viewporter"),
            find("wp_fractional_scale_manager_v1"),
        ) {
            client.bind(viewporter, "wp_viewporter", VIEWPORTER)?;
            client.send(VIEWPORTER, 1, &words(&[VIEWPORT, SURFACE]))?;
            client.send(VIEWPORT, 2, &words(&[WIDTH, HEIGHT]))?;
            client.bind(scales, "wp_fractional_scale_manager_v1", SCALES)?;
            client.send(SCALES, 1, &words(&[SCALE, SURFACE]))?;
            next = SCALE + 1;
        }
        client.send(SURFACE, 6, &[])?;
        Ok(Self {
            client,
            next,
            scale: UNIT,
            configured: false,
            memory: None,
        })
    }

    fn react(&mut self, event: &Event) -> io::Result<()> {
        match (event.object, event.opcode) {
            (DISPLAY, 0) => return Err(bad("the desktop rejected the indicator")),
            (LAYER, 0) => {
                self.client.send(LAYER, 6, &words(&[event.u32(0)?]))?;
                self.configured = true;
            }
            (LAYER, 1) => return Err(bad("the desktop closed the indicator")),
            (SCALE, 0) if self.next > SCALE => {
                self.scale = event.u32(0)?.clamp(UNIT / 2, UNIT * 5);
            }
            (object, 0) => {
                if let Some(memory) = &mut self.memory
                    && let Some(at) = memory.buffers.iter().position(|b| *b == object)
                {
                    memory.busy[at] = false;
                }
            }
            _ => (),
        }
        Ok(())
    }

    /// Shared memory for the current scale.
    fn prepare(&mut self) -> io::Result<()> {
        if let Some(old) = self.memory.take_if(|memory| memory.scale != self.scale) {
            for buffer in old.buffers {
                self.client.send(buffer, 0, &[])?;
            }
            self.client.send(old.pool, 1, &[])?;
        }
        if self.memory.is_some() {
            return Ok(());
        }
        let (width, height) = (pixels(WIDTH, self.scale), pixels(HEIGHT, self.scale));
        let size = width * 4 * height;
        unsafe extern "C" {
            fn memfd_create(name: *const c_char, flags: u32) -> i32;
        }
        const CLOEXEC: u32 = 1;
        let fd = unsafe { memfd_create(c"utterleaf-indicator".as_ptr(), CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // The call above created this descriptor for us to own.
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(u64::from(size) * 2)?;
        let (pool, buffers) = (self.next, [self.next + 1, self.next + 2]);
        self.next += 3;
        // The descriptor travels beside the message, between these arguments.
        let body = words(&[pool, size * 2]);
        self.client.send_fd(SHM, 0, &body, file.as_raw_fd())?;
        for (at, buffer) in buffers.into_iter().enumerate() {
            const ARGB: u32 = 0;
            let offset = at as u32 * size;
            let body = words(&[buffer, offset, width, height, width * 4, ARGB]);
            self.client.send(pool, 0, &body)?;
        }
        self.memory = Some(Memory {
            file,
            pool,
            buffers,
            busy: [false; 2],
            scale: self.scale,
        });
        Ok(())
    }

    fn paint(&mut self, scene: &Scene) -> io::Result<()> {
        self.prepare()?;
        let Some(memory) = &mut self.memory else {
            return Ok(());
        };
        // Both still in use: skip this frame.
        let Some(at) = memory.busy.iter().position(|busy| !busy) else {
            return Ok(());
        };
        let frame = scene.render(memory.scale);
        memory
            .file
            .write_all_at(&frame, (at * frame.len()) as u64)?;
        memory.busy[at] = true;
        let buffer = memory.buffers[at];
        self.client.send(SURFACE, 1, &words(&[buffer, 0, 0]))?;
        let all = i32::MAX as u32;
        self.client.send(SURFACE, 2, &words(&[0, 0, all, all]))?;
        self.client.send(SURFACE, 6, &[])
    }

    fn run(&mut self, shared: &Mutex<State>) -> io::Result<()> {
        let started = Instant::now();
        let mut scene = Scene::new();
        let mut frame = started;
        loop {
            while let Some(event) = self.client.event_before(frame)? {
                self.react(&event)?;
            }
            let now = Instant::now();
            frame = now + FRAME;
            {
                let mut state = shared.lock().map_err(|_| bad("state lost"))?;
                if state.look.lasts().is_some_and(|t| now >= state.since + t) {
                    (state.look, state.since) = (Look::Hidden, now);
                }
                if scene.advance(&state, started, now) {
                    // Decided under the lock, so a new request starts a thread.
                    state.running = false;
                    return Ok(());
                }
            }
            if self.configured {
                self.paint(&scene)?;
            }
        }
    }
}

const BARS: usize = 9;
const FADE: f32 = 0.15;
/// Below this the microphone is delivering silence, not quiet speech.
const AUDIBLE: f32 = 0.12;
const DEAF: Duration = Duration::from_secs(3);

/// Everything needed to draw one frame.
struct Scene {
    look: Look,
    since: Instant,
    /// Recent microphone levels, oldest first.
    bars: [f32; BARS],
    stepped: Instant,
    loudest: f32,
    clock: f32,
    alpha: f32,
}

impl Scene {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            look: Look::Hidden,
            since: now,
            bars: [0.; BARS],
            stepped: now,
            loudest: 0.,
            clock: 0.,
            alpha: 0.,
        }
    }

    /// Move to `now`. True once a hidden indicator has faded out.
    fn advance(&mut self, state: &State, started: Instant, now: Instant) -> bool {
        let step = FRAME.as_secs_f32() / FADE;
        self.clock = (now - started).as_secs_f32();
        if state.look == Look::Hidden {
            self.alpha -= step;
            return self.alpha <= 0.;
        }
        self.alpha = (self.alpha + step).min(1.);
        if self.since != state.since {
            (self.look, self.since) = (state.look.clone(), state.since);
            (self.bars, self.loudest) = ([0.; BARS], 0.);
        }
        let level = audio::level();
        self.loudest = self.loudest.max(level);
        if now - self.stepped >= Duration::from_millis(70) {
            self.bars.rotate_left(1);
            self.stepped = now;
            self.bars[BARS - 1] = 0.;
        }
        self.bars[BARS - 1] = self.bars[BARS - 1].max(level);
        false
    }

    fn caption(&self) -> &'static str {
        match self.look {
            Look::Listening(_) if self.loudest < AUDIBLE && self.since.elapsed() > DEAF => {
                "No sound from the microphone"
            }
            Look::Listening(text) | Look::Done(text) | Look::Failed(text) => text,
            Look::Processing => "Transcribing…",
            Look::Hidden => "",
        }
    }

    /// Premultiplied ARGB pixels for the whole surface.
    fn render(&self, scale: u32) -> Vec<u8> {
        let (width, height) = (pixels(WIDTH, scale), pixels(HEIGHT, scale));
        let mut data = vec![0; (width * 4 * height) as usize];
        let canvas = Canvas::new(&mut data, width, height, f64::from(scale) / f64::from(UNIT));
        self.draw(&canvas);
        drop(canvas);
        data
    }

    fn draw(&self, canvas: &Canvas) {
        const GREEN: [f64; 3] = [0.224, 0.851, 0.541];
        const AMBER: [f64; 3] = [0.961, 0.620, 0.043];
        const CORAL: [f64; 3] = [0.973, 0.443, 0.443];
        let (accent, graphic) = match self.look {
            Look::Listening(_) => (GREEN, 52.),
            Look::Processing => (AMBER, 36.),
            Look::Done(_) => (GREEN, 14.),
            Look::Failed(_) => (CORAL, 14.),
            Look::Hidden => return,
        };
        let alpha = f64::from(self.alpha.clamp(0., 1.));
        let text = Text::new(canvas, self.caption());
        let (left, gap, right) = (18., 12., 20.);
        let width = (left + graphic + gap + text.width + right).min(f64::from(WIDTH) - 4.);
        let height = f64::from(HEIGHT) - 6.;
        let x = (f64::from(WIDTH) - width) / 2.;
        let middle = f64::from(HEIGHT) / 2.;
        canvas.capsule(x, middle - height / 2., width, height);
        canvas.fill([0.055, 0.078, 0.090], 0.95 * alpha);
        canvas.capsule(x, middle - height / 2., width, height);
        canvas.stroke(accent, 0.65 * alpha, 1.25);
        let x = x + left;
        match self.look {
            Look::Listening(_) => {
                for (at, level) in self.bars.iter().enumerate() {
                    let tall = 3.5 + f64::from(*level) * 20.;
                    canvas.capsule(x + at as f64 * 6., middle - tall / 2., 3.5, tall);
                    canvas.fill(accent, alpha);
                }
            }
            Look::Processing => {
                for at in 0..3 {
                    let wave = (self.clock * 5. - at as f32 * 0.85).sin() * 0.5 + 0.5;
                    let size = 5. + 3.5 * f64::from(wave);
                    let center = x + 5. + at as f64 * 13.;
                    canvas.capsule(center - size / 2., middle - size / 2., size, size);
                    canvas.fill(accent, alpha * (0.5 + 0.5 * f64::from(wave)));
                }
            }
            // A tick or an exclamation mark, so color is never the only cue.
            Look::Done(_) => {
                canvas.line(&[
                    (x + 1., middle),
                    (x + 5., middle + 4.5),
                    (x + 13., middle - 5.),
                ]);
                canvas.stroke(accent, alpha, 2.25);
            }
            Look::Failed(_) => {
                canvas.line(&[(x + 7., middle - 7.), (x + 7., middle + 2.)]);
                canvas.stroke(accent, alpha, 2.75);
                canvas.capsule(x + 5.5, middle + 4.5, 3., 3.);
                canvas.fill(accent, alpha);
            }
            Look::Hidden => (),
        }
        text.draw(x + graphic + gap, middle, [0.918, 0.949, 0.933], alpha);
    }
}

type Cairo = *mut c_void;
type Layout = *mut c_void;

#[link(name = "cairo")]
unsafe extern "C" {
    fn cairo_image_surface_create_for_data(
        data: *mut u8,
        format: i32,
        width: i32,
        height: i32,
        stride: i32,
    ) -> *mut c_void;
    fn cairo_surface_destroy(surface: *mut c_void);
    fn cairo_surface_flush(surface: *mut c_void);
    fn cairo_create(surface: *mut c_void) -> Cairo;
    fn cairo_destroy(cairo: Cairo);
    fn cairo_scale(cairo: Cairo, x: f64, y: f64);
    fn cairo_set_source_rgba(cairo: Cairo, r: f64, g: f64, b: f64, a: f64);
    fn cairo_new_path(cairo: Cairo);
    fn cairo_move_to(cairo: Cairo, x: f64, y: f64);
    fn cairo_line_to(cairo: Cairo, x: f64, y: f64);
    fn cairo_arc(cairo: Cairo, x: f64, y: f64, radius: f64, from: f64, to: f64);
    fn cairo_close_path(cairo: Cairo);
    fn cairo_fill(cairo: Cairo);
    fn cairo_stroke(cairo: Cairo);
    fn cairo_set_line_width(cairo: Cairo, width: f64);
    fn cairo_set_line_cap(cairo: Cairo, cap: i32);
    fn cairo_set_line_join(cairo: Cairo, join: i32);
}
#[link(name = "pango-1.0")]
unsafe extern "C" {
    fn pango_layout_set_text(layout: Layout, text: *const c_char, length: i32);
    fn pango_layout_set_font_description(layout: Layout, font: *const c_void);
    fn pango_layout_get_pixel_size(layout: Layout, width: *mut i32, height: *mut i32);
    fn pango_font_description_from_string(text: *const c_char) -> *mut c_void;
    fn pango_font_description_free(font: *mut c_void);
}
#[link(name = "pangocairo-1.0")]
unsafe extern "C" {
    fn pango_cairo_create_layout(cairo: Cairo) -> Layout;
    fn pango_cairo_show_layout(cairo: Cairo, layout: Layout);
}
#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

/// A Cairo context painting into borrowed pixels. Cairo and Pango return inert
/// objects rather than null on failure, so every call below stays valid.
struct Canvas<'a> {
    cairo: Cairo,
    surface: *mut c_void,
    _pixels: &'a mut [u8],
}

impl<'a> Canvas<'a> {
    fn new(data: &'a mut [u8], width: u32, height: u32, scale: f64) -> Self {
        assert_eq!(data.len(), (width * height * 4) as usize);
        let (width, height) = (width as i32, height as i32);
        // The pixels stay borrowed until the surface is destroyed.
        unsafe {
            let surface =
                cairo_image_surface_create_for_data(data.as_mut_ptr(), 0, width, height, width * 4);
            let cairo = cairo_create(surface);
            cairo_scale(cairo, scale, scale);
            const ROUND: i32 = 1;
            cairo_set_line_cap(cairo, ROUND);
            cairo_set_line_join(cairo, ROUND);
            Self {
                cairo,
                surface,
                _pixels: data,
            }
        }
    }

    fn capsule(&self, x: f64, y: f64, width: f64, height: f64) {
        use std::f64::consts::{FRAC_PI_2, PI};
        let radius = width.min(height) / 2.;
        let (right, bottom) = (x + width - radius, y + height - radius);
        let (left, top) = (x + radius, y + radius);
        unsafe {
            cairo_new_path(self.cairo);
            cairo_arc(self.cairo, right, top, radius, -FRAC_PI_2, 0.);
            cairo_arc(self.cairo, right, bottom, radius, 0., FRAC_PI_2);
            cairo_arc(self.cairo, left, bottom, radius, FRAC_PI_2, PI);
            cairo_arc(self.cairo, left, top, radius, PI, PI + FRAC_PI_2);
            cairo_close_path(self.cairo);
        }
    }

    fn line(&self, points: &[(f64, f64)]) {
        unsafe {
            cairo_new_path(self.cairo);
            for (at, (x, y)) in points.iter().enumerate() {
                if at == 0 {
                    cairo_move_to(self.cairo, *x, *y);
                } else {
                    cairo_line_to(self.cairo, *x, *y);
                }
            }
        }
    }

    fn color(&self, [r, g, b]: [f64; 3], alpha: f64) {
        unsafe { cairo_set_source_rgba(self.cairo, r, g, b, alpha) }
    }

    fn fill(&self, color: [f64; 3], alpha: f64) {
        self.color(color, alpha);
        unsafe { cairo_fill(self.cairo) }
    }

    fn stroke(&self, color: [f64; 3], alpha: f64, width: f64) {
        self.color(color, alpha);
        unsafe {
            cairo_set_line_width(self.cairo, width);
            cairo_stroke(self.cairo);
        }
    }
}

impl Drop for Canvas<'_> {
    fn drop(&mut self) {
        unsafe {
            cairo_destroy(self.cairo);
            cairo_surface_flush(self.surface);
            cairo_surface_destroy(self.surface);
        }
    }
}

/// One line in the desktop's default font.
struct Text<'a> {
    canvas: &'a Canvas<'a>,
    layout: Layout,
    width: f64,
    height: f64,
}

impl<'a> Text<'a> {
    fn new(canvas: &'a Canvas, text: &str) -> Self {
        let text = CString::new(text).unwrap_or_default();
        let (mut width, mut height) = (0, 0);
        // Pango copies the text and font before these calls return.
        let layout = unsafe {
            let layout = pango_cairo_create_layout(canvas.cairo);
            let font = pango_font_description_from_string(c"Sans 10.5".as_ptr());
            pango_layout_set_font_description(layout, font);
            pango_font_description_free(font);
            pango_layout_set_text(layout, text.as_ptr(), -1);
            pango_layout_get_pixel_size(layout, &mut width, &mut height);
            layout
        };
        Self {
            canvas,
            layout,
            width: width.into(),
            height: height.into(),
        }
    }

    fn draw(&self, x: f64, middle: f64, color: [f64; 3], alpha: f64) {
        self.canvas.color(color, alpha);
        unsafe {
            cairo_move_to(self.canvas.cairo, x, middle - self.height / 2.);
            pango_cairo_show_layout(self.canvas.cairo, self.layout);
        }
    }
}

impl Drop for Text<'_> {
    fn drop(&mut self) {
        unsafe { g_object_unref(self.layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOKS: [Look; 5] = [
        Look::Listening("Listening. Tap the shortcut again to finish"),
        Look::Processing,
        Look::Done("Copied. Press Ctrl+V to paste"),
        Look::Failed("No speech recognized"),
        // The longest message any caller shows.
        Look::Failed("Interrupted. Copy the partial text from the tray menu"),
    ];

    fn scene(look: &Look) -> Scene {
        let mut scene = Scene::new();
        (scene.look, scene.alpha) = (look.clone(), 1.);
        scene.bars = [0., 0.1, 0.3, 0.8, 1., 0.6, 0.4, 0.7, 0.2];
        scene
    }

    #[test]
    fn every_look_fits_the_surface_at_every_scale() {
        for look in &LOOKS {
            let mut data = vec![0; 4];
            let canvas = Canvas::new(&mut data, 1, 1, 1.);
            let text = Text::new(&canvas, scene(look).caption());
            assert!(text.width + 110. < f64::from(WIDTH), "{look:?} is too long");
            for scale in [UNIT, 150, 2 * UNIT] {
                let frame = scene(look).render(scale);
                let row = pixels(WIDTH, scale) as usize * 4;
                let alpha = |x: usize, y: usize| frame[y * row + x * 4 + 3];
                let (last, middle) = (row / 4 - 1, frame.len() / row / 2);
                assert!(alpha(last / 2, middle) > 200, "{look:?} is not drawn");
                for (x, y) in [(0, 0), (last, 0), (0, middle), (last, middle)] {
                    assert_eq!(alpha(x, y), 0, "{look:?} touches the edge");
                }
            }
        }
    }

    #[test]
    fn silence_is_reported_and_results_fade_away() {
        let start = Instant::now() - Duration::from_secs(10);
        let mut state = State {
            look: LOOKS[0].clone(),
            since: start,
            running: true,
        };
        let mut scene = Scene::new();
        assert!(!scene.advance(&state, start, Instant::now()));
        assert_eq!(scene.caption(), "No sound from the microphone");
        scene.loudest = 0.5;
        assert_eq!(Look::Listening(scene.caption()), LOOKS[0]);
        state.look = Look::Hidden;
        let mut frames = 1;
        while !scene.advance(&state, start, Instant::now()) {
            frames += 1;
        }
        assert!(frames < 10, "took {frames} frames");
    }

    /// Shows each look in turn. Nothing is recorded or copied.
    #[test]
    #[ignore = "draws on the current desktop"]
    fn shows_on_a_real_desktop() {
        let overlay = Overlay::new(true);
        for look in &LOOKS[..4] {
            overlay.show(look.clone());
            std::thread::sleep(Duration::from_millis(1500));
            assert!(overlay.state.lock().unwrap().running, "{look:?} not shown");
        }
        overlay.show(Look::Hidden);
        std::thread::sleep(Duration::from_millis(600));
        assert!(!overlay.state.lock().unwrap().running);
        // A hidden indicator can come back.
        overlay.show(LOOKS[2].clone());
        std::thread::sleep(Duration::from_millis(500));
        assert!(overlay.state.lock().unwrap().running);
    }
}
