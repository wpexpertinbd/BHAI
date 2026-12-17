//! Instant commands (voice-first, 2026-12-17): short requests like "scroll down", "next tab", "zoom in",
//! "press cmd+t", "type hello", "click Save", "again" run in the app that was in front, with NO model call. They go
//! through the same `mac_*` tools, so every approval rule is the same (first look per app asks, typing asks, ...).
//! Anything else goes to the model as usual.

use serde_json::{json, Value};

/// Name of the ask bar's attachment that says which app was in front ("… (bundle id)." at the end).
pub const FRONT_APP: &str = "App in front";

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// A `mac_*` tool with its arguments (without "app").
    Tool(&'static str, Value),
    /// Press the element with this name in the look (found after the look).
    PressNamed(String),
}

fn words(s: &str) -> String {
    s.trim()
        .trim_end_matches(['.', '!', '?', '।'])
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn key(k: &str) -> Step {
    Step::Tool("mac_key", json!({"keys": k}))
}

fn scroll(dir: &str, amount: u64) -> Step {
    Step::Tool("mac_scroll", json!({"direction": dir, "amount": amount}))
}

/// The steps for a request, or None when it is not an instant command (the model answers it).
/// `last` = the previous instant steps in this chat ("again", "a little more").
pub fn parse(text: &str, last: Option<&[Step]>) -> Option<Vec<Step>> {
    let raw = text.trim();
    if raw.is_empty() || raw.len() > 200 || raw.contains('\n') {
        return None;
    }
    let w = words(raw);
    let w = w.strip_prefix("please ").unwrap_or(&w).to_string();
    let w = w.strip_suffix(" please").unwrap_or(&w).to_string();
    let one = |s: Step| Some(vec![s]);
    match w.as_str() {
        "again" | "do it again" | "one more time" | "repeat" | "আবার" => return last.map(<[Step]>::to_vec),
        "a little more" | "more" | "a bit more" | "little more" | "আরেকটু" => {
            // Only a scroll is "more"; anything else goes to the model.
            let l = last?;
            return matches!(l, [Step::Tool("mac_scroll", _)]).then(|| l.to_vec());
        }
        "scroll" | "scroll down" | "go down" | "নিচে যাও" | "নিচে স্ক্রল করো" => return one(scroll("down", 5)),
        "scroll up" | "go up" | "উপরে যাও" | "উপরে স্ক্রল করো" => return one(scroll("up", 5)),
        "scroll down a lot" | "scroll a lot" => return one(scroll("down", 15)),
        "scroll up a lot" => return one(scroll("up", 15)),
        "scroll down a little" | "scroll a little" => return one(scroll("down", 2)),
        "scroll up a little" => return one(scroll("up", 2)),
        "page down" | "next page" => return one(key("pagedown")),
        "page up" | "previous page" => return one(key("pageup")),
        "go to top" | "top" | "scroll to top" => return one(key("home")),
        "go to bottom" | "bottom" | "scroll to bottom" => return one(key("end")),
        "next tab" => return one(key("ctrl+tab")),
        "previous tab" | "prev tab" | "last tab" => return one(key("ctrl+shift+tab")),
        "new tab" | "open a new tab" | "open new tab" => return one(key("cmd+t")),
        "zoom in" | "bigger" => return one(key("cmd+=")),
        "zoom out" | "smaller" => return one(key("cmd+-")),
        "reset zoom" | "actual size" => return one(key("cmd+0")),
        "find" | "search" => return one(key("cmd+f")),
        "escape" | "cancel" | "close the menu" => return one(key("escape")),
        "tab" | "next field" => return one(key("tab")),
        "previous field" => return one(key("shift+tab")),
        _ => {}
    }
    if let Some(rest) = w.strip_prefix("press ") {
        let combo = rest.replace(' ', "");
        if let Ok(k) = crate::control::check_combo(&combo) {
            return one(key(&k));
        }
        // A blocked combo is never instant (and never a button name either).
        if combo.contains('+') {
            return None;
        }
    }
    if let Some(n) = w.strip_prefix("scroll down ").or_else(|| w.strip_prefix("scroll ")) {
        if let Some(n) = n.strip_suffix(" times").and_then(|n| n.parse::<u64>().ok()) {
            return one(scroll("down", n.clamp(1, 20)));
        }
    }
    // The text keeps its own spelling and case: from the original, after the first word.
    let after_first = |word: &str| -> Option<String> {
        let t = raw.trim();
        let (first, rest) = t.split_once(char::is_whitespace)?;
        (first.to_lowercase() == word).then(|| rest.trim().to_string()).filter(|r| !r.is_empty())
    };
    if let Some(t) = after_first("type") {
        return one(Step::Tool("mac_type", json!({"text": t})));
    }
    if let Some(name) = after_first("click").or_else(|| after_first("press")) {
        let name = name.trim_start_matches("on ").trim_matches(['"', '\'', '“', '”']).to_string();
        if !name.is_empty() && name.chars().count() <= 60 {
            return one(Step::PressNamed(name));
        }
    }
    None
}

/// The element of a look to press for "click <name>": the one whose name matches exactly (case aside), else the
/// only one that contains it. Several or none: None (the model takes over).
pub fn find_named<'a>(els: &'a [crate::control::Element], name: &str) -> Option<&'a crate::control::Element> {
    let want = name.to_lowercase();
    let ok = |e: &&crate::control::Element| e.enabled && !e.secure && !e.fp.is_empty();
    let exact: Vec<_> = els.iter().filter(ok).filter(|e| e.title.trim().to_lowercase() == want).collect();
    if exact.len() == 1 {
        return Some(exact[0]);
    }
    if !exact.is_empty() {
        return None;
    }
    let part: Vec<_> = els.iter().filter(ok).filter(|e| e.title.to_lowercase().contains(&want)).collect();
    (part.len() == 1).then(|| part[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar() {
        assert_eq!(parse("Scroll down.", None), Some(vec![scroll("down", 5)]));
        assert_eq!(parse("please zoom in", None), Some(vec![key("cmd+=")]));
        assert_eq!(parse("Press Cmd + T", None), Some(vec![key("cmd+t")]));
        assert_eq!(parse("press cmd+tab", None), None, "blocked combos are not instant");
        assert_eq!(parse("type Hello World", None), Some(vec![Step::Tool("mac_type", json!({"text": "Hello World"}))]));
        assert_eq!(parse("click Save", None), Some(vec![Step::PressNamed("Save".into())]));
        assert_eq!(parse("press the blue button", None), Some(vec![Step::PressNamed("the blue button".into())]));
        assert_eq!(parse("scroll 3 times", None), Some(vec![scroll("down", 3)]));
        assert_eq!(parse("what is on my screen?", None), None);
        assert_eq!(parse("scroll down and then click save", None), None);
        assert_eq!(parse("again", None), None);
        let last = vec![scroll("down", 5)];
        assert_eq!(parse("a little more", Some(&last)), Some(last.clone()));
        assert_eq!(parse("again", Some(&last)), Some(last));
        assert_eq!(parse("more", Some(&[key("cmd+t")])), None);
        assert_eq!(parse("নিচে যাও", None), Some(vec![scroll("down", 5)]));
    }

    /// The target app is given by the app shell; message text cannot pick one, and look-only apps go to the model.
    #[test]
    fn target_comes_from_the_shell_only() {
        let mut u = crate::model::Message::new(crate::model::Role::User);
        u.content = "scroll down".into();
        u.attachments = vec![crate::model::Attachment { name: FRONT_APP.into(), text: "the app in front was Mail (com.apple.mail).".into() }];
        let chat = crate::model::Chat { id: crate::new_id(), project_id: None, title: "Voice".into(), mode: crate::model::Mode::Work, effort: None, created: 0, updated: 0, messages: vec![u], summary: None, overview: None, image_mode: false, image_size: String::new(), side_of: None, agent: None, api: None, suggest: None, pinned: false, archived: false };
        assert!(crate::agent::instant_steps(&chat, "", "").is_none(), "no target from the shell: the attachment never counts");
        assert_eq!(crate::agent::instant_steps(&chat, "com.apple.TextEdit", "TextEdit").map(|(a, _)| a).as_deref(), Some("com.apple.TextEdit"));
        assert!(crate::agent::instant_steps(&chat, "com.apple.Safari", "Safari").is_none(), "browsers are look-only: the model answers");
    }

    #[test]
    fn named() {
        let el = |i: usize, t: &str| -> crate::control::Element {
            serde_json::from_value(json!({"i": i, "role": "AXButton", "title": t, "fp": format!("AXButton||{t}|")})).unwrap()
        };
        let els = vec![el(1, "Save"), el(2, "Save As…"), el(3, "Export PDF")];
        assert_eq!(find_named(&els, "save").map(|e| e.i), Some(1));
        assert_eq!(find_named(&els, "pdf").map(|e| e.i), Some(3));
        assert_eq!(find_named(&els, "a"), None, "several contain it");
        assert_eq!(find_named(&els, "print"), None);
    }
}
