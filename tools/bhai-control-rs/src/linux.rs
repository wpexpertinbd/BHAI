//! Linux: AT-SPI2 over D-Bus (pure Rust, zbus) for the element tree and its actions (Action.DoAction,
//! EditableText.SetTextContents, Component.GrabFocus), X11 for the rest: XTest for clicks, keys and typing (any
//! script: a spare key code is mapped to the character's keysym for the moment it is typed), GetImage for window
//! pictures, EWMH (_NET_ACTIVE_WINDOW) to bring a window to the front.
//!
//! Wayland: reading the tree, pressing (DoAction) and filling fields (SetTextContents) work for GTK and Qt apps.
//! Synthetic keys, typing, clicks by position, scrolling and window pictures are not allowed to other apps by
//! Wayland itself: those commands answer "not available on Wayland: …".
//!
//! AT-SPI must be on: most desktops turn it on only for a screen reader or when
//! `gsettings set org.gnome.desktop.interface toolkit-accessibility true` is set (apps started before need a restart).
//! `status` says so in `note`.
//!
//! Element roles are reported with the macOS names (AXButton, AXTextField…) so BHAI's core needs no second table.

use crate::class::{self, Class};
use crate::proto::{self, Combo, Found, Key, Mod, Res, Snap};
use crate::{AppInfo, Backend};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, ImageFormat, Window};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACC: &str = "org.a11y.atspi.Accessible";

// AT-SPI states (AtspiStateType)
const ST_ACTIVE: u32 = 1;
const ST_CHECKED: u32 = 4;
const ST_EDITABLE: u32 = 7;
const ST_ENABLED: u32 = 8;
const ST_FOCUSED: u32 = 12;
const ST_MODAL: u32 = 16;
const ST_MULTI_LINE: u32 = 17;
const ST_PRESSED: u32 = 20;
const ST_SELECTED: u32 = 23;
const ST_SENSITIVE: u32 = 24;
const ST_SHOWING: u32 = 25;
const ST_VISIBLE: u32 = 30;

// AT-SPI roles (AtspiRole) used here
const R_ALERT: u32 = 2;
const R_CHECK_BOX: u32 = 7;
const R_CHECK_MENU_ITEM: u32 = 8;
const R_COMBO_BOX: u32 = 11;
const R_DIALOG: u32 = 16;
const R_FILE_CHOOSER: u32 = 19;
const R_FRAME: u32 = 23;
const R_ICON: u32 = 26;
const R_IMAGE: u32 = 27;
const R_LABEL: u32 = 29;
const R_LIST_ITEM: u32 = 32;
const R_MENU: u32 = 33;
const R_MENU_BAR: u32 = 34;
const R_MENU_ITEM: u32 = 35;
const R_PAGE_TAB: u32 = 37;
const R_PASSWORD_TEXT: u32 = 40;
const R_PUSH_BUTTON: u32 = 43;
const R_RADIO_BUTTON: u32 = 44;
const R_RADIO_MENU_ITEM: u32 = 45;
const R_SCROLL_BAR: u32 = 48;
const R_SEPARATOR: u32 = 50;
const R_SLIDER: u32 = 51;
const R_SPIN_BUTTON: u32 = 52;
const R_TABLE_CELL: u32 = 56;
const R_TEXT: u32 = 61;
const R_TOGGLE_BUTTON: u32 = 62;
const R_TOOL_TIP: u32 = 64;
const R_WINDOW: u32 = 69;
const R_ENTRY: u32 = 79;
const R_DOCUMENT_FRAME: u32 = 82;
const R_HEADING: u32 = 83;
const R_LINK: u32 = 88;
const R_TABLE_ROW: u32 = 90;
const R_TREE_ITEM: u32 = 91;
const R_DOCUMENT_SPREADSHEET: u32 = 92;
const R_DOCUMENT_TEXT: u32 = 94;
const R_DOCUMENT_WEB: u32 = 95;
const R_DOCUMENT_EMAIL: u32 = 96;
const R_STATIC: u32 = 116;

/// One accessible object: the app's bus name and the object's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct El {
    bus: String,
    path: String,
}

pub struct LinApp {
    id: String,
    name: String,
    path: String,
    pid: u32,
    /// The app's root object (its bus name).
    bus: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Session {
    X11,
    Wayland,
}

pub struct Linux {
    a11y: Option<Connection>,
    enabled: bool,
    session: Session,
    x: Option<(RustConnection, Window)>,
    focus_cache: RefCell<Option<El>>,
    atoms: RefCell<HashMap<&'static str, u32>>,
    keymap: RefCell<Option<Keymap>>,
}

struct Keymap {
    min: u8,
    per: u8,
    syms: Vec<u32>,
    spare: Option<u8>,
    /// The keysym the spare key code carries now (0 = none).
    spare_sym: u32,
}

fn has(states: &[u32], s: u32) -> bool {
    let (w, b) = ((s / 32) as usize, s % 32);
    states.get(w).is_some_and(|v| v & (1 << b) != 0)
}

fn uid() -> Option<u32> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    s.lines().find_map(|l| l.strip_prefix("Uid:")).and_then(|r| r.split_whitespace().next()).and_then(|u| u.parse().ok())
}

fn home_of(uid: u32) -> Option<String> {
    let p = std::fs::read_to_string("/etc/passwd").ok()?;
    p.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() >= 6 && f[2].parse::<u32>().ok() == Some(uid)).then(|| f[5].to_string())
    })
}

