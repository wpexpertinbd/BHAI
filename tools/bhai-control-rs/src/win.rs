//! Windows: UI Automation for the element tree and the actions (Invoke, Toggle, SelectionItem, ExpandCollapse,
//! Value, LegacyIAccessible), SendInput for keys and typing (KEYEVENTF_UNICODE: any script, Bangla too), PrintWindow
//! for window pictures. An app is a program file (`notepad.exe`); its front window is its top-most visible window.
//!
//! Refused here, whatever BHAI's core says: password managers and money apps (class.rs), windows of a process that
//! runs with a higher integrity level than this helper (an app "run as administrator": Windows' UIPI blocks other
//! apps' input to it anyway), and anything while the secure desktop (UAC prompt, Ctrl+Alt+Del screen) is showing.
//! Element roles are reported with the macOS names (AXButton, AXTextField…) so BHAI's core needs no second table.

use crate::class::{self, Class};
use crate::proto::{self, Combo, Found, Key, Mod, Res, Snap};
use crate::{AppInfo, Backend};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::core::{Interface, BOOL, BSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL, TOKEN_QUERY};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, FindWindowExW, GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SetCursorPos, SetForegroundWindow, ShowWindow,
    WindowFromPoint, GA_ROOT, GUITHREADINFO, GWL_EXSTYLE, SW_RESTORE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// Shell windows that are never "an app's window" (taskbar, desktop, system flyouts).
const SHELL_CLASSES: &[&str] = &[
    "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Progman", "WorkerW", "NotifyIconOverflowWindow", "Windows.UI.Core.CoreWindow",
    "TopLevelWindowForOverflowXamlIsland", "XamlExplorerHostIslandWindow", "ForegroundStaging", "MultitaskingViewFrame",
    "TaskListThumbnailWnd", "Xaml_WindowedPopupClass",
];

#[derive(Clone)]
pub struct El(IUIAutomationElement);

pub struct WinApp {
    id: String,
    name: String,
    path: String,
    pids: Vec<u32>,
    /// The app's top-level windows, front-most first.
    windows: Vec<HWND>,
}

pub struct Win {
    uia: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    exe_cache: RefCell<HashMap<u32, String>>,
}

// ---------------------------------------------------------------- small Win32 helpers

fn wide_str(buf: &[u16], n: i32) -> String {
    String::from_utf16_lossy(&buf[..(n.max(0) as usize).min(buf.len())])
}

fn window_text(h: HWND) -> String {
    let mut b = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    wide_str(&b, n)
}

fn class_name(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut b) };
    wide_str(&b, n)
}

fn window_pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

fn window_rect(h: HWND) -> Option<[f64; 4]> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.ok()?;
    Some([r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64])
}

fn cloaked(h: HWND) -> bool {
    let mut v: u32 = 0;
    unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut u32 as *mut _, 4) }.is_ok() && v != 0
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase()
}

/// "calculatorapp.exe" → "Calculatorapp"
fn pretty(id: &str) -> String {
    let stem = id.strip_suffix(".exe").unwrap_or(id);
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The integrity level (RID) of a process token; None = cannot tell.
fn integrity(process: HANDLE) -> Option<u32> {
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut tok).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(tok, TokenIntegrityLevel, None, 0, &mut len);
        let mut buf = vec![0u8; len.max(64) as usize];
        let ok = GetTokenInformation(tok, TokenIntegrityLevel, Some(buf.as_mut_ptr() as *mut _), buf.len() as u32, &mut len).is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return None;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, (count - 1) as u32))
    }
}

/// Does this process run above this helper (e.g. "run as administrator")? Unknown counts as above.
fn runs_higher(pid: u32) -> bool {
    let mine = integrity(unsafe { GetCurrentProcess() }).unwrap_or(0x2000);
    let theirs = unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let v = integrity(h);
                let _ = CloseHandle(h);
                v
            }
            Err(_) => None,
        }
    };
    theirs.is_none_or(|t| t > mine)
}

/// Is the normal desktop the one taking input? (Not while a UAC prompt or the Ctrl+Alt+Del screen shows.)
fn normal_desktop() -> bool {
    unsafe {
        let Ok(d) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else { return false };
        let mut buf = [0u16; 64];
        let mut need = 0u32;
        let ok = GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(buf.as_mut_ptr() as *mut _), (buf.len() * 2) as u32, Some(&mut need)).is_ok();
        let _ = CloseDesktop(d);
        let name = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string();
        ok && name.eq_ignore_ascii_case("Default")
    }
}

