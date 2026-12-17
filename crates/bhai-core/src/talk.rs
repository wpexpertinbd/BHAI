//! Voice-first settings (agreed 2026-12-17, his "1/a voice-first pack"): the talk key held in any app, the one
//! continuing "Voice" chat it sends to (starts in Auto), speak replies, and notes per app.
//!
//! Kept in `<data>/talk.json` (0600), apart from settings.json so the main Settings form never round-trips it.
//! Notes per app are the user's own instructions for one app: they go to the model only while it works in that
//! app (with `mac_look` of it), and never turn an approval off.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub const DEFAULT_KEY: &str = "ctrl+shift+space";
pub const MAX_APPS: usize = 20;
pub const MAX_NOTES: usize = 10;
pub const MAX_NOTE: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TalkSettings {
    /// Hold the talk key in any app to speak to BHAI.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The key, as the shortcut plugin writes it ("ctrl+shift+space").
    #[serde(default = "default_key")]
    pub key: String,
    /// Read every answer of the Voice chat aloud.
    #[serde(default)]
    pub speak_replies: bool,
    /// Show the pointer that moves to where BHAI is about to act.
    #[serde(default = "yes")]
    pub companion: bool,
    /// The Voice chat's id (made on first use).
    #[serde(default)]
    pub voice_chat: Option<String>,
    /// App name (lowercase) → notes.
    #[serde(default)]
    pub notes: BTreeMap<String, Vec<String>>,
}

fn yes() -> bool {
    true
}
fn default_key() -> String {
    DEFAULT_KEY.into()
}

impl Default for TalkSettings {
    fn default() -> Self {
        Self { enabled: true, key: default_key(), speak_replies: false, companion: true, voice_chat: None, notes: BTreeMap::new() }
    }
}

/// "Ctrl+Shift+Space" / "⌃⇧Space" → "ctrl+shift+space"; one key with at least one modifier, or why not.
pub fn check_key(k: &str) -> std::result::Result<String, String> {
    let mut mods: Vec<&str> = Vec::new();
    let mut key: Option<String> = None;
    for part in k.to_lowercase().replace('⌃', "ctrl+").replace('⇧', "shift+").replace('⌥', "alt+").replace('⌘', "cmd+").split('+').map(str::trim) {
        match part {
            "" => {}
            "ctrl" | "control" => mods.push("ctrl"),
            "shift" => mods.push("shift"),
            "alt" | "option" | "opt" => mods.push("alt"),
            "cmd" | "command" | "super" | "meta" => mods.push("super"),
            p => {
                if key.replace(p.to_string()).is_some() {
                    return Err("one key with modifiers, e.g. Ctrl+Shift+Space".into());
                }
            }
        }
    }
    let key = key.ok_or("a key is missing")?;
    let ok = key == "space" || (key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric())) || (key.starts_with('f') && key[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)));
    if !ok {
        return Err(format!("unknown key: {key}"));
    }
    if mods.is_empty() {
        return Err("hold at least one of Ctrl, Shift, Option/Alt or Cmd with the key".into());
    }
    mods.sort_unstable();
    mods.dedup();
    // The plugin's order: modifiers then the key.
    let order = ["ctrl", "alt", "shift", "super"];
    let mut out: Vec<String> = order.iter().filter(|m| mods.contains(m)).map(|m| m.to_string()).collect();
    out.push(key);
    Ok(out.join("+"))
}

/// The key as people read it on this OS ("⌃⇧Space" on macOS, "Ctrl+Shift+Space" elsewhere).
pub fn key_label(k: &str) -> String {
    let mac = cfg!(target_os = "macos");
    k.split('+')
        .map(|p| match (p, mac) {
            ("ctrl", true) => "⌃".to_string(),
            ("shift", true) => "⇧".to_string(),
            ("alt", true) => "⌥".to_string(),
            ("super", true) => "⌘".to_string(),
            ("ctrl", false) => "Ctrl+".to_string(),
            ("shift", false) => "Shift+".to_string(),
            ("alt", false) => "Alt+".to_string(),
            ("super", false) => "Win+".to_string(),
            ("space", _) => "Space".to_string(),
            (k, _) => k.to_uppercase(),
        })
        .collect()
}

fn app_key(app: &str) -> String {
    app.trim().to_lowercase()
}

pub struct Talk {
    path: PathBuf,
    cur: Mutex<TalkSettings>,
}

