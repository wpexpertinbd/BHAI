//! Backup & restore of BHAI's own data (his "1/a, 2/a, 3/a", 2026-12-11).
//!
//! A backup is ONE file: every file in BHAI's data folder except downloaded model files and caches, zipped, then
//! encrypted with a password the user chooses (it holds API keys and SSH keys).
//!
//! File format (`.bhaibackup`):
//!   header  = "BHAIBAK1" | PBKDF2 rounds (u32 BE) | salt (16) | nonce prefix (4)          = 32 bytes
//!   chunks  = last (1 byte: 0/1) | length (u32 BE) | AES-256-GCM(plain ≤ 1 MiB)
//!   nonce   = prefix | chunk number (u64 BE);  AAD = header | last
//! Chunk numbers in the nonce stop reordering, the `last` flag in the AAD stops cutting the file short, and the
//! header in the AAD stops swapping headers.
//!
//! Restore never overwrites data while BHAI runs: it checks and unpacks the backup into `restore-pending/`, and
//! the next start swaps it in before anything is loaded (`apply_pending`). The data it replaced is kept in
//! `restore-old-<time>/` (only the newest such folder is kept).

use crate::{Error, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;
use std::fs;
use std::io::{Read, Write};
use std::num::NonZeroU32;
use std::path::{Component, Path, PathBuf};

const MAGIC: &[u8; 8] = b"BHAIBAK1";
const HEADER: usize = 32;
const ROUNDS: u32 = 600_000;
const CHUNK: usize = 1 << 20;
const MIN_PASSWORD: usize = 8;
const MANIFEST: &str = "bhai-backup.json";
pub const EXTENSION: &str = "bhaibackup";
const PENDING: &str = "restore-pending";
const COMPLETE: &str = ".complete";
const OLD_PREFIX: &str = "restore-old-";
/// Limits on what a backup may hold when restored (a crafted file can't fill the disk or the folder).
const MAX_FILES: usize = 200_000;
const MAX_TOTAL: u64 = 20 << 30;

/// Not backed up (and never restored into): downloaded models, caches, locks, and restore's own folders.
fn excluded_top(name: &str) -> bool {
    // login-entry: "BHAI made this computer's login entry" belongs to this computer, never to a restore elsewhere.
    matches!(name, "models" | "image-models" | "tmp" | "chrome-extension" | "bhai.lock" | "chrome.lock" | "chrome.sock" | "login-entry" | PENDING)
        || name.starts_with("kvcache")
        || name.starts_with(OLD_PREFIX)
        || name.starts_with("restore-new")
}

/// Model files anywhere (voice models live in voice/) and their download leftovers.
fn excluded_file(name: &str) -> bool {
    name == ".DS_Store" || [".gguf", ".safetensors", ".bin", ".part", ".verified"].iter().any(|e| name.ends_with(e))
}

/// A path inside a backup: plain relative names only, nothing excluded.
fn allowed(rel: &str) -> bool {
    let p = Path::new(rel);
    if rel.is_empty() || rel.contains('\\') || p.is_absolute() {
        return false;
    }
    let parts: Vec<&str> = p.components().map(|c| if let Component::Normal(s) = c { s.to_str().unwrap_or("") } else { "" }).collect();
    if parts.iter().any(|s| s.is_empty() || *s == "." || *s == "..") || p.components().count() != parts.len() {
        return false;
    }
    // Windows: a stream name ("a:b"), a device name (CON, NUL…) or a trailing dot/space is never a plain file.
    #[cfg(windows)]
    if parts.iter().any(|s| crate::paths::windows_name_problem(s).is_some()) {
        return false;
    }
    !excluded_top(parts[0]) && !excluded_file(parts[parts.len() - 1])
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub files: usize,
    pub bytes: u64,
}

/// Every file to back up, as (relative path with '/', absolute path). Links and special files are skipped.
pub fn files(data: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    let mut stack = vec![(data.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Some(name) = e.file_name().to_str().map(String::from) else { continue };
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let Ok(m) = fs::symlink_metadata(e.path()) else { continue };
            if rel.is_empty() && excluded_top(&name) {
                continue;
            }
            if m.is_dir() {
                stack.push((e.path(), r));
            } else if m.is_file() && allowed(&r) {
                out.push((r, e.path()));
            }
        }
    }
    out.sort();
    out
}

/// A new owner-only (0600) file; never opens one that already exists (or a link).
fn create_private(p: &Path) -> Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    Ok(o.open(p)?)
}

fn random(n: usize) -> Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    SystemRandom::new().fill(&mut v).map_err(|_| Error::msg("no random numbers available"))?;
    Ok(v)
}

