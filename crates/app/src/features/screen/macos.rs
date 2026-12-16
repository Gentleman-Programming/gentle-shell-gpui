//! `gentle-screen` on macOS: windows from the window server
//! (`CGWindowListCopyWindowInfo`), pictures from `screencapture`, input in
//! the background when it can (`macos_background.rs`), else as Quartz
//! events posted at the window's place after bringing its app forward.
//! Coordinates are points. Window titles and pictures need Screen
//! Recording permission, input needs Accessibility; both are granted to the
//! app the agent runs in (Gentle Shell), which macOS asks about once.

use crate::platform::desktop_indicator;
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, CFTypeID, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use core_graphics::window::{
    CGWindowListOption, copy_window_info, kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds,
    kCGWindowLayer, kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
    kCGWindowName, kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
};
use gentle_core::screen::{Button, Chord, Key, Window};
use gentle_core::screen_risk::{Act, Element, Focus, Role, assess};
use std::ptr;

// AXUIElementRef is an opaque Core Foundation reference; check its type ID
// before passing a dynamically typed attribute value back to an AX function.
type AXUIElementRef = CFTypeRef;
type AXError = i32;
const AX_SUCCESS: AXError = 0;
const AX_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
const AX_NO_VALUE: AXError = -25212;

#[path = "macos_background.rs"]
mod background;

pub use background::input as background;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout: f32) -> AXError;
    fn AXUIElementCopyElementAtPosition(
        application: AXUIElementRef,
        x: f32,
        y: f32,
        element: *mut AXUIElementRef,
    ) -> AXError;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> AXError;
}

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// On-screen app windows (layer 0), frontmost first, as the window server
/// orders them.
pub fn windows() -> Result<Vec<Window>, String> {
    list_windows(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        true,
    )
}

/// The accessibility element under `x`, `y` (a point of the screen, in
/// input units) and its ancestors, nearest first, when it belongs to `w`'s
/// process. `None` when it can't be read; when an ancestor can't be read,
/// only a chain that already shows a risk is kept (as on Windows), so a
/// neutral control under an unread parent reads as unreadable.
pub fn element_at(w: &Window, x: f64, y: f64) -> Option<Vec<Element>> {
    let (x, y) = (x as f32, y as f32);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (app, pid) = ax_app(w)?;
    let mut hit = ptr::null();
    // SAFETY: app is a live application element, and hit is a writable out pointer.
    let status = unsafe { AXUIElementCopyElementAtPosition(app.as_CFTypeRef(), x, y, &mut hit) };
    if status != AX_SUCCESS || hit.is_null() {
        return None;
    }
    // SAFETY: Copy returned a non-null owned reference on success.
    let mut element = unsafe { CFType::wrap_under_create_rule(hit) };
    let mut chain = Vec::new();
    const MAX_PARENTS: usize = 8;
    for depth in 0..=MAX_PARENTS {
        let Some(read) = ax_check(&element, pid).and_then(|_| ax_element(&element)) else {
            // The hit itself (nothing read), or a parent AX gave but
            // couldn't read.
            return if chain.is_empty() {
                None
            } else {
                unfinished(chain)
            };
        };
        chain.push(read);
        if depth == MAX_PARENTS {
            break;
        }
        match ax_attribute(&element, "AXParent") {
            Some(Some(parent)) => element = parent,
            // The top of the tree.
            Some(None) => break,
            // A failed read may hide an ancestor's risk.
            None => return unfinished(chain),
        }
    }
    Some(chain)
}

/// What a read that couldn't finish still tells: the chain when it already
/// shows a risk, otherwise nothing (unreadable, so the click asks first).
fn unfinished(chain: Vec<Element>) -> Option<Vec<Element>> {
    assess(Act::Click(Some(chain.as_slice())))
        .is_some()
        .then_some(chain)
}