fn need_desktop() -> Res<()> {
    if normal_desktop() {
        Ok(())
    } else {
        Err("refused: the secure desktop (a Windows sign-in or administrator prompt) is showing".into())
    }
}

// ---------------------------------------------------------------- input

fn send(inputs: &[INPUT]) -> Res<()> {
    let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if n as usize != inputs.len() {
        return Err("the key press was blocked by Windows".into());
    }
    Ok(())
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn mouse_input(flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// A virtual key press (down + up), with the extended flag for the navigation keys.
fn vk_press(vk: u16) -> Res<()> {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let ext = if matches!(vk, 0x21..=0x28 | 0x2D | 0x2E) { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    send(&[key_input(vk, scan, ext), key_input(vk, scan, ext | KEYEVENTF_KEYUP)])
}

fn named_vk(n: &str) -> Option<u16> {
    Some(match n {
        "return" | "enter" => 0x0D,
        "tab" => 0x09,
        "space" => 0x20,
        "delete" | "backspace" => 0x08,
        "forwarddelete" => 0x2E,
        "escape" | "esc" => 0x1B,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        f if f.starts_with('f') => 0x70 + f[1..].parse::<u16>().ok().filter(|n| (1..=12).contains(n))? - 1,
        _ => return None,
    })
}

// ---------------------------------------------------------------- roles

const LEAF: &[i32] = &[50000, 50002, 50003, 50004, 50005, 50011, 50013, 50015, 50016, 50020, 50031, 50006, 50012, 50038];

/// The macOS role name for a UI Automation control type (parent type for menu items in a menu bar).
fn ax_role(ct: i32, parent_ct: i32) -> Option<&'static str> {
    Some(match ct {
        50000 | 50035 => "AXButton",
        50031 => "AXMenuButton",
        50002 => "AXCheckBox",
        50013 => "AXRadioButton",
        50003 => "AXComboBox",
        50004 => "AXTextField",
        50030 => "AXTextArea",
        50005 => "AXLink",
        50011 if parent_ct == 50010 => "AXMenuBarItem",
        50011 => "AXMenuItem",
        50019 => "AXTab",
        50007 | 50024 | 50029 => "AXRow",
        50020 => "AXStaticText",
        50015 => "AXSlider",
        50016 => "AXIncrementor",
        _ => return None,
    })
}

fn bstr(r: windows::core::Result<BSTR>) -> String {
    r.map(|b| b.to_string()).unwrap_or_default().trim().to_string()
}

fn pattern<T: Interface>(e: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
    unsafe { e.GetCurrentPattern(id) }.ok().and_then(|u| u.cast::<T>().ok())
}

fn el_rect(e: &IUIAutomationElement) -> [f64; 4] {
    unsafe { e.CurrentBoundingRectangle() }
        .map(|r| [r.left as f64, r.top as f64, (r.right - r.left).max(0) as f64, (r.bottom - r.top).max(0) as f64])
        .unwrap_or([0.0; 4])
}

fn is_password(e: &IUIAutomationElement) -> bool {
    unsafe { e.CurrentIsPassword() }.map(|b| b.as_bool()).unwrap_or(false)
}

fn ct_of(e: &IUIAutomationElement) -> i32 {
    unsafe { e.CurrentControlType() }.map(|c| c.0).unwrap_or(0)
}

/// Value of an editable field (never a password field's).
fn edit_value(e: &IUIAutomationElement) -> Option<String> {
    let v: IUIAutomationValuePattern = pattern(e, UIA_ValuePatternId)?;
    let s = bstr(unsafe { v.CurrentValue() });
    (!s.is_empty()).then(|| proto::cut(&s, 200))
}

fn writable_value(e: &IUIAutomationElement) -> Option<IUIAutomationValuePattern> {
    let v: IUIAutomationValuePattern = pattern(e, UIA_ValuePatternId)?;
    (!unsafe { v.CurrentIsReadOnly() }.map(|b| b.as_bool()).unwrap_or(true)).then_some(v)
}

fn selected(e: &IUIAutomationElement) -> Option<bool> {
    let s: IUIAutomationSelectionItemPattern = pattern(e, UIA_SelectionItemPatternId)?;
    unsafe { s.CurrentIsSelected() }.ok().map(|b| b.as_bool())
}

// ---------------------------------------------------------------- walk

struct Walk<'a> {
    w: &'a Win,
    pids: Vec<u32>,
    max: usize,
    menus: bool,
    deadline: Instant,
    found: Vec<Found<El>>,
    context: Vec<String>,
    visited: usize,
    truncated: bool,
    win: [f64; 4],
}

impl Walk<'_> {
    fn full(&mut self) -> bool {
        if self.found.len() >= self.max || self.visited >= 30_000 || Instant::now() > self.deadline {
            self.truncated = true;
        }
        self.truncated
    }

    /// Elements of this window's process, of the app's other processes, and of its embedded web views.
    fn ours(&self, e: &IUIAutomationElement) -> bool {
        let pid = unsafe { e.CurrentProcessId() }.unwrap_or(0) as u32;
        self.pids.contains(&pid) || self.w.exe(pid) == "msedgewebview2.exe"
    }

    fn label(&self, e: &IUIAutomationElement, ct: i32) -> String {
        let n = bstr(unsafe { e.CurrentName() });
        if !n.is_empty() {
            return n;
        }
        if let Ok(l) = unsafe { e.CurrentLabeledBy() } {
            let t = bstr(unsafe { l.CurrentName() });
            if !t.is_empty() {
                return t;
            }
        }
        let h = bstr(unsafe { e.CurrentHelpText() });
        if !h.is_empty() {
            return h;
        }
        // A control (or row) without a name: the first text a level down.
        if ax_role(ct, 0).is_some() && ct != 50020 {
            let mut c = unsafe { self.w.walker.GetFirstChildElement(e) }.ok();
            let mut k = 0;
            while let Some(x) = c {
                if k >= 8 {
                    break;
                }
                if matches!(ct_of(&x), 50020 | 50006) && !is_password(&x) {
                    let t = bstr(unsafe { x.CurrentName() });
                    if !t.is_empty() {
                        return t;
                    }
                }
                c = unsafe { self.w.walker.GetNextSiblingElement(&x) }.ok();
                k += 1;
            }
        }
        String::new()
    }

    fn add(&mut self, e: &IUIAutomationElement, role: &str, subrole: &str, title: &str, parent: &str, frame: [f64; 4], value: Option<String>, secure: bool) {
        let enabled = unsafe { e.CurrentIsEnabled() }.map(|b| b.as_bool()).unwrap_or(true);
        let focused = unsafe { e.CurrentHasKeyboardFocus() }.map(|b| b.as_bool()).unwrap_or(false);
        self.found.push(Found {
            el: El(e.clone()),
            role: role.into(),
            subrole: subrole.into(),
            title: proto::cut(title, 200),
            value: if secure { None } else { value },
            enabled,
            focused,
            frame,
            secure,
            fp: proto::fingerprint(role, subrole, title, parent),
        });
    }

    fn walk(&mut self, e: &IUIAutomationElement, depth: usize, parent: &str, parent_ct: i32, row: Option<&str>, modal: bool) {
        if depth > 40 || self.full() {
            return;
        }
        self.visited += 1;
        if !self.ours(e) {
            return;
        }
        let ct = ct_of(e);
        // Scrolling is mac_scroll's job; pictures and progress bars say nothing to act on.
        if matches!(ct, 50014 | 50027 | 50022) {
            return;
        }
        // The menu bar only with --menus (as on macOS, where menus are not in the window); never the system menu.
        if ct == 50010 {
            let name = bstr(unsafe { e.CurrentName() });
            if !self.menus || name.eq_ignore_ascii_case("System Menu Bar") || parent_ct == 50037 {
                return;
            }
        }
        let frame = el_rect(e);
        if frame[2] > 0.0 && frame[3] > 0.0 && self.win[2] > 0.0 && !proto::intersects(frame, self.win, 4.0) {
            return;
        }
        let secure = is_password(e);
        let mut mine = parent.to_string();
        let mut title = String::new();
        // A document is a text area only when it can be written (an editor); a read-only one (a web page) is a
        // container whose parts are listed.
        let mut role = ax_role(ct, parent_ct);
        let editable_doc = ct == 50030 && writable_value(e).is_some();
        if ct == 50030 && !editable_doc {
            role = None;
        }
        if let Some(r) = role {
            title = self.label(e, ct);
            let (role_s, subrole) = if secure { ("AXTextField", "AXSecureTextField") } else { (r, "") };
            let useful = match r {
                "AXStaticText" => !title.is_empty() && row.is_none(),
                "AXRow" => !title.is_empty(),
                "AXTextField" => !(row.is_some_and(|rw| !secure && !title.is_empty() && rw.contains(&title))),
                _ => !(title.is_empty() && (frame[2] == 0.0 || frame[3] == 0.0)),
            };
            if useful {
                let value = if secure {
                    None
                } else {
                    match r {
                        "AXTextField" | "AXTextArea" | "AXComboBox" => edit_value(e),
                        "AXCheckBox" => pattern::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId)
                            .and_then(|t| unsafe { t.CurrentToggleState() }.ok())
                            .map(|s| if s == ToggleState_On { "1".into() } else { "0".into() }),
                        "AXRadioButton" | "AXTab" => selected(e).map(|b| if b { "1".into() } else { "0".into() }),
                        "AXSlider" => pattern::<IUIAutomationRangeValuePattern>(e, UIA_RangeValuePatternId)
                            .and_then(|v| unsafe { v.CurrentValue() }.ok())
                            .map(|v| format!("{v}")),
                        _ => None,
                    }
                };
                self.add(e, role_s, subrole, &title, parent, frame, value, secure);
            }
            // Context: the selected rows and tabs, and the words of a dialog.
            match r {
                "AXRow" if selected(e) == Some(true) => self.context.push(format!("S|AXRow|{}", proto::cut(&title, 120))),
                "AXTab" if selected(e) == Some(true) => self.context.push(format!("S|AXTab|{}", proto::cut(&title, 120))),
                "AXStaticText" if modal && useful => self.context.push(format!("T|{}", proto::cut(&title, 120))),
                _ => {}
            }
        } else {
            let n = bstr(unsafe { e.CurrentName() });
            if !n.is_empty() {
                mine = n;
            }
        }
        if LEAF.contains(&ct) || editable_doc {
            return;
        }
        if !title.is_empty() {
            mine = title.clone();
        }
        let in_row = if role == Some("AXRow") { Some(title.as_str()) } else { row };
        let in_row = in_row.map(str::to_string);
        let mut c = unsafe { self.w.walker.GetFirstChildElement(e) }.ok();
        while let Some(x) = c {
            if self.full() {
                return;
            }
            self.walk(&x, depth + 1, &mine, ct, in_row.as_deref(), modal);
            c = unsafe { self.w.walker.GetNextSiblingElement(&x) }.ok();
        }
    }
}

