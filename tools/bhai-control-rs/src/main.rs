//! bhai-control for Windows and Linux: lets BHAI look at and work in ONE other app through the OS's accessibility
//! interface (Windows: UI Automation; Linux: AT-SPI2), buttons and fields by name first, screen points only as a
//! fallback. The same commands, answers and rules as the macOS helper (tools/bhai-control/main.swift), so BHAI's
//! core talks to all three the same way:
//!
//!   status                                         {"accessibility": bool, "screen": bool, "os", "session", "note"}
//!   apps                                           {"apps": [{name, bundle_id, pid, frontmost, refused}]}
//!   tree  <app> [--max N] [--menus]                {app, pid, window{title,frame,id}, snapshot, focus{i,fp}, count, cut, elements[...]}
//!   press <app> <snapshot> <i> <fp> [--max N] [--menus]       {ok, did, changed}
//!   focus <app> <snapshot> <i> <fp> [--max N] [--menus]       {ok, did, changed}
//!   set   <app> <snapshot> <i> <fp> --text-stdin [--max N] [--menus]   {ok, did, changed}
//!   type  <app> --text-stdin --snapshot S [--max N] [--menus] --focused <i> <fp>   {ok, did, typed}
//!   key   <app> <combo> --snapshot S --focused <i> <fp> [--max N] [--menus]   {ok, did}
//!   click <app> <x> <y> --snapshot S --frame x,y,w,h [--max N] [--menus]   {ok, did}
//!   scroll <app> <x> <y> <dy>                      {ok, did}
//!   shot  <app> <out.png>                          {ok, file, window_id, frame, width, height, scale}
//!
//! `<app>` is the id from `apps` (the program's file name: `notepad.exe`, `gnome-calculator`). One command per run,
//! one JSON object on stdout; a refusal or failure is {"error": "..."} with exit code 1. Never reads or types into
//! a password field. Every action is checked against the look the user approved (the snapshot token): see the top
//! of the Swift helper for what it binds.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code, unused_imports))]

mod class;
mod proto;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;

#[allow(unused_imports)]
use proto::{Args, Combo, Found, Res, Snap, CHANGED};
use serde_json::{json, Value};

/// A running app as `apps` lists it.
#[derive(Debug, Clone)]
pub struct AppInfo {
    pub name: String,
    pub id: String,
    pub pid: i64,
    pub frontmost: bool,
    pub refused: bool,
}

/// What each OS provides. Everything that decides (look tokens, fingerprints, the keyboard checks, the order of
/// the checks) is in `run` below and is the same on every OS.
#[allow(dead_code)]
pub trait Backend {
    type El: Clone;
    type App;