/// BHAI starts its helpers with an empty environment (core's `run_helper`): find the session bus, the display
/// and its key the way the desktop sets them up, without trusting anything else.
fn fill_environment() {
    let Some(u) = uid() else { return };
    let run = format!("/run/user/{u}");
    let set = |k: &str, v: &str| {
        if std::env::var_os(k).is_none() {
            // Single-threaded at this point (first thing in `Linux::new`).
            std::env::set_var(k, v);
        }
    };
    if std::path::Path::new(&run).is_dir() {
        set("XDG_RUNTIME_DIR", &run);
        if std::path::Path::new(&format!("{run}/bus")).exists() {
            set("DBUS_SESSION_BUS_ADDRESS", &format!("unix:path={run}/bus"));
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::path::Path::new(&format!("{run}/wayland-0")).exists() {
            set("WAYLAND_DISPLAY", "wayland-0");
        }
    }
    if std::env::var_os("DISPLAY").is_none() && std::path::Path::new("/tmp/.X11-unix/X0").exists() {
        set("DISPLAY", ":0");
    }
    if std::env::var_os("XAUTHORITY").is_none() {
        let mut cands = vec![format!("{run}/gdm/Xauthority")];
        if let Ok(rd) = std::fs::read_dir(&run) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with(".mutter-Xwaylandauth.") || n.starts_with("xauth_") {
                    cands.push(format!("{run}/{n}"));
                }
            }
        }
        if let Some(h) = home_of(u) {
            set("HOME", &h);
            cands.push(format!("{h}/.Xauthority"));
        }
        if let Some(c) = cands.into_iter().find(|c| std::path::Path::new(c).is_file()) {
            set("XAUTHORITY", &c);
        }
    }
}

fn session_type() -> Session {
    let t = std::env::var("XDG_SESSION_TYPE").unwrap_or_default().to_lowercase();
    if t == "wayland" || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Session::Wayland
    } else {
        Session::X11
    }
}

const WAYLAND: &str = "not available on Wayland";

fn exe_of(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned())
}

fn base(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).trim_end_matches(" (deleted)").to_lowercase()
}

/// An interpreter runs many apps: those are named by their AT-SPI name instead.
fn is_interpreter(b: &str) -> bool {
    b.starts_with("python") || b.starts_with("perl") || b.starts_with("ruby") || b.starts_with("java") || b.starts_with("node")
        || matches!(b, "gjs" | "gjs-console" | "sh" | "bash" | "dash" | "electron" | "mono" | "dotnet")
}

fn app_id(exe: &str, name: &str) -> String {
    let b = base(exe);
    if b.is_empty() || is_interpreter(&b) {
        let n: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        n.trim_matches('-').to_string()
    } else {
        b
    }
}

/// Keysym of a character: Latin-1 directly, everything else 0x01000000 + code point.
fn keysym_of(c: char) -> u32 {
    let u = c as u32;
    if (0x20..=0x7e).contains(&u) || (0xa0..=0xff).contains(&u) {
        u
    } else {
        0x0100_0000 + u
    }
}

fn named_keysym(n: &str) -> Option<u32> {
    Some(match n {
        "return" => 0xff0d,
        "enter" => 0xff8d,
        "tab" => 0xff09,
        "space" => 0x20,
        "delete" | "backspace" => 0xff08,
        "forwarddelete" => 0xffff,
        "escape" | "esc" => 0xff1b,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        f if f.starts_with('f') => 0xffbe + f[1..].parse::<u32>().ok().filter(|n| (1..=12).contains(n))? - 1,
        _ => return None,
    })
}

/// The macOS role name for an AT-SPI role (with the parent's role and the element's states).
fn ax_role(role: u32, parent: u32, states: &[u32]) -> Option<&'static str> {
    Some(match role {
        R_PUSH_BUTTON => "AXButton",
        R_TOGGLE_BUTTON | R_CHECK_BOX => "AXCheckBox",
        R_RADIO_BUTTON => "AXRadioButton",
        R_COMBO_BOX => "AXComboBox",
        R_TEXT | R_ENTRY | R_PASSWORD_TEXT | R_SPIN_BUTTON => {
            if has(states, ST_MULTI_LINE) {
                "AXTextArea"
            } else {
                "AXTextField"
            }
        }
        R_LINK => "AXLink",
        R_MENU if parent == R_MENU_BAR => "AXMenuBarItem",
        R_MENU_ITEM | R_CHECK_MENU_ITEM | R_RADIO_MENU_ITEM | R_MENU => "AXMenuItem",
        R_PAGE_TAB => "AXTab",
        R_LIST_ITEM | R_TREE_ITEM | R_TABLE_ROW => "AXRow",
        R_TABLE_CELL => "AXCell",
        R_LABEL | R_STATIC | R_HEADING => "AXStaticText",
        R_SLIDER => "AXSlider",
        _ => return None,
    })
}

fn is_doc(role: u32) -> bool {
    matches!(role, R_DOCUMENT_FRAME | R_DOCUMENT_SPREADSHEET | R_DOCUMENT_TEXT | R_DOCUMENT_WEB | R_DOCUMENT_EMAIL) || (93..=96).contains(&role)
}

fn leaf(role: u32) -> bool {
    matches!(
        role,
        R_PUSH_BUTTON | R_TOGGLE_BUTTON | R_CHECK_BOX | R_RADIO_BUTTON | R_COMBO_BOX | R_TEXT | R_ENTRY | R_PASSWORD_TEXT
            | R_SPIN_BUTTON | R_LINK | R_LABEL | R_STATIC | R_SLIDER | R_IMAGE | R_ICON
    )
}

// ---------------------------------------------------------------- D-Bus calls

impl Linux {
    pub fn new(status_only: bool) -> Res<Self> {
        fill_environment();
        let session = session_type();
        let (a11y, enabled) = match Self::connect_a11y() {
            Ok(v) => v,
            Err(e) if status_only => {
                let _ = e;
                (None, false)
            }
            Err(e) => return Err(e),
        };
        let x = if session == Session::X11 {
            x11rb::connect(None).ok().map(|(c, n)| {
                let root = c.setup().roots[n].root;
                (c, root)
            })
        } else {
            None
        };
        Ok(Linux { a11y, enabled, session, x, focus_cache: RefCell::new(None), atoms: RefCell::new(HashMap::new()), keymap: RefCell::new(None) })
    }