fn key(password: &str, salt: &[u8], rounds: u32) -> Result<LessSafeKey> {
    let mut k = [0u8; 32];
    let r = NonZeroU32::new(rounds).ok_or_else(|| Error::msg("damaged backup file"))?;
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, r, salt, password.as_bytes(), &mut k);
    let unbound = UnboundKey::new(&AES_256_GCM, &k).map_err(|_| Error::msg("key error"))?;
    Ok(LessSafeKey::new(unbound))
}

fn nonce(prefix: &[u8], n: u64) -> Nonce {
    let mut b = [0u8; 12];
    b[..4].copy_from_slice(prefix);
    b[4..].copy_from_slice(&n.to_be_bytes());
    Nonce::assume_unique_for_key(b)
}

fn aad(header: &[u8], last: bool) -> Vec<u8> {
    let mut a = header.to_vec();
    a.push(last as u8);
    a
}

/// Encrypts `src` into `dst` (see the format above). `rounds` is a parameter only so tests run fast.
fn encrypt(src: &Path, dst: &Path, password: &str, rounds: u32) -> Result<()> {
    let salt = random(16)?;
    let prefix = random(4)?;
    let mut header = MAGIC.to_vec();
    header.extend_from_slice(&rounds.to_be_bytes());
    header.extend_from_slice(&salt);
    header.extend_from_slice(&prefix);
    let k = key(password, &salt, rounds)?;
    let mut input = fs::File::open(src)?;
    let mut out = std::io::BufWriter::new(create_private(dst)?);
    out.write_all(&header)?;
    let total = fs::metadata(src)?.len();
    let mut done = 0u64;
    let mut n = 0u64;
    loop {
        let want = CHUNK.min((total - done) as usize);
        let mut buf = vec![0u8; want];
        input.read_exact(&mut buf)?;
        done += want as u64;
        let last = done >= total;
        k.seal_in_place_append_tag(nonce(&prefix, n), Aad::from(aad(&header, last)), &mut buf).map_err(|_| Error::msg("encryption failed"))?;
        out.write_all(&[last as u8])?;
        out.write_all(&(buf.len() as u32).to_be_bytes())?;
        out.write_all(&buf)?;
        n += 1;
        if last {
            break;
        }
    }
    out.flush()?;
    out.into_inner().map_err(|e| Error::msg(e.to_string()))?.sync_all()?;
    Ok(())
}

/// Decrypts a backup into `dst`. Any change to the file, a wrong password or a cut-off file is refused.
fn decrypt(src: &Path, dst: &Path, password: &str) -> Result<()> {
    let bad = || Error::msg("wrong password, or the file is not a BHAI backup / is damaged");
    let mut input = std::io::BufReader::new(fs::File::open(src)?);
    let mut header = [0u8; HEADER];
    input.read_exact(&mut header).map_err(|_| bad())?;
    if &header[..8] != MAGIC {
        return Err(Error::msg("this is not a BHAI backup file"));
    }
    let rounds = u32::from_be_bytes(header[8..12].try_into().unwrap());
    // Refuse absurd round counts (a crafted header could make the key take hours).
    if !(10_000..=10_000_000).contains(&rounds) && !cfg!(test) {
        return Err(bad());
    }
    let (salt, prefix) = (&header[12..28], &header[28..32]);
    let k = key(password, salt, rounds)?;
    let mut out = std::io::BufWriter::new(create_private(dst)?);
    let mut n = 0u64;
    let mut written = 0u64;
    loop {
        let mut head = [0u8; 5];
        input.read_exact(&mut head).map_err(|_| bad())?;
        let last = match head[0] {
            0 => false,
            1 => true,
            _ => return Err(bad()),
        };
        let len = u32::from_be_bytes(head[1..5].try_into().unwrap()) as usize;
        if !(16..=CHUNK + 16).contains(&len) {
            return Err(bad());
        }
        let mut buf = vec![0u8; len];
        input.read_exact(&mut buf).map_err(|_| bad())?;
        let plain = k.open_in_place(nonce(prefix, n), Aad::from(aad(&header, last)), &mut buf).map_err(|_| bad())?;
        // A validly locked but huge backup can't fill the disk before the restore limits are checked.
        written += plain.len() as u64;
        if written > MAX_TOTAL {
            return Err(Error::msg("the backup is too large"));
        }
        out.write_all(plain)?;
        n += 1;
        if last {
            break;
        }
    }
    // Nothing may follow the last chunk.
    if input.read(&mut [0u8; 1])? != 0 {
        return Err(bad());
    }
    out.flush()?;
    Ok(())
}

