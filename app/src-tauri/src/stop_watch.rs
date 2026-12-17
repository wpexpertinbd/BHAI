//! Esc twice stops everything (voice-first, 2026-12-17). Esc is taken from other apps ONLY while a chat is
//! controlling an app (from its first app action until that answer ends), so Esc works normally the rest of the
//! time. Esc once shows "Press Esc again to stop" in the ask bar; a second Esc within 1.5 s stops those chats.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{Emitter, Manager};

static ARMED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static LAST_ESC: Mutex<Option<Instant>> = Mutex::new(None);
const TWICE: Duration = Duration::from_millis(1500);

/// A chat started acting in another app.
/// Registering and unregistering Esc happen under the same lock as the set, so a chat arming while the last
/// other one disarms can never end with Esc unregistered (or registered twice).
pub fn arm(app: &tauri::AppHandle, chat_id: &str) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let mut g = ARMED.lock().unwrap();
    let set = g.get_or_insert_with(HashSet::new);
    if set.is_empty() {
        // A new armed period: an Esc from before it is not the first of two.
        *LAST_ESC.lock().unwrap() = None;
        let _ = app.global_shortcut().register("Escape");
    }
    set.insert(chat_id.to_string());
}

/// The chat's answer ended (or it was stopped).
pub fn disarm(app: &tauri::AppHandle, chat_id: &str) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let now_empty = {
        let mut g = ARMED.lock().unwrap();
        let Some(set) = g.as_mut() else { return };
        if !set.remove(chat_id) {
            return;
        }
        let empty = set.is_empty();
        if empty {
            let _ = app.global_shortcut().unregister("Escape");
            *LAST_ESC.lock().unwrap() = None;
        }
        empty
    };
    if now_empty {
        crate::talk_host::companion(app, crate::talk_host::Point { x: 0.0, y: 0.0, label: String::new(), kind: "hide".into() });
    }
}

pub fn esc(app: &tauri::AppHandle) {
    let twice = {
        let mut last = LAST_ESC.lock().unwrap();
        let t = last.is_some_and(|l| l.elapsed() < TWICE);
        *last = if t { None } else { Some(Instant::now()) };
        t
    };
    if !twice {
        let _ = app.emit_to(crate::talk_host::ASKBAR, "esc-once", ());
        return;
    }
    let chats: Vec<String> = ARMED.lock().unwrap().as_ref().map(|s| s.iter().cloned().collect()).unwrap_or_default();
    for c in &chats {
        crate::stop(app.state::<crate::AppState>(), c.clone());
        disarm(app, c);
    }
    let _ = app.emit_to(crate::talk_host::ASKBAR, "stopped-all", ());
}