/// `w`'s app's focused element and its window's default button, when the
/// focus is in `w`'s process. `None` when it can't be read; a failed read
/// of the default button (its window, the button, or its label) keeps
/// only a focus that already shows a risk for Return, so a neutral field
/// over an unread default button reads as unreadable. One that is absent
/// (no window, no default button) is no failure.
pub fn focused_in(w: &Window) -> Option<Focus> {
    let (app, pid) = ax_app(w)?;
    let focused = ax_attribute(&app, "AXFocusedUIElement")??;
    ax_check(&focused, pid)?;
    let element = ax_element(&focused)?;
    let Some(default) = default_button(&focused, pid) else {
        // The focused control can identify a send even without window
        // metadata: keep that risk, otherwise nothing.
        let focus = Focus {
            element,
            is_default_button: false,
            default_button: None,
        };
        return assess(Act::Return(Some(&focus))).is_some().then_some(focus);
    };
    Some(Focus {
        element,
        is_default_button: default
            .as_ref()
            .is_some_and(|(button, _)| *button == focused),
        default_button: default.map(|(_, label)| label),
    })
}

/// The default button of `focused`'s window and what it reads as:
/// `Some(None)` when there is none (no window, or no default button),
/// `None` when a read failed.
fn default_button(focused: &CFType, pid: i32) -> Option<Option<(CFType, Element)>> {
    let Some(window) = ax_attribute(focused, "AXWindow")? else {
        return Some(None);
    };
    ax_check(&window, pid)?;
    let Some(button) = ax_attribute(&window, "AXDefaultButton")? else {
        return Some(None);
    };
    ax_check(&button, pid)?;
    let label = ax_element(&button)?;
    Some(Some((button, label)))
}

fn ax_app(w: &Window) -> Option<(CFType, i32)> {
    let pid = i32::try_from(w.pid).ok()?;
    if pid == 0 {
        return None;
    }
    // SAFETY: Create accepts a process identifier by value.
    let app = unsafe { AXUIElementCreateApplication(pid) };
    if app.is_null() {
        return None;
    }
    // SAFETY: Create returned a non-null owned reference.
    let app = unsafe { CFType::wrap_under_create_rule(app) };
    ax_check(&app, pid)?;
    Some((app, pid))
}

fn ax_check(element: &CFType, pid: i32) -> Option<()> {
    // SAFETY: GetTypeID takes no arguments and returns a CF type ID.
    if element.type_of() != unsafe { AXUIElementGetTypeID() } {
        return None;
    }
    let mut owner = 0;
    // SAFETY: the type check established a live AX element; owner is writable.
    if unsafe { AXUIElementGetPid(element.as_CFTypeRef(), &mut owner) } != AX_SUCCESS
        || owner != pid
    {
        return None;
    }
    // A non-global messaging timeout applies only to the object it is set on.
    // SAFETY: element is a live AX element and 0.5 is a positive timeout in seconds.
    (unsafe { AXUIElementSetMessagingTimeout(element.as_CFTypeRef(), 0.5) } == AX_SUCCESS)
        .then_some(())
}

/// The outer option fails the whole read on errors; the inner option allows
/// attributes that are absent by design (e.g. no default button).
fn ax_attribute(element: &CFType, attribute: &str) -> Option<Option<CFType>> {
    let attribute = CFString::new(attribute);
    let mut value = ptr::null();
    // SAFETY: callers pass a checked AX element, attribute is live, and value is writable.
    let status = unsafe {
        AXUIElementCopyAttributeValue(
            element.as_CFTypeRef(),
            attribute.as_concrete_TypeRef(),
            &mut value,
        )
    };
    match status {
        // SAFETY: Copy returned a non-null owned reference on success.
        AX_SUCCESS if !value.is_null() => {
            Some(Some(unsafe { CFType::wrap_under_create_rule(value) }))
        }
        // Success without a value: the attribute has none.
        AX_SUCCESS => Some(None),
        AX_ATTRIBUTE_UNSUPPORTED | AX_NO_VALUE => Some(None),
        _ => None,
    }
}

