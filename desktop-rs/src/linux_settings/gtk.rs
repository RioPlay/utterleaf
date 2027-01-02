//! The few GTK 4 calls the window needs. The layout lives in `layout.rs`, and
//! nearly everything else is a named property on a named widget.
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

type Object = *mut c_void;

#[link(name = "gtk-4")]
unsafe extern "C" {
    fn gtk_init_check() -> i32;
    fn gtk_builder_new_from_string(text: *const c_char, length: isize) -> Object;
    fn gtk_builder_get_object(builder: Object, name: *const c_char) -> Object;
    fn gtk_window_present(window: Object);
    fn gtk_window_set_startup_id(window: Object, id: *const c_char);
    fn gtk_widget_add_css_class(widget: Object, class: *const c_char);
    fn gtk_widget_remove_css_class(widget: Object, class: *const c_char);
    fn gtk_string_list_append(list: Object, text: *const c_char);
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_set(object: Object, name: *const c_char, ...);
    fn g_object_get(object: Object, name: *const c_char, ...);
    fn g_signal_connect_data(
        object: Object,
        signal: *const c_char,
        handler: *const c_void,
        data: *mut c_void,
        destroy: *const c_void,
        flags: u32,
    ) -> u64;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_set_prgname(name: *const c_char);
    fn g_set_application_name(name: *const c_char);
    fn g_free(memory: *mut c_void);
    fn g_main_context_iteration(context: *mut c_void, block: i32) -> i32;
    fn g_main_context_wakeup(context: *mut c_void);
    fn g_timeout_add(
        interval: u32,
        function: extern "C" fn(*mut c_void) -> i32,
        data: *mut c_void,
    ) -> u32;
}