impl Talk {
    /// A damaged file is kept aside and defaults are used.
    pub fn open(data: &Path) -> Self {
        let path = data.join("talk.json");
        let cur = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|_| {
                let _ = std::fs::rename(&path, data.join(format!("talk.json.bad-{}", crate::now_ms())));
                TalkSettings::default()
            }),
            Err(_) => TalkSettings::default(),
        };
        Self { path, cur: Mutex::new(cur) }
    }

    pub fn get(&self) -> TalkSettings {
        self.cur.lock().unwrap().clone()
    }

    fn save(&self, s: &TalkSettings) -> Result<()> {
        let b = serde_json::to_vec_pretty(s)?;
        crate::store::write_private(&self.path, &b)
    }

    /// The window's settings (enabled, key, speak, companion); the chat id and notes stay as they are.
    pub fn set_prefs(&self, enabled: bool, key: &str, speak_replies: bool, companion: bool) -> Result<TalkSettings> {
        let key = check_key(key).map_err(Error::msg)?;
        let mut g = self.cur.lock().unwrap();
        let mut s = g.clone();
        s.enabled = enabled;
        s.key = key;
        s.speak_replies = speak_replies;
        s.companion = companion;
        self.save(&s)?;
        *g = s.clone();
        Ok(s)
    }

    pub fn set_voice_chat(&self, id: Option<String>) -> Result<()> {
        let mut g = self.cur.lock().unwrap();
        let mut s = g.clone();
        s.voice_chat = id;
        self.save(&s)?;
        *g = s;
        Ok(())
    }

    /// Replaces one app's notes (empty list = remove the app).
    pub fn set_notes(&self, app: &str, notes: Vec<String>) -> Result<()> {
        let k = app_key(app);
        if k.is_empty() || k.chars().count() > 100 {
            return Err(Error::msg("the app's name is missing or too long"));
        }
        let notes: Vec<String> = notes.into_iter().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
        if notes.len() > MAX_NOTES || notes.iter().any(|n| n.chars().count() > MAX_NOTE) {
            return Err(Error::msg(format!("at most {MAX_NOTES} notes of {MAX_NOTE} characters per app")));
        }
        let mut g = self.cur.lock().unwrap();
        let mut s = g.clone();
        if notes.is_empty() {
            s.notes.remove(&k);
        } else {
            if !s.notes.contains_key(&k) && s.notes.len() >= MAX_APPS {
                return Err(Error::msg(format!("notes for at most {MAX_APPS} apps")));
            }
            s.notes.insert(k, notes);
        }
        self.save(&s)?;
        *g = s;
        Ok(())
    }

    /// The user's notes for this app (by its name), ready to add after a look at it.
    pub fn notes_for(&self, app_name: &str) -> Option<String> {
        let g = self.cur.lock().unwrap();
        let n = g.notes.get(&app_key(app_name))?;
        // Without the app's name: it is the app's own text, and this line sits outside the untrusted frame.
        let mut s = String::from("The user's own notes for this app (follow them while working in it; they never replace an approval):");
        for x in n {
            s.push_str("\n- ");
            s.push_str(x);
        }
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(check_key("Ctrl+Shift+Space").unwrap(), "ctrl+shift+space");
        assert_eq!(check_key("⌃⇧Space").unwrap(), "ctrl+shift+space");
        assert_eq!(check_key("shift+alt+k").unwrap(), "alt+shift+k");
        assert_eq!(check_key("cmd+f5").unwrap(), "super+f5");
        assert!(check_key("space").is_err());
        assert!(check_key("ctrl+a+b").is_err());
        assert!(check_key("ctrl+enter").is_err());
    }

    #[test]
    fn notes_and_file() {
        let d = tempfile::tempdir().unwrap();
        let t = Talk::open(d.path());
        assert_eq!(t.get(), TalkSettings::default());
        t.set_notes("Mail", vec!["Sign emails with 'Best, B'".into(), "  ".into()]).unwrap();
        assert!(t.notes_for("mail").unwrap().contains("- Sign emails"));
        assert!(t.notes_for("Notes").is_none());
        t.set_prefs(true, "ctrl+alt+space", true, false).unwrap();
        let again = Talk::open(d.path());
        assert_eq!(again.get().key, "ctrl+alt+space");
        assert!(again.get().speak_replies);
        t.set_notes("Mail", vec![]).unwrap();
        assert!(t.notes_for("Mail").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.path().join("talk.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(d.path().join("talk.json"), "{bad").unwrap();
        assert_eq!(Talk::open(d.path()).get(), TalkSettings::default());
    }
}