// ---------------------------------------------------------------- the backend

struct Enum {
    list: Vec<HWND>,
}

unsafe extern "system" fn enum_cb(h: HWND, l: LPARAM) -> BOOL {
    let e = &mut *(l.0 as *mut Enum);
    e.list.push(h);
    BOOL(1)
}

impl Win {
    pub fn new() -> Res<Self> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(|_| "UI Automation is not available".to_string())?;
            // An app that does not answer (e.g. a button that opened a modal dialog) must not hold the helper.
            if let Ok(u2) = uia.cast::<IUIAutomation2>() {
                let _ = u2.SetConnectionTimeout(2000);
                let _ = u2.SetTransactionTimeout(3000);
            }
            let walker = uia.ControlViewWalker().map_err(|_| "UI Automation is not available".to_string())?;
            Ok(Win { uia, walker, exe_cache: RefCell::new(HashMap::new()) })
        }
    }

    fn exe(&self, pid: u32) -> String {
        if let Some(s) = self.exe_cache.borrow().get(&pid) {
            return s.clone();
        }
        let s = exe_path(pid).map(|p| file_name(&p)).unwrap_or_default();
        self.exe_cache.borrow_mut().insert(pid, s.clone());
        s
    }

    /// The process a top-level window belongs to, for the user: a Store app's frame window (ApplicationFrameHost)
    /// is the app inside it.
    fn window_owner(&self, h: HWND) -> u32 {
        let pid = window_pid(h);
        if class_name(h) == "ApplicationFrameWindow" {
            if let Ok(core) = unsafe { FindWindowExW(Some(h), None, windows::core::w!("Windows.UI.Core.CoreWindow"), None) } {
                let p = window_pid(core);
                if p != 0 {
                    return p;
                }
            }
        }
        pid
    }

    /// Visible app windows, front-most first: (window, owner pid, id).
    fn app_windows(&self) -> Vec<(HWND, u32, String)> {
        let mut e = Enum { list: Vec::new() };
        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM(&mut e as *mut Enum as isize));
        }
        let me = std::process::id();
        let mut out = Vec::new();
        for h in e.list {
            unsafe {
                if !IsWindowVisible(h).as_bool() || cloaked(h) {
                    continue;
                }
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
                    continue;
                }
                if ex & WS_EX_NOACTIVATE.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
                    continue;
                }
            }
            if SHELL_CLASSES.contains(&class_name(h).as_str()) {
                continue;
            }
            let Some(r) = window_rect(h) else { continue };
            if (r[2] < 40.0 || r[3] < 40.0) && window_text(h).is_empty() {
                continue;
            }
            let pid = self.window_owner(h);
            if pid == 0 || pid == me {
                continue;
            }
            let id = self.exe(pid);
            if id.is_empty() {
                continue;
            }
            out.push((h, pid, id));
        }
        out
    }

    fn app_of_window(&self, h: HWND) -> String {
        let root = unsafe { GetAncestor(h, GA_ROOT) };
        let root = if root.0.is_null() { h } else { root };
        self.exe(self.window_owner(root))
    }

    fn front(&self, app: &WinApp) -> Res<HWND> {
        // Not minimised first; else the top one.
        let w = app.windows.iter().find(|h| !unsafe { IsIconic(**h) }.as_bool()).or(app.windows.first());
        w.copied().filter(|h| unsafe { IsWindow(Some(*h)) }.as_bool()).ok_or_else(|| "no window: the app has no open window".to_string())
    }

    fn pids_for(&self, app: &WinApp, h: HWND) -> Vec<u32> {
        let mut p = app.pids.clone();
        let own = window_pid(h);
        if !p.contains(&own) {
            p.push(own);
        }
        p
    }

    /// The element with the keyboard: the system's focus while the app is in front; else the window that has the
    /// keyboard inside the app's own thread (classic fields, editors), so a look from behind BHAI still knows.
    fn focus_in(&self, app: &WinApp) -> Option<IUIAutomationElement> {
        let h = self.front(app).ok()?;
        if self.front_is(app) {
            let f = unsafe { self.uia.GetFocusedElement() }.ok()?;
            let pid = unsafe { f.CurrentProcessId() }.unwrap_or(0) as u32;
            let pids = self.pids_for(app, h);
            return (pids.contains(&pid) || self.exe(pid) == "msedgewebview2.exe").then_some(f);
        }
        unsafe {
            let tid = GetWindowThreadProcessId(h, None);
            let mut gi = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            GetGUIThreadInfo(tid, &mut gi).ok()?;
            if gi.hwndFocus.0.is_null() {
                return None;
            }
            self.uia.ElementFromHandle(gi.hwndFocus).ok()
        }
    }

    fn point_owned(&self, app: &WinApp, x: f64, y: f64, window: Option<u64>) -> Res<()> {
        let h = unsafe { WindowFromPoint(POINT { x: x.round() as i32, y: y.round() as i32 }) };
        if h.0.is_null() {
            return Err("outside: that spot is not in one of this app's windows".into());
        }
        let root = unsafe { GetAncestor(h, GA_ROOT) };
        let root = if root.0.is_null() { h } else { root };
        if self.app_of_window(root) != app.id {
            return Err("covered: another app's window is over that spot".into());
        }
        if let Some(w) = window {
            if root.0 as usize as u64 != w {
                return Err(proto::CHANGED.into());
            }
        }
        Ok(())
    }

    fn capture(&self, h: HWND, r: [f64; 4]) -> Res<(u32, u32, Vec<u8>)> {
        let (w, hgt) = (r[2] as i32, r[3] as i32);
        if w <= 0 || hgt <= 0 || w > 16384 || hgt > 16384 {
            return Err("no window: the app has no window on screen".into());
        }
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -hgt,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            let Ok(bmp) = bmp else {
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                return Err("the picture could not be taken".into());
            };
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            // PW_RENDERFULLCONTENT (2): also windows drawn by the GPU (browsers, WinUI).
            let mut ok = PrintWindow(h, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
            let n = (w * hgt * 4) as usize;
            let px = std::slice::from_raw_parts(bits as *const u8, n);
            if ok && px.chunks(4).all(|c| c[0] == 0 && c[1] == 0 && c[2] == 0) {
                ok = false;
            }
            if !ok {
                // Fallback: what the screen shows there (the window is in front, see `shot`).
                ok = BitBlt(mem, 0, 0, w, hgt, Some(screen), r[0] as i32, r[1] as i32, SRCCOPY).is_ok();
            }
            let mut rgba = Vec::with_capacity(n);
            if ok {
                let px = std::slice::from_raw_parts(bits as *const u8, n);
                for c in px.chunks(4) {
                    rgba.extend_from_slice(&[c[2], c[1], c[0], 255]);
                }
            }
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            if !ok {
                return Err("the picture could not be taken".into());
            }
            Ok((w as u32, hgt as u32, rgba))
        }
    }
}