    fn connect_a11y() -> Res<(Option<Connection>, bool)> {
        let bus = Connection::session().map_err(|_| "accessibility is not reachable: no desktop session bus".to_string())?;
        let enabled = bus
            .call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.freedesktop.DBus.Properties"), "Get", &("org.a11y.Status", "IsEnabled"))
            .ok()
            .and_then(|m| m.body().deserialize::<OwnedValue>().ok())
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        let addr: String = bus
            .call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &())
            .map_err(|_| "accessibility is not reachable: the AT-SPI bus is not running (install at-spi2-core)".to_string())?
            .body()
            .deserialize()
            .map_err(|_| "accessibility is not reachable".to_string())?;
        let c = zbus::blocking::connection::Builder::address(addr.as_str())
            .map_err(|_| "accessibility is not reachable".to_string())?
            .method_timeout(Duration::from_millis(1500))
            .build()
            .map_err(|_| "accessibility is not reachable".to_string())?;
        Ok((Some(c), enabled))
    }

    fn conn(&self) -> Res<&Connection> {
        self.a11y.as_ref().ok_or_else(|| "accessibility is not reachable".to_string())
    }

    fn call<B, R>(&self, el: &El, iface: &str, method: &str, body: &B) -> Option<R>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::de::Deserialize<'d> + zbus::zvariant::Type,
    {
        let c = self.a11y.as_ref()?;
        let m = c.call_method(Some(el.bus.as_str()), el.path.as_str(), Some(iface), method, body).ok()?;
        m.body().deserialize::<R>().ok()
    }

    fn prop(&self, el: &El, iface: &str, name: &str) -> Option<OwnedValue> {
        self.call::<_, OwnedValue>(el, "org.freedesktop.DBus.Properties", "Get", &(iface, name))
    }

    fn name(&self, el: &El) -> String {
        self.prop(el, ACC, "Name").and_then(|v| String::try_from(v).ok()).unwrap_or_default().trim().to_string()
    }

    fn description(&self, el: &El) -> String {
        self.prop(el, ACC, "Description").and_then(|v| String::try_from(v).ok()).unwrap_or_default().trim().to_string()
    }

    fn role(&self, el: &El) -> u32 {
        self.call::<_, u32>(el, ACC, "GetRole", &()).unwrap_or(0)
    }

    fn states(&self, el: &El) -> Vec<u32> {
        self.call::<_, Vec<u32>>(el, ACC, "GetState", &()).unwrap_or_default()
    }

    fn children(&self, el: &El) -> Vec<El> {
        self.call::<_, Vec<(String, OwnedObjectPath)>>(el, ACC, "GetChildren", &())
            .unwrap_or_default()
            .into_iter()
            .map(|(bus, p)| El { bus, path: p.as_str().to_string() })
            .filter(|e| e.path != "/org/a11y/atspi/null")
            .collect()
    }

    fn interfaces(&self, el: &El) -> Vec<String> {
        self.call::<_, Vec<String>>(el, ACC, "GetInterfaces", &()).unwrap_or_default()
    }

    fn extents(&self, el: &El) -> [f64; 4] {
        // Screen coordinates (0). On Wayland these are not screen places; they are only used to tell elements apart.
        self.call::<_, (i32, i32, i32, i32)>(el, "org.a11y.atspi.Component", "GetExtents", &(0u32,))
            .map(|(x, y, w, h)| [x as f64, y as f64, w.max(0) as f64, h.max(0) as f64])
            .unwrap_or([0.0; 4])
    }

    fn text(&self, el: &El) -> Option<String> {
        let n = self.prop(el, "org.a11y.atspi.Text", "CharacterCount").and_then(|v| i32::try_from(v).ok())?;
        let s: String = self.call(el, "org.a11y.atspi.Text", "GetText", &(0i32, n.min(400)))?;
        let s = s.trim().to_string();
        (!s.is_empty()).then(|| proto::cut(&s, 200))
    }

    fn labelled_by(&self, el: &El) -> Option<String> {
        // RelationSet: (type, targets); LABELLED_BY = 2.
        let rels: Vec<(u32, Vec<(String, OwnedObjectPath)>)> = self.call(el, ACC, "GetRelationSet", &())?;
        for (t, targets) in rels {
            if t == 2 {
                if let Some((bus, p)) = targets.into_iter().next() {
                    let n = self.name(&El { bus, path: p.as_str().to_string() });
                    if !n.is_empty() {
                        return Some(n);
                    }
                }
            }
        }
        None
    }

    fn pid_of(&self, bus: &str) -> u32 {
        self.a11y
            .as_ref()
            .and_then(|c| {
                c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetConnectionUnixProcessID", &(bus,)).ok()
            })
            .and_then(|m| m.body().deserialize::<u32>().ok())
            .unwrap_or(0)
    }

    fn secure_el(&self, el: &El) -> bool {
        self.role(el) == R_PASSWORD_TEXT
    }

    /// The app's top-level windows that are on screen.
    fn windows(&self, bus: &str) -> Vec<(El, u32, Vec<u32>)> {
        let root = El { bus: bus.to_string(), path: ROOT.to_string() };
        self.children(&root)
            .into_iter()
            .filter_map(|w| {
                let r = self.role(&w);
                if !matches!(r, R_FRAME | R_DIALOG | R_WINDOW | R_ALERT | R_FILE_CHOOSER) {
                    return None;
                }
                let st = self.states(&w);
                (has(&st, ST_SHOWING) || has(&st, ST_VISIBLE)).then_some((w, r, st))
            })
            .collect()
    }

    /// The app's front window: the active one, else a modal dialog, else the first on screen.
    fn front_window(&self, app: &LinApp) -> Res<(El, u32, Vec<u32>)> {
        let ws = self.windows(&app.bus);
        let pick = ws
            .iter()
            .position(|w| has(&w.2, ST_ACTIVE))
            .or_else(|| ws.iter().position(|w| has(&w.2, ST_MODAL)))
            .or(if ws.is_empty() { None } else { Some(0) });
        pick.map(|k| ws[k].clone()).ok_or_else(|| "no window: the app has no open window".to_string())
    }

    /// The element with FOCUSED in the front window (searched, ≤2 s).
    fn find_focus(&self, app: &LinApp) -> Option<El> {
        let (w, _, _) = self.front_window(app).ok()?;
        let until = Instant::now() + Duration::from_secs(2);
        let mut stack = vec![(w, 0usize)];
        let mut n = 0;
        while let Some((e, d)) = stack.pop() {
            n += 1;
            if n > 5000 || Instant::now() > until {
                return None;
            }
            let st = self.states(&e);
            if d > 0 && has(&st, ST_FOCUSED) {
                return Some(e);
            }
            if d < 40 && !leaf(self.role(&e)) {
                for c in self.children(&e).into_iter().rev() {
                    stack.push((c, d + 1));
                }
            }
        }
        None
    }

    // ------------------------------------------------------------ X11

    fn need_x(&self, what: &str) -> Res<(&RustConnection, Window)> {
        if self.session == Session::Wayland {
            return Err(format!("{WAYLAND}: {what} (Wayland does not let one app do that to another)"));
        }
        self.x.as_ref().map(|(c, r)| (c, *r)).ok_or_else(|| format!("{what} needs the X11 display, which BHAI could not open"))
    }

    fn atom(&self, name: &'static str) -> Option<u32> {
        if let Some(a) = self.atoms.borrow().get(name) {
            return Some(*a);
        }
        let (c, _) = self.x.as_ref()?;
        let a = c.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom;
        self.atoms.borrow_mut().insert(name, a);
        Some(a)
    }

    fn prop32(&self, w: Window, name: &'static str, ty: AtomEnum) -> Vec<u32> {
        let (Some((c, _)), Some(a)) = (self.x.as_ref(), self.atom(name)) else { return Vec::new() };
        c.get_property(false, w, a, ty, 0, 4096)
            .ok()
            .and_then(|k| k.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    /// Client windows, bottom to top.
    fn stacking(&self) -> Vec<Window> {
        let Some((_, root)) = self.x.as_ref() else { return Vec::new() };
        self.prop32(*root, "_NET_CLIENT_LIST_STACKING", AtomEnum::WINDOW)
    }

    fn x_rect(&self, w: Window) -> Option<[f64; 4]> {
        let (c, root) = self.x.as_ref()?;
        let g = c.get_geometry(w).ok()?.reply().ok()?;
        let t = c.translate_coordinates(w, *root, 0, 0).ok()?.reply().ok()?;
        Some([t.dst_x as f64, t.dst_y as f64, g.width as f64, g.height as f64])
    }

    /// A window of BHAI itself (the helper's parent) that takes no mouse input: the on-screen pointer.
    fn bhai_overlay(&self, w: Window) -> bool {
        use x11rb::protocol::shape::{self, SK};
        let Some((c, _)) = self.x.as_ref() else { return false };
        if self.x_pid(w) != std::os::unix::process::parent_id() {
            return false;
        }
        shape::get_rectangles(c, w, SK::INPUT).ok().and_then(|r| r.reply().ok()).is_some_and(|r| r.rectangles.is_empty())
    }

    fn x_pid(&self, w: Window) -> u32 {
        self.prop32(w, "_NET_WM_PID", AtomEnum::CARDINAL).first().copied().unwrap_or(0)
    }

    /// The X window of an AT-SPI window: the top-most client window of the app's process that holds the
    /// window's middle (by place alone when the process numbers differ, e.g. Flatpak). 0 = unknown.
    fn x_window_of(&self, app: &LinApp, frame: [f64; 4]) -> Window {
        if self.x.is_none() || frame[2] <= 0.0 || frame[3] <= 0.0 {
            return 0;
        }
        let (mx, my) = (frame[0] + frame[2] / 2.0, frame[1] + frame[3] / 2.0);
        let list = self.stacking();
        let hit = |by_pid: bool| {
            list.iter().rev().copied().find(|w| {
                (!by_pid || self.x_pid(*w) == app.pid) && self.x_rect(*w).is_some_and(|r| proto::contains(r, mx, my))
            })
        };
        hit(true).or_else(|| if app.pid != 0 { hit(false).filter(|w| self.x_pid(*w) == 0) } else { None }).unwrap_or(0)
    }

    fn x_window_for(&self, app: &LinApp) -> Res<Window> {
        let (w, _, _) = self.front_window(app)?;
        let id = self.x_window_of(app, self.extents(&w));
        if id == 0 {
            return Err("no window: the app's window is not on the X11 screen".into());
        }
        Ok(id)
    }

    fn fake(&self, ty: u8, detail: u8, x: i16, y: i16) -> Res<()> {
        let (c, root) = self.need_x("input")?;
        c.xtest_fake_input(ty, detail, 0, root, x, y, 0).map_err(|_| "the input was refused".to_string())?;
        c.flush().map_err(|_| "the input was refused".to_string())?;
        Ok(())
    }

    fn sync(&self) {
        if let Some((c, _)) = self.x.as_ref() {
            let _ = c.get_input_focus().ok().and_then(|k| k.reply().ok());
        }
    }

    fn load_keymap(&self) -> Res<()> {
        if self.keymap.borrow().is_some() {
            return Ok(());
        }
        let (c, _) = self.need_x("keys")?;
        let s = c.setup();
        let (min, max) = (s.min_keycode, s.max_keycode);
        let r = c
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(|_| "cannot read the keyboard".to_string())?
            .reply()
            .map_err(|_| "cannot read the keyboard".to_string())?;
        let per = r.keysyms_per_keycode;
        let syms = r.keysyms;
        // A key code with no symbols at all: borrowed for characters the keyboard does not have.
        let spare = (0..=(max - min)).rev().find(|k| syms[*k as usize * per as usize..(*k as usize + 1) * per as usize].iter().all(|s| *s == 0)).map(|k| k + min);
        *self.keymap.borrow_mut() = Some(Keymap { min, per, syms, spare, spare_sym: 0 });
        Ok(())
    }

    /// (key code, needs Shift) for a keysym on the current keyboard, borrowing the spare key code when missing.
    fn keycode_for(&self, sym: u32) -> Res<(u8, bool)> {
        self.load_keymap()?;
        let mut km = self.keymap.borrow_mut();
        let k = km.as_mut().ok_or("cannot read the keyboard")?;
        let per = k.per as usize;
        for (i, chunk) in k.syms.chunks(per.max(1)).enumerate() {
            if Some(i as u8 + k.min) == k.spare {
                continue;
            }
            if chunk.first() == Some(&sym) {
                return Ok((i as u8 + k.min, false));
            }
            if per > 1 && chunk.get(1) == Some(&sym) {
                return Ok((i as u8 + k.min, true));
            }
        }
        let spare = k.spare.ok_or("this keyboard has no free key for that character")?;
        if k.spare_sym != sym {
            let (c, _) = self.need_x("keys")?;
            let row = vec![sym; per.max(1)];
            c.change_keyboard_mapping(1, spare, per.max(1) as u8, &row).map_err(|_| "cannot type that character".to_string())?;
            c.flush().map_err(|_| "cannot type that character".to_string())?;
            k.spare_sym = sym;
            drop(km);
            self.sync();
            // The app must see the new mapping before the key arrives.
            std::thread::sleep(Duration::from_millis(30));
        }
        Ok((spare, false))
    }

    fn tap(&self, code: u8, shift: bool, mods: &[u8]) -> Res<()> {
        let shift_code = if shift { Some(self.keycode_for(0xffe1)?.0) } else { None };
        for m in mods.iter().chain(shift_code.iter()) {
            self.fake(2, *m, 0, 0)?;
        }
        self.fake(2, code, 0, 0)?;
        std::thread::sleep(Duration::from_millis(4));
        self.fake(3, code, 0, 0)?;
        for m in shift_code.iter().chain(mods.iter().rev()) {
            self.fake(3, *m, 0, 0)?;
        }
        self.sync();
        Ok(())
    }

    fn point_owned(&self, app: &LinApp, x: f64, y: f64, window: Option<u64>) -> Res<()> {
        let list = self.stacking();
        // BHAI's own click-through pointer overlay (input shape empty) never counts as covering.
        let top = list.iter().rev().copied().find(|w| self.x_rect(*w).is_some_and(|r| proto::contains(r, x, y)) && !self.bhai_overlay(*w));
        let Some(top) = top else { return Err("outside: that spot is not in one of this app's windows".into()) };
        let mine = self.x_pid(top) == app.pid || window == Some(top as u64);
        if !mine {
            return Err("covered: another app's window is over that spot".into());
        }
        if let Some(w) = window {
            if top as u64 != w {
                return Err(proto::CHANGED.into());
            }
        }
        Ok(())
    }

    fn move_to(&self, x: f64, y: f64) -> Res<()> {
        self.fake(6, 0, x.round() as i16, y.round() as i16)
    }
}

impl Drop for Linux {
    /// The spare key code goes back to having no symbol.
    fn drop(&mut self) {
        if let (Some(k), Some((c, _))) = (self.keymap.borrow().as_ref(), self.x.as_ref()) {
            if let (Some(spare), true) = (k.spare, k.spare_sym != 0) {
                let row = vec![0u32; (k.per as usize).max(1)];
                let _ = c.change_keyboard_mapping(1, spare, k.per.max(1), &row);
                let _ = c.flush();
                let _ = c.get_input_focus().ok().and_then(|q| q.reply().ok());
            }
        }
    }
}

// ---------------------------------------------------------------- walk

struct Walk<'a> {
    l: &'a Linux,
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

    fn label(&self, e: &El, role: u32) -> String {
        if matches!(role, R_LABEL | R_STATIC | R_HEADING) {
            let n = self.l.name(e);
            return if n.is_empty() { self.l.text(e).unwrap_or_default() } else { n };
        }
        let n = self.l.name(e);
        if !n.is_empty() {
            return n;
        }
        if let Some(t) = self.l.labelled_by(e) {
            return t;
        }
        let d = self.l.description(e);
        if !d.is_empty() {
            return d;
        }
        if matches!(role, R_LIST_ITEM | R_TREE_ITEM | R_TABLE_ROW | R_TABLE_CELL | R_PUSH_BUTTON | R_TOGGLE_BUTTON) {
            let mut parts = Vec::new();
            for c in self.l.children(e).into_iter().take(8) {
                let r = self.l.role(&c);
                if r == R_PASSWORD_TEXT {
                    continue;
                }
                let t = self.l.name(&c);
                let t = if t.is_empty() && matches!(r, R_LABEL | R_STATIC | R_TABLE_CELL) { self.l.text(&c).unwrap_or_default() } else { t };
                if !t.is_empty() {
                    parts.push(t);
                }
                if role != R_TABLE_ROW && !parts.is_empty() {
                    break;
                }
            }
            return proto::cut(&parts.join(" — "), 200);
        }
        String::new()
    }

    fn walk(&mut self, e: &El, depth: usize, parent: &str, parent_role: u32, row: Option<&str>, modal: bool, menu_depth: usize) {
        if depth > 40 || self.full() {
            return;
        }
        self.visited += 1;
        let role = self.l.role(e);
        if matches!(role, R_SCROLL_BAR | R_IMAGE | R_ICON | R_SEPARATOR | R_TOOL_TIP) {
            return;
        }
        if role == R_MENU_BAR && !self.menus {
            return;
        }
        // Inside the menus: two levels of submenus, as on macOS.
        let in_menu = parent_role == R_MENU_BAR || menu_depth > 0;
        if in_menu && menu_depth > 3 {
            return;
        }
        let st = self.l.states(e);
        let frame = self.l.extents(e);
        if frame[2] > 0.0 && frame[3] > 0.0 && self.win[2] > 0.0 && !in_menu && !proto::intersects(frame, self.win, 4.0) {
            return;
        }
        if !in_menu && !has(&st, ST_SHOWING) && depth > 0 {
            return;
        }
        let secure = role == R_PASSWORD_TEXT;
        let mut mine = parent.to_string();
        let mut title = String::new();
        let doc_editable = is_doc(role) && has(&st, ST_EDITABLE);
        let mut r = ax_role(role, parent_role, &st);
        if doc_editable {
            r = Some("AXTextArea");
        }
        // A text that cannot be written is a label.
        if role == R_TEXT && !has(&st, ST_EDITABLE) {
            r = Some("AXStaticText");
        }
        if let Some(ax) = r {
            title = if ax == "AXStaticText" && role == R_TEXT { self.l.text(e).unwrap_or_default() } else { self.label(e, role) };
            let (role_s, subrole) = if secure { ("AXTextField", "AXSecureTextField") } else { (ax, "") };
            let useful = match ax {
                "AXStaticText" => !title.is_empty() && row.is_none(),
                "AXRow" => !title.is_empty(),
                "AXCell" => !title.is_empty() && row.is_none(),
                "AXTextField" => !(row.is_some_and(|rw| !secure && !title.is_empty() && rw.contains(&title))),
                _ => !(title.is_empty() && (frame[2] == 0.0 || frame[3] == 0.0) && self.l.session == Session::X11),
            };
            if useful {
                let value = if secure {
                    None
                } else {
                    match ax {
                        "AXTextField" | "AXTextArea" | "AXComboBox" => self.l.text(e),
                        "AXCheckBox" => Some(if has(&st, ST_CHECKED) || has(&st, ST_PRESSED) { "1".into() } else { "0".into() }),
                        "AXRadioButton" | "AXTab" => Some(if has(&st, ST_CHECKED) || has(&st, ST_SELECTED) { "1".into() } else { "0".into() }),
                        "AXSlider" => self.l.prop(e, "org.a11y.atspi.Value", "CurrentValue").and_then(|v| f64::try_from(v).ok()).map(|v| format!("{v}")),
                        _ => None,
                    }
                };
                let enabled = has(&st, ST_ENABLED) || has(&st, ST_SENSITIVE);
                self.found.push(Found {
                    el: e.clone(),
                    role: role_s.into(),
                    subrole: subrole.into(),
                    title: proto::cut(&title, 200),
                    value,
                    enabled,
                    focused: has(&st, ST_FOCUSED),
                    frame,
                    secure,
                    fp: proto::fingerprint(role_s, subrole, &title, parent),
                });
            }
            match ax {
                "AXRow" | "AXCell" if has(&st, ST_SELECTED) => {
                    let name = if title.is_empty() { "#?".to_string() } else { proto::cut(&title, 120) };
                    self.context.push(format!("S|{ax}|{name}"));
                }
                "AXTab" if has(&st, ST_SELECTED) => self.context.push(format!("S|AXTab|{}", proto::cut(&title, 120))),
                "AXStaticText" if modal && useful => self.context.push(format!("T|{}", proto::cut(&title, 120))),
                _ => {}
            }
        } else {
            let n = self.l.name(e);
            if !n.is_empty() {
                mine = n;
            }
        }
        // Menu items: their submenus (children) are walked; other controls are leaves.
        let is_menu_item = matches!(role, R_MENU | R_MENU_ITEM);
        if (leaf(role) && !is_menu_item) || doc_editable {
            return;
        }
        if !title.is_empty() {
            mine = title.clone();
        }
        let in_row = if r == Some("AXRow") { Some(title.clone()) } else { row.map(str::to_string) };
        let in_modal = modal || role == R_DIALOG || role == R_ALERT || has(&st, ST_MODAL);
        let md = if role == R_MENU_BAR || in_menu { menu_depth + 1 } else { 0 };
        for c in self.l.children(e) {
            if self.full() {
                return;
            }
            self.walk(&c, depth + 1, &mine, role, in_row.as_deref(), in_modal, md);
        }
    }
}