    fn status(&self) -> Value;
    /// Seconds since the last mouse/keyboard input (None: this system can't tell, e.g. Wayland).
    fn idle(&self) -> Option<f64> {
        None
    }
    fn apps(&self) -> Res<Vec<AppInfo>>;
    /// A running app by id; refused apps (`class`) and apps BHAI cannot control (Windows: run as administrator)
    /// are refused here.
    fn find_app(&self, id: &str) -> Res<Self::App>;
    fn app_name(&self, app: &Self::App) -> String;
    fn app_pid(&self, app: &Self::App) -> i64;
    fn app_class(&self, app: &Self::App) -> class::Class;
    /// One walk of the app's front window (and its menu bar with `menus`). "no window" when there is none.
    fn snapshot(&self, app: &Self::App, max: usize, menus: bool) -> Res<Snap<Self::El>>;
    /// What has the keyboard in this app now (None = nothing in it).
    fn focused(&self, app: &Self::App) -> Option<Self::El>;
    fn same(&self, a: &Self::El, b: &Self::El) -> bool;
    /// A password field, asked from the element itself now.
    fn secure(&self, e: &Self::El) -> bool;
    /// Does the element say it has the keyboard?
    fn has_focus(&self, e: &Self::El) -> bool;
    /// The `unlisted_focus` fingerprint of an element the walk did not list.
    fn describe(&self, e: &Self::El, window: [f64; 4]) -> String;
    fn front_is(&self, app: &Self::App) -> bool;
    fn bring_to_front(&self, app: &Self::App) -> Res<()>;
    /// The OS's own "a password is being typed" state (macOS secure input). False where the OS has none.
    fn secure_input(&self) -> bool {
        false
    }
    fn press(&self, app: &Self::App, f: &Found<Self::El>) -> Res<String>;
    fn focus_el(&self, f: &Found<Self::El>) -> Res<()>;
    fn set_text(&self, f: &Found<Self::El>, text: &str) -> Res<()>;
    fn post_key(&self, app: &Self::App, c: &Combo) -> Res<()>;
    /// One character of typed text ('\n' = Return, '\t' = Tab) into `target`, which has the keyboard.
    fn type_char(&self, app: &Self::App, target: &Self::El, ch: char) -> Res<()>;
    /// A click at a screen point: brings the app to the front, checks nothing covers the spot (and with `window`
    /// that it is exactly that window), then clicks.
    fn click(&self, app: &Self::App, x: f64, y: f64, window: Option<u64>) -> Res<()>;
    fn scroll(&self, app: &Self::App, x: f64, y: f64, lines: i32) -> Res<()>;
    /// Where window `number` of this app is now.
    fn window_rect(&self, app: &Self::App, number: u64) -> Option<[f64; 4]>;
    /// A picture of the app's front window into `out` (absolute .png, new): (window number, frame, width, height).
    fn shot(&self, app: &Self::App, out: &str) -> Res<(u64, [f64; 4], u32, u32)>;
}

fn print(v: &Value) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn main() {
    let args = Args::new(std::env::args().skip(1).collect());
    let r = dispatch(args);
    match r {
        Ok(v) => {
            print(&v);
            std::process::exit(0)
        }
        Err(e) => {
            print(&json!({"error": e}));
            std::process::exit(1)
        }
    }
}

#[cfg(windows)]
fn dispatch(args: Args) -> Res<Value> {
    let b = win::Win::new()?;
    run(&b, args)
}