impl Backend for Win {
    type El = El;
    type App = WinApp;

    fn status(&self) -> Value {
        let desk = normal_desktop();
        json!({"accessibility": true, "screen": true, "os": "windows", "session": "windows",
               "note": if desk { "" } else { "A Windows sign-in or administrator prompt is showing." }})
    }

    fn idle(&self) -> Option<f64> {
        use windows::Win32::System::SystemInformation::GetTickCount;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if !unsafe { GetLastInputInfo(&mut li) }.as_bool() {
            return None;
        }
        // Both are 32-bit millisecond counters: wrapping_sub stays right across the 49-day wrap.
        Some(unsafe { GetTickCount() }.wrapping_sub(li.dwTime) as f64 / 1000.0)
    }

    fn apps(&self) -> Res<Vec<AppInfo>> {
        let fg = unsafe { GetForegroundWindow() };
        let front = if fg.0.is_null() { String::new() } else { self.app_of_window(fg) };
        let mut seen: Vec<AppInfo> = Vec::new();
        for (_, pid, id) in self.app_windows() {
            if seen.iter().any(|a| a.id == id) {
                continue;
            }
            let path = exe_path(pid).unwrap_or_default();
            let name = pretty(&id);
            let c = class::classify_windows(&id, &name);
            let refused = c == Class::Refused || class::refused_anywhere(&path, "");
            seen.push(AppInfo { frontmost: id == front, name, id, pid: pid as i64, refused });
        }
        Ok(seen)
    }

