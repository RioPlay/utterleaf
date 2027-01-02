//! AppKit main loop and AVFoundation permission boundary for the menu app.
use crate::dictation::{Backend, Dictation, Status};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_void},
    ptr,
    time::{Duration, Instant},
};

type Id = *mut c_void;
type Action = extern "C" fn(Id, Id, Id);
const NIL: Id = ptr::null_mut();

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Id;
    fn objc_msgSend();
    fn objc_allocateClassPair(parent: Id, name: *const c_char, extra: usize) -> Id;
    fn class_addMethod(class: Id, selector: Id, method: Action, types: *const c_char) -> bool;
    fn objc_registerClassPair(class: Id);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSPasteboardTypeString: Id;
    static NSWorkspaceWillSleepNotification: Id;
    static NSWorkspaceSessionDidResignActiveNotification: Id;
}
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    static NSRunLoopCommonModes: Id;
}
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: Id;
}
unsafe extern "C" {
    fn _exit(status: i32) -> !;
    static _NSConcreteGlobalBlock: [Id; 32];
    fn CFStringCreateWithBytes(
        allocator: Id,
        bytes: *const u8,
        count: isize,
        encoding: u32,
        external: u8,
    ) -> Id;
    fn CFRelease(value: Id);
}

fn class(name: &CStr) -> Id {
    // Only constant SDK class names, terminated by c-string literals.
    unsafe { objc_getClass(name.as_ptr()) }
}

fn sel(name: &CStr) -> Id {
    // The runtime interns the selector before returning.
    unsafe { sel_registerName(name.as_ptr()) }
}

// objc_msgSend must use the exact nonvariadic prototype on arm64. Only
// object, scalar and void returns are used here. Each call lists the SDK
// types of the arguments after self and _cmd.
macro_rules! msg {
    ($object:expr, $name:expr $(, $ty:ty => $arg:expr)*; $ret:ty) => {{
        // All selectors below use the corresponding AppKit/Foundation ABI.
        let send: unsafe extern "C" fn(Id, Id, $($ty),*) -> $ret =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        let object = $object;
        // Receiver is live on the main thread. Arguments live through send.
        unsafe { send(object, sel($name), $($arg),*) }
    }};
}

mod audio;
mod editor;
mod shortcut;

struct Text(Id);
impl Drop for Text {
    fn drop(&mut self) {
        // Each string is owned under the Create rule.
        unsafe { CFRelease(self.0) };
    }
}

fn string(value: &str) -> Text {
    // CFString copies a valid UTF-8 Rust slice, including embedded NULs.
    let value = unsafe {
        CFStringCreateWithBytes(NIL, value.as_ptr(), value.len() as isize, 0x08000100, 0)
    };
    if value.is_null() {
        std::process::abort();
    }
    Text(value)
}

// A capture-free global completion block (Apple libclosure Block_private.h).
// Approval never arms a recording. The next deliberate press rechecks access.
#[repr(C)]
struct Block {
    isa: *const Id,
    flags: i32,
    reserved: i32,
    invoke: extern "C" fn(*const Block, bool),
    descriptor: &'static [usize; 2],
}

// Both pointers refer to immutable process-lifetime storage; no captured state.
unsafe impl Sync for Block {}
extern "C" fn authorized(_: *const Block, _: bool) {}
static COMPLETION: Block = Block {
    isa: ptr::addr_of!(_NSConcreteGlobalBlock).cast(),
    flags: 1 << 28, // BLOCK_IS_GLOBAL
    reserved: 0,
    invoke: authorized,
    descriptor: &[0, size_of::<Block>()],
};

struct Mac;
impl Backend for Mac {
    type Input = audio::Input;
    type Target = editor::Target;

    fn begin(&self) -> Result<Self::Input, &'static str> {
        let device = class(c"AVCaptureDevice");
        // AVFoundation exports this NSString for the life of the process.
        let media = unsafe { AVMediaTypeAudio };
        match msg!(device, c"authorizationStatusForMediaType:", Id => media; isize) {
            3 => (),
            0 => {
                let bundle = msg!(class(c"NSBundle"), c"mainBundle"; Id);
                if msg!(bundle, c"objectForInfoDictionaryKey:", Id => string("NSMicrophoneUsageDescription").0; Id).is_null() {
                    return Err("Launch Utterleaf.app to request microphone access");
                }
                msg!(device, c"requestAccessForMediaType:completionHandler:", Id => media, *const Block => &COMPLETION; ());
                return Err("Allow Microphone, then hold the shortcut again");
            }
            _ => return Err("Allow Utterleaf in Privacy & Security → Microphone"),
        }
        audio::Input::start()
    }

    fn focused(&self) -> Option<Self::Target> {
        editor::Target::focused(editor::frontmost())
    }

    fn insert(&self, target: &Self::Target, text: &str) -> bool {
        target.insert(text)
    }
}