#[cfg(target_os = "linux")]
fn dispatch(args: Args) -> Res<Value> {
    let b = linux::Linux::new(args.get(0) == Some("status"))?;
    run(&b, args)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn dispatch(_args: Args) -> Res<Value> {
    Err("this helper is for Windows and Linux; macOS uses tools/bhai-control (Swift)".into())
}

// ---------------------------------------------------------------- the commands (same flow as the Swift helper)

/// Before an approved action: walks the window again and compares it with the look the approval was for. Another
/// window, document, selection or dialog text = refused. Returns the new walk and whether the content (every
/// element, in order) is the same too.
#[allow(dead_code)]
fn recheck<B: Backend>(b: &B, app: &B::App, snapshot: &str, max: usize, menus: bool) -> Res<(Snap<B::El>, bool)> {
    let (content, context) = proto::split_token(snapshot).ok_or_else(|| CHANGED.to_string())?;
    let s = b.snapshot(app, max, menus)?;
    if s.context_hash() != context {
        return Err(CHANGED.into());
    }
    let same = s.content_hash() == content;
    Ok((s, same))
}

/// What has the keyboard, as the look records it: (n, fp) = element n of the walk; (0, "-") = nothing;
/// (0, "role|subrole|name|x,y,w,h") = something the walk does not list.
#[allow(dead_code)]
fn focus_of<B: Backend>(b: &B, s: &Snap<B::El>, app: &B::App) -> (usize, String) {
    let Some(f) = b.focused(app) else { return (0, "-".into()) };
    if let Some(n) = s.found.iter().position(|e| b.same(&e.el, &f)) {
        return (n + 1, s.found[n].fp.clone());
    }
    (0, b.describe(&f, s.frame))
}

/// Is the keyboard still where the look had it?
#[allow(dead_code)]
fn same_focus<B: Backend>(b: &B, s: &Snap<B::El>, same: bool, app: &B::App, i: usize, fp: &str) -> bool {
    let (ni, nfp) = focus_of(b, s, app);
    if i == 0 {
        return ni == 0 && nfp == fp;
    }
    let Some(k) = proto::locate(&s.found, same, i, fp) else { return false };
    ni > 0 && b.same(&s.found[k].el, &s.found[ni - 1].el)
}

/// Checked before EVERY typed character: this app is still in front, no password field has the keyboard, and some
/// field of this app does. Anything else stops the typing right there.
#[allow(dead_code)]
fn typing_target<B: Backend>(b: &B, app: &B::App, typed: usize) -> Res<B::El> {
    let after = if typed > 0 { format!("stopped after {typed} characters") } else { String::new() };
    if !b.front_is(app) {
        return Err(if typed > 0 { format!("stopped: another app came to the front after {typed} characters") } else { "could not bring the app to the front".into() });
    }
    if b.secure_input() {
        return Err(format!("secure: {after}"));
    }
    let f = b.focused(app).ok_or_else(|| {
        if typed > 0 {
            format!("stopped: no field has the keyboard any more after {typed} characters")
        } else {
            "no field has the keyboard in this app".to_string()
        }
    })?;
    if b.secure(&f) {
        return Err(format!("secure: {after}"));
    }
    Ok(f)
}

/// After a Tab or Return the app moves the keyboard a moment later: wait until two readings agree (≤1.5 s).
#[allow(dead_code)]
fn settle_focus<B: Backend>(b: &B, app: &B::App) {
    use std::time::{Duration, Instant};
    std::thread::sleep(Duration::from_millis(100));
    let mut last = b.focused(app);
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        let now = b.focused(app);
        match (&last, &now) {
            (Some(a), Some(c)) if b.same(a, c) => return,
            (None, None) => return,
            _ => {}
        }
        last = now;
    }
}

#[allow(dead_code)]
fn need_class(b: &impl Backend, c: class::Class, typing: bool) -> Res<()> {
    let _ = b;
    if !class::may_act(c) || (typing && !class::may_type(c)) {
        return Err("refused: read only".into());
    }
    Ok(())
}

/// The element a press/set/focus means, in the window the look showed.
#[allow(dead_code)]
fn pick<B: Backend>(b: &B, app: &B::App, a: &mut Args) -> Res<(Found<B::El>, bool)> {
    let (max, menus) = a.max_menus();
    if a.len() < 5 {
        return Err("usage: <cmd> <app> <snapshot> <i> <fp>".into());
    }
    let i: usize = a.get(3).unwrap_or("").parse().map_err(|_| "usage: <cmd> <app> <snapshot> <i> <fp>".to_string())?;
    let (s, same) = recheck(b, app, a.get(2).unwrap_or(""), max, menus)?;
    let k = proto::locate(&s.found, same, i, a.get(4).unwrap_or("")).ok_or_else(|| CHANGED.to_string())?;
    Ok((s.found[k].clone(), !same))
}

/// --snapshot S [--max N] [--menus] of type, key and click.
#[allow(dead_code)]
fn look_options(a: &mut Args) -> Res<(String, usize, bool)> {
    let (max, menus) = a.max_menus();
    let snap = a.option("--snapshot").ok_or("usage: --snapshot <snapshot> is missing")?;
    Ok((snap, max, menus))
}

