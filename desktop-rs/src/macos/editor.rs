//! ApplicationServices/HIServices/AXUIElement.h. Never post keyboard events
//! to the session. AXSelectedText writes only to the saved editor object.
use super::{Id, class, objc_msgSend, sel, string};
use std::ptr;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: Id) -> u8;
    static kAXTrustedCheckOptionPrompt: Id;
    fn AXUIElementCreateSystemWide() -> Id;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementGetPid(element: Id, pid: *mut i32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Id, name: Id, value: *mut Id) -> i32;
    fn AXUIElementSetAttributeValue(element: Id, name: Id, value: Id) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Id, seconds: f32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFEqual(left: Id, right: Id) -> u8;
    fn CFGetTypeID(object: Id) -> usize;
    fn CFRelease(object: Id);
}

pub fn trusted() -> bool {
    // No prompt or side effects.
    unsafe { AXIsProcessTrusted() != 0 }
}

pub fn request_access() {
    // NSDictionary and NSNumber bridge to the CF types in Apple's AX API.
    let yes = msg!(class(c"NSNumber"), c"numberWithBool:", bool => true; Id);
    // Apple exports this immutable CFString for the lifetime of the process.
    let key = unsafe { kAXTrustedCheckOptionPrompt };
    let options =
        msg!(class(c"NSDictionary"), c"dictionaryWithObject:forKey:", Id => yes, Id => key; Id);
    // The autoreleased options dictionary is alive until this action returns.
    unsafe {
        AXIsProcessTrustedWithOptions(options);
    }
}

struct Owned(Id);

impl Drop for Owned {
    fn drop(&mut self) {
        // Only successful Create and Copy results enter Owned.
        unsafe { CFRelease(self.0) };
    }
}

impl Owned {
    fn attribute(&self, name: &str) -> Result<Self, i32> {
        let mut value = ptr::null_mut();
        // The system returns a retained CF object on success.
        let result = unsafe { AXUIElementCopyAttributeValue(self.0, string(name).0, &mut value) };
        if result == 0 && !value.is_null() {
            Ok(Self(value))
        } else {
            Err(result)
        }
    }
}

pub struct Target {
    app: Id,
    field: Owned,
}

impl Drop for Target {
    fn drop(&mut self) {
        msg!(self.app, c"release"; ());
    }
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        msg!(self.app, c"isEqual:", Id => other.app; bool)
            // Both retained AX elements remain live for this comparison.
            && unsafe { CFEqual(self.field.0, other.field.0) != 0 }
    }
}

pub fn frontmost() -> Id {
    let ws = msg!(class(c"NSWorkspace"), c"sharedWorkspace"; Id);
    msg!(ws, c"frontmostApplication"; Id)
}

impl Target {
    pub fn focused(app: Id) -> Option<Self> {
        if app.is_null() || !trusted() {
            return None;
        }
        let pid = msg!(app, c"processIdentifier"; i32);
        if pid <= 0 || pid as u32 == std::process::id() {
            return None;
        }
        // A successful Create supplies one reference. Check the returned
        // attribute's CF type before passing it to any AX element functions.
        let system = unsafe { AXUIElementCreateSystemWide() };
        if system.is_null() {
            return None;
        }
        let system = Owned(system);
        // Setting the system-wide timeout bounds messaging to unresponsive apps.
        if unsafe { AXUIElementSetMessagingTimeout(system.0, 0.25) } != 0 {
            return None;
        }
        let field = system.attribute("AXFocusedUIElement").ok()?;
        let mut owner = 0;
        // Only accept an AX element in the process we captured at key-down.
        unsafe {
            if CFGetTypeID(field.0) != AXUIElementGetTypeID()
                || AXUIElementGetPid(field.0, &mut owner) != 0
                || owner != pid
            {
                return None;
            }
            let role = field.attribute("AXRole").ok()?;
            if CFEqual(role.0, string("AXTextField").0) == 0
                && CFEqual(role.0, string("AXTextArea").0) == 0
            {
                return None;
            }
            match field.attribute("AXSubrole") {
                Ok(role) if CFEqual(role.0, string("AXSecureTextField").0) != 0 => return None,
                Ok(_) | Err(-25205 | -25212) => (), // unsupported or absent
                Err(_) => return None,
            }
        }
        Some(Self {
            app: msg!(app, c"retain"; Id),
            field,
        })
    }

    pub fn insert(&self, text: &str) -> bool {
        if msg!(self.app, c"isTerminated"; bool)
            || !msg!(self.app, c"isEqual:", Id => frontmost(); bool)
        {
            return false;
        }
        // Both strings and the original field remain alive across this single
        // write. Never retry an ambiguous AX error or redirect to a new field.
        unsafe {
            AXUIElementSetAttributeValue(self.field.0, string("AXSelectedText").0, string(text).0)
                == 0
        }
    }
}