    fn find_app(&self, id: &str) -> Res<WinApp> {
        let want = id.trim().to_lowercase();
        if want.is_empty() || class::classify_windows(&want, "") == Class::Refused {
            return Err("refused".into());
        }
        need_desktop()?;
        let mut app = WinApp { id: want.clone(), name: pretty(&want), path: String::new(), pids: Vec::new(), windows: Vec::new() };
        for (h, pid, wid) in self.app_windows() {
            if wid == want {
                app.windows.push(h);
                if !app.pids.contains(&pid) {
                    app.pids.push(pid);
                }
            }
        }
        if app.windows.is_empty() {
            return Err(format!("not running: {id}"));
        }
        app.path = exe_path(app.pids[0]).unwrap_or_default();
        if class::refused_anywhere(&app.path, &app.name) {
            return Err("refused".into());
        }
        if app.pids.iter().any(|p| runs_higher(*p)) {
            return Err("refused: the app runs as administrator, and Windows does not let other apps read or control it".into());
        }
        Ok(app)
    }

    fn app_name(&self, app: &WinApp) -> String {
        app.name.clone()
    }
    fn app_pid(&self, app: &WinApp) -> i64 {
        app.pids.first().copied().unwrap_or(0) as i64
    }
    fn app_class(&self, app: &WinApp) -> Class {
        class::classify_windows(&app.id, &app.name).max(class::classify_windows(&app.path, ""))
    }