struct Menu {
    session: Dictation<Mac>,
    button: Id,
    detail: Id,
    copy: Id,
    cancel: Id,
    retry: Id,
    access: Id,
    shortcut: Option<shortcut::Registration>,
    shown: Option<(Status, bool, bool, bool)>,
    checked: Instant,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static INTERRUPTED: Cell<bool> = const { Cell::new(false) };
    static RELEASED: Cell<bool> = const { Cell::new(false) };
}

fn with_menu(action: impl FnOnce(&mut Menu)) {
    MENU.with(|menu| {
        if let Ok(mut slot) = menu.try_borrow_mut()
            && let Some(menu) = slot.as_mut()
        {
            action(menu);
            if INTERRUPTED.replace(false) {
                menu.session.interrupt(Instant::now());
            }
            if RELEASED.replace(false) {
                menu.session.shortcut(false, Instant::now());
            }
            menu.refresh();
        }
    });
}

fn shortcut(down: bool) {
    // Preserve a release even if a permission prompt runs a nested event loop.
    if !down {
        RELEASED.set(true);
    }
    with_menu(|menu| menu.session.shortcut(down, Instant::now()));
}

extern "C" fn tick(_: Id, _: Id, _: Id) {
    with_menu(|menu| {
        let now = Instant::now();
        // A lost Carbon key-up must not leave the mic on after both modifiers
        // are up. Only consult modifier flags during an explicit hold.
        if menu.session.status() == Status::Listening
            && msg!(class(c"NSEvent"), c"modifierFlags"; usize) & ((1 << 17) | (1 << 18)) == 0
        {
            menu.session.shortcut(false, now);
        }
        menu.session.tick(now);
    });
}

extern "C" fn interrupt(_: Id, _: Id, _: Id) {
    // A nested AppKit callback must not lose a sleep or user-switch signal.
    INTERRUPTED.set(true);
    with_menu(|_| {});
}

extern "C" fn retry(_: Id, _: Id, _: Id) {
    with_menu(|menu| menu.session.retry(Instant::now()));
}

extern "C" fn cancel(_: Id, _: Id, _: Id) {
    with_menu(|menu| menu.session.cancel());
}

extern "C" fn copy(_: Id, _: Id, _: Id) {
    with_menu(|menu| {
        let Some(text) = menu.session.last(Instant::now()) else {
            return;
        };
        let pasteboard = msg!(class(c"NSPasteboard"), c"generalPasteboard"; Id);
        let value = string(text);
        // The standard string type is a process-lifetime AppKit constant.
        let kind = unsafe { NSPasteboardTypeString };
        msg!(pasteboard, c"clearContents"; isize);
        let ok = msg!(pasteboard, c"setString:forType:", Id => value.0, Id => kind; bool);
        title(
            menu.detail,
            if ok {
                "Copied last dictation"
            } else {
                "Copy failed. Try again"
            },
        );
    });
}

extern "C" fn access(_: Id, _: Id, _: Id) {
    editor::request_access();
}

extern "C" fn quit(_: Id, _: Id, _: Id) {
    with_menu(|menu| menu.session.cancel());
    let app = msg!(class(c"NSApplication"), c"sharedApplication"; Id);
    msg!(app, c"stop:", Id => NIL; ());
}

fn title(item: Id, value: &str) {
    msg!(item, c"setTitle:", Id => string(value).0; ());
}

fn item(menu: Id, owner: Id, text: &str, action: Id) -> Id {
    let item = msg!(menu, c"addItemWithTitle:action:keyEquivalent:",
        Id => string(text).0, Id => action, Id => string("").0; Id);
    msg!(item, c"setTarget:", Id => owner; ());
    msg!(item, c"setEnabled:", bool => !action.is_null(); ());
    item
}

impl Menu {
    fn refresh(&mut self) {
        let status = self.session.status();
        let copy = self.session.last(Instant::now()).is_some();
        let retry = self.session.can_retry(Instant::now());
        let trusted = match self.shown {
            Some((_, _, trusted, _)) if self.checked.elapsed().as_secs() < 2 => trusted,
            _ => {
                self.checked = Instant::now();
                editor::trusted()
            }
        };
        if self.shown == Some((status, copy, trusted, retry)) {
            return;
        }
        self.shown = Some((status, copy, trusted, retry));
        let (label, detail) = if self.shortcut.is_none() {
            (
                "Utterleaf !",
                "Control-Shift-Space unavailable. Free it and reopen",
            )
        } else {
            match status {
                Status::Loading => ("Loading…", "Checking local speech model"),
                Status::Listening => ("● Listening", "Release to transcribe"),
                Status::Processing => ("Processing…", "Transcribing locally"),
                Status::Recover => (
                    "Copy last",
                    "Text kept in Copy last dictation. Check the editor",
                ),
                Status::Partial => (
                    "Copy last",
                    "Recording interrupted. Copy and review partial text",
                ),
                Status::Notice(message) => ("Utterleaf !", message),
                Status::Ready if !trusted => {
                    ("Utterleaf", "Copy only until Accessibility is allowed")
                }
                Status::Ready => ("Utterleaf", "Ready"),
            }
        };
        title(self.button, label);
        title(self.detail, detail);
        msg!(self.retry, c"setEnabled:", bool => retry; ());
        msg!(self.copy, c"setEnabled:", bool => copy; ());
        msg!(self.access, c"setEnabled:", bool => !trusted; ());
        msg!(self.cancel, c"setEnabled:", bool => status == Status::Listening; ());
    }
}