fn ax_element(element: &CFType) -> Option<Element> {
    let ax_role = ax_attribute(element, "AXRole")??.downcast_into::<CFString>()?;
    let mut parts = Vec::new();
    for attribute in ["AXTitle", "AXDescription", "AXValue"] {
        let Some(value) = ax_attribute(element, attribute)? else {
            continue;
        };
        let Some(text) = value.downcast_into::<CFString>() else {
            if attribute == "AXValue" {
                continue;
            }
            return None;
        };
        parts.push(text.to_string());
    }
    Some(Element {
        role: role(&ax_role.to_string()),
        label: gentle_core::screen_risk::join_label(parts.iter().map(String::as_str)),
    })
}

fn role(ax_role: &str) -> Role {
    match ax_role {
        "AXButton" | "AXMenuButton" => Role::Button,
        "AXMenuItem" | "AXMenuBarItem" => Role::MenuItem,
        "AXLink" => Role::Link,
        "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField" => Role::TextField,
        // Hit, these leave the control under the point unknown (custom-drawn,
        // or a web view whose tree isn't built yet).
        "AXWindow" | "AXGroup" | "AXScrollArea" | "AXSplitGroup" | "AXWebArea" | "AXLayoutArea" => {
            Role::Container
        }
        _ => Role::Other,
    }
}

/// The whole screen as a window: where `--screen` points live, in points.
pub fn screen_window() -> Result<Window, String> {
    let bounds = core_graphics::display::CGDisplay::main().bounds();
    Ok(Window {
        id: 0,
        pid: 0,
        app: String::new(),
        title: String::new(),
        x: 0.,
        y: 0.,
        width: bounds.size.width,
        height: bounds.size.height,
    })
}

/// The window that receives a click at a point of the screen, the Dock, the
/// menu bar and the desktop included. The window server doesn't say which
/// windows let the mouse through, so the receiving app comes from the
/// accessibility hit test, which skips them; its frontmost window at the
/// point is the answer.
pub fn window_at(x: f64, y: f64) -> Result<Window, String> {
    let pid = receiver_at(x, y).ok_or(
        "couldn't tell which app takes a click there: the app at that point didn't answer, or Gentle Shell isn't allowed in System Settings › Privacy & Security › Accessibility",
    )?;
    // A pid_t, positive from `receiver_at`; windows know theirs as `u32`.
    let owner = u32::try_from(pid).map_err(|_| "the app that takes a click there is gone")?;
    let at = list_windows(kCGWindowListOptionOnScreenOnly, false)?
        .into_iter()
        .find(|w| {
            w.pid == owner
                && (w.x..w.x + w.width).contains(&x)
                && (w.y..w.y + w.height).contains(&y)
        });
    if let Some(window) = at {
        return Ok(window);
    }
    // The menu bar's window is the window server's, its menus the front
    // app's: the receiver is that app, with no window of its own there.
    use objc2_app_kit::NSRunningApplication;
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .ok_or("the app that takes a click there is gone")?;
    Ok(Window {
        id: 0,
        pid: owner,
        app: app
            .localizedName()
            .map(|name| name.to_string())
            .unwrap_or_default(),
        title: String::new(),
        x,
        y,
        width: 0.,
        height: 0.,
    })
}