    fn snapshot(&self, app: &WinApp, max: usize, menus: bool) -> Res<Snap<El>> {
        let h = self.front(app)?;
        let root = unsafe { self.uia.ElementFromHandle(h) }.map_err(|_| "no window: the app's window cannot be read".to_string())?;
        let frame = window_rect(h).unwrap_or([0.0; 4]);
        let cls = class_name(h);
        let modal = cls == "#32770"
            || pattern::<IUIAutomationWindowPattern>(&root, UIA_WindowPatternId).and_then(|p| unsafe { p.CurrentIsModal() }.ok()).is_some_and(|b| b.as_bool());
        let mut w = Walk {
            w: self,
            pids: self.pids_for(app, h),
            max,
            menus,
            deadline: Instant::now() + Duration::from_secs(6),
            found: Vec::new(),
            context: Vec::new(),
            visited: 0,
            truncated: false,
            win: if frame[2] > 0.0 { frame } else { [0.0; 4] },
        };
        w.walk(&root, 0, "", 0, None, modal);
        let mut found = w.found;
        // From behind BHAI the elements do not say they have the keyboard: mark the one that has it in the app.
        if let Some(f) = self.focus_in(app) {
            for e in found.iter_mut() {
                if self.same(&e.el, &El(f.clone())) {
                    e.focused = true;
                }
            }
        }
        Ok(Snap {
            found,
            context: w.context,
            truncated: w.truncated,
            title: window_text(h),
            frame,
            number: h.0 as usize as u64,
            kind: cls,
            document: String::new(),
        })
    }

