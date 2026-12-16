//! `gentle-screen` on Windows: windows through `EnumWindows` and DWM,
//! pictures through `PrintWindow` and GDI, input through `SendInput`. The
//! process is per-monitor DPI aware, so every coordinate is physical pixels.

use std::io::Cursor;
use std::path::Path;
use std::sync::Once;
use std::time::{Duration, Instant};

use gentle_core::screen::{Button, Chord, Key, Window};
use gentle_core::screen_risk::{Act, Element, Focus, Role, assess, windows::refine_container};
use image::RgbaImage;
use windows::Win32::Foundation::{
    CloseHandle, HWND, LPARAM, POINT, RECT, RPC_E_CHANGED_MODE, STILL_ACTIVE,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HDC, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern,
    UIA_ButtonControlTypeId as UIA_BUTTON, UIA_CONTROLTYPE_ID,
    UIA_ComboBoxControlTypeId as UIA_COMBO_BOX, UIA_CustomControlTypeId as UIA_CUSTOM,
    UIA_DocumentControlTypeId as UIA_DOCUMENT, UIA_EditControlTypeId as UIA_EDIT,
    UIA_GroupControlTypeId as UIA_GROUP, UIA_HyperlinkControlTypeId as UIA_HYPERLINK,
    UIA_LegacyIAccessiblePatternId, UIA_MenuItemControlTypeId as UIA_MENU_ITEM, UIA_PATTERN_ID,
    UIA_PaneControlTypeId as UIA_PANE, UIA_SplitButtonControlTypeId as UIA_SPLIT_BUTTON,
    UIA_ValuePatternId, UIA_WindowControlTypeId as UIA_WINDOW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VkKeyScanW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetForegroundWindow,
    GetShellWindow, GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PW_RENDERFULLCONTENT,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, STATE_SYSTEM_DEFAULT, SW_RESTORE, SetForegroundWindow, ShowWindow,
    WS_EX_TOOLWINDOW, WindowFromPoint,
};
use windows::core::{BOOL, GUID, HRESULT, Interface, PWSTR};

/// The whole screen as a window: where `--screen` points live (the primary
/// monitor's pixels, as the whole-screen capture).
pub fn screen_window() -> Result<Window, String> {
    dpi_aware();
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    Ok(Window {
        id: 0,
        pid: 0,
        app: String::new(),
        title: String::new(),
        x: 0.,
        y: 0.,
        width: f64::from(width),
        height: f64::from(height),
    })
}

/// The top-level window at a point of the screen, the taskbar and the
/// desktop (Explorer) included.
pub fn window_at(x: f64, y: f64) -> Result<Window, String> {
    dpi_aware();
    let point = POINT {
        x: x as i32,
        y: y as i32,
    };
    let hwnd = unsafe { WindowFromPoint(point) };
    if hwnd.is_invalid() {
        // Nothing answers there, as on the UAC secure desktop.
        return Err("nothing on screen answers at that point".into());
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(root, Some(&mut pid)) };
    let mut rect = RECT::default();
    unsafe { GetWindowRect(root, &mut rect) }.map_err(|e| e.to_string())?;
    Ok(Window {
        id: root.0 as usize as u64,
        pid,
        app: app_name(pid).unwrap_or_default(),
        title: String::new(),
        x: f64::from(rect.left),
        y: f64::from(rect.top),
        width: f64::from(rect.right - rect.left),
        height: f64::from(rect.bottom - rect.top),
    })
}

/// How long a whole accessibility read may take: the hit, its ancestors and
/// any refinement. A hung or paused app can't hold the input back.
const READ_BUDGET: Duration = Duration::from_millis(500);

/// `Some` while `deadline` hasn't passed: checked between UIA calls, each
/// bounded by the client's timeouts.
fn in_time(deadline: Instant) -> Option<()> {
    (Instant::now() < deadline).then_some(())
}

/// What a read that couldn't finish still tells: the chain when it already
/// shows a risk, otherwise nothing (unreadable, so the click asks first).
fn unfinished(chain: Vec<Element>) -> Option<Vec<Element>> {
    assess(Act::Click(Some(chain.as_slice())))
        .is_some()
        .then_some(chain)
}