// ---------------------------------------------------------------- the backend

impl Backend for Linux {
    type El = El;
    type App = LinApp;

    fn idle(&self) -> Option<f64> {
        if self.session == Session::Wayland {
            return None;
        }
        let (c, root) = self.x.as_ref()?;
        let r = x11rb::protocol::screensaver::query_info(c, *root).ok()?.reply().ok()?;
        Some(r.ms_since_user_input as f64 / 1000.0)
    }

    fn status(&self) -> Value {
        let session = if self.session == Session::Wayland { "wayland" } else { "x11" };
        let mut note = Vec::new();
        if self.a11y.is_none() {
            note.push("The accessibility service (AT-SPI) is not running. Install at-spi2-core, then log out and in.".to_string());
        } else if !self.enabled {
            note.push(
                "Accessibility is off for apps. Turn it on with: gsettings set org.gnome.desktop.interface toolkit-accessibility true \
(or switch on any Accessibility option in the desktop's Settings), then restart the apps BHAI should use."
                    .to_string(),
            );
        }
        if self.session == Session::Wayland {
            note.push("Wayland: BHAI can read apps, press their buttons and fill fields, but not type key by key, press keys, click by position, scroll or take window pictures (Wayland does not allow it). Log in with an \"on Xorg\" session for those.".into());
        } else if self.x.is_none() {
            note.push("The X11 display could not be opened.".into());
        }
        json!({"accessibility": self.a11y.is_some() && self.enabled, "screen": self.session == Session::X11 && self.x.is_some(),
               "os": "linux", "session": session, "note": note.join(" ")})
    }