/// The process whose accessibility element is at `x`, `y`: the one a click
/// there reaches. `None` when the hit test fails.
fn receiver_at(x: f64, y: f64) -> Option<i32> {
    let (x, y) = (x as f32, y as f32);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    // SAFETY: CreateSystemWide takes no arguments.
    let system = unsafe { AXUIElementCreateSystemWide() };
    if system.is_null() {
        return None;
    }
    // SAFETY: Create returned a non-null owned reference.
    let system = unsafe { CFType::wrap_under_create_rule(system) };
    // On the system-wide element this bounds every AX call of this process.
    // SAFETY: system is a live AX element and 0.5 is a positive timeout in seconds.
    if unsafe { AXUIElementSetMessagingTimeout(system.as_CFTypeRef(), 0.5) } != AX_SUCCESS {
        return None;
    }
    let mut hit = ptr::null();
    // SAFETY: system is a live AX element, and hit is a writable out pointer.
    let status = unsafe { AXUIElementCopyElementAtPosition(system.as_CFTypeRef(), x, y, &mut hit) };
    if status != AX_SUCCESS || hit.is_null() {
        return None;
    }
    // SAFETY: Copy returned a non-null owned reference on success.
    let hit = unsafe { CFType::wrap_under_create_rule(hit) };
    // SAFETY: GetTypeID takes no arguments and returns a CF type ID.
    if hit.type_of() != unsafe { AXUIElementGetTypeID() } {
        return None;
    }
    let mut pid = 0;
    // SAFETY: the type check established a live AX element; pid is writable.
    let status = unsafe { AXUIElementGetPid(hit.as_CFTypeRef(), &mut pid) };
    (status == AX_SUCCESS && pid > 0).then_some(pid)
}

/// On-screen windows, frontmost first: only apps' own (layer 0, not tiny)
/// with `apps_only`, otherwise every visible one.
fn list_windows(options: CGWindowListOption, apps_only: bool) -> Result<Vec<Window>, String> {
    let list = copy_window_info(options, kCGNullWindowID)
        .ok_or("the window server gave no window list")?;
    // SAFETY: the window list holds dictionaries.
    let list: CFArray<CFDictionary<CFString, CFType>> =
        unsafe { CFArray::wrap_under_get_rule(list.as_concrete_TypeRef()) };
    let mut windows = Vec::new();
    for info in list.iter() {
        // SAFETY: the keys are the window server's own constants.
        let key = |k| unsafe { CFString::wrap_under_get_rule(k) };
        let number = |k| {
            info.find(key(k))
                .and_then(|v| v.downcast::<CFNumber>())
                .and_then(|n| n.to_i64())
        };
        let text = |k| {
            info.find(key(k))
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        if apps_only && number(unsafe { kCGWindowLayer }) != Some(0) {
            continue;
        }
        let alpha = info
            .find(key(unsafe { kCGWindowAlpha }))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_f64());
        if alpha == Some(0.) {
            continue;
        }
        let (Some(id), Some(pid)) = (
            number(unsafe { kCGWindowNumber }),
            number(unsafe { kCGWindowOwnerPID }),
        ) else {
            continue;
        };
        // Gentle Shell's own click-through indicator is nobody's window.
        if desktop_indicator::is_overlay(number(unsafe { kCGWindowLayer }).unwrap_or(0), pid as u32)
        {
            continue;
        }
        let Some(bounds) = info
            .find(key(unsafe { kCGWindowBounds }))
            .and_then(|v| v.downcast::<CFDictionary>())
        else {
            continue;
        };
        // SAFETY: the bounds dictionary maps X, Y, Width, Height to numbers.
        let bounds: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(bounds.as_concrete_TypeRef()) };
        let field = |name: &str| {
            bounds
                .find(CFString::new(name))
                .and_then(|v| v.downcast::<CFNumber>())
                .and_then(|n| n.to_f64())
                .unwrap_or(0.)
        };
        let (width, height) = (field("Width"), field("Height"));
        // Menu-bar extras and invisible helpers come as tiny windows.
        if apps_only && (width < 40. || height < 40.) {
            continue;
        }
        windows.push(Window {
            id: id as u64,
            pid: pid as u32,
            app: text(unsafe { kCGWindowOwnerName }),
            title: text(unsafe { kCGWindowName }),
            x: field("X"),
            y: field("Y"),
            width,
            height,
        });
    }
    Ok(windows)
}

pub fn capture_window(w: &Window) -> Result<Vec<u8>, String> {
    screencapture(&["-o", &format!("-l{}", w.id)])
}

pub fn capture_screen() -> Result<Vec<u8>, String> {
    screencapture(&[])
}

