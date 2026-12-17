//! Start at login (on by default, Settings › Start up). Our own entry on every system, no plugin, so we decide
//! exactly what is written and where (same design as BHCapture's):
//! - macOS: a per-user LaunchAgent that asks LaunchServices to open the app (`open -a … --args --autostart`), so it
//!   starts as an ordinary app launch and only in a graphical session.
//! - Windows: a value under HKCU `…\CurrentVersion\Run`, path quoted. Never HKLM.
//! - Linux: `~/.config/autostart/com.biswashost.bhai.desktop` (an AppImage registers its own file path).
//!
//! Started with `--autostart`, BHAI opens in the menu bar / tray only, with no window.
//! The OS's own off switches are respected: an entry removed in the OS's settings after BHAI made it means "off"
//! (the setting follows), and macOS Login Items / Windows Startup apps that hold it back are reported, never overridden.
//! Debug builds and test copies (`BHAI_DATA_DIR`) never touch the entry.

use std::path::{Path, PathBuf};

use tauri::Manager;

pub const ARG: &str = "--autostart";

/// What is registered now, compared with the program that should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Missing,
    Current,
    /// Present but starting something else (the app was moved).
    Stale,
}

/// Windows' canonical form is `\\?\C:\…`; a Run entry wants `C:\…`.
fn plain(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if rest.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(rest);
            }
        }
    }
    p
}

/// What the entry starts: the `.app` bundle on macOS, the AppImage file or the executable elsewhere.
pub fn current_target() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(a) = own_appimage() {
        return Some(a);
    }
    let exe = plain(std::env::current_exe().ok()?.canonicalize().ok()?);
    if cfg!(target_os = "macos") {
        let app = exe.parent()?.parent()?.parent()?;
        return app.extension().is_some_and(|e| e == "app").then(|| app.to_path_buf());
    }
    Some(exe)
}

/// The AppImage file this BHAI runs from. `$APPIMAGE` alone is not enough (a program started from ANOTHER AppImage
/// inherits that one's variable): this process must run from inside the AppImage's own mount (`$APPDIR`).
#[cfg(target_os = "linux")]
fn own_appimage() -> Option<PathBuf> {
    let img = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file())?;
    let dir = std::env::var_os("APPDIR").map(PathBuf::from).filter(|p| p.is_absolute())?;
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = dir.canonicalize().ok()?;
    exe.starts_with(&dir).then_some(img)
}

/// Only an INSTALLED copy registers: a copy run from a build folder, a temp folder or the opened .dmg would leave
/// an entry that starts a stray copy, or nothing once that path is gone.
pub fn is_installed_location(target: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        // Anywhere under /Applications or ~/Applications (Utilities and other subfolders too).
        let home_apps = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
        target.starts_with("/Applications") || home_apps.is_some_and(|h| target.starts_with(h))
    }
    #[cfg(windows)]
    {
        // The per-user installer puts BHAI in %LOCALAPPDATA%\BHAI (\Programs\ for some installers); never
        // anything else under LOCALAPPDATA (Temp, caches). Program Files too, for a machine-wide install.
        let lower = target.to_string_lossy().to_lowercase();
        let under = |var: &str, sub: &str| {
            std::env::var_os(var).is_some_and(|d| {
                let d = std::fs::canonicalize(&d).map(plain).unwrap_or_else(|_| PathBuf::from(&d));
                lower.starts_with(&format!("{}{sub}", d.to_string_lossy().to_lowercase().trim_end_matches('\\')))
            })
        };
        (under("LOCALAPPDATA", "\\bhai\\") || under("LOCALAPPDATA", "\\programs\\") || under("ProgramFiles", "\\") || under("ProgramW6432", "\\"))
            && !lower.contains("\\target\\")
            && !lower.contains("\\target.noindex\\")
    }
    #[cfg(target_os = "linux")]
    {
        let s = target.to_string_lossy();
        s.starts_with("/usr/") || s.starts_with("/opt/") || own_appimage().is_some_and(|a| a == target)
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    pub const LABEL: &str = "com.biswashost.bhai.login";

    pub fn path() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }

    fn xml(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
    }

    pub fn text_for(app: &Path) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/open</string>
    <string>-a</string>
    <string>{}</string>
    <string>--args</string>
    <string>{}</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