fn c(text: &str) -> CString {
    // Interior NULs never come from the interface, so drop rather than fail.
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

thread_local! {
    /// Signals only queue an event, so no handler runs inside another.
    static EVENTS: RefCell<VecDeque<&'static str>> = const { RefCell::new(VecDeque::new()) };
}

/// `data` is the widget name leaked by `Ui::on`.
fn queue(data: *mut c_void) {
    let name = unsafe { *data.cast::<&'static str>() };
    EVENTS.with_borrow_mut(|events| events.push_back(name));
}

extern "C" fn signalled(_: Object, data: *mut c_void) {
    queue(data);
}

/// Returning true stops GTK from closing the window by itself.
extern "C" fn closing(_: Object, data: *mut c_void) -> i32 {
    queue(data);
    1
}

static WAITING: AtomicBool = AtomicBool::new(false);

extern "C" fn elapsed(_: *mut c_void) -> i32 {
    WAITING.store(false, Ordering::Relaxed);
    0
}

/// Wake the main loop from another thread.
pub fn wake() {
    unsafe { g_main_context_wakeup(ptr::null_mut()) }
}

/// Wake the main loop once, after a delay. Asking again meanwhile changes nothing.
pub fn wake_after(milliseconds: u32) {
    if !WAITING.swap(true, Ordering::Relaxed) {
        unsafe { g_timeout_add(milliseconds, elapsed, ptr::null_mut()) };
    }
}

pub struct Ui {
    builder: Object,
    /// Properties only this program sets. Repeating a value would redraw.
    shown: HashMap<(&'static str, &'static str), String>,
}

impl Ui {
    /// None without a display.
    pub fn new(app: &str, layout: &str) -> Option<Self> {
        unsafe {
            // Becomes the Wayland application id, which finds the icon.
            g_set_prgname(c(app).as_ptr());
            g_set_application_name(c"Utterleaf".as_ptr());
            if gtk_init_check() == 0 {
                return None;
            }
            // GTK aborts on an invalid layout, which the tests would notice.
            let builder = gtk_builder_new_from_string(c(layout).as_ptr(), -1);
            Some(Self {
                builder,
                shown: HashMap::new(),
            })
        }
    }

    fn object(&self, name: &str) -> Object {
        let object = unsafe { gtk_builder_get_object(self.builder, c(name).as_ptr()) };
        assert!(!object.is_null(), "no widget named {name}");
        object
    }

    /// Queue `name` when the signal fires.
    pub fn on(&self, name: &'static str, signal: &str) {
        let data: *mut &'static str = Box::leak(Box::new(name));
        let handler = match signal {
            "close-request" => closing as *const c_void,
            _ => signalled as *const c_void,
        };
        unsafe {
            g_signal_connect_data(
                self.object(name),
                c(signal).as_ptr(),
                handler,
                data.cast(),
                ptr::null(),
                0,
            )
        };
    }

    /// Wait for something to happen.
    pub fn wait(&self) {
        unsafe { g_main_context_iteration(ptr::null_mut(), 1) };
    }

    /// Press a button the way GTK reports it.
    #[cfg(test)]
    pub fn click(&self, name: &str) {
        unsafe extern "C" {
            fn g_signal_emit_by_name(object: Object, signal: *const c_char, ...);
        }
        unsafe { g_signal_emit_by_name(self.object(name), c"clicked".as_ptr()) };
    }

    pub fn event(&self) -> Option<&'static str> {
        EVENTS.with_borrow_mut(VecDeque::pop_front)
    }

    pub fn present(&self, token: &str) {
        let window = self.object("window");
        unsafe {
            if !token.is_empty() {
                gtk_window_set_startup_id(window, c(token).as_ptr());
            }
            gtk_window_present(window);
        }
    }

    // Each property below has the type its GTK documentation gives.

    pub fn set_text(&self, name: &str, property: &str, value: &str) {
        let end = ptr::null::<c_void>();
        unsafe {
            g_object_set(
                self.object(name),
                c(property).as_ptr(),
                c(value).as_ptr(),
                end,
            )
        };
    }

    pub fn text(&self, name: &str, property: &str) -> String {
        let mut value = ptr::null_mut::<c_char>();
        unsafe {
            let end = ptr::null::<c_void>();
            g_object_get(self.object(name), c(property).as_ptr(), &raw mut value, end);
            if value.is_null() {
                return String::new();
            }
            let text = CStr::from_ptr(value).to_string_lossy().into_owned();
            g_free(value.cast());
            text
        }
    }

    /// Booleans and unsigned integers share one C representation here.
    pub fn set_number(&self, name: &str, property: &str, value: u32) {
        let end = ptr::null::<c_void>();
        unsafe { g_object_set(self.object(name), c(property).as_ptr(), value, end) };
    }

    pub fn number(&self, name: &str, property: &str) -> u32 {
        let mut value = 0u32;
        let end = ptr::null::<c_void>();
        unsafe { g_object_get(self.object(name), c(property).as_ptr(), &raw mut value, end) };
        value
    }

    pub fn show_fraction(&mut self, name: &'static str, property: &'static str, value: f64) {
        if self.news(name, property, value.to_string()) {
            let end = ptr::null::<c_void>();
            unsafe { g_object_set(self.object(name), c(property).as_ptr(), value, end) };
        }
    }

    /// True when the value differs from the last one shown.
    fn news(&mut self, name: &'static str, property: &'static str, value: String) -> bool {
        self.shown.insert((name, property), value.clone()) != Some(value)
    }

    pub fn show_label(&mut self, name: &'static str, text: &str) {
        if self.news(name, "label", text.into()) {
            self.set_text(name, "label", text);
        }
    }

    pub fn show_flag(&mut self, name: &'static str, property: &'static str, on: bool) {
        if self.news(name, property, on.to_string()) {
            self.set_number(name, property, on.into());
        }
    }

    pub fn show_class(&mut self, name: &'static str, class: &'static str, on: bool) {
        if self.news(name, class, on.to_string()) {
            let change = if on {
                gtk_widget_add_css_class
            } else {
                gtk_widget_remove_css_class
            };
            unsafe { change(self.object(name), c(class).as_ptr()) };
        }
    }

    pub fn append(&self, list: &str, text: &str) {
        unsafe { gtk_string_list_append(self.object(list), c(text).as_ptr()) };
    }
}