    fn apps(&self) -> Res<Vec<AppInfo>> {
        self.conn()?;
        let root = El { bus: REGISTRY.into(), path: ROOT.into() };
        let me = std::process::id();
        let mut out: Vec<AppInfo> = Vec::new();
        for a in self.children(&root) {
            let ws = self.windows(&a.bus);
            if ws.is_empty() {
                continue;
            }
            let pid = self.pid_of(&a.bus);
            if pid == me {
                continue;
            }
            let name = self.name(&a);
            let exe = exe_of(pid).unwrap_or_default();
            let id = app_id(&exe, &name);
            if id.is_empty() || out.iter().any(|x| x.id == id) {
                continue;
            }
            let c = class::classify_linux(&id, &name).max(class::classify_linux(&exe, ""));
            let frontmost = ws.iter().any(|w| has(&w.2, ST_ACTIVE));
            out.push(AppInfo { name: if name.is_empty() { id.clone() } else { name }, id, pid: pid as i64, frontmost, refused: c == Class::Refused });
        }
        Ok(out)
    }

    fn find_app(&self, id: &str) -> Res<LinApp> {
        let want = id.trim().to_lowercase();
        if want.is_empty() || class::classify_linux(&want, "") == Class::Refused {
            return Err("refused".into());
        }
        if !self.enabled {
            return Err("accessibility is off: run gsettings set org.gnome.desktop.interface toolkit-accessibility true, then restart the app".into());
        }
        let root = El { bus: REGISTRY.into(), path: ROOT.into() };
        let me = std::process::id();
        for a in self.children(&root) {
            let pid = self.pid_of(&a.bus);
            if pid == me {
                continue;
            }
            let name = self.name(&a);
            let exe = exe_of(pid).unwrap_or_default();
            if app_id(&exe, &name) != want || self.windows(&a.bus).is_empty() {
                continue;
            }
            let app = LinApp { id: want.clone(), name: if name.is_empty() { want.clone() } else { name }, path: exe, pid, bus: a.bus };
            if self.app_class(&app) == Class::Refused {
                return Err("refused".into());
            }
            return Ok(app);
        }
        Err(format!("not running: {id}"))
    }