</dict>
</plist>
"#,
            xml(&app.display().to_string()),
            ARG
        )
    }

    pub fn state(target: &Path) -> Entry {
        let Some(p) = path() else { return Entry::Missing };
        match std::fs::read_to_string(&p) {
            Ok(t) if t == text_for(target) => Entry::Current,
            Ok(_) => Entry::Stale,
            // Unreadable is not "missing": never treat it as the user having removed it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(&p).is_err() => Entry::Missing,
            Err(_) => Entry::Stale,
        }
    }

    pub fn write(target: &Path) -> std::io::Result<()> {
        let p = path().ok_or_else(|| std::io::Error::other("no home folder"))?;
        super::replace_file(&p, text_for(target).as_bytes(), 0o644)
    }

    pub fn remove() -> std::io::Result<()> {
        super::remove_file(path())
    }

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    /// macOS can leave the agent "enabled, disallowed" (switched off in Login Items, or after an OS upgrade): the
    /// file is there but nothing starts. SMAppServiceStatusRequiresApproval = 2.
    pub fn needs_approval(p: &Path) -> bool {
        use objc2::msg_send;
        use objc2::runtime::AnyClass;
        use objc2_foundation::{NSString, NSURL};
        let Some(cls) = AnyClass::get(c"SMAppService") else { return false };
        let url = NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()));
        let status: isize = unsafe { msg_send![cls, statusForLegacyURL: &*url] };
        status == 2
    }

    pub fn open_settings() {
        use objc2::msg_send;
        use objc2::runtime::AnyClass;
        if let Some(cls) = AnyClass::get(c"SMAppService") {
            let _: () = unsafe { msg_send![cls, openSystemSettingsLoginItems] };
        }
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;

    pub fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("autostart/com.biswashost.bhai.desktop"))
    }

    /// Exec= quoting per the Desktop Entry spec: double quotes, with `" ` $ \` escaped inside, and every backslash
    /// doubled again for the key-file layer. A newline cannot be expressed: refused.
    fn exec_quote(p: &Path) -> Option<String> {
        let s = p.to_str()?;
        if s.contains(['\n', '\r']) {
            return None;
        }
        let mut q = String::from("\"");
        for c in s.chars() {
            match c {
                '"' | '`' | '$' => {
                    q.push_str("\\\\");
                    q.push(c);
                }
                '%' => q.push_str("%%"),
                '\\' => q.push_str("\\\\\\\\"),
                _ => q.push(c),
            }
        }
        q.push('"');
        Some(q)
    }

    pub fn text_for(exe: &Path) -> Option<String> {
        Some(format!(
            "[Desktop Entry]\nType=Application\nName=BHAI\nComment=Local AI chat and coding agent\nExec={} {ARG}\nIcon=bhai\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            exec_quote(exe)?
        ))
    }

    /// Desktops switch an autostart entry off by EDITING it (Hidden=true, X-GNOME-Autostart-enabled=false): such an
    /// entry is the user's choice, kept as it is and reported (see `disabled`).
    pub fn disabled() -> bool {
        let Some(t) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return false };
        t.lines().map(|l| l.trim().replace(' ', "").to_lowercase()).any(|l| l == "hidden=true" || l == "x-gnome-autostart-enabled=false")
    }

    /// Present and switched on but starting another file (an AppImage updated to a new versioned name): Stale, so it
    /// is pointed at this copy. Switched off by the desktop: left alone.
    pub fn state(target: &Path) -> Entry {
        let Some(p) = path() else { return Entry::Missing };
        if std::fs::symlink_metadata(&p).is_err() {
            return Entry::Missing;
        }
        if disabled() {
            return Entry::Current;
        }
        let without_exec = |t: &str| t.lines().filter(|l| !l.trim_start().starts_with("Exec=")).map(str::trim_end).collect::<Vec<_>>().join("\n");
        match (std::fs::read_to_string(&p), text_for(target)) {
            (Ok(t), Some(want)) if t == want => Entry::Current,
            // Only the program path differs from what BHAI wrote (an updated AppImage): point it at this copy.
            (Ok(t), Some(want)) if without_exec(&t) == without_exec(&want) => Entry::Stale,
            // Anything else was edited by the user or the desktop (NotShowIn=, OnlyShowIn=, …): theirs, left alone.
            (Ok(_), _) => Entry::Current,
            (Err(_), _) => Entry::Stale,
        }
    }

    pub fn write(target: &Path) -> std::io::Result<()> {
        let p = path().ok_or_else(|| std::io::Error::other("no home folder"))?;
        let t = text_for(target).ok_or_else(|| std::io::Error::other("the program path cannot be written into an autostart entry"))?;
        super::replace_file(&p, t.as_bytes(), 0o644)
    }

    pub fn remove() -> std::io::Result<()> {
        super::remove_file(path())
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ};

    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
    const NAME: &str = "BHAI";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub fn text_for(exe: &Path) -> String {
        format!("\"{}\" {ARG}", exe.display())
    }

    fn read() -> Result<Option<String>, ()> {
        let (key, name) = (wide(RUN), wide(NAME));
        let mut len: u32 = 0;
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) };
        if r == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if r != ERROR_SUCCESS || len == 0 || len > 64 * 1024 {
            return Err(());
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        if r != ERROR_SUCCESS {
            return Err(());
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(Some(String::from_utf16_lossy(&buf[..n])))
    }

    pub fn exists() -> bool {
        matches!(read(), Ok(Some(_)))
    }

    pub fn state(target: &Path) -> Entry {
        match read() {
            Ok(None) => Entry::Missing,
            Ok(Some(v)) if v == text_for(target) => Entry::Current,
            // Unreadable counts as stale (rewritten), never as "the user removed it".
            _ => Entry::Stale,
        }
    }

    pub fn write(target: &Path) -> std::io::Result<()> {
        let v = wide(&text_for(target));
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide(NAME).as_ptr(), REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) };
        if r != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(r as i32));
        }
        Ok(())
    }

    pub fn remove() -> std::io::Result<()> {
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide(NAME).as_ptr()) };
        if r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(r as i32))
        }
    }

    /// Settings › Apps › Startup / Task Manager keep their own on/off per entry name: 12 bytes, the first one odd
    /// when the user switched it off.
    pub fn disabled_by_user() -> bool {
        let mut buf = [0u8; 16];
        let mut len = buf.len() as u32;
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, wide(APPROVED).as_ptr(), wide(NAME).as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        r == ERROR_SUCCESS && len >= 1 && buf[0] & 1 == 1
    }

    /// The user has just switched it on in BHAI's Settings: clear Windows' own "disabled" mark too, or the switch
    /// says ON while nothing starts.
    pub fn clear_user_disable() {
        let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(APPROVED).as_ptr(), wide(NAME).as_ptr()) };
    }
}