/// The accessibility element under `x`, `y` (screen pixels) and its
/// up to eight same-process ancestors, nearest first. A container hit is
/// refined to the control at the point; when that or the read can't finish
/// (out of time, or a UIA call fails), only a chain that already shows a
/// risk is kept.
pub fn element_at(w: &Window, x: f64, y: f64) -> Option<Vec<Element>> {
    let deadline = Instant::now() + READ_BUDGET;
    dpi_aware();
    let point = POINT {
        x: x as i32,
        y: y as i32,
    };
    with_automation(&CUIAutomation8, |automation| {
        // SAFETY: the client is live in this thread's COM apartment.
        let hit = unsafe { automation.ElementFromPoint(point) }.ok()?;
        in_time(deadline)?;
        if !belongs_to(&hit, w.pid)? {
            return None;
        }
        let mut chain = vec![read_element(&hit, deadline)?.0];
        // SAFETY: the client is live in this thread's COM apartment.
        let Ok(walker) = (unsafe { automation.ControlViewWalker() }) else {
            return unfinished(chain);
        };
        let mut current = hit.clone();
        let mut complete = false;
        for _ in 0..8 {
            if in_time(deadline).is_none() {
                return unfinished(chain);
            }
            let parent = match parent_element(&walker, &current) {
                Ok(Some(parent)) => parent,
                Ok(None) => {
                    complete = true;
                    break;
                }
                // A failed read may hide an ancestor's risk.
                Err(_) => return unfinished(chain),
            };
            match belongs_to(&parent, w.pid) {
                Some(true) => {}
                Some(false) => {
                    complete = true;
                    break;
                }
                None => return unfinished(chain),
            }
            let Some((element, _)) = read_element(&parent, deadline) else {
                return unfinished(chain);
            };
            chain.push(element);
            current = parent;
        }
        if chain[0].role != Role::Container {
            return Some(chain);
        }
        if !complete {
            return unfinished(chain);
        }
        refine_at(automation, hit, chain.clone(), point, w.pid, deadline)
            .or_else(|| unfinished(chain))
    })
}

fn refine_at(
    automation: &IUIAutomation,
    hit: IUIAutomationElement,
    chain: Vec<Element>,
    point: POINT,
    pid: u32,
    deadline: Instant,
) -> Option<Vec<Element>> {
    // Do not continue a slow search between UIA reads, and discard a result
    // arriving late. Synchronous UIA calls also have the client's timeouts.
    let within_budget = || in_time(deadline);
    // SAFETY: client, walker and elements live in this thread's COM apartment.
    unsafe {
        let walker = automation.RawViewWalker().ok()?;
        let chain = refine_container(
            hit,
            chain,
            [point.x, point.y],
            |parent, previous| {
                within_budget()?;
                optional_interface(|out| match previous {
                    None => (walker.vtable().GetFirstChildElement)(
                        walker.as_raw(),
                        parent.as_raw(),
                        out,
                    ),
                    Some(sibling) => (walker.vtable().GetNextSiblingElement)(
                        walker.as_raw(),
                        sibling.as_raw(),
                        out,
                    ),
                })
                .ok()
            },
            |element| {
                within_budget()?;
                if element.CurrentIsOffscreen().ok()?.as_bool() {
                    return Some(None);
                }
                within_budget()?;
                let rect = element.CurrentBoundingRectangle().ok()?;
                Some(Some([rect.left, rect.top, rect.right, rect.bottom]))
            },
            |element| {
                within_budget()?;
                if !belongs_to(element, pid)? {
                    return None;
                }
                let (read, control_type) = read_element(element, deadline)?;
                within_budget()?;
                // Document maps to TextField for ordinary risk rules, but
                // it does not identify a concrete input at this point.
                let concrete = matches!(
                    read.role,
                    Role::Button | Role::MenuItem | Role::Link | Role::TextField
                ) && control_type != UIA_DOCUMENT
                    && element.CurrentIsControlElement().ok()?.as_bool();
                Some((read, concrete))
            },
        )?;
        within_budget()?;
        Some(chain)
    }
}