fn temp_in(data: &Path, what: &str) -> Result<PathBuf> {
    let t = data.join("tmp");
    fs::create_dir_all(&t)?;
    crate::store::make_private_dir(&t)?;
    Ok(t.join(format!("{what}-{}", crate::new_id())))
}

/// Writes a password-locked backup of `data` to `dest` (written beside it first, renamed when complete).
pub fn create(data: &Path, dest: &Path, password: &str, app_version: &str) -> Result<Summary> {
    create_with(data, dest, password, app_version, ROUNDS)
}

fn create_with(data: &Path, dest: &Path, password: &str, app_version: &str, rounds: u32) -> Result<Summary> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(Error::msg(format!("the password needs at least {MIN_PASSWORD} characters")));
    }
    let list = files(data);
    // Never write a backup that restore would refuse.
    let total: u64 = list.iter().filter_map(|(_, p)| fs::metadata(p).ok()).map(|m| m.len()).sum();
    if list.len() + 1 > MAX_FILES || total > MAX_TOTAL {
        return Err(Error::msg(format!("too much data to back up ({} files, {} MB; the limit is {MAX_FILES} files, {} GB)", list.len(), total >> 20, MAX_TOTAL >> 30)));
    }
    let zip_path = temp_in(data, "backup")?;
    let res = (|| -> Result<Summary> {
        let f = create_private(&zip_path)?;
        let mut z = zip::ZipWriter::new(std::io::BufWriter::new(f));
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
        let manifest = serde_json::json!({ "format": 1, "app": "BHAI", "version": app_version, "created": crate::now_ms(), "files": list.len() });
        z.start_file(MANIFEST, opt).map_err(|e| Error::msg(e.to_string()))?;
        z.write_all(manifest.to_string().as_bytes())?;
        let mut bytes = 0u64;
        for (rel, abs) in &list {
            // A file that vanished since the listing (a chat deleted meanwhile) is simply left out.
            let Ok(mut f) = fs::File::open(abs) else { continue };
            z.start_file(rel.as_str(), opt).map_err(|e| Error::msg(e.to_string()))?;
            bytes += std::io::copy(&mut f, &mut z)?;
        }
        z.finish().map_err(|e| Error::msg(e.to_string()))?.flush()?;
        let part = dest.with_extension(format!("{EXTENSION}.part"));
        let _ = fs::remove_file(&part);
        encrypt(&zip_path, &part, password, rounds)?;
        fs::rename(&part, dest)?;
        Ok(Summary { files: list.len(), bytes })
    })();
    let _ = fs::remove_file(&zip_path);
    res
}

/// Checks and unpacks a backup into `<data>/restore-pending` (applied at the next start). Nothing in use changes.
pub fn stage(data: &Path, src: &Path, password: &str) -> Result<Summary> {
    let zip_path = temp_in(data, "restore")?;
    let pending = data.join(PENDING);
    // Unpacked beside any restore already waiting: that one is replaced only when this one is complete.
    let fresh = data.join(format!("restore-new-{}", crate::new_id()));
    let res = (|| -> Result<Summary> {
        decrypt(src, &zip_path, password)?;
        let pending = &fresh;
        fs::create_dir(pending)?;
        crate::store::make_private_dir(pending)?;
        let mut z = zip::ZipArchive::new(fs::File::open(&zip_path)?).map_err(|e| Error::msg(format!("damaged backup: {e}")))?;
        if z.len() > MAX_FILES {
            return Err(Error::msg("the backup holds too many files"));
        }
        let mut found_manifest = false;
        let (mut files, mut bytes) = (0usize, 0u64);
        for i in 0..z.len() {
            let mut e = z.by_index(i).map_err(|e| Error::msg(format!("damaged backup: {e}")))?;
            let name = e.name().map_err(|e| Error::msg(format!("damaged backup: {e}")))?.to_string();
            if name == MANIFEST {
                found_manifest = true;
                continue;
            }
            if e.is_dir() || e.is_symlink() || !allowed(&name) {
                return Err(Error::msg(format!("the backup holds a file BHAI does not restore: {}", name.chars().take(120).collect::<String>())));
            }
            let to = pending.join(&name);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
                crate::store::make_private_dir(parent)?;
            }
            let mut f = create_private(&to)?;
            // Counted while copying: the size a zip entry claims is not trusted.
            let left = MAX_TOTAL.saturating_sub(bytes);
            let n = std::io::copy(&mut (&mut e).take(left + 1), &mut f)?;
            bytes += n;
            if bytes > MAX_TOTAL {
                return Err(Error::msg("the backup is too large"));
            }
            files += 1;
        }
        if !found_manifest {
            return Err(Error::msg("this is not a BHAI backup (no manifest)"));
        }
        create_private(&pending.join(COMPLETE))?;
        Ok(Summary { files, bytes })
    })();
    let _ = fs::remove_file(&zip_path);
    if res.is_ok() {
        let swap = (|| -> Result<()> {
            if fs::symlink_metadata(&pending).is_ok() {
                fs::remove_dir_all(&pending)?;
            }
            fs::rename(&fresh, &pending)?;
            Ok(())
        })();
        if let Err(e) = swap {
            let _ = fs::remove_dir_all(&fresh);
            return Err(e);
        }
    } else if fs::symlink_metadata(&fresh).is_ok() {
        let _ = fs::remove_dir_all(&fresh);
    }
    res
}