/// Replace, never write through: a link planted at our name must not redirect the write.
#[cfg(unix)]
fn replace_file(p: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("tmp-bhai");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        f.write_all(data)?;
    }
    std::fs::rename(&tmp, p)
}

#[cfg(unix)]
fn remove_file(p: Option<PathBuf>) -> std::io::Result<()> {
    match p.map(std::fs::remove_file) {
        Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Where the OS is holding our entry back (the place the user can allow it again), or None.
pub fn blocked_where() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        let p = os::path().filter(|p| p.exists())?;
        os::needs_approval(&p).then_some("System Settings › General › Login Items")
    }
    #[cfg(windows)]
    {
        (os::exists() && os::disabled_by_user()).then_some("Settings › Apps › Startup")
    }
    #[cfg(target_os = "linux")]
    {
        os::disabled().then_some("your desktop's Startup Applications")
    }
}

/// Open that place (macOS Login Items, Windows Startup apps).
pub fn open_settings() {
    #[cfg(target_os = "macos")]
    os::open_settings();
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let _ = std::process::Command::new(root.join("explorer.exe")).arg("ms-settings:startupapps").spawn();
    }
}

/// Is this copy allowed to touch the login entry at all? Never a debug build or a test copy with its own data.
fn may_register() -> bool {
    !cfg!(debug_assertions) && std::env::var("BHAI_DATA_DIR").map(|v| v.is_empty()).unwrap_or(true)
}