    fn focused(&self, app: &WinApp) -> Option<El> {
        self.focus_in(app).map(El)
    }

    fn same(&self, a: &El, b: &El) -> bool {
        unsafe { self.uia.CompareElements(&a.0, &b.0) }.map(|x| x.as_bool()).unwrap_or(false)
    }

    fn secure(&self, e: &El) -> bool {
        is_password(&e.0)
    }

    fn has_focus(&self, e: &El) -> bool {
        unsafe { e.0.CurrentHasKeyboardFocus() }.map(|b| b.as_bool()).unwrap_or(false)
    }

    fn describe(&self, e: &El, window: [f64; 4]) -> String {
        let ct = ct_of(&e.0);
        let role = match ax_role(ct, 0) {
            Some(r) => r.to_string(),
            None => format!("UIA{ct}"),
        };
        let label = if is_password(&e.0) { String::new() } else { bstr(unsafe { e.0.CurrentName() }) };
        proto::unlisted_focus(&role, "", &label, el_rect(&e.0), window)
    }

    fn front_is(&self, app: &WinApp) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        !fg.0.is_null() && self.app_of_window(fg) == app.id
    }

    fn bring_to_front(&self, app: &WinApp) -> Res<()> {
        if self.front_is(app) {
            return Ok(());
        }
        let h = self.front(app)?;
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            if !SetForegroundWindow(h).as_bool() {
                // Windows may refuse to hand over the front: join the input of the front window's thread once.
                let fg = GetForegroundWindow();
                let (me, them) = (GetCurrentThreadId(), GetWindowThreadProcessId(fg, None));
                if them != 0 && them != me {
                    let _ = AttachThreadInput(me, them, true);
                    let _ = BringWindowToTop(h);
                    let _ = SetForegroundWindow(h);
                    let _ = AttachThreadInput(me, them, false);
                }
            }
        }
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if self.front_is(app) {
                std::thread::sleep(Duration::from_millis(150));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("could not bring the app to the front".into())
    }

    fn press(&self, app: &WinApp, f: &Found<El>) -> Res<String> {
        let e = &f.el.0;
        let timeout = |r: windows::core::Result<()>, did: &str| -> Option<Res<String>> {
            match r {
                Ok(()) => Some(Ok(did.to_string())),
                // The app did it but did not answer in time (e.g. it opened a dialog): never press a second time.
                Err(x) if x.code().0 as u32 == UIA_E_TIMEOUT => Some(Ok(format!("{did} (no reply)"))),
                Err(_) => None,
            }
        };
        if let Some(p) = pattern::<IUIAutomationInvokePattern>(e, UIA_InvokePatternId) {
            if let Some(r) = timeout(unsafe { p.Invoke() }, "AXPress") {
                return r;
            }
        }
        if let Some(p) = pattern::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId) {
            if let Some(r) = timeout(unsafe { p.Toggle() }, "AXPress") {
                return r;
            }
        }
        if let Some(p) = pattern::<IUIAutomationSelectionItemPattern>(e, UIA_SelectionItemPatternId) {
            if let Some(r) = timeout(unsafe { p.Select() }, "select") {
                return r;
            }
        }
        if let Some(p) = pattern::<IUIAutomationExpandCollapsePattern>(e, UIA_ExpandCollapsePatternId) {
            let open = unsafe { p.CurrentExpandCollapseState() }.map(|s| s == ExpandCollapseState_Expanded).unwrap_or(false);
            let r = if open { unsafe { p.Collapse() } } else { unsafe { p.Expand() } };
            if let Some(r) = timeout(r, "AXShowMenu") {
                return r;
            }
        }
        if let Some(p) = pattern::<IUIAutomationLegacyIAccessiblePattern>(e, UIA_LegacyIAccessiblePatternId) {
            if let Some(r) = timeout(unsafe { p.DoDefaultAction() }, "AXPress") {
                return r;
            }
        }
        let [x, y, w, h] = f.frame;
        if w <= 0.0 || h <= 0.0 {
            return Err("cannot press that element".into());
        }
        self.click(app, x + w / 2.0, y + h / 2.0, None)?;
        Ok("click".into())
    }

    fn focus_el(&self, f: &Found<El>) -> Res<()> {
        unsafe { f.el.0.SetFocus() }.map_err(|_| "cannot focus that element".to_string())
    }

    fn set_text(&self, f: &Found<El>, text: &str) -> Res<()> {
        if is_password(&f.el.0) {
            return Err("secure".into());
        }
        let v = writable_value(&f.el.0).ok_or("that field cannot be written")?;
        unsafe { v.SetValue(&BSTR::from(text)) }.map_err(|_| "could not set the text".to_string())
    }

    fn post_key(&self, app: &WinApp, c: &Combo) -> Res<()> {
        if !self.front_is(app) {
            return Err("could not bring the app to the front".into());
        }
        let (vk, mut extra_shift) = match &c.key {
            Key::Named(n) => (named_vk(n).ok_or_else(|| format!("unknown key: {n}"))?, false),
            Key::Char(ch) => {
                let r = unsafe { VkKeyScanW(*ch as u16) };
                if r == -1 {
                    return Err(format!("unknown key: {ch}"));
                }
                ((r & 0xff) as u16, (r >> 8) & 1 == 1)
            }
        };
        if c.mods.contains(&Mod::Shift) {
            extra_shift = false;
        }
        let mut mods: Vec<u16> = c.mods.iter().map(|m| match m {
            Mod::Shift => 0x10,
            Mod::Ctrl => 0x11,
            Mod::Alt => 0x12,
        }).collect();
        if extra_shift {
            mods.push(0x10);
        }
        let mut v = Vec::new();
        for m in &mods {
            v.push(key_input(*m, 0, KEYBD_EVENT_FLAGS(0)));
        }
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let ext = if matches!(vk, 0x21..=0x28 | 0x2D | 0x2E) { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
        v.push(key_input(vk, scan, ext));
        v.push(key_input(vk, scan, ext | KEYEVENTF_KEYUP));
        for m in mods.iter().rev() {
            v.push(key_input(*m, 0, KEYEVENTF_KEYUP));
        }
        send(&v)
    }

    fn type_char(&self, _app: &WinApp, _target: &El, ch: char) -> Res<()> {
        match ch {
            '\n' => vk_press(0x0D)?,
            '\t' => vk_press(0x09)?,
            _ => {
                let mut b = [0u16; 2];
                for u in ch.encode_utf16(&mut b).iter() {
                    send(&[key_input(0, *u, KEYEVENTF_UNICODE), key_input(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)])?;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(4));
        Ok(())
    }

    fn click(&self, app: &WinApp, x: f64, y: f64, window: Option<u64>) -> Res<()> {
        self.bring_to_front(app)?;
        self.point_owned(app, x, y, window)?;
        unsafe { SetCursorPos(x.round() as i32, y.round() as i32) }.map_err(|_| "cannot move the pointer".to_string())?;
        std::thread::sleep(Duration::from_millis(40));
        send(&[mouse_input(MOUSEEVENTF_LEFTDOWN, 0)])?;
        std::thread::sleep(Duration::from_millis(30));
        send(&[mouse_input(MOUSEEVENTF_LEFTUP, 0)])
    }

    fn scroll(&self, app: &WinApp, x: f64, y: f64, lines: i32) -> Res<()> {
        self.point_owned(app, x, y, None)?;
        unsafe { SetCursorPos(x.round() as i32, y.round() as i32) }.map_err(|_| "cannot move the pointer".to_string())?;
        std::thread::sleep(Duration::from_millis(30));
        // One wheel notch (120) is three lines; positive lines = down = a negative wheel turn.
        send(&[mouse_input(MOUSEEVENTF_WHEEL, -lines * 40)])
    }

    fn window_rect(&self, app: &WinApp, number: u64) -> Option<[f64; 4]> {
        let h = app.windows.iter().find(|h| h.0 as usize as u64 == number)?;
        window_rect(*h)
    }

    fn shot(&self, app: &WinApp, out: &str) -> Res<(u64, [f64; 4], u32, u32)> {
        let h = self.front(app)?;
        if unsafe { IsIconic(h) }.as_bool() {
            return Err("no window: the app's window is minimised".into());
        }
        let r = window_rect(h).ok_or("no window: the app has no window on screen")?;
        let (w, hh, rgba) = self.capture(h, r)?;
        let (w, hh, rgba) = proto::downscale(w, hh, rgba, 1600);
        proto::write_png(out, w, hh, &rgba)?;
        Ok((h.0 as usize as u64, r, w, hh))
    }
}