/// Removes what a backup or restore that never finished (crash, forced quit) left behind: the plain zip in
/// tmp/ holds the keys unlocked, so it must not stay on disk.
fn clean_leftovers(data: &Path) {
    if let Ok(rd) = fs::read_dir(data.join("tmp")) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("backup-") || n.starts_with("restore-") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    if let Ok(rd) = fs::read_dir(data) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("restore-new-") && fs::symlink_metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
}

/// Moves model files (never in a backup) from the replaced data back to the same place in the new data,
/// unless the backup brought a file there. Links are not followed.
fn keep_models(from: &Path, to: &Path, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = fs::read_dir(from) else { return };
    for e in rd.flatten() {
        let Some(name) = e.file_name().to_str().map(String::from) else { continue };
        let Ok(m) = fs::symlink_metadata(e.path()) else { continue };
        if depth == 0 && excluded_top(&name) {
            continue;
        }
        let dest = to.join(&name);
        if m.is_dir() {
            keep_models(&e.path(), &dest, depth + 1);
        } else if m.is_file() && name != ".DS_Store" && excluded_file(&name) && fs::symlink_metadata(&dest).is_err() {
            if crate::store::make_private_dir(to).is_ok() {
                let _ = fs::rename(e.path(), &dest);
            }
        }
    }
}

