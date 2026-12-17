//! Voice-first shell (2026-12-17): the talk key held in any app, the floating ask bar ("askbar" window) and the
//! on-screen companion ("companion" window). Settings and notes per app live in `bhai_core::talk`.
//!
//! - Key down: remember the app that was in front (the request is about it), show the ask bar WITHOUT taking the
//!   keyboard from that app, tell the bar to start listening. Key up: the bar stops, transcribes and sends to the
//!   Voice chat. The bar is a BHAI webview like the main window (same code, same CSP, no remote content).
//! - The companion is a click-through, always-on-top window over the whole screen that only draws a pointer.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

pub const ASKBAR: &str = "askbar";
pub const COMPANION: &str = "companion";

/// The app that was in front when the talk key went down.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Target {
    pub name: String,
    pub id: String,
}

/// How long after the talk key went down its app still counts as "in front" for an instant command.
const TARGET_FOR: Duration = Duration::from_secs(120);

pub struct TalkHost {
    pub talk: Arc<bhai_core::talk::Talk>,
    /// Set ONLY here, by the shell, from the talk key (never from anything a window or a message says).
    target: Mutex<Option<(Target, Instant)>>,
    /// Bumped on every key press and tray opening: a slower, older look-up never overwrites a newer one.
    gen: AtomicU64,
    /// The talk key is held now (a bar created by this press asks on mount, so the first press is not lost).
    pub held: AtomicBool,
    /// The key that is registered now (to unregister on change).
    registered: Mutex<Option<String>>,
}

impl TalkHost {
    pub fn new(talk: Arc<bhai_core::talk::Talk>) -> Self {
        Self { talk, target: Mutex::new(None), gen: AtomicU64::new(0), held: AtomicBool::new(false), registered: Mutex::new(None) }
    }

    /// The app that was in front at the last talk key press, if that was under 2 minutes ago.
    pub fn target(&self) -> Option<Target> {
        self.target.lock().unwrap().as_ref().filter(|(_, at)| at.elapsed() < TARGET_FOR).map(|(t, _)| t.clone())
    }

    /// The target for ONE request: taken, so a later message typed in the bar never acts in an earlier app.
    pub fn take_target(&self) -> Option<Target> {
        let t = self.target();
        *self.target.lock().unwrap() = None;
        t
    }

    fn forget_target(&self) -> u64 {
        *self.target.lock().unwrap() = None;
        self.gen.fetch_add(1, Ordering::SeqCst) + 1
    }
}

#[derive(Clone, Serialize)]
struct TalkKey {
    down: bool,
}

/// The shortcut plugin, with the handler for the talk key (the only shortcut BHAI registers, Esc aside).
pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    use tauri_plugin_global_shortcut::{Builder, ShortcutState};
    Builder::new()
        .with_handler(|app, shortcut, event| {
            if is_esc(shortcut) {
                if event.state == ShortcutState::Pressed {
                    // Off the UI thread: stopping gives Esc back, which waits for that thread.
                    let app = app.clone();
                    std::thread::spawn(move || crate::stop_watch::esc(&app));
                }
                return;
            }
            match event.state {
                ShortcutState::Pressed => key_down(app),
                ShortcutState::Released => {
                    app.state::<TalkHost>().held.store(false, Ordering::SeqCst);
                    let _ = app.emit_to(ASKBAR, "talk-key", TalkKey { down: false });
                }
            }
        })
        .build()
}

fn is_esc(s: &tauri_plugin_global_shortcut::Shortcut) -> bool {
    s.key == tauri_plugin_global_shortcut::Code::Escape
}

fn key_down(app: &tauri::AppHandle) {
    // The bar never takes the keyboard, so the app in front stays in front; who that is is asked on a thread
    // (the helper may take a moment, and this runs on the UI thread).
    let host = app.state::<TalkHost>();
    let gen = host.forget_target();
    host.held.store(true, Ordering::SeqCst);
    show_askbar(app, false);
    let _ = app.emit_to(ASKBAR, "talk-key", TalkKey { down: true });
    let app = app.clone();
    std::thread::spawn(move || {
        let t = front_app();
        let host = app.state::<TalkHost>();
        let mut g = host.target.lock().unwrap();
        if host.gen.load(Ordering::SeqCst) == gen {
            *g = t.map(|t| (t, Instant::now()));
        }
    });
}