    fn app_name(&self, app: &LinApp) -> String {
        app.name.clone()
    }
    fn app_pid(&self, app: &LinApp) -> i64 {
        app.pid as i64
    }
    fn app_class(&self, app: &LinApp) -> Class {
        class::classify_linux(&app.id, &app.name).max(class::classify_linux(&app.path, ""))
    }

    fn snapshot(&self, app: &LinApp, max: usize, menus: bool) -> Res<Snap<El>> {
        let (w, role, st) = self.front_window(app)?;
        let frame = self.extents(&w);
        let mut walk = Walk {
            l: self,
            max,
            menus,
            deadline: Instant::now() + Duration::from_secs(6),
            found: Vec::new(),
            context: Vec::new(),
            visited: 0,
            truncated: false,
            win: if self.session == Session::X11 && frame[2] > 0.0 { frame } else { [0.0; 4] },
        };
        let modal = matches!(role, R_DIALOG | R_ALERT) || has(&st, ST_MODAL);
        walk.walk(&w, 0, "", 0, None, modal, 0);
        // The menu bar is often a sibling of the window's content, not inside it: found by the walk above when
        // it is inside; nothing more is searched.
        let number = if self.session == Session::X11 { self.x_window_of(app, frame) as u64 } else { 0 };
        Ok(Snap {
            found: walk.found,
            context: walk.context,
            truncated: walk.truncated,
            title: self.name(&w),
            frame,
            number,
            // The window's object path is its identity inside the app (a new window = a new path).
            kind: format!("{role}|{}", w.path),
            document: String::new(),
        })
    }