/// At start, before anything is loaded: swaps a complete `restore-pending` in. The data it replaces moves to
/// `restore-old-<time>`; if any move fails, everything moved so far goes back. Returns whether it restored.
pub fn apply_pending(data: &Path) -> Result<bool> {
    clean_leftovers(data);
    let pending = data.join(PENDING);
    if !fs::symlink_metadata(&pending).map(|m| m.is_dir()).unwrap_or(false) {
        return Ok(false);
    }
    if !pending.join(COMPLETE).is_file() {
        // An unpack that never finished: drop it, keep the current data.
        fs::remove_dir_all(&pending)?;
        return Ok(false);
    }
    let stamp = crate::now_ms();
    let old = data.join(format!("{OLD_PREFIX}{stamp}"));
    fs::create_dir(&old)?;
    crate::store::make_private_dir(&old)?;
    let mut moved_out: Vec<String> = vec![];
    let mut moved_in: Vec<String> = vec![];
    let res = (|| -> Result<()> {
        for e in fs::read_dir(data)?.flatten() {
            let Some(name) = e.file_name().to_str().map(String::from) else { continue };
            if excluded_top(&name) || name == ".DS_Store" {
                continue;
            }
            fs::rename(e.path(), old.join(&name))?;
            moved_out.push(name);
        }
        for e in fs::read_dir(&pending)?.flatten() {
            let Some(name) = e.file_name().to_str().map(String::from) else { continue };
            if name == COMPLETE {
                continue;
            }
            fs::rename(e.path(), data.join(&name))?;
            moved_in.push(name);
        }
        Ok(())
    })();
    if let Err(err) = res {
        for n in &moved_in {
            let _ = fs::rename(data.join(n), pending.join(n));
        }
        for n in &moved_out {
            let _ = fs::rename(old.join(n), data.join(n));
        }
        return Err(err);
    }
    fs::remove_dir_all(&pending)?;
    // Downloaded models inside folders that were swapped (the voice model in voice/) stay in use.
    keep_models(&old, data, 0);
    // Only the newest set of replaced data is kept.
    for e in fs::read_dir(data)?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with(OLD_PREFIX) && e.path() != old && fs::symlink_metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("bhai-bak-{}", crate::new_id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(d: &Path, rel: &str, text: &str) {
        let p = d.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn backup_round_trip_leaves_models_and_keeps_old_data() {
        let a = tmp();
        put(&a, "settings.json", "{\"k\":\"secret-key\"}");
        put(&a, "chats/c1.json", &"hello ".repeat(400_000)); // > 1 MiB: several chunks
        put(&a, "memory/global/x.md", "remember");
        put(&a, "ssh/id_ed25519", "PRIVATE");
        put(&a, "models/big.gguf", "MODEL");
        put(&a, "voice/ggml.bin", "VOICE");
        put(&a, "voice/words.json", "[]");
        put(&a, "kvcache-q8/s.bin", "KV");
        let f = a.join("out.bhaibackup");
        let s = create_with(&a, &f, "correct horse", "0.0.0", 1_000).unwrap();
        assert_eq!(s.files, 5, "{:?}", files(&a));
        let raw = fs::read(&f).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"secret-key") && !raw.windows(7).any(|w| w == b"PRIVATE"));

        let b = tmp();
        put(&b, "settings.json", "{\"mine\":1}");
        put(&b, "models/keep.gguf", "KEEP");
        put(&b, "voice/own.bin", "OWNVOICE");
        put(&b, "tmp/backup-x", "PLAIN KEYS");
        assert!(stage(&b, &f, "wrong password").is_err());
        assert!(!b.join(PENDING).exists());
        stage(&b, &f, "correct horse").unwrap();
        // A later wrong password does not cancel the restore already waiting.
        assert!(stage(&b, &f, "wrong password").is_err());
        assert!(b.join(PENDING).join(COMPLETE).is_file());
        // Nothing in use changed yet.
        assert_eq!(fs::read_to_string(b.join("settings.json")).unwrap(), "{\"mine\":1}");
        assert!(apply_pending(&b).unwrap());
        assert!(!b.join("tmp/backup-x").exists());
        assert_eq!(fs::read_to_string(b.join("settings.json")).unwrap(), "{\"k\":\"secret-key\"}");
        assert_eq!(fs::read_to_string(b.join("chats/c1.json")).unwrap().len(), 6 * 400_000);
        assert_eq!(fs::read_to_string(b.join("models/keep.gguf")).unwrap(), "KEEP");
        assert!(!b.join("models/big.gguf").exists());
        // b's own voice model stayed in use (it was never in the backup).
        assert_eq!(fs::read_to_string(b.join("voice/own.bin")).unwrap(), "OWNVOICE");
        let old: Vec<_> = fs::read_dir(&b).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(OLD_PREFIX)).collect();
        assert_eq!(old.len(), 1);
        assert_eq!(fs::read_to_string(old[0].path().join("settings.json")).unwrap(), "{\"mine\":1}");
        assert!(!apply_pending(&b).unwrap());
        for d in [a, b] {
            fs::remove_dir_all(&d).unwrap();
        }
    }

    #[test]
    fn a_changed_or_cut_backup_is_refused() {
        let a = tmp();
        put(&a, "chats/c.json", &"x".repeat(3 * CHUNK));
        let f = a.join("b.bhaibackup");
        create_with(&a, &f, "password1", "0", 1_000).unwrap();
        let good = fs::read(&f).unwrap();
        let out = a.join("tmp/plain");
        // One flipped byte anywhere, a missing last chunk, extra bytes at the end.
        for bad in [
            { let mut v = good.clone(); v[HEADER + 40] ^= 1; v },
            { let mut v = good.clone(); v[9] ^= 1; v },
            good[..good.len() - 20].to_vec(),
            { let mut v = good.clone(); v.push(0); v },
        ] {
            fs::write(&f, &bad).unwrap();
            let _ = fs::remove_file(&out);
            assert!(decrypt(&f, &out, "password1").is_err());
        }
        fs::write(&f, &good).unwrap();
        let _ = fs::remove_file(&out);
        decrypt(&f, &out, "password1").unwrap();
        fs::remove_dir_all(&a).unwrap();
    }

    #[test]
    fn restore_refuses_paths_outside_and_excluded_places() {
        for bad in ["../x", "/etc/x", "models/m.gguf", "a/../../x", "chats/x.bin", "tmp/x", "restore-pending/x", ""] {
            assert!(!allowed(bad), "{bad}");
        }
        for good in ["settings.json", "chats/a.json", "memory/projects/p/x.md", "ssh/id_ed25519"] {
            assert!(allowed(good), "{good}");
        }
        #[cfg(windows)]
        for bad in ["C:x", "settings.json:s", "chats/CON", "chats/nul.json", "memory/x.md.", "a\\..\\..\\x"] {
            assert!(!allowed(bad), "{bad}");
        }
    }

    #[test]
    fn short_passwords_are_refused() {
        let a = tmp();
        assert!(create_with(&a, &a.join("x"), "short", "0", 1_000).is_err());
        fs::remove_dir_all(&a).unwrap();
    }
}