#[allow(dead_code)]
pub fn run<B: Backend>(b: &B, mut a: Args) -> Res<Value> {
    let cmd = a.get(0).ok_or("usage: bhai-control status|apps|tree|press|focus|set|type|key|click|scroll|shot")?.to_string();
    match cmd.as_str() {
        "status" => Ok(b.status()),
        "idle" => Ok(json!({"idle": b.idle()})),
        "apps" => {
            let list: Vec<Value> = b
                .apps()?
                .into_iter()
                .map(|x| json!({"name": x.name, "bundle_id": x.id, "pid": x.pid, "frontmost": x.frontmost, "refused": x.refused}))
                .collect();
            Ok(json!({"apps": list}))
        }
        "tree" => {
            let (max, menus) = a.max_menus();
            if a.len() != 2 {
                return Err("usage: tree <app> [--max N] [--menus]".into());
            }
            let app = b.find_app(a.get(1).unwrap_or(""))?;
            let s = b.snapshot(&app, max, menus)?;
            let focus = focus_of(b, &s, &app);
            Ok(proto::tree_json(&b.app_name(&app), b.app_pid(&app), &s, focus))
        }
        "press" | "focus" | "set" => {
            let from_stdin = a.switch("--text-stdin");
            if a.len() < 2 {
                return Err("usage".into());
            }
            let app = b.find_app(a.get(1).unwrap_or(""))?;
            need_class(b, b.app_class(&app), false)?;
            if cmd == "set" && !from_stdin {
                return Err("set needs --text-stdin".into());
            }
            let text = if cmd == "set" { proto::read_stdin(20_000)? } else { String::new() };
            let (e, changed) = pick(b, &app, &mut a)?;
            if !e.enabled && cmd != "focus" {
                return Err("disabled: that element is greyed out".into());
            }
            match cmd.as_str() {
                "focus" => {
                    b.focus_el(&e)?;
                    Ok(json!({"ok": true, "did": "focus", "changed": changed}))
                }
                "set" => {
                    if e.secure || b.secure(&e.el) {
                        return Err("secure".into());
                    }
                    if !matches!(e.role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox") {
                        return Err("not a text field".into());
                    }
                    b.set_text(&e, &text)?;
                    Ok(json!({"ok": true, "did": "set", "changed": changed}))
                }
                _ => {
                    let did = b.press(&app, &e)?;
                    Ok(json!({"ok": true, "did": did, "changed": changed}))
                }
            }
        }
        "type" => {
            let named = a.focused()?;
            let (snapshot, max, menus) = look_options(&mut a)?;
            if !a.switch("--text-stdin") || a.len() != 2 {
                return Err("usage: type <app> --text-stdin --snapshot <snapshot>".into());
            }
            let app = b.find_app(a.get(1).unwrap_or(""))?;
            need_class(b, b.app_class(&app), true)?;
            let text = proto::read_stdin(4000)?;
            if !proto::typable(&text) {
                return Err("refused: the text has control characters; only text, Return and Tab can be typed".into());
            }
            let (s, same) = recheck(b, &app, &snapshot, max, menus)?;
            let (fi, ffp) = named.ok_or("usage: type needs --focused <i> <fp>")?;
            let mut field: Option<B::El> = None;
            if fi > 0 {
                let k = proto::locate(&s.found, same, fi, &ffp).ok_or_else(|| CHANGED.to_string())?;
                if s.found[k].secure {
                    return Err("secure".into());
                }
                field = Some(s.found[k].el.clone());
            }
            let was_front = b.front_is(&app);
            b.bring_to_front(&app)?;
            if !was_front {
                settle_focus(b, &app);
            }
            // Coming to the front can put another window of the app on top: the look must still hold now.
            let (s2, same2) = recheck(b, &app, &snapshot, max, menus)?;
            if !same_focus(b, &s2, same2, &app, fi, &ffp) {
                return Err("changed: another field has the keyboard now; look again".into());
            }
            let first = typing_target(b, &app, 0)?;
            if let Some(e) = &field {
                if !(b.same(e, &first) || b.has_focus(e)) {
                    return Err("changed: another field has the keyboard now; look again".into());
                }
            }
            let mut typed = 0usize;
            let mut settle = false;
            let mut last = first;
            for ch in proto::typed_units(&text) {
                if settle {
                    // A Tab or Return of the approved text may move the keyboard (the card says so).
                    settle_focus(b, &app);
                    settle = false;
                    last = typing_target(b, &app, typed)?;
                } else {
                    let now = typing_target(b, &app, typed)?;
                    if !b.same(&now, &last) {
                        return Err(format!("moved: stopped after {typed} characters"));
                    }
                }
                b.type_char(&app, &last, ch)?;
                if ch == '\n' || ch == '\t' {
                    settle = true;
                }
                typed += 1;
            }
            Ok(json!({"ok": true, "did": "type", "typed": typed}))
        }
        "key" => {
            let named = a.focused()?;
            let (snapshot, max, menus) = look_options(&mut a)?;
            let (fi, ffp) = match named {
                Some(n) if a.len() == 3 => n,
                _ => return Err("usage: key <app> <combo> --snapshot <snapshot> --focused <i> <fp>".into()),
            };
            let app = b.find_app(a.get(1).unwrap_or(""))?;
            need_class(b, b.app_class(&app), true)?;
            let combo = proto::parse_combo(a.get(2).unwrap_or(""))?;
            recheck(b, &app, &snapshot, max, menus)?;
            let was_front = b.front_is(&app);
            b.bring_to_front(&app)?;
            if !was_front {
                settle_focus(b, &app);
            }
            let (s, same) = recheck(b, &app, &snapshot, max, menus)?;
            if b.secure_input() || b.focused(&app).is_some_and(|f| b.secure(&f)) {
                return Err("secure".into());
            }
            if !same_focus(b, &s, same, &app, fi, &ffp) {
                return Err("changed: the keyboard is not where it was in the look; look again".into());
            }
            b.post_key(&app, &combo)?;
            Ok(json!({"ok": true, "did": combo.form}))
        }
        "click" | "scroll" => {
            let mut look = None;
            let mut pictured = [0.0; 4];
            if cmd == "click" {
                pictured = a.option("--frame").as_deref().and_then(proto::parse_frame).ok_or("usage: click needs --frame x,y,w,h")?;
                look = Some(look_options(&mut a)?);
            }
            let want = if cmd == "click" { 4 } else { 5 };
            let num = |k: usize| a.get(k).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite());
            let (Some(x), Some(y), true) = (num(2), num(3), a.len() == want) else { return Err("usage".into()) };
            let app = b.find_app(a.get(1).unwrap_or(""))?;
            need_class(b, b.app_class(&app), false)?;
            if let Some((snapshot, max, menus)) = look {
                // The same window, document and content as in the picture, and the window still where the picture
                // showed it: otherwise the pixel means something else now.
                let (s, same) = recheck(b, &app, &snapshot, max, menus)?;
                let ok = same
                    && s.number != 0
                    && proto::contains(pictured, x, y)
                    && b.window_rect(&app, s.number).is_some_and(|now| proto::near(now, pictured, 1.5));
                if !ok {
                    return Err(CHANGED.into());
                }
                b.click(&app, x, y, Some(s.number))?;
                return Ok(json!({"ok": true, "did": "click"}));
            }
            let dy: i32 = a.get(4).and_then(|s| s.parse().ok()).filter(|d| *d != 0).ok_or("usage: scroll <app> <x> <y> <dy>")?;
            let lines = dy.clamp(-50, 50);
            b.scroll(&app, x, y, lines)?;
            Ok(json!({"ok": true, "did": format!("scroll {lines}")}))
        }
        "shot" => {
            if a.len() != 3 {
                return Err("usage: shot <app> <out.png>".into());
            }
            let out = a.get(2).unwrap_or("").to_string();
            proto::check_out_path(&out)?;
            let app = b.find_app(a.get(1).unwrap_or(""))?;
            let (id, frame, w, h) = b.shot(&app, &out)?;
            Ok(json!({"ok": true, "file": out, "window_id": id, "frame": proto::rect(frame), "width": w, "height": h,
                      "scale": if frame[2] > 0.0 { w as f64 / frame[2] } else { 1.0 }}))
        }
        _ => Err("unknown command".into()),
    }
}