/// `w`'s app's focused element and whether it is the default button.
/// `None` when it can't be read in time. Uses the client that takes the
/// 500 ms connection and transaction bounds, like `element_at`.
pub fn focused_in(w: &Window) -> Option<Focus> {
    let deadline = Instant::now() + READ_BUDGET;
    with_automation(&CUIAutomation8, |automation| {
        // SAFETY: the client is live in this thread's COM apartment.
        let current = unsafe { automation.GetFocusedElement() }.ok()?;
        in_time(deadline)?;
        if !belongs_to(&current, w.pid)? {
            return None;
        }
        let (element, _) = read_element(&current, deadline)?;
        // Optional default-button metadata must not discard a known target,
        // nor hold the read past its deadline.
        let is_default_button = in_time(deadline)
            .and_then(|()| {
                current_pattern::<IUIAutomationLegacyIAccessiblePattern>(
                    &current,
                    UIA_LegacyIAccessiblePatternId,
                )
                .ok()
                .flatten()
            })
            .filter(|_| in_time(deadline).is_some())
            // SAFETY: the pattern is live in this thread's COM apartment.
            .and_then(|legacy| unsafe { legacy.CurrentState() }.ok())
            .is_some_and(|state| state & STATE_SYSTEM_DEFAULT != 0);
        Some(Focus {
            element,
            is_default_button,
            default_button: None,
        })
    })
}

fn role(control_type: i32) -> Role {
    match UIA_CONTROLTYPE_ID(control_type) {
        UIA_BUTTON | UIA_SPLIT_BUTTON => Role::Button,
        UIA_MENU_ITEM => Role::MenuItem,
        UIA_HYPERLINK => Role::Link,
        UIA_EDIT | UIA_DOCUMENT | UIA_COMBO_BOX => Role::TextField,
        // Hit, these leave the control under the point unknown (custom-drawn,
        // or a web view whose tree isn't built yet).
        UIA_WINDOW | UIA_PANE | UIA_GROUP | UIA_CUSTOM => Role::Container,
        _ => Role::Other,
    }
}

fn belongs_to(element: &IUIAutomationElement, pid: u32) -> Option<bool> {
    // SAFETY: the element is live in this thread's COM apartment.
    let owner = unsafe { element.CurrentProcessId() }.ok()? as u32;
    Some(owner != 0 && owner == pid)
}

/// The element's role and label; `None` when a read fails or `deadline`
/// passes between its reads.
fn read_element(
    element: &IUIAutomationElement,
    deadline: Instant,
) -> Option<(Element, UIA_CONTROLTYPE_ID)> {
    in_time(deadline)?;
    // SAFETY: the element is live in this thread's COM apartment.
    let control_type = unsafe { element.CurrentControlType() }.ok()?;
    in_time(deadline)?;
    // SAFETY: the element is live in this thread's COM apartment.
    let name = unsafe { element.CurrentName() }.ok()?;
    in_time(deadline)?;
    // SAFETY: the element is live in this thread's COM apartment.
    let help = unsafe { element.CurrentHelpText() }.ok()?;
    in_time(deadline)?;
    let value =
        match current_pattern::<IUIAutomationValuePattern>(element, UIA_ValuePatternId).ok()? {
            Some(pattern) => {
                in_time(deadline)?;
                // SAFETY: the pattern is live in this thread's COM apartment.
                unsafe { pattern.CurrentValue() }.ok()?
            }
            None => Default::default(),
        };
    let parts = [
        String::try_from(name).ok()?,
        String::try_from(help).ok()?,
        String::try_from(value).ok()?,
    ];
    let label = gentle_core::screen_risk::join_label(parts.iter().map(String::as_str));
    Some((
        Element {
            role: role(control_type.0),
            label,
        },
        control_type,
    ))
}

fn parent_element(
    walker: &IUIAutomationTreeWalker,
    element: &IUIAutomationElement,
) -> windows::core::Result<Option<IUIAutomationElement>> {
    // SAFETY: both interfaces are live and GetParentElement returns an owned element or null.
    unsafe {
        optional_interface(|out| {
            (walker.vtable().GetParentElement)(walker.as_raw(), element.as_raw(), out)
        })
    }
}