/// The front app by the control helper (macOS: NSWorkspace; Windows/Linux: the focused window's program).
/// BHAI itself counts as nobody.
fn front_app() -> Option<Target> {
    let helper = crate::engine_host::sidecar(bhai_core::control::HELPER);
    if !bhai_core::mac::helper_present(&helper) {
        return None;
    }
    let v = bhai_core::control::run_helper(&helper, &["apps"], None, std::time::Duration::from_secs(3)).ok()?;
    let apps = bhai_core::control::parse_apps(&v).ok()?;
    let a = apps.into_iter().find(|a| a.frontmost)?;
    let me = a.bundle_id.to_lowercase();
    if me.starts_with("com.biswashost.bhai") || me == "bhai" || me.ends_with("bhai.exe") {
        return None;
    }
    Some(Target { name: a.name, id: a.bundle_id })
}

/// (Re)registers the talk key from the saved settings; an error is the plugin's (key taken by another app).
pub fn apply_key(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let host = app.state::<TalkHost>();
    let s = host.talk.get();
    let gs = app.global_shortcut();
    let mut reg = host.registered.lock().unwrap();
    let want = s.enabled.then(|| s.key.clone());
    if *reg == want {
        return Ok(());
    }
    // The new key first: if another app holds it, the old key keeps working.
    if let Some(k) = &want {
        gs.register(k.as_str()).map_err(|e| format!("The talk key {} could not be set: {e}", bhai_core::talk::key_label(k)))?;
    }
    if let Some(old) = reg.take() {
        let _ = gs.unregister(old.as_str());
    }
    *reg = want;
    Ok(())
}