    fn focused(&self, app: &LinApp) -> Option<El> {
        // The last answer, while it still says it has the keyboard (one call instead of a search per character).
        if let Some(c) = self.focus_cache.borrow().clone() {
            if c.bus == app.bus && has(&self.states(&c), ST_FOCUSED) {
                return Some(c);
            }
        }
        let f = self.find_focus(app);
        *self.focus_cache.borrow_mut() = f.clone();
        f
    }

    fn same(&self, a: &El, b: &El) -> bool {
        a == b
    }

    fn secure(&self, e: &El) -> bool {
        self.secure_el(e)
    }

    fn has_focus(&self, e: &El) -> bool {
        has(&self.states(e), ST_FOCUSED)
    }

    fn describe(&self, e: &El, window: [f64; 4]) -> String {
        let role = self.role(e);
        let st = self.states(e);
        let r = ax_role(role, 0, &st).map(str::to_string).unwrap_or_else(|| format!("ATSPI{role}"));
        let label = if role == R_PASSWORD_TEXT { String::new() } else { self.name(e) };
        proto::unlisted_focus(&r, "", &label, self.extents(e), window)
    }

    fn front_is(&self, app: &LinApp) -> bool {
        self.windows(&app.bus).iter().any(|w| has(&w.2, ST_ACTIVE))
    }

    fn bring_to_front(&self, app: &LinApp) -> Res<()> {
        if self.front_is(app) {
            return Ok(());
        }
        let (c, root) = self.need_x("bringing a window to the front")?;
        let w = self.x_window_for(app)?;
        let a = self.atom("_NET_ACTIVE_WINDOW").ok_or("could not bring the app to the front")?;
        // Source 2 = a pager / the user's own tool: window managers honour it.
        let ev = ClientMessageEvent::new(32, w, a, [2u32, 0, 0, 0, 0]);
        c.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).map_err(|_| "could not bring the app to the front".to_string())?;
        c.flush().map_err(|_| "could not bring the app to the front".to_string())?;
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

    fn press(&self, app: &LinApp, f: &Found<El>) -> Res<String> {
        let e = &f.el;
        if self.interfaces(e).iter().any(|i| i == "org.a11y.atspi.Action") {
            let acts: Vec<(String, String, String)> = self.call(e, "org.a11y.atspi.Action", "GetActions", &()).unwrap_or_default();
            let names: Vec<String> = acts.iter().map(|a| a.0.to_lowercase()).collect();
            for want in ["click", "press", "activate", "toggle", "jump", "select", "open", "expand or contract"] {
                if let Some(k) = names.iter().position(|n| n == want) {
                    return match self.call::<_, bool>(e, "org.a11y.atspi.Action", "DoAction", &(k as i32,)) {
                        Some(true) => Ok("AXPress".into()),
                        // The app did it but did not answer in time (e.g. it opened a dialog): never press twice.
                        None => Ok("AXPress (no reply)".into()),
                        Some(false) => Err("cannot press that element".into()),
                    };
                }
            }
        }
        // Rows: selected through the list that holds them.
        if f.role == "AXRow" || f.role == "AXCell" {
            if let (Some(idx), Some(parent)) = (
                self.call::<_, i32>(e, ACC, "GetIndexInParent", &()),
                self.prop(e, ACC, "Parent").and_then(|v| <(String, OwnedObjectPath)>::try_from(v).ok()),
            ) {
                let p = El { bus: parent.0, path: parent.1.as_str().to_string() };
                if self.call::<_, bool>(&p, "org.a11y.atspi.Selection", "SelectChild", &(idx,)) == Some(true) {
                    return Ok("select".into());
                }
            }
        }
        let [x, y, w, h] = f.frame;
        if w <= 0.0 || h <= 0.0 || self.session == Session::Wayland {
            return Err(if self.session == Session::Wayland { format!("{WAYLAND}: this element can only be clicked by position") } else { "cannot press that element".into() });
        }
        self.click(app, x + w / 2.0, y + h / 2.0, None)?;
        Ok("click".into())
    }