fn current_pattern<T: Interface>(
    element: &IUIAutomationElement,
    id: UIA_PATTERN_ID,
) -> windows::core::Result<Option<T>> {
    // SAFETY: the element is live and GetCurrentPatternAs returns the requested interface or null.
    unsafe {
        optional_interface(|out| {
            (element.vtable().GetCurrentPatternAs)(element.as_raw(), id, &T::IID, out)
        })
    }
}

// The generated wrappers reject null results. For these lookups a successful
// null means there is no parent or pattern; a failed HRESULT is still unreadable.
/// # Safety
/// On success `call` must write an owned, valid `T` pointer or leave it null.
unsafe fn optional_interface<T: Interface>(
    call: impl FnOnce(*mut *mut std::ffi::c_void) -> HRESULT,
) -> windows::core::Result<Option<T>> {
    let mut raw = std::ptr::null_mut();
    call(&mut raw).ok()?;
    // SAFETY: a non-null success transfers ownership of a valid interface.
    Ok((!raw.is_null()).then(|| unsafe { T::from_raw(raw) }))
}

/// `read` with a UI Automation client whose connection and transaction
/// timeouts are set; `None` (unreadable) when they can't be.
fn with_automation<T>(class: &GUID, read: impl FnOnce(&IUIAutomation) -> Option<T>) -> Option<T> {
    // SAFETY: this initializes COM on the calling thread only.
    let status = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _apartment = if status == RPC_E_CHANGED_MODE {
        None // Use the thread's existing apartment without uninitializing it.
    } else {
        status.ok().ok()?;
        Some(ComApartment) // S_FALSE also increments the COM init count.
    };
    // SAFETY: COM is initialized on this thread and the class is not aggregated.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(class, None, CLSCTX_INPROC_SERVER) }.ok()?;
    // A hung or paused app can't stall a call for UIA's default seconds:
    // past half a second the call fails. Without these bounds, no read.
    let client = automation.cast::<IUIAutomation2>().ok()?;
    // SAFETY: the client is live in this thread's COM apartment.
    unsafe {
        client.SetConnectionTimeout(500).ok()?;
        client.SetTransactionTimeout(500).ok()?;
    }
    read(&automation)
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: balances successful initialization on this thread after releasing the client.
        unsafe { CoUninitialize() };
    }
}

/// Visible, titled app windows, frontmost first.
pub fn windows() -> Result<Vec<Window>, String> {
    dpi_aware();
    let mut handles: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect),
            LPARAM(&mut handles as *mut Vec<HWND> as isize),
        )
    }
    .map_err(|e| format!("couldn't list windows: {e}"))?;
    let desktop = unsafe { GetShellWindow() };
    Ok(handles
        .into_iter()
        .filter(|hwnd| *hwnd != desktop && listed(*hwnd))
        .filter_map(describe)
        .collect())
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let handles = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    handles.push(hwnd);
    true.into()
}

/// A window a person sees as an app's: shown, not cloaked (another virtual
/// desktop, a suspended UWP app), not a tool palette.
fn listed(hwnd: HWND) -> bool {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return false;
    }
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }
    let mut cloaked = 0u32;
    let read = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        )
    };
    read.is_err() || cloaked == 0
}

fn describe(hwnd: HWND) -> Option<Window> {
    let title = title(hwnd);
    if title.is_empty() {
        return None;
    }
    let bounds = bounds(hwnd)?;
    let (width, height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    Some(Window {
        id: hwnd.0 as usize as u64,
        pid,
        app: app_name(pid).unwrap_or_default(),
        title,
        x: bounds.left as f64,
        y: bounds.top as f64,
        width: width as f64,
        height: height as f64,
    })
}

fn title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let read = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..read.max(0) as usize])
}

/// The window's visible frame on screen, without the invisible resize
/// border `GetWindowRect` counts.
fn bounds(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
    }
    .or_else(|_| unsafe { GetWindowRect(hwnd, &mut rect) })
    .ok()?;
    Some(rect)
}

/// The process's executable name without `.exe`.
/// The id the desktop-control blocklist knows the window's app by: its
/// executable's stem (`consent`, `KeePassXC`).
pub fn app_id(w: &Window) -> Option<String> {
    app_name(w.pid)
}