/// Make the OS's login entry match the setting. `explicit` = the user has just changed the switch, the only time a
/// removed entry is re-created.
pub fn sync(app: &tauri::AppHandle, explicit: bool) {
    if !may_register() {
        return;
    }
    let state = app.state::<crate::AppState>();
    let s = state.settings.lock().unwrap().clone();
    // "BHAI made the entry on THIS computer": a marker file, not a setting, and never in a backup (a restore on
    // another computer must not read "the entry is gone" as the user switching it off).
    let marker = state.store.dir().join("login-entry");
    let was_registered = std::fs::symlink_metadata(&marker).is_ok();
    let (mut on, mut registered) = (s.start_at_login, was_registered);
    if !on {
        match os::remove() {
            Ok(()) => registered = false,
            Err(e) => eprintln!("[login] could not remove the login entry: {e}"),
        }
    } else {
        let Some(target) = current_target().filter(|t| is_installed_location(t)) else { return };
        #[cfg(windows)]
        if explicit {
            os::clear_user_disable();
        }
        let write = |registered: &mut bool| match os::write(&target) {
            Ok(()) => *registered = true,
            Err(e) => eprintln!("[login] could not turn start at login on: {e}"),
        };
        match os::state(&target) {
            Entry::Current => registered = true,
            // The app was moved: point the entry at this copy.
            Entry::Stale => write(&mut registered),
            // Removed through the OS after BHAI made it: the user said "off".
            Entry::Missing if registered && !explicit => {
                on = false;
                registered = false;
            }
            Entry::Missing => write(&mut registered),
        }
    }
    if registered != was_registered {
        let _ = if registered { std::fs::write(&marker, b"1") } else { std::fs::remove_file(&marker) };
    }
    if on != s.start_at_login {
        let mut cur = state.settings.lock().unwrap();
        let mut next = cur.clone();
        next.start_at_login = on;
        if state.store.save_settings(&next).is_ok() {
            *cur = next;
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    #[test]
    fn the_agent_opens_the_app_quietly_and_escapes_its_path() {
        let t = super::os::text_for(std::path::Path::new("/Applications/A & B.app"));
        assert!(t.contains("<string>/Applications/A &amp; B.app</string>"));
        assert!(t.contains("<string>/usr/bin/open</string>") && t.contains("<string>--autostart</string>"));
        assert!(t.contains("<string>com.biswashost.bhai.login</string>"));
        // The ServiceManagement call itself works (a wrong selector would abort here, not in the app).
        assert!(!super::os::needs_approval(std::path::Path::new("/nonexistent/com.biswashost.bhai.login.plist")));
    }

    #[test]
    fn only_an_installed_copy_registers() {
        use std::path::Path;
        #[cfg(target_os = "macos")]
        {
            assert!(super::is_installed_location(Path::new("/Applications/BHAI.app")));
            assert!(super::is_installed_location(Path::new("/Applications/Utilities/BHAI.app")));
            assert!(!super::is_installed_location(Path::new("/Volumes/BHAI/BHAI.app")));
            assert!(!super::is_installed_location(Path::new("/Users/x/bhai/target.noindex/release/bundle/macos/BHAI.app")));
        }
        #[cfg(target_os = "linux")]
        {
            assert!(super::is_installed_location(Path::new("/usr/bin/bhai")));
            assert!(!super::is_installed_location(Path::new("/home/x/bhai/target/release/bhai")));
        }
    }
}