    fn focus_el(&self, f: &Found<El>) -> Res<()> {
        match self.call::<_, bool>(&f.el, "org.a11y.atspi.Component", "GrabFocus", &()) {
            Some(true) => Ok(()),
            _ => Err("cannot focus that element".into()),
        }
    }

    fn set_text(&self, f: &Found<El>, text: &str) -> Res<()> {
        if self.secure_el(&f.el) {
            return Err("secure".into());
        }
        if !self.interfaces(&f.el).iter().any(|i| i == "org.a11y.atspi.EditableText") || !has(&self.states(&f.el), ST_EDITABLE) {
            return Err("that field cannot be written".into());
        }
        match self.call::<_, bool>(&f.el, "org.a11y.atspi.EditableText", "SetTextContents", &(text,)) {
            Some(true) => Ok(()),
            _ => Err("could not set the text".into()),
        }
    }

    fn post_key(&self, _app: &LinApp, c: &Combo) -> Res<()> {
        self.need_x("key presses")?;
        let sym = match &c.key {
            Key::Named(n) => named_keysym(n).ok_or_else(|| format!("unknown key: {n}"))?,
            Key::Char(ch) => keysym_of(*ch),
        };
        let (code, shift) = self.keycode_for(sym)?;
        let mut mods = Vec::new();
        for m in &c.mods {
            let s = match m {
                Mod::Shift => 0xffe1,
                Mod::Ctrl => 0xffe3,
                Mod::Alt => 0xffe9,
            };
            mods.push(self.keycode_for(s)?.0);
        }
        self.tap(code, shift && !c.mods.contains(&Mod::Shift), &mods)
    }

    fn type_char(&self, _app: &LinApp, _target: &El, ch: char) -> Res<()> {
        self.need_x("typing key by key (use mac_set_text to fill a field)")?;
        let sym = match ch {
            '\n' => 0xff0d,
            '\t' => 0xff09,
            c => keysym_of(c),
        };
        let (code, shift) = self.keycode_for(sym)?;
        self.tap(code, shift, &[])?;
        std::thread::sleep(Duration::from_millis(4));
        Ok(())
    }

    fn click(&self, app: &LinApp, x: f64, y: f64, window: Option<u64>) -> Res<()> {
        self.need_x("clicking by position")?;
        self.bring_to_front(app)?;
        self.point_owned(app, x, y, window)?;
        self.move_to(x, y)?;
        std::thread::sleep(Duration::from_millis(40));
        self.fake(4, 1, 0, 0)?;
        std::thread::sleep(Duration::from_millis(30));
        self.fake(5, 1, 0, 0)?;
        self.sync();
        Ok(())
    }

    fn scroll(&self, app: &LinApp, x: f64, y: f64, lines: i32) -> Res<()> {
        self.need_x("scrolling")?;
        self.point_owned(app, x, y, None)?;
        self.move_to(x, y)?;
        std::thread::sleep(Duration::from_millis(30));
        // Wheel buttons: 4 = up, 5 = down; one notch is about three lines.
        let button = if lines > 0 { 5 } else { 4 };
        let notches = ((lines.unsigned_abs() + 2) / 3).max(1);
        for _ in 0..notches {
            self.fake(4, button, 0, 0)?;
            self.fake(5, button, 0, 0)?;
        }
        self.sync();
        Ok(())
    }

    fn window_rect(&self, _app: &LinApp, number: u64) -> Option<[f64; 4]> {
        if self.session != Session::X11 || number == 0 || number > u32::MAX as u64 {
            return None;
        }
        self.x_rect(number as u32)
    }

    fn shot(&self, app: &LinApp, out: &str) -> Res<(u64, [f64; 4], u32, u32)> {
        let (c, root) = self.need_x("window pictures")?;
        let w = self.x_window_for(app)?;
        let r = self.x_rect(w).ok_or("no window: the app has no window on screen")?;
        let (ww, hh) = (r[2] as u16, r[3] as u16);
        if ww == 0 || hh == 0 {
            return Err("no window: the app has no window on screen".into());
        }
        // The window itself first; else what the screen shows there.
        let img = c
            .get_image(ImageFormat::Z_PIXMAP, w, 0, 0, ww, hh, !0)
            .ok()
            .and_then(|k| k.reply().ok())
            .or_else(|| c.get_image(ImageFormat::Z_PIXMAP, root, r[0] as i16, r[1] as i16, ww, hh, !0).ok().and_then(|k| k.reply().ok()))
            .ok_or("the picture could not be taken")?;
        if !(img.depth == 24 || img.depth == 32) || img.data.len() < ww as usize * hh as usize * 4 {
            return Err("the picture could not be taken (unsupported screen depth)".into());
        }
        let mut rgba = Vec::with_capacity(ww as usize * hh as usize * 4);
        for p in img.data.chunks(4).take(ww as usize * hh as usize) {
            rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
        let (pw, ph, rgba) = proto::downscale(ww as u32, hh as u32, rgba, 1600);
        proto::write_png(out, pw, ph, &rgba)?;
        Ok((w as u64, r, pw, ph))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_and_keys() {
        let ml = [1u32 << ST_MULTI_LINE, 0];
        assert_eq!(ax_role(R_PUSH_BUTTON, 0, &[0, 0]), Some("AXButton"));
        assert_eq!(ax_role(R_TEXT, 0, &ml), Some("AXTextArea"));
        assert_eq!(ax_role(R_PASSWORD_TEXT, 0, &[0, 0]), Some("AXTextField"));
        assert_eq!(ax_role(R_MENU, R_MENU_BAR, &[0, 0]), Some("AXMenuBarItem"));
        assert_eq!(keysym_of('a'), 0x61);
        assert_eq!(keysym_of('গ'), 0x0100_0997);
        assert_eq!(named_keysym("f12"), Some(0xffc9));
        assert_eq!(named_keysym("f13"), None);
        assert!(has(&[1 << ST_FOCUSED, 0], ST_FOCUSED) && !has(&[0, 0], ST_FOCUSED));
        assert_eq!(app_id("/usr/bin/python3.12", "Meld"), "meld");
        assert_eq!(app_id("/usr/bin/gnome-calculator", "Calculator"), "gnome-calculator");
    }
}