fn app_name(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let read = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    read.ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    Some(Path::new(&path).file_stem()?.to_string_lossy().into_owned())
}

/// Physical pixels everywhere, whatever each monitor's scale; once per
/// process. Failing (already set, older Windows) leaves the default.
fn dpi_aware() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    });
}

fn hwnd(w: &Window) -> HWND {
    HWND(w.id as usize as *mut _)
}

// ── Pictures ────────────────────────────────────────────────────────────────

/// A PNG of the window as it draws itself, even when covered.
pub fn capture_window(w: &Window) -> Result<Vec<u8>, String> {
    dpi_aware();
    let hwnd = hwnd(w);
    // PrintWindow draws the whole window rect, invisible border included;
    // crop it to the frame `windows` reports.
    let mut outer = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut outer) }.map_err(|e| format!("window is gone: {e}"))?;
    let frame = bounds(hwnd).unwrap_or(outer);
    let picture = grab(
        outer.right - outer.left,
        outer.bottom - outer.top,
        |dc| unsafe { PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() },
    )?;
    let (left, top) = (
        (frame.left - outer.left).max(0),
        (frame.top - outer.top).max(0),
    );
    let width =
        ((frame.right - frame.left) as u32).min(picture.width().saturating_sub(left as u32));
    let height =
        ((frame.bottom - frame.top) as u32).min(picture.height().saturating_sub(top as u32));
    let cropped =
        image::imageops::crop_imm(&picture, left as u32, top as u32, width, height).to_image();
    png(&cropped)
}

/// A PNG of the primary monitor.
pub fn capture_screen() -> Result<Vec<u8>, String> {
    dpi_aware();
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let picture = grab(width, height, |dc| unsafe {
        let screen = GetDC(None);
        let copied = BitBlt(
            dc,
            0,
            0,
            width,
            height,
            Some(screen),
            0,
            0,
            SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(None, screen);
        copied.is_ok()
    })?;
    png(&picture)
}

/// What `draw` paints into a `width`×`height` 32-bit bitmap, as RGBA.
fn grab(width: i32, height: i32, draw: impl FnOnce(HDC) -> bool) -> Result<RgbaImage, String> {
    if width <= 0 || height <= 0 {
        return Err("nothing to capture: zero size".into());
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: rows top to bottom.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) => bitmap,
            Err(e) => {
                let _ = DeleteDC(dc);
                return Err(format!("couldn't make a bitmap: {e}"));
            }
        };
        let previous = SelectObject(dc, bitmap.into());
        let drawn = draw(dc);
        let _ = GdiFlush();
        let len = width as usize * height as usize * 4;
        let mut pixels = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
        SelectObject(dc, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        if !drawn {
            return Err("the window didn't draw itself".into());
        }
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            // GDI leaves alpha undefined.
            px[3] = 255;
        }
        RgbaImage::from_raw(width as u32, height as u32, pixels)
            .ok_or_else(|| "bad bitmap size".into())
    }
}

fn png(picture: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    picture
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("couldn't encode PNG: {e}"))?;
    Ok(out.into_inner())
}

// ── Processes ───────────────────────────────────────────────────────────────

/// The process that started `pid`.
pub fn parent(pid: u32) -> Option<u32> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = None;
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while more {
        if entry.th32ProcessID == pid {
            found = Some(entry.th32ParentProcessID);
            break;
        }
        more = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snapshot) };
    found
}

/// Whether `pid` is still running.
pub fn alive(pid: u32) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false;
    };
    let mut code = 0u32;
    let read = unsafe { GetExitCodeProcess(process, &mut code) };
    let _ = unsafe { CloseHandle(process) };
    read.is_ok() && code == STILL_ACTIVE.0 as u32
}

// ── Input ───────────────────────────────────────────────────────────────────

/// Windows needs no permission to send input.
pub fn input_ready() -> Result<(), String> {
    Ok(())
}