/// `screencapture -x <args> <file>`: its PNG. Without Screen Recording
/// permission macOS answers with the desktop only, or nothing.
fn screencapture(args: &[&str]) -> Result<Vec<u8>, String> {
    let path = std::env::temp_dir().join(format!("gentle-screen-raw-{}.png", std::process::id()));
    let status = std::process::Command::new("/usr/sbin/screencapture")
        .arg("-x")
        .args(args)
        .arg(&path)
        .status()
        .map_err(|e| e.to_string())?;
    let png = std::fs::read(&path).ok();
    let _ = std::fs::remove_file(&path);
    match png {
        Some(png) if status.success() => Ok(png),
        _ => Err("macOS gave no picture: allow Gentle Shell in System Settings › Privacy & Security › Screen & System Audio Recording".into()),
    }
}

pub fn parent(pid: u32) -> Option<u32> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

pub fn alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` with `pid > 0` sends no signal; it only checks
    // whether the process exists and whether this user may signal it.
    let result = unsafe { kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied
}

/// Posting events needs Accessibility; asking also shows macOS's prompt.
pub fn input_ready() -> Result<(), String> {
    let options = CFDictionary::from_CFType_pairs(&[(
        CFString::new("AXTrustedCheckOptionPrompt"),
        CFBoolean::true_value(),
    )]);
    // SAFETY: a plain CF dictionary, as the call expects.
    if unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) } {
        Ok(())
    } else {
        Err("allow Gentle Shell in System Settings › Privacy & Security › Accessibility, then try again".into())
    }
}

/// The id the desktop-control blocklist knows the window's app by: its
/// bundle id (`com.apple.keychainaccess`). `None` for a process that has
/// none (a command-line tool's window).
pub fn app_id(w: &Window) -> Option<String> {
    use objc2_app_kit::NSRunningApplication;
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid as i32)?;
    Some(app.bundleIdentifier()?.to_string())
}

/// Whether `w`'s app has the keyboard: it is the active app.
pub fn focused(w: &Window) -> bool {
    use objc2_app_kit::NSRunningApplication;
    NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid as i32)
        .is_some_and(|app| app.isActive())
}

pub fn focus(w: &Window) -> Result<(), String> {
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    use std::time::Duration;

    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid as i32)
        .ok_or("the window's app is gone")?;
    // Already in front: activating again would make the next click only
    // bring its window forward in some apps.
    if app.isActive() {
        return Ok(());
    }
    #[allow(deprecated)]
    app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    // Activation is only a request. NSRunningApplication caches isActive
    // until the main run loop turns in a common mode. This CLI runs on the
    // main thread without an event loop, so run it briefly between checks.
    for _ in 0..40 {
        // SAFETY: Core Foundation supplies the default run loop mode.
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(25),
            false,
        );
        if app.isActive() {
            return Ok(());
        }
    }
    Err(super::FOCUS_FAILED.into())
}

fn source() -> Result<CGEventSource, String> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| "couldn't make an input event".to_string())
}

fn post(event: Result<CGEvent, ()>) -> Result<(), String> {
    event
        .map_err(|()| "couldn't make an input event".to_string())?
        .post(CGEventTapLocation::HID);
    std::thread::sleep(std::time::Duration::from_millis(12));
    Ok(())
}

pub fn click(w: &Window, x: f64, y: f64, button: Button, count: u8) -> Result<(), String> {
    move_to(w, x, y, button)?;
    for n in 1..=count.max(1) {
        press(w, x, y, button, n)?;
    }
    Ok(())
}

/// The pointer to `x`, `y` of `w`, and the wait before a press there. Apps
/// miss a press that comes with the pointer's arrival, or a release in the
/// same instant as the press: a person takes tens of ms. `cli` checks the
/// grant and the target after this, before the first press.
pub fn move_to(w: &Window, x: f64, y: f64, button: Button) -> Result<(), String> {
    let (_, _, which) = mouse_events(button);
    post(CGEvent::new_mouse_event(
        source()?,
        CGEventType::MouseMoved,
        CGPoint::new(w.x + x, w.y + y),
        which,
    ))?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    Ok(())
}

/// One press and its release at `x`, `y` of `w`, the `n`th of a multiple
/// click (the click state makes the second of two a double click). `cli`
/// sends the presses one by one, checking before each. Both events are
/// made before either is posted: a press always goes with its release.
pub fn press(w: &Window, x: f64, y: f64, button: Button, n: u8) -> Result<(), String> {
    let at = CGPoint::new(w.x + x, w.y + y);
    let (down, up, which) = mouse_events(button);
    let event = |kind| {
        let event = CGEvent::new_mouse_event(source()?, kind, at, which)
            .map_err(|()| "couldn't make an input event".to_string())?;
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, i64::from(n));
        Ok::<_, String>(event)
    };
    let (down, up) = (event(down)?, event(up)?);
    for event in [down, up] {
        post(Ok(event))?;
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    Ok(())
}

/// The press and release events of `button`, and the button they name.
fn mouse_events(button: Button) -> (CGEventType, CGEventType, CGMouseButton) {
    match button {
        Button::Left => (
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGMouseButton::Left,
        ),
        Button::Right => (
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGMouseButton::Right,
        ),
        Button::Middle => (
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGMouseButton::Center,
        ),
    }
}

pub fn type_text(_w: &Window, text: &str) -> Result<(), String> {
    // Each character rides on a key event of its own: apps that read keys
    // (not text) take only the first character of a longer string.
    let mut buf = [0u16; 2];
    for c in text.chars() {
        let units = c.encode_utf16(&mut buf);
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source()?, 0, down)
                .map_err(|()| "couldn't make an input event".to_string())?;
            event.set_string_from_utf16_unchecked(units);
            post(Ok(event))?;
        }
    }
    Ok(())
}

pub fn key(_w: &Window, chord: &Chord) -> Result<(), String> {
    let code = keycode(chord.key).ok_or_else(|| format!("no key for {:?} here", chord.key))?;
    let m = chord.modifiers;
    let mut flags = CGEventFlags::empty();
    let mut held: Vec<u16> = Vec::new();
    for (on, flag, key) in [
        (m.cmd, CGEventFlags::CGEventFlagCommand, 0x37),
        (m.ctrl, CGEventFlags::CGEventFlagControl, 0x3B),
        (m.alt, CGEventFlags::CGEventFlagAlternate, 0x3A),
        (m.shift, CGEventFlags::CGEventFlagShift, 0x38),
    ] {
        if on {
            flags |= flag;
            held.push(key);
            let event = CGEvent::new_keyboard_event(source()?, key, true)
                .map_err(|()| "couldn't make an input event".to_string())?;
            event.set_flags(flags);
            post(Ok(event))?;
        }
    }
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(source()?, code, down)
            .map_err(|()| "couldn't make an input event".to_string())?;
        event.set_flags(flags);
        post(Ok(event))?;
    }
    for key in held.into_iter().rev() {
        let event = CGEvent::new_keyboard_event(source()?, key, false)
            .map_err(|()| "couldn't make an input event".to_string())?;
        event.set_flags(CGEventFlags::empty());
        post(Ok(event))?;
    }
    Ok(())
}

pub fn scroll(w: &Window, x: f64, y: f64, dy: f64) -> Result<(), String> {
    point_to(w, x, y)?;
    wheel(dy)
}

/// The pointer to `x`, `y` of `w`, where a wheel event then goes: `cli`
/// checks the grant and the target between the two.
pub fn point_to(w: &Window, x: f64, y: f64) -> Result<(), String> {
    post(CGEvent::new_mouse_event(
        source()?,
        CGEventType::MouseMoved,
        CGPoint::new(w.x + x, w.y + y),
        CGMouseButton::Left,
    ))
}

/// One wheel event of `dy` points where the pointer is.
pub fn wheel(dy: f64) -> Result<(), String> {
    // Positive wheel values scroll up on macOS.
    post(CGEvent::new_scroll_event(
        source()?,
        ScrollEventUnit::PIXEL,
        1,
        -(dy.round() as i32),
        0,
        0,
    ))
}

/// The virtual key code of `key` on an ANSI keyboard.
pub(crate) fn keycode(key: Key) -> Option<u16> {
    Some(match key {
        Key::Enter => 0x24,
        Key::Tab => 0x30,
        Key::Escape => 0x35,
        Key::Backspace => 0x33,
        Key::Delete => 0x75,
        Key::Space => 0x31,
        Key::Up => 0x7E,
        Key::Down => 0x7D,
        Key::Left => 0x7B,
        Key::Right => 0x7C,
        Key::Home => 0x73,
        Key::End => 0x77,
        Key::PageUp => 0x74,
        Key::PageDown => 0x79,
        Key::F(n) => *[
            0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F,
        ]
        .get(usize::from(n).checked_sub(1)?)?,
        Key::Char(c) => match c {
            'a' => 0x00,
            's' => 0x01,
            'd' => 0x02,
            'f' => 0x03,
            'h' => 0x04,
            'g' => 0x05,
            'z' => 0x06,
            'x' => 0x07,
            'c' => 0x08,
            'v' => 0x09,
            'b' => 0x0B,
            'q' => 0x0C,
            'w' => 0x0D,
            'e' => 0x0E,
            'r' => 0x0F,
            'y' => 0x10,
            't' => 0x11,
            '1' => 0x12,
            '2' => 0x13,
            '3' => 0x14,
            '4' => 0x15,
            '6' => 0x16,
            '5' => 0x17,
            '=' => 0x18,
            '9' => 0x19,
            '7' => 0x1A,
            '-' => 0x1B,
            '8' => 0x1C,
            '0' => 0x1D,
            ']' => 0x1E,
            'o' => 0x1F,
            'u' => 0x20,
            '[' => 0x21,
            'i' => 0x22,
            'p' => 0x23,
            'l' => 0x25,
            'j' => 0x26,
            '\'' => 0x27,
            'k' => 0x28,
            ';' => 0x29,
            '\\' => 0x2A,
            ',' => 0x2B,
            '/' => 0x2C,
            'n' => 0x2D,
            'm' => 0x2E,
            '.' => 0x2F,
            '`' => 0x32,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::{Role, alive, role};

    #[test]
    fn maps_accessibility_roles_for_risk_assessment() {
        for (ax_role, expected) in [
            ("AXButton", Role::Button),
            ("AXMenuButton", Role::Button),
            ("AXMenuItem", Role::MenuItem),
            ("AXMenuBarItem", Role::MenuItem),
            ("AXLink", Role::Link),
            ("AXTextField", Role::TextField),
            ("AXTextArea", Role::TextField),
            ("AXComboBox", Role::TextField),
            ("AXSearchField", Role::TextField),
            ("AXWindow", Role::Container),
            ("AXGroup", Role::Container),
            ("AXScrollArea", Role::Container),
            ("AXSplitGroup", Role::Container),
            ("AXWebArea", Role::Container),
            ("AXLayoutArea", Role::Container),
            ("AXStaticText", Role::Other),
        ] {
            assert_eq!(role(ax_role), expected, "{ax_role}");
        }
    }

    #[test]
    fn alive_treats_current_and_other_user_process_as_alive() {
        assert!(alive(std::process::id()), "current process must be alive");
        assert!(
            alive(1),
            "PID 1 owned by another user (EPERM) must count as alive"
        );
        assert!(!alive(0), "PID 0 must not count as alive");
        assert!(!alive(u32::MAX), "overflowing PID must not count as alive");

        let mut child = std::process::Command::new("/usr/bin/true")
            .spawn()
            .expect("spawn /usr/bin/true");
        let dead_pid = child.id();
        let _ = child.wait();
        assert!(!alive(dead_pid), "reaped child PID must not be alive");
    }
}