fn actions() -> Id {
    // One NSObject subclass per process. These are void methods with one
    // object parameter, including the two implicit Objective-C arguments.
    let class = unsafe {
        let class = objc_allocateClassPair(class(c"NSObject"), c"UtterleafActions".as_ptr(), 0);
        assert!(!class.is_null());
        for (name, method) in [
            (c"tick:", tick as Action),
            (c"cancelTake:", cancel),
            (c"interrupt:", interrupt),
            (c"retry:", retry),
            (c"copyLast:", copy),
            (c"allowAccess:", access),
            (c"quit:", quit),
        ] {
            assert!(class_addMethod(class, sel(name), method, c"v@:@".as_ptr()));
        }
        objc_registerClassPair(class);
        class
    };
    msg!(class, c"new"; Id)
}

/// Run once on the process main thread. The status item owns its menu and
/// the main run loop holds the timer until shutdown, including menu tracking.
pub fn run() {
    let pool = msg!(class(c"NSAutoreleasePool"), c"new"; Id);
    let app = msg!(class(c"NSApplication"), c"sharedApplication"; Id);
    msg!(app, c"setActivationPolicy:", isize => 1; bool);
    let owner = actions();
    let workspace = msg!(class(c"NSWorkspace"), c"sharedWorkspace"; Id);
    let center = msg!(workspace, c"notificationCenter"; Id);
    // AppKit's process-lifetime notification names. Never resume the mic
    // on wake or after switching users.
    let signals = unsafe {
        [
            NSWorkspaceWillSleepNotification,
            NSWorkspaceSessionDidResignActiveNotification,
        ]
    };
    for signal in signals {
        msg!(center, c"addObserver:selector:name:object:", Id => owner,
            Id => sel(c"interrupt:"), Id => signal, Id => NIL; ());
    }
    let bar = msg!(class(c"NSStatusBar"), c"systemStatusBar"; Id);
    let status = msg!(bar, c"statusItemWithLength:", f64 => -1.; Id);
    msg!(status, c"retain"; Id);
    let menu = msg!(class(c"NSMenu"), c"new"; Id);
    msg!(menu, c"setAutoenablesItems:", bool => false; ());
    let detail = item(menu, owner, "Loading…", NIL);
    item(menu, owner, "Hold Control-Shift-Space to dictate", NIL);
    let copy = item(menu, owner, "Copy last dictation", sel(c"copyLast:"));
    let retry = item(menu, owner, "Retry recording", sel(c"retry:"));
    let cancel = item(menu, owner, "Cancel recording", sel(c"cancelTake:"));
    let access = item(
        menu,
        owner,
        "Allow Accessibility for insertion…",
        sel(c"allowAccess:"),
    );
    item(menu, owner, "Quit Utterleaf", sel(c"quit:"));
    msg!(status, c"setMenu:", Id => menu; ());
    msg!(menu, c"release"; ());

    let mut ui = Menu {
        session: Dictation::new(Mac),
        button: msg!(status, c"button"; Id),
        detail,
        copy,
        cancel,
        retry,
        access,
        shortcut: shortcut::Registration::install(),
        shown: None,
        checked: Instant::now(),
    };
    ui.refresh();
    MENU.set(Some(ui));
    let timer = msg!(class(c"NSTimer"), c"timerWithTimeInterval:target:selector:userInfo:repeats:",
        f64 => 0.04, Id => owner, Id => sel(c"tick:"), Id => NIL, bool => true; Id);
    let main = msg!(class(c"NSRunLoop"), c"mainRunLoop"; Id);
    // Foundation exports the mode name as an immutable string.
    let modes = unsafe { NSRunLoopCommonModes };
    msg!(main, c"addTimer:forMode:", Id => timer, Id => modes; ());
    msg!(app, c"run"; ());
    msg!(timer, c"invalidate"; ());
    if let Some(menu) = MENU.take() {
        drop(menu.shortcut);
        if !menu.session.shutdown(Duration::from_secs(5)) {
            // A hung native call cannot be killed safely in-process. Skip
            // process destructors rather than unload ORT under that thread.
            unsafe { _exit(1) }
        }
    }
    msg!(bar, c"removeStatusItem:", Id => status; ());
    msg!(status, c"release"; ());
    msg!(center, c"removeObserver:", Id => owner; ());
    msg!(owner, c"release"; ());
    msg!(pool, c"drain"; ());
}