/// Restore the window if minimized and bring it to the foreground; input
/// is only sent once its process owns the foreground.
pub fn focus(w: &Window) -> Result<(), String> {
    dpi_aware();
    let hwnd = hwnd(w);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if !SetForegroundWindow(hwnd).as_bool() {
            // Windows only lets the foreground's thread hand it over: borrow
            // that thread's input state for the call.
            let foreground = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let current = GetCurrentThreadId();
            let attached =
                foreground != current && AttachThreadInput(current, foreground, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = AttachThreadInput(current, foreground, false);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    if pid != w.pid {
        return Err(format!("couldn't bring {} to the front", w.app));
    }
    Ok(())
}

/// Whether `w`'s app has the keyboard: the foreground window is its
/// process's. A desktop shell's bars (seelen-ui, docks) list above every
/// window without taking keys.
pub fn focused(w: &Window) -> bool {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid != 0 && pid == w.pid
}

/// Click `count` times at `x`, `y` in the window.
pub fn click(w: &Window, x: f64, y: f64, button: Button, count: u8) -> Result<(), String> {
    let (down, up) = match button {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    };
    let mut inputs = vec![move_to(w, x, y)];
    for _ in 0..count.max(1) {
        inputs.push(mouse(0, 0, 0, down));
        inputs.push(mouse(0, 0, 0, up));
    }
    send(&inputs)
}

/// Type `text` into the focused control, as Unicode key events.
/// One character at a time, with a short pause after each: sent as one
/// burst, apps such as Windows 11's Notepad drop some characters and
/// repeat others ("eeeee zzzzz").
pub fn type_text(_w: &Window, text: &str) -> Result<(), String> {
    for ch in text.chars() {
        let mut inputs = Vec::new();
        match ch {
            '\r' => continue,
            '\n' => press(&mut inputs, VK_RETURN),
            '\t' => press(&mut inputs, VK_TAB),
            _ => {
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units) {
                    inputs.push(keyboard(VIRTUAL_KEY(0), *unit, KEYEVENTF_UNICODE));
                    inputs.push(keyboard(
                        VIRTUAL_KEY(0),
                        *unit,
                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ));
                }
            }
        }
        send(&inputs)?;
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    Ok(())
}

/// Press the chord's modifiers, its key, then release in reverse.
pub fn key(_w: &Window, chord: &Chord) -> Result<(), String> {
    let (vk, needs) = virtual_key(chord.key)?;
    let m = chord.modifiers;
    let held: Vec<VIRTUAL_KEY> = [
        (m.cmd, VK_LWIN),
        (m.ctrl || needs.ctrl, VK_CONTROL),
        (m.alt || needs.alt, VK_MENU),
        (m.shift || needs.shift, VK_SHIFT),
    ]
    .into_iter()
    .filter_map(|(on, vk)| on.then_some(vk))
    .collect();
    let mut inputs = Vec::new();
    for vk in &held {
        inputs.push(key_event(*vk, false));
    }
    press(&mut inputs, vk);
    for vk in held.iter().rev() {
        inputs.push(key_event(*vk, true));
    }
    send(&inputs)
}

/// Scroll by `dy` pixels (positive is down) at `x`, `y` in the window.
pub fn scroll(w: &Window, x: f64, y: f64, dy: f64) -> Result<(), String> {
    // One wheel notch is 120 units and scrolls roughly 100 pixels.
    let delta = -(dy / 100. * 120.).round() as i32;
    send(&[
        move_to(w, x, y),
        mouse(0, 0, delta as u32, MOUSEEVENTF_WHEEL),
    ])
}

/// Modifiers a character needs on the current keyboard layout (`?` is
/// shift+/ on US).
#[derive(Default)]
struct Needs {
    shift: bool,
    ctrl: bool,
    alt: bool,
}

/// Virtual key to observe for a global shortcut on this keyboard layout.
pub(crate) fn keycode(key: Key) -> Option<i32> {
    let (vk, _) = virtual_key(key).ok()?;
    Some(i32::from(vk.0))
}

fn virtual_key(key: Key) -> Result<(VIRTUAL_KEY, Needs), String> {
    let vk = match key {
        Key::Char(ch) => {
            let mut units = [0u16; 2];
            let [unit] = ch.encode_utf16(&mut units) else {
                return Err(format!("no key types {ch}"));
            };
            let scan = unsafe { VkKeyScanW(*unit) };
            if scan == -1 {
                return Err(format!("no key types {ch} on this keyboard layout"));
            }
            let state = (scan >> 8) as u8;
            let needs = Needs {
                shift: state & 1 != 0,
                ctrl: state & 2 != 0,
                alt: state & 4 != 0,
            };
            return Ok((VIRTUAL_KEY((scan & 0xff) as u16), needs));
        }
        Key::Enter => VK_RETURN,
        Key::Tab => VK_TAB,
        Key::Escape => VK_ESCAPE,
        Key::Backspace => VK_BACK,
        Key::Delete => VK_DELETE,
        Key::Space => VK_SPACE,
        Key::Up => VK_UP,
        Key::Down => VK_DOWN,
        Key::Left => VK_LEFT,
        Key::Right => VK_RIGHT,
        Key::Home => VK_HOME,
        Key::End => VK_END,
        Key::PageUp => VK_PRIOR,
        Key::PageDown => VK_NEXT,
        Key::F(n) if (1..=12).contains(&n) => VIRTUAL_KEY(VK_F1.0 + u16::from(n) - 1),
        Key::F(n) => return Err(format!("no key F{n}")),
    };
    Ok((vk, Needs::default()))
}

/// A key down then up.
fn press(inputs: &mut Vec<INPUT>, vk: VIRTUAL_KEY) {
    inputs.push(key_event(vk, false));
    inputs.push(key_event(vk, true));
}

fn key_event(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(u32::from(vk.0), MAPVK_VK_TO_VSC) } as u16;
    let mut flags = if up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    // Navigation keys sit on the extended keypad; without the flag some
    // apps read them as the numpad's.
    if [
        VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_DELETE, VK_LWIN,
    ]
    .contains(&vk)
    {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    keyboard(vk, scan, flags)
}

fn keyboard(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

/// A move to `x`, `y` in the window, in the 0–65535 units absolute input
/// uses across the whole virtual desktop.
fn move_to(w: &Window, x: f64, y: f64) -> INPUT {
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let nx = (w.x + x - left as f64) * 65535. / (width - 1).max(1) as f64;
    let ny = (w.y + y - top as f64) * 65535. / (height - 1).max(1) as f64;
    mouse(
        nx.round() as i32,
        ny.round() as i32,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> Result<(), String> {
    dpi_aware();
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if (sent as usize) < inputs.len() {
        // UIPI drops input to a process running with higher integrity.
        return Err("Windows blocked the input (is the app running as administrator?)".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Element, Role, role, unfinished};
    use windows::Win32::UI::Accessibility::*;

    #[test]
    fn an_unfinished_read_keeps_only_a_chain_that_shows_a_risk() {
        let element = |role, label: &str| Element {
            role,
            label: label.into(),
        };
        let risky = vec![
            element(Role::Container, ""),
            element(Role::Button, "Delete account"),
        ];
        assert_eq!(unfinished(risky.clone()), Some(risky));
        // Unresolved and harmless: unreadable, so the click asks first.
        assert_eq!(unfinished(vec![element(Role::Container, "Main")]), None);
    }

    #[test]
    fn ui_automation_control_types_map_to_risk_roles() {
        for (control_type, expected) in [
            (UIA_ButtonControlTypeId.0, Role::Button),
            (UIA_SplitButtonControlTypeId.0, Role::Button),
            (UIA_MenuItemControlTypeId.0, Role::MenuItem),
            (UIA_HyperlinkControlTypeId.0, Role::Link),
            (UIA_EditControlTypeId.0, Role::TextField),
            (UIA_DocumentControlTypeId.0, Role::TextField),
            (UIA_ComboBoxControlTypeId.0, Role::TextField),
            (UIA_WindowControlTypeId.0, Role::Container),
            (UIA_PaneControlTypeId.0, Role::Container),
            (UIA_GroupControlTypeId.0, Role::Container),
            (UIA_CustomControlTypeId.0, Role::Container),
            (0, Role::Other),
        ] {
            assert_eq!(role(control_type), expected, "control type {control_type}");
        }
    }
}