/// The ask bar: small, on top, on every desktop, not in the taskbar. `focus` = the user wants to type into it
/// (tray "Ask BHAI…"); for the talk key it must not take the keyboard from the app the user is speaking about.
pub fn show_askbar(app: &tauri::AppHandle, focus: bool) {
    let w = match app.get_webview_window(ASKBAR) {
        Some(w) => w,
        None => {
            let Ok(w) = WebviewWindowBuilder::new(app, ASKBAR, WebviewUrl::App("index.html?view=askbar".into()))
                .title("BHAI")
                .inner_size(460.0, 168.0)
                .min_inner_size(360.0, 120.0)
                .resizable(true)
                .decorations(false)
                .always_on_top(true)
                .visible_on_all_workspaces(true)
                .skip_taskbar(true)
                .focused(false)
                .visible(false)
                .build()
            else {
                return;
            };
            place_top_centre(&w);
            w
        }
    };
    if focus {
        // Opened by hand (tray): no app was "in front" for this request.
        app.state::<TalkHost>().forget_target();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    #[cfg(target_os = "macos")]
    {
        // orderFrontRegardless: on screen and on top, without making BHAI the active app.
        if let Ok(ptr) = w.ns_window() {
            let ptr = ptr as usize;
            let _ = app.run_on_main_thread(move || unsafe {
                let win: &objc2_app_kit::NSWindow = &*(ptr as *const objc2_app_kit::NSWindow);
                win.orderFrontRegardless();
            });
            return;
        }
    }
    let _ = w.show();
}

pub fn hide_askbar(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window(ASKBAR) {
        let _ = w.hide();
    }
}

fn place_top_centre(w: &tauri::WebviewWindow) {
    if let Ok(Some(m)) = w.primary_monitor() {
        let scale = m.scale_factor();
        let size = m.size().to_logical::<f64>(scale);
        let pos = m.position().to_logical::<f64>(scale);
        let _ = w.set_position(tauri::LogicalPosition::new(pos.x + (size.width - 460.0) / 2.0, pos.y + 64.0));
    }
}

// ---------------------------------------------------------------- companion

#[derive(Clone, Serialize)]
pub struct Point {
    /// Screen points (macOS) / pixels (Windows, Linux) as the control helper reports them.
    pub x: f64,
    pub y: f64,
    pub label: String,
    /// "act" (about to click), "guide" (pointing only), "hide".
    pub kind: String,
}

/// Moves the companion pointer (makes the window on first use). Covers the screen that holds the point.
pub fn companion(app: &tauri::AppHandle, p: Point) {
    if !app.state::<TalkHost>().talk.get().companion {
        return;
    }
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let app = &app2;
        if p.kind == "hide" {
            if let Some(w) = app.get_webview_window(COMPANION) {
                let _ = w.emit("companion", p);
                let _ = w.hide();
            }
            return;
        }
        let w = match app.get_webview_window(COMPANION) {
            Some(w) => w,
            None => {
                let Ok(w) = WebviewWindowBuilder::new(app, COMPANION, WebviewUrl::App("index.html?view=companion".into()))
                    .title("")
                    .decorations(false)
                    .transparent(true)
                    .shadow(false)
                    .always_on_top(true)
                    .visible_on_all_workspaces(true)
                    .skip_taskbar(true)
                    .focused(false)
                    .resizable(false)
                    .visible(false)
                    .build()
                else {
                    return;
                };
                let _ = w.set_ignore_cursor_events(true);
                // The helper's "is that spot covered?" check skips exactly this window.
                #[cfg(target_os = "macos")]
                if let Ok(ptr) = w.ns_window() {
                    let n = unsafe { (*(ptr as *const objc2_app_kit::NSWindow)).windowNumber() };
                    if n > 0 {
                        bhai_core::control::OVERLAY_WINDOWS.lock().unwrap().push(n as u64);
                    }
                }
                w
            }
        };
        // The window covers the monitor with the point; the page gets the point relative to it.
        let mons = w.available_monitors().unwrap_or_default();
        let mac = cfg!(target_os = "macos");
        let hit = mons.iter().find(|m| {
            let s = m.scale_factor();
            let (pos, size) = if mac { (m.position().to_logical::<f64>(s).into(), m.size().to_logical::<f64>(s).into()) } else { (to_f(m.position()), to_fs(m.size())) };
            let (px, py): (f64, f64) = pos;
            let (sw, sh): (f64, f64) = size;
            p.x >= px && p.x < px + sw && p.y >= py && p.y < py + sh
        });
        let Some(m) = hit.or(mons.first()) else { return };
        let s = m.scale_factor();
        let (ox, oy, sw, sh) = if mac {
            let pos = m.position().to_logical::<f64>(s);
            let size = m.size().to_logical::<f64>(s);
            (pos.x, pos.y, size.width, size.height)
        } else {
            let (x, y) = to_f(m.position());
            let (w2, h2) = to_fs(m.size());
            (x, y, w2, h2)
        };
        if mac {
            let _ = w.set_position(tauri::LogicalPosition::new(ox, oy));
            let _ = w.set_size(tauri::LogicalSize::new(sw, sh));
        } else {
            let _ = w.set_position(tauri::PhysicalPosition::new(ox, oy));
            let _ = w.set_size(tauri::PhysicalSize::new(sw, sh));
        }
        let _ = w.set_ignore_cursor_events(true);
        // Page coordinates are CSS pixels: macOS points are already that; elsewhere divide by the scale.
        let (rx, ry) = if mac { (p.x - ox, p.y - oy) } else { ((p.x - ox) / s, (p.y - oy) / s) };
        let rel = Point { x: rx, y: ry, ..p };
        show_no_focus(app, &w);
        let _ = w.emit("companion", rel);
    });
}

fn to_f(p: &tauri::PhysicalPosition<i32>) -> (f64, f64) {
    (p.x as f64, p.y as f64)
}
fn to_fs(p: &tauri::PhysicalSize<u32>) -> (f64, f64) {
    (p.width as f64, p.height as f64)
}

fn show_no_focus(_app: &tauri::AppHandle, w: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        if let Ok(ptr) = w.ns_window() {
            unsafe {
                let win: &objc2_app_kit::NSWindow = &*(ptr as *const objc2_app_kit::NSWindow);
                win.orderFrontRegardless();
            }
            return;
        }
    }
    let _ = w.show();
}
