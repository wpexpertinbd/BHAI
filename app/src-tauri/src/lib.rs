//! The Tauri shell for BHAI: owns the window, the data directory and the IPC commands. Every decision
//! lives in `bhai-core`.
//!
//! Trust boundary: the webview is our own code, but everything it shows comes from a model that may have
//! read hostile text. So the webview is never trusted with a path or a root: project roots come only from
//! the native folder dialog here, every model path is confined by `bhai_core::paths`, and the API key never
//! leaves Rust.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod browser_host;
mod capture;
mod chrome_link;
mod engine_host;
mod terminal;
mod updater;
mod login;
mod stop_watch;
mod talk_host;

use bhai_core::agent::{self, Approvals, Decision, Event, Host, RunCtx};
use bhai_core::engine::{Engine, EngineStatus, LocalModel};
use bhai_core::llm::{self, ModelInfo};
use bhai_core::model::{Attachment, Chat, ChatMeta, Message, Mode, Project, Role, Settings, SettingsUpdate, SettingsView};
use bhai_core::paths::ProjectRoot;
use bhai_core::store::{self, Store};
use bhai_core::{new_id, now_ms, tools};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{Manager, State};
use tokio_util::sync::CancellationToken;

const MAX_IMAGES: usize = 12;
const MAX_IMAGE_BYTES: usize = 24 * 1024 * 1024;
const MAX_ATTACH_CHARS: usize = 200_000;
const MAX_MENTIONS: usize = 12;
const MAX_TEXT_BYTES: usize = 1024 * 1024;

struct RunHandle {
    cancel: CancellationToken,
    approvals: Approvals,
}

struct AppState {
    /// Sites the user allowed for every chat ("Allow always" on a page-read card).
    web_always: Arc<bhai_core::web::AlwaysSites>,
    /// Files outside the project that the user allowed per chat (None: no home folder known).
    outside: Option<bhai_core::outside::Grants>,
    store: Arc<Store>,
    settings: Mutex<Settings>,
    projects: Mutex<Vec<Project>>,
    runs: Arc<Mutex<HashMap<String, RunHandle>>>,
    perms: Mutex<HashMap<String, Arc<bhai_core::agent::Perms>>>,
    /// The level the user picked in each chat's permission menu (edits, commands, bypass). `perms` can be
    /// higher: an approval card's "allow all edits in this chat" raises it. A rewind goes back to this.
    menu: Mutex<HashMap<String, (bool, bool, bool)>>,
    /// Browser sites allowed per chat (while BHAI runs).
    sites: Mutex<HashMap<String, bhai_core::browser::Sites>>,
    /// The same for the user's Chrome (kept apart: Chrome has the user's sign-ins).
    chrome_sites: Mutex<HashMap<String, bhai_core::browser::Sites>>,
    /// The browser each chat used last (true = Chrome).
    last_browser: Mutex<HashMap<String, Arc<Mutex<Option<bool>>>>>,
    client: bhai_core::reqwest::Client,
    /// Public web (Hugging Face): uses the system proxy. `client` (model server) never does.
    web: bhai_core::reqwest::Client,
    engine: Arc<Engine>,
    models: PathBuf,
    usage: Arc<bhai_core::usage::Ledger>,
    /// Chats hold it shared while they run; drawing a picture holds it alone (the chat model is unloaded
    /// then: the two never fit in memory together).
    heavy: Arc<tokio::sync::RwLock<()>>,
    tunes: Arc<engine_host::Tunes>,
    /// Set while auto-tune runs; cancelled when a chat needs the engine.
    tuning: Mutex<Option<CancellationToken>>,
    /// Model files the user picked in the native dialog this session (the webview never names a path).
    picked_models: Mutex<std::collections::HashSet<String>>,
    /// Set while the speech model downloads (Stop cancels it).
    voice_dl: Mutex<Option<CancellationToken>>,
    bn_dl: Mutex<Option<CancellationToken>>,
    model_dl: Mutex<Option<CancellationToken>>,
    /// Long-running commands the AI started (Background tasks panel); all stopped on quit.
    tasks: Arc<bhai_core::tasks::Tasks>,
    /// Saved dev servers per project (browser Servers menu); their tasks live in `tasks`.
    devservers: Arc<bhai_core::devservers::DevServers>,
    /// Memory and skills (global + per project).
    memory: Arc<bhai_core::memory::MemoryStore>,
    /// The last import scan (skills or memory), with the scope it was made for. The window answers with numbers into it.
    import_scan: Mutex<Option<ImportScan>>,
    servers: Arc<bhai_core::servers::Servers>,
    mail: Arc<bhai_core::mail::Mail>,
    mcp: Arc<bhai_core::mcp::Hub>,
    /// Held while side chats are listed+deleted with their main chat, or one is created.
    sides: std::sync::Mutex<()>,
    /// Mac app control per chat (allowed apps, last looks); cleared on Stop and when the chat is deleted.
    mac: Mutex<HashMap<String, bhai_core::mac::Shared>>,
}

/// Set once the app is built, so engine status changes can reach the window and the tray.
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

fn engine_status_changed(st: &EngineStatus) {
    let Some(app) = APP.get() else { return };
    use tauri::Emitter;
    let _ = app.emit("engine-status", st.clone());
    // Tray items are changed on the main thread and the call waits for it. Never wait here: the caller
    // may hold the engine lock while the main thread waits for that lock (quit).
    let st = st.clone();
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(items) = app.try_state::<TrayItems>() {
            let (label, can_unload) = match &st {
                EngineStatus::Stopped => ("Model: not loaded".to_string(), false),
                EngineStatus::Loading { model } => (format!("Loading {model}…"), false),
                EngineStatus::Ready { model, .. } => (format!("Model: {model}"), true),
                EngineStatus::Failed { .. } => ("Model: failed to load".to_string(), false),
            };
            let _ = items.status.set_text(label);
            let _ = items.unload.set_enabled(can_unload);
        }
    });
}

struct TrayItems {
    status: tauri::menu::MenuItem<tauri::Wry>,
    unload: tauri::menu::MenuItem<tauri::Wry>,
    update: tauri::menu::MenuItem<tauri::Wry>,
}

type CmdResult<T> = Result<T, String>;

fn e2s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn data_root() -> PathBuf {
    if let Ok(d) = std::env::var("BHAI_DATA_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    bhai_data_base().unwrap_or_else(|| PathBuf::from(".")).join(DATA_DIR_NAME)
}

/// The data folder's name. Windows: not "BHAI", because the per-user installer puts the program itself in
/// %LOCALAPPDATA%\BHAI; the bundle id is also the folder the uninstaller's "delete app data" box removes.
pub(crate) const DATA_DIR_NAME: &str = if cfg!(windows) { "com.biswashost.bhai" } else { "BHAI" };

/// Where BHAI's data folder lives: Application Support (macOS), ~/.local/share (Linux), and on Windows the LOCAL
/// app data folder — never Roaming, which a domain profile copies at every sign-in (models are tens of GB).
pub(crate) fn bhai_data_base() -> Option<PathBuf> {
    if cfg!(windows) {
        dirs::data_local_dir()
    } else {
        dirs::data_dir()
    }
}

struct ChannelHost {
    channel: Channel<Event>,
    chat_id: String,
    store: Arc<Store>,
    usage: Arc<bhai_core::usage::Ledger>,
    /// Set when the model server reports a GPU/compute failure (see `engine::is_backend_failure`).
    backend_failed: Arc<AtomicBool>,
    /// The saved API connection answering this run: its answers count on that connection's Usage tab.
    api_conn: Option<String>,
}

impl Host for ChannelHost {
    fn emit(&self, e: Event) {
        // "done" is sent by start_run itself, after the slot is freed and any restore is saved, so the
        // UI never reloads a chat that is still being written.
        if matches!(e, Event::Done) {
            return;
        }
        if let Event::LearnedLimit { tokens } = e {
            // The connection keeps the smaller size, so this chat and the next ones fit from the start.
            if let (Some(conn), Some(app)) = (&self.api_conn, APP.get()) {
                let st = app.state::<AppState>();
                let mut s = st.settings.lock().unwrap();
                let mut next = s.clone();
                if next.learn_context(conn, tokens) && st.store.save_settings(&next).is_ok() {
                    *s = next;
                }
            }
            return;
        }
        if let Event::Pointer { x, y, label, guide } = e {
            if let Some(app) = APP.get() {
                talk_host::companion(app, talk_host::Point { x, y, label, kind: if guide { "guide" } else { "act" }.into() });
                if !guide {
                    stop_watch::arm(app, &self.chat_id);
                }
            }
            return;
        }
        if let Event::Progress { text } = &e {
            if text.starts_with(bhai_core::mac::CONTROL_PROGRESS) {
                if let Some(app) = APP.get() {
                    stop_watch::arm(app, &self.chat_id);
                }
            }
        }
        if matches!(e, Event::Tasks) {
            if let Some(app) = APP.get() {
                use tauri::Emitter;
                let _ = app.emit("tasks-changed", ());
            }
            return;
        }
        if let Event::Error { text } = &e {
            if bhai_core::engine::is_backend_failure(text) {
                self.backend_failed.store(true, Ordering::SeqCst);
                let _ = self.channel.send(Event::Error {
                    text: format!("{text}\nThe model engine failed on the GPU (usually not enough free memory). BHAI restarts it on your next message; close other heavy apps if this keeps happening."),
                });
                return;
            }
        }
        if let Event::Message { message } = &e {
            match &self.api_conn {
                Some(conn) => self.usage.api_answer(conn, message),
                None => self.usage.answer(message),
            }
        }
        let _ = self.channel.send(e);
    }
    fn save(&self, chat: &Chat) -> bhai_core::Result<()> {
        self.store.save_chat(chat)
    }
}

#[derive(Serialize)]
struct AppInfo {
    version: String,
    os: String,
    data_dir: String,
    can_capture: bool,
}

#[tauri::command]
fn app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        os: std::env::consts::OS.into(),
        data_dir: state.store.dir().display().to_string(),
        // macOS screencapture, Windows xcap + BHAI's overlay, Linux portal / region tool (capture.rs).
        can_capture: cfg!(any(target_os = "macos", windows, target_os = "linux")),
    }
}

/// Ctrl+Q on Windows and Linux (macOS has ⌘Q in its app menu): the same exit as the tray's "Quit BHAI".
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> SettingsView {
    state.settings.lock().unwrap().view()
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, update: SettingsUpdate) -> CmdResult<SettingsView> {
    let mut s = state.settings.lock().unwrap();
    let mut next = s.clone();
    next.apply(update).map_err(e2s)?;
    // The engine runs whatever file this names, so it must come from the models folder, the native
    // picker, or already be the saved choice.
    if !next.local_model.is_empty()
        && next.local_model != s.local_model
        && !state.picked_models.lock().unwrap().contains(&next.local_model)
        && !bhai_core::engine::scan_models(&state.models).iter().any(|m| m.path.to_string_lossy() == next.local_model)
    {
        return Err("Choose the model with “Add model file…”.".into());
    }
    state.store.save_settings(&next).map_err(e2s)?;
    let model_changed = next.engine == "builtin" && (next.local_model != s.local_model || s.engine != "builtin");
    let login_changed = next.start_at_login != s.start_at_login;
    *s = next;
    if login_changed {
        drop(s);
        if let Some(app) = APP.get() {
            login::sync(app, true);
        }
        s = state.settings.lock().unwrap();
    }
    // A newly chosen model is measured in the background (skipped if it was tuned before).
    if model_changed {
        if let Some(t) = state.tuning.lock().unwrap().as_ref() {
            t.cancel(); // it was measuring the previous model
        }
    }
    if model_changed && engine_host::tune_of(&s, &state.models, &state.tunes).is_none() {
        if let Some(app) = APP.get().cloned() {
            tauri::async_runtime::spawn(async move {
                let st = app.state::<AppState>();
                for _ in 0..240 {
                    if st.tuning.lock().unwrap().is_none() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                let s = st.settings.lock().unwrap().clone();
                if engine_host::tune_of(&s, &st.models, &st.tunes).is_none() {
                    let _ = run_tune(&st).await;
                }
            });
        }
    }
    Ok(s.view())
}

#[tauri::command]
async fn list_models(state: State<'_, AppState>) -> CmdResult<Vec<ModelInfo>> {
    let s = state.settings.lock().unwrap().clone();
    if s.engine == "builtin" {
        return Ok(vec![engine_host::model_info(&s, &state.models, &state.tunes)?]);
    }
    llm::list_models(&state.client, &s).await.map_err(e2s)
}

#[tauri::command]
fn engine_status(state: State<'_, AppState>) -> EngineStatus {
    state.engine.status()
}

#[tauri::command]
async fn unload_model(state: State<'_, AppState>) -> CmdResult<bool> {
    unload_now(&state).await
}

/// "Unload now" / tray "Unload Model": a running speed measurement is stopped first, or its next round would
/// load the model again right after the unload.
async fn unload_now(state: &AppState) -> CmdResult<bool> {
    let tuning = state.tuning.lock().unwrap().clone();
    if let Some(t) = tuning {
        t.cancel();
        for _ in 0..80 {
            if state.tuning.lock().unwrap().is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    state.engine.unload(false).await.map_err(e2s)
}

#[derive(Serialize)]
struct TuneView {
    running: bool,
    /// Measured by an older BHAI: newer speed options were not tried (Settings offers "Measure again").
    outdated: bool,
    tune: Option<bhai_core::engine::Tune>,
}

#[tauri::command]
fn tune_status(state: State<'_, AppState>) -> TuneView {
    let s = state.settings.lock().unwrap().clone();
    let tune = engine_host::tune_of(&s, &state.models, &state.tunes);
    TuneView { running: state.tuning.lock().unwrap().is_some(), outdated: tune.as_ref().is_some_and(|t| t.version < bhai_core::engine::TUNE_VERSION), tune }
}

/// Measures the chosen model's setups and keeps the fastest. Refused while a chat is answering.
#[tauri::command]
async fn tune_model(state: State<'_, AppState>) -> CmdResult<bhai_core::engine::Tune> {
    run_tune(&state).await
}

async fn run_tune(state: &AppState) -> CmdResult<bhai_core::engine::Tune> {
    let cancel = {
        let mut t = state.tuning.lock().unwrap();
        if t.is_some() {
            return Err("Tuning is already running.".into());
        }
        if !state.runs.lock().unwrap().is_empty() {
            return Err("Wait until the chats finish answering, then tune.".into());
        }
        let c = CancellationToken::new();
        *t = Some(c.clone());
        c
    };
    // Never next to a picture being drawn (both models together do not fit in memory).
    let Ok(_shared) = state.heavy.try_read() else {
        *state.tuning.lock().unwrap() = None;
        return Err("A picture is being drawn; tune when it is done.".into());
    };
    emit_tune(true);
    let s = state.settings.lock().unwrap().clone();
    let r = engine_host::tune(&state.engine, &state.tunes, &s, &state.models, &cancel).await;
    *state.tuning.lock().unwrap() = None;
    emit_tune(false);
    r
}

fn emit_tune(running: bool) {
    if let Some(app) = APP.get() {
        use tauri::Emitter;
        let _ = app.emit("tune-status", running);
    }
}

#[derive(Serialize)]
struct VoiceView {
    ready: bool,
    downloading: bool,
    size: u64,
    lang: String,
    bn_ready: bool,
    bn_downloading: bool,
    bn_size: u64,
}

#[tauri::command]
fn voice_status(state: State<'_, AppState>) -> VoiceView {
    VoiceView {
        ready: bhai_core::voice::model_ready(&data_root().join("voice")),
        downloading: state.voice_dl.lock().unwrap().is_some(),
        size: bhai_core::voice::MODEL_SIZE,
        lang: state.settings.lock().unwrap().voice_lang.clone(),
        bn_ready: bhai_core::voice::bn_ready(&data_root().join("voice")),
        bn_downloading: state.bn_dl.lock().unwrap().is_some(),
        bn_size: bhai_core::voice::BN_DOWNLOAD,
    }
}

/// The Bangla speech model: downloaded from its authors, converted and shrunk on this Mac. Progress goes out as
/// "voice-bangla" events: [stage, done, total].
#[tauri::command]
async fn download_bangla_model(state: State<'_, AppState>) -> CmdResult<()> {
    let cancel = {
        let mut d = state.bn_dl.lock().unwrap();
        if d.is_some() {
            return Err("The Bangla speech model is already being prepared.".into());
        }
        let c = CancellationToken::new();
        *d = Some(c.clone());
        c
    };
    let last = Mutex::new((None, 0u64));
    let r = bhai_core::voice::prepare_bangla(
        &state.web,
        &data_root().join("voice"),
        &engine_host::sidecar("whisper-quantize"),
        |stage, done, total| {
            let mut l = last.lock().unwrap();
            if l.0 != Some(stage) || done == total || done.saturating_sub(l.1) >= 8 << 20 {
                *l = (Some(stage), done);
                if let Some(app) = APP.get() {
                    use tauri::Emitter;
                    let _ = app.emit("voice-bangla", (stage, done, total));
                }
            }
        },
        &cancel,
    )
    .await;
    *state.bn_dl.lock().unwrap() = None;
    r.map(|_| ()).map_err(e2s)
}

/// One writer at a time for learned.json (learning and the Settings list).
static LEARNED_LOCK: Mutex<()> = Mutex::new(());

/// Learns from a voice transcript the user corrected before sending; returns the new or changed fixes.
#[tauri::command]
fn learn_voice(heard: String, sent: String) -> CmdResult<Vec<bhai_core::voice_learn::Fix>> {
    if heard.len() > 20_000 || sent.len() > 200_000 {
        return Ok(Vec::new());
    }
    let dir = data_root().join("voice");
    let _g = LEARNED_LOCK.lock().unwrap();
    let mut l = bhai_core::voice_learn::load(&dir);
    let changed = l.learn(&heard, &sent);
    if !changed.is_empty() || !l.fixes.is_empty() {
        bhai_core::voice_learn::save(&dir, &l).map_err(e2s)?;
    }
    Ok(changed)
}

#[tauri::command]
fn voice_learned() -> Vec<bhai_core::voice_learn::Fix> {
    bhai_core::voice_learn::load(&data_root().join("voice")).fixes
}

/// Saves the list as edited in Settings › Voice (cleaned: no blanks, no duplicates, capped).
#[tauri::command]
fn set_voice_learned(fixes: Vec<bhai_core::voice_learn::Fix>) -> CmdResult<Vec<bhai_core::voice_learn::Fix>> {
    if fixes.len() > bhai_core::voice_learn::MAX_FIXES * 2 {
        return Err("Too many entries.".into());
    }
    let _g = LEARNED_LOCK.lock().unwrap();
    let l = bhai_core::voice_learn::Learned { fixes: bhai_core::voice_learn::clean(fixes) };
    bhai_core::voice_learn::save(&data_root().join("voice"), &l).map_err(e2s)?;
    Ok(l.fixes)
}

#[tauri::command]
fn cancel_bangla_download(state: State<'_, AppState>) {
    if let Some(c) = state.bn_dl.lock().unwrap().as_ref() {
        c.cancel();
    }
}

/// The one-time speech model download (fixed address, pinned checksum). Progress goes out as
/// "voice-download" events: [done, total].
#[tauri::command]
async fn download_voice_model(state: State<'_, AppState>) -> CmdResult<()> {
    let cancel = {
        let mut d = state.voice_dl.lock().unwrap();
        if d.is_some() {
            return Err("The speech model is already downloading.".into());
        }
        let c = CancellationToken::new();
        *d = Some(c.clone());
        c
    };
    let last = std::sync::atomic::AtomicU64::new(0);
    let r = bhai_core::voice::download_model(
        &state.web,
        &data_root().join("voice"),
        |done, total| {
            // At most one event per ~4 MB.
            if done == total || done.saturating_sub(last.load(std::sync::atomic::Ordering::Relaxed)) >= 4 << 20 {
                last.store(done, std::sync::atomic::Ordering::Relaxed);
                if let Some(app) = APP.get() {
                    use tauri::Emitter;
                    let _ = app.emit("voice-download", (done, total));
                }
            }
        },
        &cancel,
    )
    .await;
    *state.voice_dl.lock().unwrap() = None;
    r.map(|_| ()).map_err(e2s)
}

#[tauri::command]
fn cancel_voice_download(state: State<'_, AppState>) {
    if let Some(c) = state.voice_dl.lock().unwrap().as_ref() {
        c.cancel();
    }
}

#[derive(serde::Serialize)]
struct HubRepoView {
    #[serde(flatten)]
    files: bhai_core::hub::RepoFiles,
    /// Keys of the choices already in the models folder (every file there with its size).
    installed: Vec<String>,
    ram_bytes: u64,
    free_disk_bytes: Option<u64>,
}

#[tauri::command]
async fn hub_search(state: State<'_, AppState>, query: String) -> CmdResult<Vec<bhai_core::hub::HubModel>> {
    bhai_core::hub::search(&state.web, &query).await.map_err(e2s)
}

#[tauri::command]
async fn hub_files(state: State<'_, AppState>, id: String) -> CmdResult<HubRepoView> {
    let files = bhai_core::hub::files(&state.web, &id).await.map_err(e2s)?;
    let _ = bhai_core::store::make_private_dir(&state.models);
    let dir = bhai_core::hub::repo_dir(&state.models, &files.id).map_err(e2s)?;
    let installed = files.choices.iter().filter(|c| c.files.iter().all(|f| std::fs::metadata(dir.join(&f.save_as)).is_ok_and(|m| m.len() == f.size))).map(|c| c.key.clone()).collect();
    Ok(HubRepoView { installed, files, ram_bytes: bhai_core::engine::total_ram_bytes(), free_disk_bytes: bhai_core::hub::free_disk_bytes(&state.models) })
}

/// Downloads one model (`choice`, by name) and optionally an image projector (`projector`, by path) from
/// repository `id`. The file list, sizes and checksums are fetched here again, never taken from the page.
/// "model-download" events: { file, done, total }.
#[tauri::command]
async fn hub_download(state: State<'_, AppState>, id: String, choice: String, projector: Option<String>) -> CmdResult<LocalModel> {
    let cancel = {
        let mut d = state.model_dl.lock().unwrap();
        if d.is_some() {
            return Err("A model is already downloading.".into());
        }
        let c = CancellationToken::new();
        *d = Some(c.clone());
        c
    };
    let r = async {
        let repo = bhai_core::hub::files(&state.web, &id).await.map_err(e2s)?;
        let c = repo.choices.iter().find(|c| c.key == choice).ok_or("That model file is no longer offered.")?;
        let mut files = c.files.clone();
        if let Some(p) = projector {
            files.push(repo.projectors.iter().find(|f| f.path == p).ok_or("That image file is no longer offered.")?.clone());
        }
        let progress = |file: &str, done: u64, total: u64| {
            if let Some(app) = APP.get() {
                use tauri::Emitter;
                let _ = app.emit("model-download", serde_json::json!({ "id": id, "file": file, "done": done, "total": total }));
            }
        };
        bhai_core::hub::download(&state.web, &state.models, &id, &files, &progress, &cancel).await.map_err(e2s)
    }
    .await;
    *state.model_dl.lock().unwrap() = None;
    r
}

#[tauri::command]
fn cancel_model_download(state: State<'_, AppState>) {
    if let Some(c) = state.model_dl.lock().unwrap().as_ref() {
        c.cancel();
    }
}

/// Deletes a downloaded model (all its parts) from BHAI's models folder. The model is unloaded first;
/// refused while a chat is answering or a picture is drawn.
#[tauri::command]
async fn delete_model(state: State<'_, AppState>, path: String) -> CmdResult<()> {
    // Holds the download slot while deleting: a download cannot start meanwhile (and none is running).
    let dl_guard = {
        let mut d = state.model_dl.lock().unwrap();
        if d.is_some() {
            return Err("A model is downloading; delete when it is done.".into());
        }
        let c = CancellationToken::new();
        *d = Some(c.clone());
        c
    };
    struct Free<'a>(&'a Mutex<Option<CancellationToken>>);
    impl Drop for Free<'_> {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = None;
        }
    }
    let _free = Free(&state.model_dl);
    let _ = dl_guard;
    let files = bhai_core::hub::model_files_for_delete(&state.models, std::path::Path::new(&path)).map_err(e2s)?;
    // Held while deleting: no chat can start the model meanwhile.
    let Ok(_alone) = state.heavy.try_write() else {
        return Err("Wait until chats and pictures finish, then delete.".into());
    };
    if state.tuning.lock().unwrap().is_some() {
        return Err("Tuning is running; delete when it is done.".into());
    }
    state.engine.unload(false).await.map_err(e2s)?;
    bhai_core::hub::delete_files(&state.models, &files).map_err(e2s)?;
    let chosen = state.settings.lock().unwrap().local_model.clone();
    if !chosen.is_empty() && files.iter().any(|f| dunce::canonicalize(&chosen).map_or(true, |c| &c == f)) {
        let next = {
            let mut s = state.settings.lock().unwrap();
            s.local_model.clear();
            s.clone()
        };
        state.store.save_settings(&next).map_err(e2s)?;
    }
    Ok(())
}

/// The text of an attached document (PDF, Word, Excel, PowerPoint, RTF) or zip. The file arrives as the raw request
/// body, its name (URL-encoded) in the `x-name` header. It is parsed in memory by Rust code; nothing in it is run.
#[tauri::command]
async fn read_document(request: tauri::ipc::Request<'_>) -> CmdResult<String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("Expected the file as raw bytes.".into());
    };
    let name = request.headers().get("x-name").and_then(|v| v.to_str().ok()).map(|v| percent_decode(v)).unwrap_or_default();
    let is_zip = name.to_ascii_lowercase().ends_with(".zip");
    let Some(ext) = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric())) else {
        return Err("BHAI cannot read this kind of file.".into());
    };
    if !is_zip && bhai_core::docs::kind_of(&name).is_none() {
        return Err("BHAI cannot read this kind of file.".into());
    }
    if bytes.len() as u64 > if is_zip { 256 << 20 } else { bhai_core::docs::MAX_BYTES } {
        return Err(format!("{name} is too large to attach."));
    }
    // On disk only while it is read (scanned PDF pages go through the picture-text reader, which needs a file).
    let tmp = data_root().join("tmp");
    bhai_core::store::make_private_dir(&tmp).map_err(e2s)?;
    let file = tmp.join(format!("doc-{}.{ext}", bhai_core::new_id()));
    bhai_core::store::write_private(&file, bytes).map_err(e2s)?;
    let f2 = file.clone();
    let r = tokio::task::spawn_blocking(move || {
        if is_zip {
            bhai_core::docs::zip_digest(&f2, MAX_ATTACH_CHARS - 2000)
        } else {
            bhai_core::docs::read_file_text(&f2).map(|t| t.chars().take(MAX_ATTACH_CHARS).collect())
        }
    })
    .await;
    let _ = std::fs::remove_file(&file);
    match r {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(format!("{name}: {e}")),
        Err(_) => Err(format!("{name}: could not be read")),
    }
}

/// The bundled programs that read text in pictures (macOS text recognition + Tesseract for Bangla). Windows/Linux
/// ship no `bhai-ocr`: there pictures are decoded in Rust and read by Tesseract alone (`Ocr::available`).
fn picture_reader() -> bhai_core::ocr::Ocr {
    bhai_core::ocr::Ocr {
        helper: engine_host::sidecar("bhai-ocr"),
        tmp: data_root().join("tmp"),
        tesseract: APP.get().and_then(|a| a.path().resource_dir().ok()).map(|r| (engine_host::sidecar("tesseract"), r.join("tessdata"))),
    }
}

/// Where the files the model creates for the user are kept: one folder per chat.
fn made_root() -> PathBuf {
    data_root().join("files")
}

/// A created file of a chat, checked: the chat id and the name come from the window.
fn made_path(chat: &str, name: &str) -> CmdResult<PathBuf> {
    if !bhai_core::store::valid_id(chat) {
        return Err("no such file".into());
    }
    bhai_core::made::existing(&made_root().join(chat), name).map_err(e2s)
}

/// "Save as…": copies a created file to a place the user picks.
#[tauri::command]
async fn made_save(app: tauri::AppHandle, chat: String, name: String) -> CmdResult<bool> {
    use tauri_plugin_dialog::DialogExt;
    let src = made_path(&chat, &name)?;
    let mut dlg = app.dialog().file().set_title("Save file").set_file_name(&name);
    if let Some(dir) = dirs_documents() {
        dlg = dlg.set_directory(dir);
    }
    let picked = tauri::async_runtime::spawn_blocking(move || dlg.blocking_save_file()).await.map_err(e2s)?;
    let Some(fp) = picked else { return Ok(false) };
    let dest = fp.into_path().map_err(e2s)?;
    let bytes = std::fs::read(&src).map_err(|e| format!("Could not read the file: {e}"))?;
    std::fs::write(&dest, bytes).map_err(|e| format!("Could not save: {e}"))?;
    Ok(true)
}

/// Opens a created document in its usual app. Only documents and plain text: code and web pages are never
/// opened from here (opening would run them).
#[tauri::command]
fn made_open(app: tauri::AppHandle, chat: String, name: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let p = made_path(&chat, &name)?;
    if !bhai_core::made::opens(&name) {
        return Err("Save this file first; BHAI does not open code or web pages it made.".into());
    }
    app.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(e2s)
}

#[tauri::command]
fn made_reveal(app: tauri::AppHandle, chat: String, name: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let p = made_path(&chat, &name)?;
    app.opener().reveal_item_in_dir(p).map_err(e2s)
}

/// %XX-decoding of a header value (file names).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Speech to text. The recording arrives as the raw request body (a 16 kHz mono WAV).
#[tauri::command]
async fn transcribe(state: State<'_, AppState>, request: tauri::ipc::Request<'_>) -> CmdResult<bhai_core::voice::Heard> {
    let tauri::ipc::InvokeBody::Raw(wav) = request.body() else {
        return Err("Expected the recording as raw bytes.".into());
    };
    // One recording at a time: each run loads the speech model into memory.
    static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_one) = BUSY.try_lock() else {
        return Err("Still turning the last recording into text.".into());
    };
    let voice = data_root().join("voice");
    let lang = state.settings.lock().unwrap().voice_lang.clone();
    let general = bhai_core::voice::model_ready(&voice).then(|| bhai_core::voice::model_path(&voice));
    let bangla = bhai_core::voice::bn_ready(&voice).then(|| bhai_core::voice::bn_path(&voice));
    if general.is_none() && !(lang == "bn" && bangla.is_some()) {
        return Err("Download the speech model first.".into());
    }
    let cancel = CancellationToken::new();
    let learned = bhai_core::voice_learn::load(&voice);
    bhai_core::voice::transcribe(&engine_host::whisper_binary(), general.as_deref(), bangla.as_deref(), &data_root().join("tmp"), wav, &lang, &learned, &cancel)
        .await
        .map_err(e2s)
}

#[tauri::command]
fn list_local_models(state: State<'_, AppState>) -> Vec<LocalModel> {
    let mut list = bhai_core::engine::scan_models(&state.models);
    let chosen = state.settings.lock().unwrap().local_model.clone();
    if !chosen.is_empty() && !list.iter().any(|m| m.path.to_string_lossy() == chosen) {
        if let Ok(m) = bhai_core::engine::describe_model(std::path::Path::new(&chosen)) {
            list.insert(0, m);
        }
    }
    list
}

#[tauri::command]
fn list_projects(state: State<'_, AppState>) -> Vec<Project> {
    state.projects.lock().unwrap().clone()
}

/// "Add model file": the user picks a .gguf in the native dialog (part 1 of a split model).
#[tauri::command]
async fn pick_model_file(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<Option<LocalModel>> {
    use tauri_plugin_dialog::DialogExt;
    let picked = app.dialog().file().set_title("Choose a GGUF model file").add_filter("GGUF model", &["gguf"]).blocking_pick_file();
    let Some(fp) = picked else { return Ok(None) };
    let path = dunce::canonicalize(fp.into_path().map_err(e2s)?).map_err(e2s)?;
    let m = bhai_core::engine::describe_model(&path).map_err(e2s)?;
    state.picked_models.lock().unwrap().insert(m.path.to_string_lossy().into_owned());
    Ok(Some(m))
}

/// The ONLY way a folder becomes a project: the user picks it in the native dialog.
#[tauri::command]
async fn add_project(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<Option<Project>> {
    use tauri_plugin_dialog::DialogExt;
    let picked = app.dialog().file().set_title("Open a project folder").blocking_pick_folder();
    let Some(fp) = picked else { return Ok(None) };
    let path = fp.into_path().map_err(e2s)?;
    let canon = dunce::canonicalize(&path).map_err(e2s)?;
    if !canon.is_dir() {
        return Err("That is not a folder.".into());
    }
    if canon.parent().is_none() {
        return Err("Pick a project folder, not the whole disk.".into());
    }
    if let Some(home) = dirs::home_dir().and_then(|h| dunce::canonicalize(h).ok()) {
        if canon == home {
            return Err("Pick a project folder inside your home folder, not the home folder itself.".into());
        }
    }
    let path_s = canon.to_string_lossy().to_string();
    let mut projects = state.projects.lock().unwrap();
    if let Some(p) = projects.iter().find(|p| p.path == path_s) {
        return Ok(Some(p.clone()));
    }
    let name = canon.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path_s.clone());
    let p = Project { id: new_id(), name, path: path_s, added: now_ms() };
    let mut next = projects.clone();
    next.push(p.clone());
    state.store.save_projects(&next).map_err(e2s)?;
    *projects = next;
    Ok(Some(p))
}

/// "Send in a forked chat": a new chat holding a copy of this one's conversation.
#[tauri::command]
fn fork_chat(state: State<'_, AppState>, id: String, upto: Option<String>) -> CmdResult<Chat> {
    let src = state.store.load_chat(&id).map_err(e2s)?;
    let mut c = src.clone();
    // "Fork from here": the copy ends with that message. Only a message that closes a step can be the
    // end (a tool call without its result would be a broken conversation).
    let from_here = upto.is_some();
    if let Some(mid) = upto {
        let Some(at) = c.messages.iter().position(|m| m.id == mid) else {
            return Err("That message is no longer in this chat.".into());
        };
        let m = &c.messages[at];
        if !(m.role == Role::User || (m.role == Role::Assistant && m.tool_calls.is_empty())) {
            return Err("A chat can be forked only from your message or from a finished answer.".into());
        }
        c.messages.truncate(at + 1);
    }
    // The chat may be answering right now ("Send in a forked chat" is offered then too): its saved copy
    // can end with a tool call that has no result yet. The fork never ends inside such a step.
    let cut = cut_unfinished(&mut c.messages);
    drop_stale_summary(&mut c, false);
    if from_here || cut {
        c.suggest = None;
    }
    c.id = new_id();
    c.title = format!("{} (fork)", src.title.chars().take(80).collect::<String>());
    // A fork starts as an ordinary chat: not pinned, not archived.
    c.pinned = false;
    c.archived = false;
    c.created = now_ms();
    c.updated = now_ms();
    c.side_of = None;
    // The other AI's session belongs to the original chat: the fork starts its own (with the history as context).
    if let Some(a) = c.agent.as_mut() {
        a.session = None;
        a.upto = None;
    }
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

#[tauri::command]
fn rename_project(state: State<'_, AppState>, id: String, name: String) -> CmdResult<Project> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(80).collect();
    if name.is_empty() {
        return Err("The name is empty.".into());
    }
    let mut projects = state.projects.lock().unwrap();
    let mut next = projects.clone();
    let p = next.iter_mut().find(|p| p.id == id).ok_or("That project is no longer in BHAI.")?;
    p.name = name;
    let out = p.clone();
    state.store.save_projects(&next).map_err(e2s)?;
    *projects = next;
    Ok(out)
}

/// Files panel: one folder of a project (inside it only).
#[tauri::command]
async fn files_list(state: State<'_, AppState>, project_id: String, path: String) -> CmdResult<Vec<bhai_core::tools::DirEntry>> {
    let p = project_by_id(&state, &Some(project_id))?.ok_or("No project.")?;
    tokio::task::spawn_blocking(move || {
        let root = ProjectRoot::new(&p.path).map_err(e2s)?;
        bhai_core::tools::list_dir(&root, &path).map_err(e2s)
    })
    .await
    .map_err(e2s)?
}

/// Files panel: a project file's text.
#[tauri::command]
async fn files_read(state: State<'_, AppState>, project_id: String, path: String) -> CmdResult<String> {
    let p = project_by_id(&state, &Some(project_id))?.ok_or("No project.")?;
    tokio::task::spawn_blocking(move || {
        let root = ProjectRoot::new(&p.path).map_err(e2s)?;
        bhai_core::tools::view_file(&root, &path).map_err(e2s)
    })
    .await
    .map_err(e2s)?
}

#[derive(Serialize)]
struct SearchHit {
    id: String,
    title: String,
    project_id: Option<String>,
    updated: i64,
    /// A short piece of the matching message ("" when the title matched).
    snippet: String,
}

/// Search: chat titles and message text, newest first (at most 50).
#[tauri::command]
async fn search_chats(state: State<'_, AppState>, query: String) -> CmdResult<Vec<SearchHit>> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Ok(vec![]);
    }
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let mut metas = store.list_chats().map_err(e2s)?;
        metas.sort_by(|a, b| b.updated.cmp(&a.updated));
        let mut out = Vec::new();
        for m in metas {
            if out.len() >= 50 {
                break;
            }
            let mut snippet = None;
            if m.title.to_lowercase().contains(&q) {
                snippet = Some(String::new());
            } else if let Ok(c) = store.load_chat(&m.id) {
                for msg in c.messages.iter().filter(|x| matches!(x.role, Role::User | Role::Assistant)) {
                    let low = msg.content.to_lowercase();
                    if let Some(i) = low.find(&q) {
                        // Map the byte index in the lowercased text back by chars (lowercasing can change lengths).
                        let ci = low[..i].chars().count();
                        let chars: Vec<char> = msg.content.chars().collect();
                        let a = ci.saturating_sub(40);
                        let b = (ci + q.chars().count() + 80).min(chars.len());
                        let s: String = chars[a.min(chars.len())..b].iter().collect();
                        snippet = Some(format!("{}{}{}", if a > 0 { "…" } else { "" }, s.split_whitespace().collect::<Vec<_>>().join(" "), if b < chars.len() { "…" } else { "" }));
                        break;
                    }
                }
            }
            if let Some(snippet) = snippet {
                out.push(SearchHit { id: m.id, title: m.title, project_id: m.project_id, updated: m.updated, snippet });
            }
        }
        Ok(out)
    })
    .await
    .map_err(e2s)?
}

/// Terminal panel: a new shell in the project folder (or the home folder for a plain chat).
#[tauri::command]
fn term_open(app: tauri::AppHandle, state: State<'_, AppState>, terms: State<'_, terminal::Terminals>, project_id: Option<String>, cols: u16, rows: u16) -> CmdResult<String> {
    let cwd = match project_by_id(&state, &project_id)? {
        Some(p) => PathBuf::from(p.path),
        None => dirs::home_dir().ok_or("No home folder.")?,
    };
    terms.open(&app, &cwd, cols, rows)
}

#[tauri::command]
fn term_write(terms: State<'_, terminal::Terminals>, id: String, data: String) -> CmdResult<()> {
    terms.write(&id, &data)
}

#[tauri::command]
fn term_resize(terms: State<'_, terminal::Terminals>, id: String, cols: u16, rows: u16) -> CmdResult<()> {
    terms.resize(&id, cols, rows)
}

#[tauri::command]
fn term_buffer(terms: State<'_, terminal::Terminals>, id: String) -> CmdResult<String> {
    terms.buffer(&id)
}

#[tauri::command]
fn term_list(terms: State<'_, terminal::Terminals>) -> Vec<terminal::TermInfo> {
    terms.list()
}

#[tauri::command]
fn term_close(terms: State<'_, terminal::Terminals>, id: String) {
    terms.close(&id);
}

/// "Run" on a code block: whether the command needs an extra "Run this?" before it goes to the terminal.
#[tauri::command]
fn command_is_risky(command: String) -> bool {
    bhai_core::shell::risky(&command)
}

fn scope_of(s: &str) -> bhai_core::memory::Scope {
    if s == "project" { bhai_core::memory::Scope::Project } else { bhai_core::memory::Scope::Global }
}

/// The project id for project scope (checked to be a known project).
fn scope_project(state: &AppState, scope: &str, project_id: Option<String>) -> CmdResult<Option<String>> {
    if scope != "project" {
        return Ok(None);
    }
    Ok(project_by_id(state, &project_id)?.map(|p| p.id))
}

#[derive(Serialize)]
struct MemoryLists {
    memories: Vec<bhai_core::memory::Memory>,
    skills: Vec<bhai_core::memory::Skill>,
}

/// The project's "update the handoff note automatically" switch.
#[tauri::command]
fn handoff_auto(state: State<'_, AppState>, project_id: String, set: Option<bool>) -> CmdResult<bool> {
    if let Some(on) = set {
        state.memory.set_handoff_auto(&project_id, on).map_err(e2s)?;
    }
    Ok(state.memory.handoff_auto(&project_id))
}

#[tauri::command]
fn memory_list(state: State<'_, AppState>, scope: String, project_id: Option<String>) -> CmdResult<MemoryLists> {
    let p = scope_project(&state, &scope, project_id)?;
    let sc = scope_of(&scope);
    Ok(MemoryLists { memories: state.memory.memories(&sc, p.as_deref()), skills: state.memory.skills(&sc, p.as_deref()) })
}

/// The tick box on a memory or skill: unticked = kept, but not given to the AI.
#[tauri::command]
fn memory_set_off(state: State<'_, AppState>, scope: String, project_id: Option<String>, what: String, name: String, off: bool) -> CmdResult<()> {
    let p = scope_project(&state, &scope, project_id)?;
    state.memory.set_off(&what, &scope_of(&scope), p.as_deref(), &name, off).map_err(e2s)
}

/// "Untick all" / "Tick all" for one list (global or one project's memories or skills).
#[tauri::command]
fn memory_set_all_off(state: State<'_, AppState>, scope: String, project_id: Option<String>, what: String, off: bool) -> CmdResult<()> {
    let p = scope_project(&state, &scope, project_id)?;
    state.memory.set_all_off(&what, &scope_of(&scope), p.as_deref(), off).map_err(e2s)
}

#[tauri::command]
fn memory_save(state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String, description: String, kind: String, body: String) -> CmdResult<String> {
    let p = scope_project(&state, &scope, project_id)?;
    state.memory.save_memory(&scope_of(&scope), p.as_deref(), &name, &description, &kind, &body).map(|r| r.0).map_err(e2s)
}

#[tauri::command]
fn memory_delete(state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String) -> CmdResult<()> {
    let p = scope_project(&state, &scope, project_id)?;
    state.memory.delete_memory(&scope_of(&scope), p.as_deref(), &name).map(|_| ()).map_err(e2s)
}

#[tauri::command]
fn memory_undo(state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String, stamp: Option<String>) -> CmdResult<()> {
    let p = scope_project(&state, &scope, project_id)?;
    // Undo comes from a chat note: it needs the stamp of the save it undoes.
    let stamp = stamp.ok_or("this note can no longer undo; edit the memory in Memory & skills")?;
    state.memory.undo_memory(&scope_of(&scope), p.as_deref(), &name, Some(&stamp)).map_err(e2s)
}

#[tauri::command]
fn skill_undo(state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String, stamp: Option<String>) -> CmdResult<()> {
    let p = scope_project(&state, &scope, project_id)?;
    let stamp = stamp.ok_or("this note can no longer undo; edit the skill in Memory & skills")?;
    state.memory.undo_skill(&scope_of(&scope), p.as_deref(), &name, &stamp).map_err(e2s)
}

#[tauri::command]
fn skill_save(state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String, description: String, body: String) -> CmdResult<String> {
    let p = scope_project(&state, &scope, project_id)?;
    state.memory.save_skill(&scope_of(&scope), p.as_deref(), &name, &description, &body).map_err(e2s)
}

#[tauri::command]
fn skill_delete(state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String) -> CmdResult<()> {
    let p = scope_project(&state, &scope, project_id)?;
    state.memory.delete_skill(&scope_of(&scope), p.as_deref(), &name).map_err(e2s)
}

/// Import skills from a folder the user picks (native dialog). Returns the names added ([] = cancelled).
enum ImportFound {
    Skills(Vec<bhai_core::import::FoundSkill>),
    Memory(Vec<bhai_core::import::FoundMemory>),
}

struct ImportScan {
    /// Changes with every scan, so a tick list from an earlier scan can never pick from a later one.
    token: String,
    scope: String,
    project: Option<String>,
    found: ImportFound,
}

/// "Import…" on Skills: pick a folder, then BHAI lists every skill up to 3 folders down (Claude keeps them in
/// skills/synced/<id>/<skill>). Nothing is copied yet. None = the picker was cancelled.
#[derive(Serialize)]
struct Scanned<T> {
    token: String,
    items: Vec<T>,
}

#[tauri::command]
async fn skill_import_scan(app: tauri::AppHandle, state: State<'_, AppState>, scope: String, project_id: Option<String>) -> CmdResult<Option<Scanned<bhai_core::import::FoundSkill>>> {
    use tauri_plugin_dialog::DialogExt;
    let p = scope_project(&state, &scope, project_id)?;
    let mut d = app.dialog().file().set_title("Import skills: pick a skills folder (e.g. ~/.claude/skills or ~/.codex/skills)");
    if let Some(home) = dirs::home_dir() {
        let claude = home.join(".claude").join("skills");
        d = d.set_directory(if claude.is_dir() { claude } else { home });
    }
    let Some(fp) = d.blocking_pick_folder() else { return Ok(None) };
    let path = fp.into_path().map_err(e2s)?;
    let found = tokio::task::spawn_blocking(move || bhai_core::import::scan_skills(&path)).await.map_err(e2s)?;
    if found.is_empty() {
        return Err("No SKILL.md found in that folder or up to 3 folders below it.".into());
    }
    let token = bhai_core::new_id();
    *state.import_scan.lock().unwrap() = Some(ImportScan { token: token.clone(), scope, project: p, found: ImportFound::Skills(found.clone()) });
    Ok(Some(Scanned { token, items: found }))
}

/// What Claude Code / Codex memory can be imported into this scope (fixed places in the home folder only).
#[tauri::command]
async fn memory_import_scan(state: State<'_, AppState>, scope: String, project_id: Option<String>) -> CmdResult<Scanned<bhai_core::import::FoundMemory>> {
    let p = scope_project(&state, &scope, project_id.clone())?;
    let path = match &p {
        Some(_) => project_by_id(&state, &project_id)?.map(|x| x.path),
        None => None,
    };
    let home = dirs::home_dir().ok_or("No home folder.")?;
    let found = tokio::task::spawn_blocking(move || bhai_core::import::scan_memory(&home, path.as_deref())).await.map_err(e2s)?;
    let token = bhai_core::new_id();
    *state.import_scan.lock().unwrap() = Some(ImportScan { token: token.clone(), scope, project: p, found: ImportFound::Memory(found.clone()) });
    Ok(Scanned { token, items: found })
}

/// Imports the ticked entries of the last scan (by number), into the scope that scan was made for.
#[tauri::command]
async fn import_pick(state: State<'_, AppState>, token: String, scope: String, project_id: Option<String>, ids: Vec<usize>) -> CmdResult<Vec<String>> {
    let p = scope_project(&state, &scope, project_id)?;
    let scan = {
        let mut g = state.import_scan.lock().unwrap();
        if g.as_ref().map(|s| s.token != token).unwrap_or(true) {
            return Err("Scan again: this list is out of date.".into());
        }
        g.take().unwrap()
    };
    if scan.scope != scope || scan.project != p {
        return Err("Scan again: the list was made for another place.".into());
    }
    let mem = state.memory.clone();
    let sc = scope_of(&scope);
    tokio::task::spawn_blocking(move || match scan.found {
        ImportFound::Skills(f) => {
            let dirs: Vec<std::path::PathBuf> = f.into_iter().filter(|s| ids.contains(&s.id)).map(|s| s.dir).collect();
            mem.import_skill_dirs(&dirs, &sc, p.as_deref())
        }
        ImportFound::Memory(f) => {
            let pick: Vec<_> = f.into_iter().filter(|m| ids.contains(&m.id)).collect();
            mem.import_memories(&pick, &sc, p.as_deref())
        }
    })
    .await
    .map_err(e2s)?
    .map_err(e2s)
}

// ------------------------------------------------------------ SSH servers

#[derive(Serialize)]
struct ServersView {
    servers: Vec<bhai_core::servers::Server>,
    keys: Vec<bhai_core::servers::KeyInfo>,
}

/// Settings › Internet: the sites allowed for every chat.
#[tauri::command]
fn web_always_list(state: State<'_, AppState>) -> Vec<String> {
    state.web_always.list()
}

#[tauri::command]
fn web_always_remove(state: State<'_, AppState>, origin: String) -> CmdResult<Vec<String>> {
    state.web_always.remove(&origin).map_err(e2s)?;
    Ok(state.web_always.list())
}

#[tauri::command]
fn servers_list(state: State<'_, AppState>) -> CmdResult<ServersView> {
    Ok(ServersView { servers: state.servers.list(), keys: state.servers.keys() })
}

#[tauri::command]
fn server_save(state: State<'_, AppState>, server: bhai_core::servers::Server, old: Option<String>) -> CmdResult<bhai_core::servers::Server> {
    state.servers.save(server, old.as_deref()).map_err(e2s)
}

#[tauri::command]
fn server_delete(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    state.servers.delete(&name).map_err(e2s)
}

#[tauri::command]
fn ssh_key_generate(state: State<'_, AppState>, name: String) -> CmdResult<bhai_core::servers::KeyInfo> {
    state.servers.generate_key(&name).map_err(e2s)
}

#[tauri::command]
fn ssh_key_delete(state: State<'_, AppState>, path: String) -> CmdResult<()> {
    state.servers.delete_key(&path).map_err(e2s)
}

/// "Other key file…": the user picks a private key (native dialog, starting in ~/.ssh). Never copied.
#[tauri::command]
async fn ssh_key_pick(app: tauri::AppHandle) -> CmdResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let mut d = app.dialog().file().set_title("Pick the private key file (not the .pub)");
    if let Some(home) = dirs::home_dir() {
        let ssh = home.join(".ssh");
        d = d.set_directory(if ssh.is_dir() { ssh } else { home });
    }
    let Some(fp) = d.blocking_pick_file() else { return Ok(None) };
    Ok(Some(fp.into_path().map_err(e2s)?.to_string_lossy().into_owned()))
}

/// Settings › Other AIs: install + sign-in state (free checks, no messages) and the user's switches.
#[derive(serde::Serialize)]
struct AgentsView {
    agents: Vec<bhai_core::agents::AgentStatus>,
    hidden: Vec<String>,
}

#[tauri::command]
async fn agents_status() -> CmdResult<AgentsView> {
    let agents = tauri::async_runtime::spawn_blocking(bhai_core::agents::statuses).await.map_err(e2s)?;
    Ok(AgentsView { agents, hidden: bhai_core::agents::AgentPrefs::load(&data_root()).hidden })
}

/// The model menu: Claude Code / Codex (with model + thinking level) as this chat's model, or None = BHAI's own
/// model. Between answers only. The same AI keeps its session (follow-ups continue); another AI starts fresh.
#[tauri::command]
fn set_chat_agent(state: State<'_, AppState>, id: String, agent: Option<bhai_core::model::ChatAgent>) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    match agent {
        None => c.agent = None,
        Some(a) => {
            let name = bhai_core::agents::name_of(&a.id).ok_or("Unknown AI.")?;
            if c.project_id.is_none() {
                return Err(format!("{name} works in a project folder: start a chat in a project (Code) to use it."));
            }
            bhai_core::agents::find(&a.id).ok_or_else(|| format!("{name} is not installed."))?;
            let ok_text = |s: &str| s.len() <= 64 && s.chars().all(|ch| ch.is_ascii_alphanumeric() || "-._:/[]".contains(ch));
            if !ok_text(&a.model) || a.effort.as_deref().is_some_and(|e| !ok_text(e) || e.is_empty()) {
                return Err("That model name is not valid.".into());
            }
            // The session and what it has seen come only from the saved chat, never from the window.
            let same = c.agent.as_ref().filter(|o| o.id == a.id);
            let (session, upto) = (same.and_then(|o| o.session.clone()), same.and_then(|o| o.upto));
            c.agent = Some(bhai_core::model::ChatAgent { id: a.id, model: a.model, effort: a.effort, fast: a.fast, session, upto });
            c.image_mode = false;
            c.api = None;
        }
    }
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

fn connection_views(s: &bhai_core::model::Settings) -> Vec<bhai_core::model::ConnectionView> {
    s.connections.iter().map(|c| c.view()).collect()
}

/// Settings › API connections.
#[tauri::command]
fn list_connections(state: State<'_, AppState>) -> Vec<bhai_core::model::ConnectionView> {
    connection_views(&state.settings.lock().unwrap())
}

#[tauri::command]
fn save_connection(state: State<'_, AppState>, update: bhai_core::model::ConnectionUpdate) -> CmdResult<Vec<bhai_core::model::ConnectionView>> {
    let mut s = state.settings.lock().unwrap();
    let mut next = s.clone();
    next.apply_connection(update).map_err(e2s)?;
    state.store.save_settings(&next).map_err(e2s)?;
    *s = next;
    Ok(connection_views(&s))
}

#[tauri::command]
fn delete_connection(state: State<'_, AppState>, id: String) -> CmdResult<Vec<bhai_core::model::ConnectionView>> {
    let mut s = state.settings.lock().unwrap();
    let mut next = s.clone();
    next.remove_connection(&id);
    state.store.save_settings(&next).map_err(e2s)?;
    *s = next;
    Ok(connection_views(&s))
}

/// Asks the connection's server for its models (the "Test" button) and keeps the ids for the picker.
#[tauri::command]
async fn check_connection(state: State<'_, AppState>, id: String) -> CmdResult<Vec<ModelInfo>> {
    let run = {
        let s = state.settings.lock().unwrap();
        let c = s.connection(&id).ok_or("That connection no longer exists.")?;
        let mut run = s.clone();
        run.base_url = c.base_url.clone();
        run.api_key = c.api_key.clone();
        run.connections = vec![];
        run
    };
    let list = llm::list_models(&state.client, &run).await.map_err(e2s)?;
    let mut s = state.settings.lock().unwrap();
    let mut next = s.clone();
    // Only if the address did not change while the server was being asked.
    if let Some(c) = next.connections.iter_mut().find(|c| c.id == id && c.base_url == run.base_url) {
        c.set_models(list.iter().map(|m| m.id.clone()).collect());
        state.store.save_settings(&next).map_err(e2s)?;
        *s = next;
    }
    Ok(list)
}

/// Model picker: show only these models of a provider (None = all).
#[tauri::command]
fn set_picker_only(state: State<'_, AppState>, provider: String, ids: Option<Vec<String>>) -> CmdResult<SettingsView> {
    let mut s = state.settings.lock().unwrap();
    let mut next = s.clone();
    next.set_picker_only(&provider, ids).map_err(e2s)?;
    state.store.save_settings(&next).map_err(e2s)?;
    *s = next;
    Ok(s.view())
}

/// The model menu: a saved API connection (and its model) answers this chat, or None = the built-in model.
/// Between answers only. Remembered as what new chats start with.
#[tauri::command]
fn set_chat_api(state: State<'_, AppState>, id: String, api: Option<bhai_core::model::ChatApi>) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    if let Some(a) = &api {
        let s = state.settings.lock().unwrap();
        let conn = s.connection(&a.conn).ok_or("That connection no longer exists.")?;
        if !conn.enabled {
            return Err(format!("The connection “{}” is switched off.", conn.name));
        }
        if a.model.len() > 300 || a.model.chars().any(char::is_control) {
            return Err("That model name is not valid.".into());
        }
    }
    c.api = api.clone();
    c.agent = None;
    c.image_mode = false;
    state.store.save_chat(&c).map_err(e2s)?;
    let mut s = state.settings.lock().unwrap();
    if s.new_chat_api != api {
        let mut next = s.clone();
        next.new_chat_api = api;
        state.store.save_settings(&next).map_err(e2s)?;
        *s = next;
    }
    Ok(c)
}

/// Usage › the paid AIs' tabs.
#[tauri::command]
fn agents_usage(state: State<'_, AppState>) -> Vec<bhai_core::usage::AgentSummary> {
    state.usage.agent_summaries(now_ms())
}

#[tauri::command]
fn agent_set_shown(id: String, shown: bool) -> CmdResult<Vec<String>> {
    bhai_core::agents::AgentPrefs::set_shown(&data_root(), &id, shown).map(|p| p.hidden).map_err(e2s)
}

/// "Sign in…": a new terminal (home folder) running that AI's own login command. The user signs in there;
/// BHAI never sees a password.
#[tauri::command]
fn agent_sign_in(app: tauri::AppHandle, terms: State<'_, terminal::Terminals>, id: String) -> CmdResult<String> {
    let a = bhai_core::agents::find(&id).ok_or("That AI is not installed.")?;
    let q = format!("'{}'", a.path.to_string_lossy().replace('\'', "'\\''"));
    let cmd = if id == "codex" { format!("{q} login") } else { q };
    let home = dirs::home_dir().ok_or("No home folder.")?;
    let tid = terms.open(&app, &home, 80, 24)?;
    terms.write(&tid, &format!("{cmd}\r"))?;
    Ok(tid)
}

/// "Install": a new terminal (home folder) running that AI's official installer, then its sign-in. The user sees
/// every line and can stop it; BHAI never sees a password.
#[tauri::command]
fn agent_install(app: tauri::AppHandle, terms: State<'_, terminal::Terminals>, id: String) -> CmdResult<String> {
    let line = bhai_core::agents::install_line(&id).ok_or("BHAI does not know how to install that AI.")?;
    let home = dirs::home_dir().ok_or("No home folder.")?;
    let tid = terms.open(&app, &home, 80, 24)?;
    terms.write(&tid, &format!("{line}\r"))?;
    Ok(tid)
}

// ------------------------------------------------------------ Backup & restore

/// "Back up…": asks where to save, then writes one password-locked file (everything but downloaded models).
#[tauri::command]
async fn backup_create(app: tauri::AppHandle, password: String) -> CmdResult<Option<(String, bhai_core::backup::Summary)>> {
    use tauri_plugin_dialog::DialogExt;
    let day = {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let (y, m, d) = civil(t / 86_400);
        format!("{y:04}-{m:02}-{d:02}")
    };
    let mut dlg = app.dialog().file().set_title("Save BHAI backup").set_file_name(format!("BHAI-backup-{day}.{}", bhai_core::backup::EXTENSION)).add_filter("BHAI backup", &[bhai_core::backup::EXTENSION]);
    if let Some(d) = dirs::document_dir() {
        dlg = dlg.set_directory(d);
    }
    let Some(fp) = dlg.blocking_save_file() else { return Ok(None) };
    let mut dest = fp.into_path().map_err(e2s)?;
    if dest.extension().is_none_or(|e| e != bhai_core::backup::EXTENSION) {
        dest.set_extension(bhai_core::backup::EXTENSION);
    }
    let d2 = dest.clone();
    let sum = tokio::task::spawn_blocking(move || bhai_core::backup::create(&data_root(), &d2, &password, env!("CARGO_PKG_VERSION"))).await.map_err(e2s)?.map_err(e2s)?;
    Ok(Some((dest.to_string_lossy().to_string(), sum)))
}

/// Days since 1970-01-01 → (year, month, day), UTC (only for the suggested file name).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// "Restore…": pick a backup, check the password and every file, unpack it beside the current data.
/// Nothing in use changes until BHAI starts again (`app_restart`). None = cancelled.
#[tauri::command]
async fn backup_stage(app: tauri::AppHandle, password: String) -> CmdResult<Option<bhai_core::backup::Summary>> {
    use tauri_plugin_dialog::DialogExt;
    let mut dlg = app.dialog().file().set_title("Restore BHAI backup").add_filter("BHAI backup", &[bhai_core::backup::EXTENSION]);
    if let Some(d) = dirs::document_dir() {
        dlg = dlg.set_directory(d);
    }
    let Some(fp) = dlg.blocking_pick_file() else { return Ok(None) };
    let src = fp.into_path().map_err(e2s)?;
    tokio::task::spawn_blocking(move || bhai_core::backup::stage(&data_root(), &src, &password)).await.map_err(e2s)?.map_err(e2s).map(Some)
}

/// Quits BHAI (the normal way: the model is unloaded) and starts it again once this process is gone.
#[tauri::command]
fn app_restart(app: tauri::AppHandle) -> CmdResult<()> {
    let exe = std::env::current_exe().map_err(e2s)?;
    let pid = std::process::id().to_string();
    #[cfg(target_os = "macos")]
    std::process::Command::new("/bin/sh")
        .args(["-c", "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 0.2; done; exec \"$2\"", "sh", &pid])
        .arg(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(e2s)?;
    // Windows/Linux: the new BHAI itself waits until this one is gone (`wait_for_previous`), then starts as
    // usual (instance lock, single-instance check). No shell.
    #[cfg(not(target_os = "macos"))]
    std::process::Command::new(&exe)
        .arg(RELAUNCH_ARG)
        .arg(&pid)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(e2s)?;
    app.exit(0);
    Ok(())
}

/// `bhai --after-exit <pid>`: started by `app_restart`; waits (up to a minute) for the BHAI that started it.
#[cfg(not(target_os = "macos"))]
const RELAUNCH_ARG: &str = "--after-exit";

#[cfg(not(target_os = "macos"))]
fn wait_for_previous() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(RELAUNCH_ARG) {
        return;
    }
    let Some(pid) = args.next().and_then(|p| p.parse::<u32>().ok()).filter(|p| *p != 0 && *p != std::process::id()) else { return };
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, 60_000);
            let _ = CloseHandle(h);
        }
    }
    #[cfg(unix)]
    {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

/// "Test connection": logs in and runs a harmless echo (the user's own click: no approval card).
#[tauri::command]
async fn server_test(state: State<'_, AppState>, name: String) -> CmdResult<String> {
    let srv = state.servers.get(&name).ok_or("no such server")?;
    let cwd = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    // ssh is started directly (Windows: ssh.exe; no shell line anywhere).
    let out = tokio::task::spawn_blocking(move || {
        bhai_core::servers::Servers::run(&srv, "echo BHAI-OK; uname -sr", &cwd, std::time::Duration::from_secs(25), &CancellationToken::new())
    })
    .await
    .map_err(e2s)?
    .map_err(e2s)?;
    if out.output.contains("BHAI-OK") && out.exit_code == Some(0) {
        Ok(out.output.lines().filter(|l| !l.contains("BHAI-OK") && !l.trim().is_empty()).last().unwrap_or("").trim().to_string())
    } else if out.timed_out {
        Err("No answer within 25 seconds (host, port or firewall?)".into())
    } else {
        Err(out.output.trim().chars().take(600).collect::<String>())
    }
}

// ------------------------------------------------------------ connectors (MCP)

/// Settings › Connectors: every connector, with its tools once it ran (never env/header values).
#[tauri::command]
async fn mcp_list(state: State<'_, AppState>) -> CmdResult<Vec<bhai_core::mcp::ServerView>> {
    Ok(state.mcp.views().await)
}

/// Adds or changes a connector; a running one is stopped so the change counts at its next use.
#[tauri::command]
async fn mcp_save(state: State<'_, AppState>, form: bhai_core::mcp::ServerForm) -> CmdResult<String> {
    let c = state.mcp.store.save(form).map_err(e2s)?;
    state.mcp.stop(&c.id).await;
    Ok(c.id)
}

#[tauri::command]
async fn mcp_delete(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.mcp.stop(&id).await;
    state.mcp.store.delete(&id).map_err(e2s)
}

#[tauri::command]
async fn mcp_set_enabled(state: State<'_, AppState>, id: String, on: bool) -> CmdResult<()> {
    state.mcp.store.set_enabled(&id, on).map_err(e2s)?;
    if !on {
        state.mcp.stop(&id).await;
    }
    Ok(())
}

#[tauri::command]
fn mcp_set_tool(state: State<'_, AppState>, id: String, tool: String, on: bool) -> CmdResult<()> {
    state.mcp.store.set_tool(&id, &tool, on).map_err(e2s)
}

/// Starts a connector to show its tools ("Start" / "Test"): "N tools".
#[tauri::command]
async fn mcp_start(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    let cfg = state.mcp.store.get(&id).ok_or("That connector is gone.")?;
    state.mcp.stop(&id).await;
    let c = state.mcp.conn(&cfg).await.map_err(e2s)?;
    let n = c.tools.lock().unwrap().len();
    Ok(format!("{n} tools"))
}

/// Browser sign-in for an online connector (OAuth). Opens the sign-in page in the user's browser and waits.
#[tauri::command]
async fn mcp_sign_in(app: tauri::AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let opener = app.clone();
    let open = move |url: &str| {
        let _ = opener.opener().open_url(url, None::<&str>);
    };
    state.mcp.sign_in(&id, &open, &CancellationToken::new()).await.map_err(e2s)
}

#[tauri::command]
async fn mcp_sign_out(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.mcp.sign_out(&id).await.map_err(e2s)
}

/// The last import scan of Claude Code's connectors: the window answers with numbers into it.
static MCP_SCAN: Mutex<Option<(String, Vec<bhai_core::mcp::Found>)>> = Mutex::new(None);

#[derive(Serialize)]
struct McpScanView {
    token: String,
    found: Vec<bhai_core::mcp::Found>,
}

/// Connectors in Claude Code's settings (user list, and this project's when a project is given). Offered unticked.
#[tauri::command]
fn mcp_import_scan(state: State<'_, AppState>, project_id: Option<String>) -> CmdResult<McpScanView> {
    let project = project_by_id(&state, &project_id)?.map(|p| std::path::PathBuf::from(p.path));
    let home = dirs::home_dir().ok_or("No home folder.")?;
    let found = bhai_core::mcp::scan_claude(&home, project.as_deref());
    let token = new_id();
    *MCP_SCAN.lock().unwrap() = Some((token.clone(), found.clone()));
    Ok(McpScanView { token, found })
}

/// Adds the ticked ones (by number in that scan), switched OFF until the user turns each on. Returns the names added.
#[tauri::command]
async fn mcp_import_pick(state: State<'_, AppState>, token: String, ids: Vec<usize>) -> CmdResult<Vec<String>> {
    let scan = MCP_SCAN.lock().unwrap().clone();
    let Some((t, found)) = scan.filter(|(t, _)| *t == token) else { return Err("That list is old: scan again.".into()) };
    let _ = t;
    let have: Vec<String> = state.mcp.store.list().iter().map(|c| c.name.to_lowercase()).collect();
    let mut added = vec![];
    for i in ids.into_iter().take(200) {
        let Some(f) = found.get(i) else { continue };
        let Some(form) = f.form.clone() else { continue };
        if have.contains(&f.name.to_lowercase()) || added.iter().any(|a: &String| a.eq_ignore_ascii_case(&f.name)) {
            continue;
        }
        let mut form = form.0;
        form.enabled = false;
        if state.mcp.store.save(form).is_ok() {
            added.push(f.name.clone());
        }
    }
    Ok(added)
}

// ------------------------------------------------------------ plugins

/// The last plugin scan: the window answers with numbers into it.
static PLUGIN_SCAN: Mutex<Option<(String, Vec<bhai_core::plugins::Found>)>> = Mutex::new(None);

#[derive(Serialize)]
struct PluginScanView {
    token: String,
    found: Vec<bhai_core::plugins::Found>,
}

fn plugin_scan_view(found: Vec<bhai_core::plugins::Found>) -> PluginScanView {
    let token = new_id();
    *PLUGIN_SCAN.lock().unwrap() = Some((token.clone(), found.clone()));
    PluginScanView { token, found }
}

#[tauri::command]
fn plugins_list() -> Vec<bhai_core::plugins::Installed> {
    bhai_core::plugins::Plugins::new(&data_root()).list()
}

/// Lists plugins: `from` = "claude" (Claude Code's plugin folder), "folder" (the user picks one) or "zip" (the user
/// picks a .zip: unpacked zip-slip safe, with size caps, into BHAI's plugin folder). Nothing is imported yet.
/// None = the picker was cancelled. The window never sends a path.
#[tauri::command]
async fn plugins_scan(app: tauri::AppHandle, from: String) -> CmdResult<Option<PluginScanView>> {
    use tauri_plugin_dialog::DialogExt;
    let home = dirs::home_dir().ok_or("No home folder.")?;
    let found = match from.as_str() {
        "claude" => {
            // Installed ones only (`cache/` and `synced/`), not every plugin of the marketplace catalogues.
            let dir = home.join(".claude").join("plugins");
            tokio::task::spawn_blocking(move || bhai_core::plugins::scan_installed_claude(&dir)).await.map_err(e2s)?
        }
        "folder" => {
            let Some(fp) = app.dialog().file().set_title("Install a plugin: pick its folder").set_directory(&home).blocking_pick_folder() else { return Ok(None) };
            let dir = fp.into_path().map_err(e2s)?;
            tokio::task::spawn_blocking(move || bhai_core::plugins::scan(&dir)).await.map_err(e2s)?
        }
        "zip" => {
            let Some(fp) = app.dialog().file().set_title("Install a plugin: pick its .zip").add_filter("Plugin", &["zip"]).set_directory(&home).blocking_pick_file() else { return Ok(None) };
            let zip = fp.into_path().map_err(e2s)?;
            tokio::task::spawn_blocking(move || bhai_core::plugins::Plugins::new(&data_root()).unpack(&zip)).await.map_err(e2s)?.map_err(e2s)?
        }
        _ => return Err("Unknown place.".into()),
    };
    if found.is_empty() {
        return Err("No plugin found there (a plugin has .claude-plugin/plugin.json).".into());
    }
    Ok(Some(plugin_scan_view(found)))
}

/// Adds the ticked parts of one scanned plugin: skills (and commands as skills) into `scope`, connectors off.
#[tauri::command]
async fn plugins_install(state: State<'_, AppState>, token: String, plugin: usize, ids: Vec<usize>, scope: String, project_id: Option<String>) -> CmdResult<bhai_core::plugins::Installed> {
    let p = scope_project(&state, &scope, project_id)?;
    let f = {
        let g = PLUGIN_SCAN.lock().unwrap();
        let Some((t, found)) = g.as_ref().filter(|(t, _)| *t == token) else { return Err("Scan again: this list is out of date.".into()) };
        let _ = t;
        found.get(plugin).cloned().ok_or("That plugin is not in the list.")?
    };
    let (mem, hub, sc) = (state.memory.clone(), state.mcp.clone(), scope_of(&scope));
    tokio::task::spawn_blocking(move || bhai_core::plugins::Plugins::new(&data_root()).install(&f, &ids, &mem, &sc, p.as_deref(), &hub.store, &data_root().join("tmp")))
        .await
        .map_err(e2s)?
        .map_err(e2s)
}

/// Removes a plugin with everything it added (its skills and connectors).
#[tauri::command]
async fn plugins_remove(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    let (mem, hub) = (state.memory.clone(), state.mcp.clone());
    let store_hub = hub.clone();
    let stopped = tokio::task::spawn_blocking(move || bhai_core::plugins::Plugins::new(&data_root()).remove(&name, &mem, &store_hub.store)).await.map_err(e2s)?.map_err(e2s)?;
    for id in stopped {
        hub.stop(&id).await;
    }
    Ok(())
}

// ------------------------------------------------------------ mail accounts

/// Accounts for Settings › Mail: never the passwords.
#[tauri::command]
fn mail_accounts(state: State<'_, AppState>) -> Vec<bhai_core::mail::AccountView> {
    state.mail.list()
}

/// Adds or changes an account. An empty password keeps the saved one (unless the server or user changed).
#[tauri::command]
fn mail_save(state: State<'_, AppState>, account: bhai_core::mail::MailAccount) -> CmdResult<bhai_core::mail::AccountView> {
    state.mail.save(account).map_err(e2s)
}

#[tauri::command]
fn mail_delete(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.mail.delete(&id).map_err(e2s)
}

/// Signs in to a saved account: "Connected: N folders".
#[tauri::command]
async fn mail_test(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    let a = state.mail.find(Some(&id)).map_err(e2s)?;
    let n = bhai_core::mail::test(&a).await.map_err(e2s)?;
    Ok(format!("Connected: {n} folders"))
}

/// The IMAP server usually used for an address's domain (Gmail, Yahoo, iCloud…), if known.
#[tauri::command]
fn mail_guess_host(email: String) -> Option<String> {
    bhai_core::mail::guess_host(&email).map(Into::into)
}

/// Export a skill as <folder>/<name>/SKILL.md (native folder dialog). Returns the file written, or None.
#[tauri::command]
async fn skill_export(app: tauri::AppHandle, state: State<'_, AppState>, scope: String, project_id: Option<String>, name: String) -> CmdResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let p = scope_project(&state, &scope, project_id)?;
    let Some(fp) = app.dialog().file().set_title("Export skill: pick a folder (it gets a folder with SKILL.md)").blocking_pick_folder() else { return Ok(None) };
    let path = fp.into_path().map_err(e2s)?;
    state.memory.export_skill(p.as_deref(), &scope_of(&scope), &name, &path).map(|f| Some(f.to_string_lossy().into_owned())).map_err(e2s)
}

/// A project's folder, checked (the window sends only the project id).
fn project_root(state: &AppState, project_id: &str) -> CmdResult<bhai_core::paths::ProjectRoot> {
    let p = project_by_id(state, &Some(project_id.to_string()))?.ok_or("No project.")?;
    bhai_core::paths::ProjectRoot::new(&p.path).map_err(e2s)
}

#[tauri::command]
async fn devservers_list(state: State<'_, AppState>, project_id: String) -> CmdResult<Vec<bhai_core::devservers::ServerView>> {
    let root = project_root(&state, &project_id)?;
    let ds = state.devservers.clone();
    tauri::async_runtime::spawn_blocking(move || ds.list(&project_id, root.path())).await.map_err(e2s)
}

#[tauri::command]
fn devservers_save(state: State<'_, AppState>, project_id: String, form: bhai_core::devservers::ServerForm) -> CmdResult<String> {
    let root = project_root(&state, &project_id)?;
    let f = form.folder.trim();
    if !f.is_empty() {
        let dir = root.resolve_existing(f).map_err(e2s)?;
        if !dir.is_dir() {
            return Err(format!("`{f}` is not a folder in this project."));
        }
    }
    state.devservers.save(&project_id, &form).map_err(e2s)
}

#[tauri::command]
fn devservers_delete(state: State<'_, AppState>, project_id: String, id: String) -> CmdResult<()> {
    state.devservers.delete(&project_id, &id).map_err(e2s)
}

/// Starts a server. A launch.json entry not approved yet answers `{needs_ok: <command>}`; the window shows the
/// command and folder and calls again with `approve` = the key it was given, after the user's OK.
#[tauri::command]
async fn devservers_start(app: tauri::AppHandle, state: State<'_, AppState>, project_id: String, id: String, approve: Option<String>) -> CmdResult<serde_json::Value> {
    use tauri::Emitter;
    let root = project_root(&state, &project_id)?;
    let ds = state.devservers.clone();
    let r = tauri::async_runtime::spawn_blocking(move || ds.start(&project_id, &root, &id, approve.as_deref(), &Default::default())).await.map_err(e2s)?;
    let _ = app.emit("tasks-changed", ());
    match r {
        Ok(t) => Ok(serde_json::json!({ "task_id": t.id })),
        Err(e) => match e.to_string().strip_prefix(bhai_core::devservers::NEEDS_OK) {
            Some(rest) => {
                let mut p = rest.splitn(3, '\n');
                let (key, folder, cmd) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
                Ok(serde_json::json!({ "needs_ok": cmd, "folder": folder, "key": key }))
            }
            None => Err(e.to_string()),
        },
    }
}

#[tauri::command]
fn devservers_stop(app: tauri::AppHandle, state: State<'_, AppState>, project_id: String, id: Option<String>) -> usize {
    use tauri::Emitter;
    let n = match id {
        Some(id) => state.devservers.stop(&project_id, &id) as usize,
        None => state.devservers.stop_all(&project_id),
    };
    let _ = app.emit("tasks-changed", ());
    n
}

#[tauri::command]
fn tasks_list(state: State<'_, AppState>) -> Vec<bhai_core::tasks::TaskView> {
    state.tasks.list()
}

#[tauri::command]
fn task_output(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    state.tasks.get(&id).map(|t| t.tail(256 * 1024)).ok_or_else(|| "That task is gone.".into())
}

#[tauri::command]
fn task_stop(state: State<'_, AppState>, id: String) {
    state.tasks.stop(&id);
}

#[tauri::command]
fn task_forget(state: State<'_, AppState>, id: String) {
    state.tasks.forget(&id);
}

#[tauri::command]
fn remove_project(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let mut projects = state.projects.lock().unwrap();
    let next: Vec<Project> = projects.iter().filter(|p| p.id != id).cloned().collect();
    state.store.save_projects(&next).map_err(e2s)?;
    *projects = next;
    state.devservers.forget_project(&id);
    Ok(())
}

fn project_by_id(state: &AppState, id: &Option<String>) -> CmdResult<Option<Project>> {
    match id {
        None => Ok(None),
        Some(id) => state.projects.lock().unwrap().iter().find(|p| &p.id == id).cloned().map(Some).ok_or_else(|| "That project is no longer in BHAI.".to_string()),
    }
}

#[tauri::command]
fn list_chats(state: State<'_, AppState>) -> CmdResult<Vec<ChatMeta>> {
    state.store.list_chats().map_err(e2s)
}

#[tauri::command]
fn get_chat(state: State<'_, AppState>, id: String) -> CmdResult<Chat> {
    state.store.load_chat(&id).map_err(e2s)
}

#[tauri::command]
fn new_chat(state: State<'_, AppState>, project_id: Option<String>, mode: Option<Mode>, side_of: Option<String>) -> CmdResult<Chat> {
    let project = project_by_id(&state, &project_id)?;
    let side_of = side_of.filter(|s| bhai_core::store::valid_id(s));
    // A side chat is made only for a main chat that exists (or the start page), never during its deletion.
    let _sides = state.sides.lock().unwrap();
    if let Some(o) = &side_of {
        if o.chars().any(|c| c != '0') && state.store.load_chat(o).is_err() {
            return Err("that chat no longer exists".into());
        }
    }
    let (default_mode, api) = {
        let s = state.settings.lock().unwrap();
        // A new chat starts with the model picked last, while that connection still exists and is on.
        let api = s.new_chat_api.clone().filter(|a| s.connection(&a.conn).is_some_and(|c| c.enabled));
        (s.default_mode.clone(), api)
    };
    let c = Chat {
        id: new_id(),
        project_id: project.map(|p| p.id),
        mode: mode.unwrap_or(default_mode),
        effort: None,
        created: now_ms(),
        updated: now_ms(),
        messages: vec![],
        summary: None,
        overview: None,
        image_mode: false,
        image_size: String::new(),
        title: if side_of.is_some() { "Side chat".into() } else { "New chat".into() },
        side_of,
        agent: None,
        api,
        suggest: None,
        pinned: false,
        archived: false,
    };
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

/// The text on a drawn picture: changed in the picture's text editor (None = no text on it).
#[tauri::command]
fn set_image_overlay(state: State<'_, AppState>, chat_id: String, message_id: String, overlay: Option<bhai_core::model::TextOverlay>) -> CmdResult<Chat> {
    let _slot = reserve(&state, &chat_id, "Wait for the answer to finish (or press Stop) first.")?;
    if let Some(o) = &overlay {
        o.check()?;
    }
    let mut c = state.store.load_chat(&chat_id).map_err(e2s)?;
    let m = c.messages.iter_mut().find(|m| m.id == message_id && m.role == Role::Assistant && !m.images.is_empty()).ok_or("That picture is gone.")?;
    // The chat model reads the message text: keep its note about the words in step with the picture.
    // Only BHAI's own note is cut: the last one, and only when it added one (a description may say anything).
    const NOTE: &str = "\n\nText on the picture: ";
    let base = match (m.overlay.is_some(), m.content.rfind(NOTE)) {
        (true, Some(i)) => m.content[..i].to_string(),
        _ => m.content.clone(),
    };
    m.content = match &overlay {
        Some(o) => format!("{base}\n\nText on the picture: “{}”", o.text.trim()),
        None => base,
    };
    m.overlay = overlay;
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

/// ⋯ menu: Pin / Unpin, Archive / Unarchive (a None leaves that flag as it is).
#[tauri::command]
fn set_chat_flags(state: State<'_, AppState>, id: String, pinned: Option<bool>, archived: Option<bool>) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    if let Some(p) = pinned {
        c.pinned = p;
    }
    if let Some(a) = archived {
        c.archived = a;
        // An archived chat leaves the list's top, too.
        if a {
            c.pinned = false;
        }
    }
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

/// ⋯ menu › Move to project. The chat then works in the new folder: its frozen overview and any other AI's session
/// (tied to the old folder) are dropped. Without a project it becomes a plain chat (no folder, no tools, no other AI).
#[tauri::command]
fn move_chat(state: State<'_, AppState>, id: String, project_id: Option<String>) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    if c.side_of.is_some() {
        return Err("A side chat stays with its chat: open it in the main view first.".into());
    }
    if let Some(pid) = &project_id {
        if !state.projects.lock().unwrap().iter().any(|p| &p.id == pid) {
            return Err("That project is gone.".into());
        }
    }
    if c.project_id == project_id {
        return Ok(c);
    }
    c.project_id = project_id;
    c.overview = None;
    if c.project_id.is_none() {
        c.mode = Mode::Chat;
        c.agent = None;
    } else if let Some(a) = c.agent.as_mut() {
        a.session = None;
        a.upto = None;
    }
    state.engine.forget_chat(&id);
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

/// ⋯ menu › Export: the chat as a Markdown file where the user chooses. false = cancelled.
#[tauri::command]
async fn export_chat(app: tauri::AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<bool> {
    use tauri_plugin_dialog::DialogExt;
    let c = state.store.load_chat(&id).map_err(e2s)?;
    let md = bhai_core::model::chat_markdown(&c);
    let safe: String = c.title.chars().map(|ch| if ch.is_alphanumeric() || ch == ' ' || ch == '-' || ch == '_' { ch } else { '-' }).take(60).collect();
    let name = format!("{}.md", if safe.trim().is_empty() { "chat" } else { safe.trim() });
    let mut dlg = app.dialog().file().set_title("Export chat").set_file_name(&name).add_filter("Markdown", &["md"]);
    if let Some(dir) = dirs_documents() {
        dlg = dlg.set_directory(dir);
    }
    let picked = tauri::async_runtime::spawn_blocking(move || dlg.blocking_save_file()).await.map_err(e2s)?;
    let Some(fp) = picked else { return Ok(false) };
    let path = fp.into_path().map_err(e2s)?;
    std::fs::write(&path, md.as_bytes()).map_err(|e| format!("Could not save: {e}"))?;
    Ok(true)
}

/// The prompt caches of versions before the 8-bit cache (agreed with him 2026-12-10): only BHAI's own cache files
/// (`<hex>-<chat id>.bin`, regular files, not links) go, one by one; the folder only if that left it empty.
fn remove_old_kv_cache(dir: &std::path::Path) {
    let Ok(meta) = std::fs::symlink_metadata(dir) else { return };
    if !meta.is_dir() {
        return;
    }
    let Ok(list) = std::fs::read_dir(dir) else { return };
    for e in list.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let ours = name.ends_with(".bin") && name.split_once('-').is_some_and(|(h, _)| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()));
        if ours && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let _ = std::fs::remove_dir(dir); // fails (and keeps it) when anything else is inside
}

/// The user's home folder. macOS/Linux: $HOME as before. Windows: the profile folder (%USERPROFILE%); a HOME
/// variable there (Git for Windows sets one) is not the user's real home.
fn home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(dirs::home_dir)
    }
    #[cfg(not(unix))]
    {
        dirs::home_dir()
    }
}

fn dirs_documents() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let d = home_dir().map(|h| h.join("Documents"));
    // Windows/Linux: the system's own Documents folder (localised names, OneDrive redirection, XDG).
    #[cfg(not(target_os = "macos"))]
    let d = dirs::document_dir();
    d.filter(|p| p.is_dir())
}

#[tauri::command]
fn chrome_state(link: State<'_, Arc<chrome_link::ChromeLink>>) -> chrome_link::ChromeState {
    link.state()
}

#[derive(Serialize)]
struct ChromeSetup {
    browsers: Vec<String>,
    extension_dir: String,
    extension_id: &'static str,
    /// Linux: Flatpak/Snap browsers found, which cannot use BHAI's helper (empty elsewhere).
    sandboxed: Vec<String>,
    /// What to tell the user about them (`chrome_link::SANDBOXED_ONLY`).
    sandboxed_note: &'static str,
}

/// Registers BHAI's helper with the installed Chromium browsers and shows the extension folder in Finder
/// (Explorer, the file manager),
/// for "Load unpacked". Only on the user's click.
#[tauri::command]
fn chrome_setup(app: tauri::AppHandle) -> CmdResult<ChromeSetup> {
    use tauri_plugin_opener::OpenerExt;
    let bridge = engine_host::sidecar("bhai-chrome-bridge");
    let browsers = chrome_link::install_host(&bridge).map_err(e2s)?;
    let src = app.path().resource_dir().map_err(e2s)?.join("chrome-extension");
    if !src.join("manifest.json").is_file() {
        return Err("The extension is missing from BHAI.".into());
    }
    // Chrome's folder picker cannot open a folder inside an app bundle: copy it to a plain folder
    // (refreshed on every setup, so an updated BHAI brings an updated extension).
    let dir = chrome_link::link_dir().join("chrome-extension");
    copy_dir(&src, &dir).map_err(e2s)?;
    // Finder / Explorer / the file manager, with manifest.json selected (no shell involved).
    let _ = app.opener().reveal_item_in_dir(dir.join("manifest.json"));
    Ok(ChromeSetup {
        browsers,
        extension_dir: dir.to_string_lossy().into_owned(),
        extension_id: chrome_link::EXTENSION_ID,
        sandboxed: chrome_link::sandboxed_browsers(),
        sandboxed_note: chrome_link::SANDBOXED_ONLY,
    })
}

/// Copies a folder of plain files (no links) over `to`.
fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = e.file_type()?;
        let dest = to.join(e.file_name());
        if t.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else if t.is_file() {
            std::fs::copy(e.path(), &dest)?;
        }
    }
    Ok(())
}

/// Thinking level, also while the chat is answering (then it counts from the next model call).
#[tauri::command]
fn set_chat_effort(state: State<'_, AppState>, id: String, effort: Option<String>) -> CmdResult<Option<String>> {
    let effort = effort.filter(|e| matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "minimal" | "none"));
    loop {
        {
            let runs = state.runs.lock().unwrap();
            if runs.contains_key(&id) {
                let p = state.perms.lock().unwrap().entry(id.clone()).or_default().clone();
                *p.effort.lock().unwrap() = Some(effort.clone());
                return Ok(effort);
            }
        }
        if let Ok(_slot) = reserve(&state, &id, "") {
            let mut c = state.store.load_chat(&id).map_err(e2s)?;
            c.effort = effort.clone();
            state.store.save_chat(&c).map_err(e2s)?;
            return Ok(effort);
        }
    }
}

#[tauri::command]
fn set_chat_options(state: State<'_, AppState>, id: String, mode: Mode, effort: Option<String>) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    c.mode = mode;
    c.effort = effort.filter(|e| matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "minimal" | "none"));
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

#[derive(Serialize)]
struct ImageModelInfo {
    name: String,
    size_bytes: u64,
    /// Made by an online service (it costs API credit; the description leaves this computer).
    online: bool,
}

const NO_PICTURES: &str = "Nothing can make pictures yet: download the image model (Settings › Models › Pictures) or add an API connection that has an image model (OpenAI, Gemini).";

/// Where pictures are made now (Settings › Pictures), or None when nothing can make them.
fn picture_source(state: &AppState) -> Option<bhai_core::image::Source> {
    let local = bhai_core::image::find_model(&engine_host::image_models_dir(&data_root()));
    let s = state.settings.lock().unwrap();
    bhai_core::image::resolve(&s.picture_source, local, &s.connections)
}

#[derive(Serialize)]
struct PictureChoice {
    value: String,
    label: String,
    detail: String,
    available: bool,
}

/// The choices for Settings › Pictures › "Make pictures with", the saved one, and what it resolves to now.
#[tauri::command]
fn picture_sources(state: State<'_, AppState>) -> serde_json::Value {
    let local = bhai_core::image::find_model(&engine_host::image_models_dir(&data_root()));
    let (current, conns) = {
        let s = state.settings.lock().unwrap();
        (s.picture_source.clone(), s.connections.clone())
    };
    let now = bhai_core::image::resolve(&current, local.clone(), &conns);
    let mut v = vec![
        PictureChoice { value: "auto".into(), label: "Auto".into(), detail: "This Mac's image model when it is downloaded, else the first API connection with an image model".into(), available: true },
        PictureChoice {
            value: "local".into(),
            label: format!("On this computer{}", local.as_ref().map(|m| format!(" · {}", m.name)).unwrap_or_default()),
            detail: if local.is_some() { "Free and private; the chat model is unloaded while it draws".into() } else { "Not downloaded yet (Settings › Models › Pictures)".into() },
            available: local.is_some(),
        },
    ];
    for c in conns.iter() {
        for m in bhai_core::image::image_models(&c.models) {
            v.push(PictureChoice {
                value: format!("api:{}:{m}", c.id),
                label: format!("{} · {m}", c.name),
                detail: if c.enabled { "Online: the description is sent to this service and uses your API credit".into() } else { "This connection is switched off".into() },
                available: c.enabled,
            });
        }
    }
    serde_json::json!({ "current": current, "choices": v, "now": now.map(|s| s.label()) })
}

#[tauri::command]
fn set_picture_source(state: State<'_, AppState>, value: String) -> CmdResult<()> {
    let ok = value == "auto" || value == "local" || value.strip_prefix("api:").and_then(|r| r.split_once(':')).is_some_and(|(id, m)| {
        state.settings.lock().unwrap().connections.iter().any(|c| c.id == id && bhai_core::image::image_models(&c.models).iter().any(|x| x == m))
    });
    if !ok {
        return Err("That picture maker is not available.".into());
    }
    let mut s = state.settings.lock().unwrap();
    s.picture_source = value;
    state.store.save_settings(&s).map_err(e2s)
}

/// Where pictures are made now, if anything can make them.
#[tauri::command]
fn image_model(state: State<'_, AppState>) -> Option<ImageModelInfo> {
    match picture_source(&state)? {
        bhai_core::image::Source::Local(m) => {
            let size_bytes = [&m.diffusion, &m.text_encoder, &m.vae].iter().filter_map(|p| std::fs::metadata(p).ok()).map(|x| x.len()).sum();
            Some(ImageModelInfo { name: m.name, size_bytes, online: false })
        }
        s => Some(ImageModelInfo { name: s.label(), size_bytes: 0, online: true }),
    }
}

/// Image mode on/off for a chat, and its picture size.
#[tauri::command]
fn set_chat_image(state: State<'_, AppState>, id: String, on: bool, size: String) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    if on && picture_source(&state).is_none() {
        return Err(NO_PICTURES.into());
    }
    bhai_core::image::size_of(&size).map_err(e2s)?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    c.image_mode = on;
    c.image_size = size;
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

#[tauri::command]
fn rename_chat(state: State<'_, AppState>, id: String, title: String) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Wait for the answer to finish (or press Stop) first.")?;
    let t: String = title.trim().chars().take(120).collect();
    if t.is_empty() {
        return Err("The name cannot be empty.".into());
    }
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    c.title = t;
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

#[tauri::command]
fn delete_chat(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let _slot = reserve(&state, &id, "Stop this chat before deleting it.")?;
    // Its side chats go with it (they are not listed anywhere else): all of them stopped first, or nothing goes.
    let _sides = state.sides.lock().unwrap();
    let sides: Vec<String> = state.store.list_chats().map_err(e2s)?.into_iter().filter(|c| c.side_of.as_deref() == Some(id.as_str())).map(|c| c.id).collect();
    let mut held = Vec::new();
    for s in &sides {
        held.push(reserve(&state, s, "Its side chat is still answering: stop it first.")?);
    }
    state.engine.forget_chat(&id);
    state.store.delete_chat(&id).map_err(e2s)?;
    bhai_core::made::remove_chat(&made_root().join(&id));
    remove_scratch(&id);
    drop_chat_grants(&state.grant_stores(), &id);
    for s in &sides {
        state.engine.forget_chat(s);
        let _ = state.store.delete_chat(s);
        bhai_core::made::remove_chat(&made_root().join(s));
        remove_scratch(s);
        drop_chat_grants(&state.grant_stores(), s);
    }
    drop(held);
    Ok(())
}

/// A chat's scratch folder in BHAI's data (where Claude Code, Codex and Gemini put working files); None for an
/// id that is not one of BHAI's own.
fn scratch_dir(chat_id: &str) -> Option<PathBuf> {
    bhai_core::store::valid_id(chat_id).then(|| data_root().join("scratch").join(chat_id))
}

/// Deletes one chat's scratch folder: only what is inside it, links removed as links (never followed).
fn remove_scratch(chat_id: &str) {
    if let Some(dir) = scratch_dir(chat_id) {
        if let Err(e) = bhai_core::tools::remove_tree_no_follow(&dir) {
            eprintln!("bhai: could not remove the scratch folder of chat {chat_id}: {e}");
        }
    }
}

/// A picture a step of this chat read or wrote, as a data: URL for its preview. Only a real picture (bytes,
/// not just the name) inside this chat's project folder or its own scratch folder, at most 15 MB.
#[tauri::command]
async fn step_picture(state: State<'_, AppState>, chat: String, path: String) -> CmdResult<String> {
    use base64::Engine as _;
    if !bhai_core::store::valid_id(&chat) {
        return Err("Unknown chat.".into());
    }
    let c = state.store.load_chat(&chat).map_err(e2s)?;
    let project = c.project_id.as_ref().and_then(|pid| state.projects.lock().unwrap().iter().find(|p| &p.id == pid).map(|p| PathBuf::from(&p.path)));
    // The project first: a relative path is read from there.
    let mut roots: Vec<PathBuf> = project.into_iter().collect();
    roots.extend(scratch_dir(&c.id));
    let (bytes, mime) = tauri::async_runtime::spawn_blocking(move || {
        let r: Vec<&std::path::Path> = roots.iter().map(|p| p.as_path()).collect();
        bhai_core::tools::step_picture(&path, &r)
    })
    .await
    .map_err(e2s)?
    .map_err(e2s)?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// "Open in main view": a side chat becomes an ordinary chat (listed, kept when its old main chat is deleted).
#[tauri::command]
fn promote_chat(state: State<'_, AppState>, id: String) -> CmdResult<Chat> {
    let _slot = reserve(&state, &id, "Stop the side chat before opening it in the main view.")?;
    let mut c = state.store.load_chat(&id).map_err(e2s)?;
    c.side_of = None;
    state.store.save_chat(&c).map_err(e2s)?;
    Ok(c)
}

#[derive(Deserialize)]
struct InAttachment {
    name: String,
    text: String,
}

/// Saves a picture from the chat where the user chooses (native save dialog). Returns false when cancelled.
#[tauri::command]
async fn save_image(app: tauri::AppHandle, url: String) -> CmdResult<bool> {
    use base64::Engine as _;
        let (ext, b64) = [("png", "data:image/png;base64,"), ("jpg", "data:image/jpeg;base64,"), ("webp", "data:image/webp;base64,"), ("gif", "data:image/gif;base64,")]
        .iter()
        .find_map(|(e, p)| url.strip_prefix(p).map(|b| (*e, b)))
        .ok_or("Not a picture.")?;
    if b64.len() > 64 << 20 {
        return Err("The picture is too large.".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| "The picture is damaged.")?;
    let (y, mo, d) = bhai_core::usage::local_day(now_ms());
    let name = format!("BHAI picture {y:04}-{mo:02}-{d:02} {}.{ext}", &new_id()[..6]);
    save_with_dialog(&app, "Save picture", &name, ext, bytes).await
}

/// Native save dialog (in Pictures), then writes the bytes. False when cancelled.
async fn save_with_dialog(app: &tauri::AppHandle, title: &str, name: &str, ext: &str, bytes: Vec<u8>) -> CmdResult<bool> {
    use tauri_plugin_dialog::DialogExt;
    let mut dlg = app.dialog().file().set_title(title).set_file_name(name).add_filter("Picture", &[ext]);
    if let Some(dir) = dirs_pictures() {
        dlg = dlg.set_directory(dir);
    }
    let picked = tauri::async_runtime::spawn_blocking(move || dlg.blocking_save_file()).await.map_err(e2s)?;
    let Some(fp) = picked else { return Ok(false) };
    let path = fp.into_path().map_err(e2s)?;
    std::fs::write(&path, &bytes).map_err(|e| format!("Could not save: {e}"))?;
    Ok(true)
}

/// Saves what the browser's active tab shows now as a PNG, where the user chooses.
#[tauri::command]
async fn browser_save_screenshot(app: tauri::AppHandle) -> CmdResult<bool> {
    let host = app.state::<Arc<browser_host::BrowserHost>>().inner().clone();
    let png = host.snapshot().await.map_err(e2s)?;
    let site = host.active_url().and_then(|u| tauri::Url::parse(&u).ok()).and_then(|u| u.host_str().map(String::from)).unwrap_or_else(|| "page".into());
    let site: String = site.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').take(60).collect();
    let (y, mo, d) = bhai_core::usage::local_day(now_ms());
    let name = format!("BHAI browser {site} {y:04}-{mo:02}-{d:02} {}.png", &new_id()[..6]);
    save_with_dialog(&app, "Save screenshot", &name, "png", png).await
}

fn dirs_pictures() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let p = home_dir()?.join("Pictures");
    #[cfg(not(target_os = "macos"))]
    let p = dirs::picture_dir()?;
    p.is_dir().then_some(p)
}

fn valid_image(u: &str) -> bool {
    ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/webp;base64,", "data:image/gif;base64,"].iter().any(|p| u.starts_with(p))
}

fn title_from(text: &str) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = t.chars().take(60).collect();
    if t.chars().count() > 60 {
        s.push('…');
    }
    if s.is_empty() {
        "Image".into()
    } else {
        s
    }
}

/// Holds a chat's slot in `runs`. Every command that changes a chat takes the slot FIRST (one lock),
/// so two sends, a send and a compact, or a compact and a delete can never work on the same chat at once.
/// Dropping the guard frees the slot, unless it was handed to a run.
struct Slot {
    runs: Arc<Mutex<HashMap<String, RunHandle>>>,
    id: String,
    cancel: CancellationToken,
    approvals: Approvals,
    armed: bool,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if self.armed {
            self.runs.lock().unwrap().remove(&self.id);
        }
    }
}

fn reserve(state: &AppState, id: &str, busy: &str) -> CmdResult<Slot> {
    let mut runs = state.runs.lock().unwrap();
    if runs.contains_key(id) {
        return Err(busy.into());
    }
    let (cancel, approvals) = (CancellationToken::new(), Approvals::default());
    runs.insert(id.to_string(), RunHandle { cancel: cancel.clone(), approvals: approvals.clone() });
    Ok(Slot { runs: state.runs.clone(), id: id.to_string(), cancel, approvals, armed: true })
}

/// Start the agent on a chat whose slot is held. `restore`: the chat as it was before a rewind (edit,
/// retry, regenerate), put back whole if the run ends with no new answer: a dead server or an early
/// Stop must never lose the old answer, the later messages or the message's own text.
fn start_run(state: &AppState, mut slot: Slot, chat: Chat, project: Option<Project>, channel: Channel<Event>, restore: Option<Chat>, direct_image: Option<bhai_core::image::ImageRequest>) {
    let image_model = picture_source(state);
    let image_slot = image_model.as_ref().map(|_| Arc::new(Mutex::new(direct_image)));
    let run_perms = state.perms.lock().unwrap().entry(chat.id.clone()).or_default().clone();
    // Read once, before the struct: a lock guard made inside a field expression lives until the whole
    // `RunCtx { … }` statement ends, so a second lock there would wait on the first forever.
    let (chrome_default, agent_compact, suggest) = {
        let s = state.settings.lock().unwrap();
        (s.ai_browser == "chrome", s.auto_compact, s.suggest_next)
    };
    let rc = RunCtx {
        image: image_slot.clone(),
        image_online: image_model.as_ref().filter(|m| matches!(m, bhai_core::image::Source::Online { .. })).map(|m| m.label()),
        cancel: slot.cancel.clone(),
        approvals: slot.approvals.clone(),
        perms: run_perms.clone(),
        // Both browsers: the model picks one from the user's words; Settings › AI browser is the default.
        browser: APP.get().and_then(|a| a.try_state::<Arc<browser_host::BrowserHost>>()).map(|b| b.inner().clone() as Arc<dyn bhai_core::browser::Browser>),
        chrome: APP.get().and_then(|a| a.try_state::<Arc<chrome_link::ChromeLink>>()).map(|b| b.inner().clone() as Arc<dyn bhai_core::browser::Browser>),
        chrome_default,
        sites: state.sites.lock().unwrap().entry(chat.id.clone()).or_default().clone(),
        chrome_sites: state.chrome_sites.lock().unwrap().entry(chat.id.clone()).or_default().clone(),
        last_browser: state.last_browser.lock().unwrap().entry(chat.id.clone()).or_default().clone(),
        tasks: Some(state.tasks.clone()),
        devservers: Some(state.devservers.clone()),
        memory: Some(state.memory.clone()),
        tainted: Default::default(),
        servers: Some(state.servers.clone()),
        mail: Some(state.mail.clone()),
        mcp: Some(state.mcp.clone()),
        web: true,
        ocr: Some(picture_reader()),
        agent_compact,
        suggest,
        outside: state.outside.clone(),
        scratch: bhai_core::store::valid_id(&chat.id).then(|| data_root().join("scratch").join(&chat.id)),
        render_tmp: Some(data_root().join("tmp").join("render")),
        web_always: Some(state.web_always.clone()),
        // bhai-pdf (TextKit) is macOS-only; Windows/Linux make PDFs with Chrome/Edge (`made::make`).
        made: Some((made_root(), cfg!(target_os = "macos").then(|| engine_host::sidecar("bhai-pdf")))),
        mac: Some(bhai_core::mac::Mac {
            helper: engine_host::sidecar(bhai_core::control::HELPER),
            tmp: data_root().join("tmp"),
            state: state.mac.lock().unwrap().entry(chat.id.clone()).or_default().clone(),
            talk: APP.get().map(|a| a.state::<talk_host::TalkHost>().talk.clone()),
        }),
        vision_later: None,
    };
    slot.armed = false;
    let done_channel = channel.clone();
    let backend_failed = Arc::new(AtomicBool::new(false));
    // In picture mode, questions go to the chat model: the connection when one is set (drawing is counted apart).
    let api_conn = chat.api.as_ref().filter(|_| chat.agent.is_none()).map(|a| a.conn.clone());
    let host: Arc<dyn Host> = Arc::new(ChannelHost { channel, chat_id: chat.id.clone(), store: state.store.clone(), usage: state.usage.clone(), backend_failed: backend_failed.clone(), api_conn });
    let settings = state.settings.lock().unwrap().clone();
    let client = state.client.clone();
    let store = state.store.clone();
    let id = chat.id.clone();
    let base_len = chat.messages.len();
    let runs = state.runs.clone();
    let (engine, models, tunes) = (state.engine.clone(), state.models.clone(), state.tunes.clone());
    let (heavy, usage) = (state.heavy.clone(), state.usage.clone());
    let image_only = image_slot.as_ref().is_some_and(|s| s.lock().unwrap().is_some());
    // A chat outranks tuning: stop it so the two never fight over the engine.
    if let Some(t) = state.tuning.lock().unwrap().as_ref() {
        t.cancel();
    }
    tauri::async_runtime::spawn(async move {
        let (host2, cancel2) = (host.clone(), rc.cancel.clone());
        let shared = tokio::select! {
            g = heavy.clone().read_owned() => Some(g),
            _ = rc.cancel.cancelled() => None,
        };
        // "/codex …": the other AI runs without the chat model (nothing is loaded for it).
        let slash_agent = !image_only && chat.messages.last().is_some_and(|m| m.role == Role::User && bhai_core::agents::slash(&m.content).is_some());
        // "scroll down", "next tab", "click Save" from the ask bar: run at once, no model (same approvals).
        // The target app is the shell's own record of the talk key press, and only for the Voice chat: never
        // anything a message or an attachment says.
        let front = APP.get().and_then(|a| {
            let h = a.state::<talk_host::TalkHost>();
            (h.talk.get().voice_chat.as_deref() == Some(chat.id.as_str())).then(|| h.take_target()).flatten()
        });
        let instant = match (&front, image_only || slash_agent) {
            (Some(t), false) => agent::instant_steps(&chat, &t.id, &t.name),
            _ => None,
        };
        let mut done = if image_only || shared.is_none() {
            chat
        } else if let Some((app, steps)) = instant {
            agent::run_instant(host, chat, rc, app, steps).await
        } else if slash_agent {
            agent::run_slash_agent(host, chat, project, rc).await
        } else if chat.agent.is_some() && !chat.image_mode {
            // Claude Code / Codex is this chat's model: nothing local is loaded.
            bhai_core::chat_agent::run(host, chat, project, rc, usage.clone()).await
        } else if let Some(api) = chat.api.clone() {
            // A saved API connection answers: nothing local is loaded. Checked against the settings as they are
            // NOW (this run may have waited): a connection switched off or removed meanwhile never gets the prompt.
            let fresh = APP.get().map(|a| a.state::<AppState>().settings.lock().unwrap().clone()).ok_or_else(|| bhai_core::Error::msg("BHAI is shutting down"));
            match fresh.and_then(|s| s.for_api(&api)) {
                Ok(run_settings) => agent::run(host, client, run_settings, chat, project, rc).await,
                Err(e) => {
                    host.emit(Event::Error { text: e.to_string() });
                    chat
                }
            }
        } else {
        if settings.engine == "builtin" && !matches!(engine.status(), EngineStatus::Ready { .. }) {
            host.emit(Event::Notice { text: "Loading the model…".into() });
        }
        // Pictures in this chat, or a browser the AI already used here (its screenshots): load the vision file.
        let wants_vision = chat.messages.iter().any(|m| !m.images.is_empty()) || rc.last_browser.lock().unwrap().is_some();
        match engine_host::resolve(&engine, &tunes, &settings, &models, wants_vision, &rc.cancel).await {
            Ok((run_settings, lease)) => {
                if lease.is_some() {
                    // Right after a load, a long chat gets its saved prompt cache back.
                    engine.resume_chat(&chat.id).await;
                }
                let chat_id = chat.id.clone();
                // Loaded without its vision file: a screenshot in this answer reloads the model with it and
                // the answer goes on (the old lease is let go first, or the new load would wait for it).
                let lease_slot = Arc::new(Mutex::new(lease));
                let mut rc = rc;
                if !wants_vision && lease_slot.lock().unwrap().is_some() && engine_host::has_vision_file(&settings, &models) {
                    let (engine, tunes, models, orig, cancel, slot, cid) = (engine.clone(), tunes.clone(), models.clone(), settings.clone(), rc.cancel.clone(), lease_slot.clone(), chat_id.clone());
                    rc.vision_later = Some(Arc::new(agent::VisionLater {
                        needed: Default::default(),
                        reload: Box::new(move || {
                            let (engine, tunes, models, orig, cancel, slot, cid) = (engine.clone(), tunes.clone(), models.clone(), orig.clone(), cancel.clone(), slot.clone(), cid.clone());
                            Box::pin(async move {
                                let old = slot.lock().unwrap().take();
                                if old.is_some() {
                                    engine.note_slot(&cid, true);
                                }
                                drop(old);
                                let (s, l) = engine_host::resolve(&engine, &tunes, &orig, &models, true, &cancel).await?;
                                engine.resume_chat(&cid).await;
                                *slot.lock().unwrap() = l;
                                Ok(s)
                            })
                        }),
                    }));
                }
                let done = agent::run(host, client, run_settings, chat, project, rc).await;
                let lease = lease_slot.lock().unwrap().take();
                if lease.is_some() {
                    let made_request = done.messages[base_len.min(done.messages.len())..].iter().any(|m| m.role == Role::Assistant && m.stats.is_some());
                    engine.note_slot(&chat_id, made_request);
                }
                if backend_failed.load(Ordering::SeqCst) {
                    // llama-server keeps running but every later request fails; the next message starts a fresh one.
                    if let Some(l) = &lease {
                        l.mark_broken();
                    }
                }
                done
            }
            Err(e) => {
                if !rc.cancel.is_cancelled() {
                    host.emit(Event::Error { text: e });
                }
                chat
            }
        }
        };
        drop(shared);
        let wanted = image_slot.as_ref().and_then(|s| s.lock().unwrap().take());
        // A requested picture that was not drawn means there is no new answer (the old one comes back).
        let mut picture_failed = false;
        if let (Some(req), Some(model)) = (wanted, image_model) {
            picture_failed = cancel2.is_cancelled() || !draw_picture(&heavy, &engine, &usage, host2.as_ref(), &mut done, &model, &req, &cancel2).await;
        }
        let new_answer = !picture_failed && done.messages[base_len.min(done.messages.len())..].iter().any(|m| m.role == Role::Assistant && (!m.content.is_empty() || !m.tool_calls.is_empty() || !m.images.is_empty()));
        if let Some(before) = restore.filter(|_| !new_answer) {
            done = put_back(before, &done);
            let _ = store.save_chat(&done);
        }
        {
            // A thinking level picked after the last model call is kept for the next message.
            let mut r = runs.lock().unwrap();
            r.remove(&id);
            if let Some(e) = run_perms.effort.lock().unwrap().take() {
                done.effort = e;
                let _ = store.save_chat(&done);
            }
        }
        // Outside the runs lock: giving Esc back to other apps may wait for the main thread.
        if let Some(app) = APP.get() {
            stop_watch::disarm(app, &id);
        }
        let _ = done_channel.send(Event::Done);
    });
}

/// Makes the picture where Settings › Pictures says: on this computer (`draw_image`) or online.
#[allow(clippy::too_many_arguments)]
async fn draw_picture(heavy: &tokio::sync::RwLock<()>, engine: &Engine, usage: &bhai_core::usage::Ledger, host: &dyn Host, chat: &mut Chat, src: &bhai_core::image::Source, req: &bhai_core::image::ImageRequest, cancel: &CancellationToken) -> bool {
    let (connection, base_url, api_key, model) = match src {
        bhai_core::image::Source::Local(m) => return draw_image(heavy, engine, usage, host, chat, m, req, cancel).await,
        bhai_core::image::Source::Online { connection, base_url, api_key, model } => (connection, base_url, api_key, model),
    };
    host.emit(Event::Progress { text: format!("Making the picture with {connection} ({model})…") });
    let t0 = std::time::Instant::now();
    let r = bhai_core::image::generate_online(base_url, api_key, model, req, cancel).await;
    host.emit(Event::Progress { text: String::new() });
    let (bytes, mime) = match r {
        Ok(x) => x,
        Err(e) => {
            if !cancel.is_cancelled() {
                host.emit(Event::Error { text: format!("{connection} could not make the picture: {e}") });
            }
            return false;
        }
    };
    use base64::Engine as _;
    let mut msg = Message::new(Role::Assistant);
    let dims = bhai_core::image::dimensions(&bytes).map(|(w, h)| format!("{w}×{h}, ")).unwrap_or_default();
    msg.content = format!("**Picture** ({dims}made by {connection} · {model}, {:.0}s): {}", t0.elapsed().as_secs_f64(), req.prompt.trim());
    if !req.text.trim().is_empty() {
        msg.content.push_str(&format!("\n\nText on the picture: “{}”", req.text.trim()));
        msg.overlay = Some(bhai_core::model::TextOverlay::new(&req.text));
    }
    msg.images = vec![format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))];
    chat.messages.push(msg.clone());
    chat.updated = now_ms();
    if let Err(e) = host.save(chat) {
        host.emit(Event::Error { text: format!("could not save the chat: {e}") });
    }
    host.emit(Event::Message { message: msg });
    usage.image();
    true
}

/// Draws a picture for `chat` once no chat uses the model: unloads the chat model, runs sd-cli, adds the
/// picture to the chat as an assistant message.
#[allow(clippy::too_many_arguments)]
/// Returns whether the picture was added.
async fn draw_image(heavy: &tokio::sync::RwLock<()>, engine: &Engine, usage: &bhai_core::usage::Ledger, host: &dyn Host, chat: &mut Chat, model: &bhai_core::image::ImageModel, req: &bhai_core::image::ImageRequest, cancel: &CancellationToken) -> bool {
    let progress = |t: &str| host.emit(Event::Progress { text: t.to_string() });
    progress("Waiting for other chats to finish…");
    let _alone = tokio::select! {
        g = heavy.write() => g,
        _ = cancel.cancelled() => { progress(""); return false; }
    };
    progress("Unloading the chat model to make room…");
    let _ = engine.unload(true).await;
    let dir = data_root().join("tmp");
    let _ = store::make_private_dir(&dir);
    let out = dir.join(format!("img-{}.png", new_id()));
    progress("Loading the image model…");
    let t0 = std::time::Instant::now();
    let r = bhai_core::image::generate(&engine_host::sd_binary(), model, req, &out, cancel, |st| {
        host.emit(Event::Progress { text: st.to_string() });
    })
    .await;
    progress("");
    let bytes = match r.and_then(|_| std::fs::read(&out).map_err(Into::into)) {
        Ok(b) => b,
        Err(e) => {
            let _ = std::fs::remove_file(&out);
            if !cancel.is_cancelled() {
                host.emit(Event::Error { text: e.to_string() });
            }
            return false;
        }
    };
    let _ = std::fs::remove_file(&out);
    use base64::Engine as _;
    let mut msg = Message::new(Role::Assistant);
    let (w, h) = bhai_core::image::size_of(&req.size).unwrap_or((1024, 1024));
    msg.content = format!("**Picture** ({w}×{h}, {}, {:.0}s): {}", model.name, t0.elapsed().as_secs_f64(), req.prompt.trim());
    if !req.text.trim().is_empty() {
        // The words go on top with a real font (the model drew none); the user can move, resize and recolour them.
        msg.content.push_str(&format!("\n\nText on the picture: “{}”", req.text.trim()));
        msg.overlay = Some(bhai_core::model::TextOverlay::new(&req.text));
    }
    msg.images = vec![format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))];
    chat.messages.push(msg.clone());
    chat.updated = now_ms();
    if let Err(e) = host.save(chat) {
        host.emit(Event::Error { text: format!("could not save the chat: {e}") });
    }
    host.emit(Event::Message { message: msg });
    usage.image();
    true
}

/// Drops a summary that no longer fits the chat. It stands in for `messages[..upto]`, so it is stale when
/// it covers messages that are gone (`upto` past the end). `reask`: the last message is about to be
/// answered again (edit, retry, regenerate); a summary that covers it too would be sent INSTEAD of it,
/// and the model would never see the request.
fn drop_stale_summary(chat: &mut Chat, reask: bool) {
    let len = chat.messages.len();
    if chat.summary.as_ref().is_some_and(|s| s.upto > len || (reask && s.upto >= len)) {
        chat.summary = None;
    }
}

/// Cuts a copied conversation back to the last point where every tool call of its last turn has its
/// result. A chat that is answering is saved with a tool call before its result, and a call left without
/// one breaks every later request to the model. Returns whether anything was cut.
fn cut_unfinished(messages: &mut Vec<Message>) -> bool {
    let mut open: std::collections::HashSet<&str> = Default::default();
    let mut good = 0;
    for (i, m) in messages.iter().enumerate() {
        match m.role {
            // Earlier turns are finished (a run answers every call, also when stopped): only the last one is judged.
            Role::User => open.clear(),
            Role::Assistant => open.extend(m.tool_calls.iter().map(|c| c.id.as_str())),
            Role::Tool => {
                if let Some(id) = &m.tool_call_id {
                    open.remove(id.as_str());
                }
            }
        }
        if open.is_empty() {
            good = i + 1;
        }
    }
    let cut = good < messages.len();
    messages.truncate(good);
    cut
}

/// What a rewound chat goes back to when no new answer arrived: the chat exactly as it was before (the
/// message's own text, the later messages, its summary), with only what the user chose during the run
/// (thinking level) kept. Newer than every copy the window got meanwhile.
fn put_back(mut before: Chat, done: &Chat) -> Chat {
    before.effort = done.effort.clone();
    before.updated = now_ms().max(done.updated + 1);
    before
}

/// What approval cards granted in one browser of a chat: forgotten. `written` stays: it is a limit, not a
/// grant (running a file the chat wrote itself asks, even in Auto), and those files are still on disk.
fn clear_site_grants(s: &mut bhai_core::browser::SiteState) {
    let written = std::mem::take(&mut s.written);
    *s = bhai_core::browser::SiteState { written, ..Default::default() };
}

/// Every per-chat store a run reads its standing approvals from (`start_run` hands each to the agent).
/// A new store of that kind belongs here too, or a rewind will not forget it.
struct GrantStores<'a> {
    perms: &'a Mutex<HashMap<String, Arc<bhai_core::agent::Perms>>>,
    menu: &'a Mutex<HashMap<String, (bool, bool, bool)>>,
    /// BHAI's own browser and the user's Chrome (each also holds the allowed servers and web_fetch sites).
    sites: [&'a Mutex<HashMap<String, bhai_core::browser::Sites>>; 2],
    last_browser: &'a Mutex<HashMap<String, Arc<Mutex<Option<bool>>>>>,
    outside: Option<&'a bhai_core::outside::Grants>,
    mac: &'a Mutex<HashMap<String, bhai_core::mac::Shared>>,
}

impl AppState {
    fn grant_stores(&self) -> GrantStores<'_> {
        GrantStores { perms: &self.perms, menu: &self.menu, sites: [&self.sites, &self.chrome_sites], last_browser: &self.last_browser, outside: self.outside.as_ref(), mac: &self.mac }
    }
}

/// A rewind (edit, retry, regenerate) takes the conversation back, so everything approval cards granted
/// in this chat goes with it and the new answer asks again: "allow all edits", allowed sites and servers,
/// files outside the project, Mac apps, the browser used last. The level the user picked in the chat's
/// own permission menu stays. Only between answers (the chat's slot is held).
fn forget_card_grants(g: &GrantStores, chat_id: &str) {
    let (edits, commands, bypass) = g.menu.lock().unwrap().get(chat_id).copied().unwrap_or_default();
    if let Some(p) = g.perms.lock().unwrap().get(chat_id) {
        p.set(edits, commands, bypass);
    }
    for sites in g.sites {
        if let Some(s) = sites.lock().unwrap().get(chat_id) {
            clear_site_grants(&mut s.lock().unwrap());
        }
    }
    if let Some(b) = g.last_browser.lock().unwrap().get(chat_id) {
        *b.lock().unwrap() = None;
    }
    if let Some(o) = g.outside {
        o.forget_chat(chat_id);
    }
    if let Some(m) = g.mac.lock().unwrap().remove(chat_id) {
        m.lock().unwrap().forget();
    }
}

/// A deleted chat's entries leave every per-chat grant store (nothing can reach them again, but they would
/// stay in memory until BHAI quits).
fn drop_chat_grants(g: &GrantStores, chat_id: &str) {
    g.perms.lock().unwrap().remove(chat_id);
    g.menu.lock().unwrap().remove(chat_id);
    for sites in g.sites {
        sites.lock().unwrap().remove(chat_id);
    }
    g.last_browser.lock().unwrap().remove(chat_id);
    if let Some(o) = g.outside {
        o.forget_chat(chat_id);
    }
    g.mac.lock().unwrap().remove(chat_id);
}

/// "/skill-name …" at the start: the skill's instructions go with the message.
fn skill_attachment(state: &AppState, project: Option<&Project>, content: &str) -> Option<Attachment> {
    let word = content.strip_prefix('/').and_then(|r| r.split_whitespace().next())?;
    let sk = state.memory.find_skill(project.map(|p| p.id.as_str()), word)?;
    Some(Attachment { name: format!("Skill: {}", sk.name), text: format!("The user invoked the skill \"{}\". Follow these instructions:\n{}", sk.name, sk.body) })
}

/// The picture description when this user message is drawn instead of answered: image mode, or
/// "/image <description>". In a picture chat a question ("but why is it not Bengali?") goes to the chat
/// model, not to the drawer.
fn image_prompt<'a>(chat: &Chat, content: &'a str) -> Option<&'a str> {
    let slash = content.strip_prefix("/image").filter(|r| r.starts_with(char::is_whitespace));
    if chat.image_mode && !bhai_core::image::is_question(content) { Some(slash.unwrap_or(content)) } else { slash }
}

/// What a user message asks for besides a plain answer, refused here when it cannot be done: a picture
/// to draw right away (returned), or "/claude <task>", "/codex <task>" (that AI works in the project folder).
fn direct_request(state: &AppState, chat: &Chat, project: Option<&Project>, content: &str) -> CmdResult<Option<bhai_core::image::ImageRequest>> {
    let direct = image_prompt(chat, content).map(|r| bhai_core::image::from_user(r, &chat.image_size));
    if let Some(d) = &direct {
        if picture_source(state).is_none() {
            return Err(NO_PICTURES.into());
        }
        bhai_core::image::check(d).map_err(e2s)?;
    }
    if direct.is_none() {
        if let Some((id, task)) = bhai_core::agents::slash(content) {
            let name = bhai_core::agents::name_of(id).unwrap_or(id);
            if project.is_none() {
                return Err(format!("{name} works in a project folder: open this chat in a project first (Code, or Projects › +)."));
            }
            if task.is_empty() {
                return Err(format!("Say what {name} should do, e.g. /{id} review the changes in src for bugs"));
            }
            if bhai_core::agents::find(id).is_none() {
                return Err(format!("{name} is not installed on this computer (or not on your Terminal PATH)."));
            }
        }
    }
    Ok(direct)
}

#[tauri::command]
async fn send_message(
    state: State<'_, AppState>,
    chat_id: String,
    text: String,
    images: Vec<String>,
    attachments: Vec<InAttachment>,
    mentions: Vec<String>,
    on_event: Channel<Event>,
) -> CmdResult<Message> {
    if text.len() > MAX_TEXT_BYTES || attachments.iter().map(|a| a.text.len() + a.name.len()).sum::<usize>() > MAX_TEXT_BYTES * 4 {
        return Err("The message is too long; attach big text as a file of the project instead.".into());
    }
    let slot = reserve(&state, &chat_id, "This chat is already answering.")?;
    let mut chat = state.store.load_chat(&chat_id).map_err(e2s)?;
    let project = project_by_id(&state, &chat.project_id)?;
    if images.len() > MAX_IMAGES {
        return Err(format!("At most {MAX_IMAGES} images per message."));
    }
    let img_bytes: usize = images.iter().map(String::len).sum();
    if img_bytes > MAX_IMAGE_BYTES || images.iter().any(|u| !valid_image(u)) {
        return Err("Images must be PNG, JPEG, WebP or GIF and under 24 MB in total.".into());
    }
    let mut msg = Message::new(Role::User);
    msg.content = text.trim_end().to_string();
    msg.images = images;
    for a in attachments.into_iter().take(20) {
        let name: String = a.name.chars().take(200).collect();
        let text: String = a.text.chars().take(MAX_ATTACH_CHARS).collect();
        msg.attachments.push(Attachment { name, text });
    }
    msg.attachments.extend(skill_attachment(&state, project.as_ref(), &msg.content));
    if !mentions.is_empty() {
        let Some(p) = &project else { return Err("@-mentions need a project.".into()) };
        let root = ProjectRoot::new(&p.path).map_err(e2s)?;
        let mut seen = std::collections::HashSet::new();
        for m in mentions.into_iter().take(MAX_MENTIONS) {
            if !seen.insert(m.clone()) {
                continue;
            }
            let abs = root.resolve_existing(&m).map_err(e2s)?;
            let text = tools::read_text(&abs).map_err(|e| format!("{m}: {e}"))?;
            msg.attachments.push(Attachment { name: root.rel(&abs), text: text.chars().take(MAX_ATTACH_CHARS).collect() });
        }
    }
    if msg.content.is_empty() && msg.images.is_empty() && msg.attachments.is_empty() {
        return Err("Type a message first.".into());
    }
    // Checked before anything is saved, so a refused request leaves no unanswered message.
    let direct = direct_request(&state, &chat, project.as_ref(), &msg.content)?;
    let voice = APP.get().and_then(|a| a.state::<talk_host::TalkHost>().talk.get().voice_chat).as_deref() == Some(chat.id.as_str());
    if !voice && (chat.messages.is_empty() || chat.title == "New chat") {
        chat.title = title_from(&msg.content);
    }
    chat.messages.push(msg.clone());
    chat.updated = now_ms();
    state.store.save_chat(&chat).map_err(e2s)?;
    state.usage.message();
    start_run(&state, slot, chat, project, on_event, None, direct);
    Ok(msg)
}

/// Drop the last answer (everything after the last user message) and ask again. The old answer is
/// put back if no new one arrives (server down, Stop before any answer).
#[tauri::command]
async fn regenerate(state: State<'_, AppState>, chat_id: String, on_event: Channel<Event>) -> CmdResult<Chat> {
    let slot = reserve(&state, &chat_id, "This chat is already answering.")?;
    let mut chat = state.store.load_chat(&chat_id).map_err(e2s)?;
    let before = chat.clone();
    let Some(last_user) = chat.messages.iter().rposition(|m| m.role == Role::User) else {
        return Err("Nothing to regenerate.".into());
    };
    if last_user + 1 == chat.messages.len() {
        return Err("Nothing to regenerate.".into());
    }
    chat.messages.truncate(last_user + 1);
    drop_stale_summary(&mut chat, true);
    chat.updated = now_ms();
    let project = project_by_id(&state, &chat.project_id)?;
    // Image mode: draw the last request again (a new seed gives a new picture).
    let direct = if chat.image_mode {
        chat.messages.last().and_then(|m| image_prompt(&chat, &m.content)).map(|r| bhai_core::image::from_user(r, &chat.image_size)).filter(|r| bhai_core::image::check(r).is_ok())
    } else {
        None
    };
    // The dropped answer's approvals go with it, exactly as for Retry on the same message.
    forget_card_grants(&state.grant_stores(), &chat_id);
    start_run(&state, slot, chat.clone(), project, on_event, Some(before), direct);
    Ok(chat)
}

/// The row under a user message. Edit (`text` given): the message gets the new text and everything
/// after it is dropped. Retry (no `text`): the same message is answered again. Either way the chat on
/// disk stays as it was until a new answer arrives, and comes back whole if none does.
#[tauri::command]
async fn rewind(state: State<'_, AppState>, chat_id: String, message_id: String, text: Option<String>, on_event: Channel<Event>) -> CmdResult<Chat> {
    if text.as_ref().is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
        return Err("The message is too long; attach big text as a file of the project instead.".into());
    }
    let slot = reserve(&state, &chat_id, "This chat is already answering.")?;
    let mut chat = state.store.load_chat(&chat_id).map_err(e2s)?;
    let before = chat.clone();
    let Some(at) = chat.messages.iter().position(|m| m.id == message_id) else {
        return Err("That message is no longer in this chat.".into());
    };
    if chat.messages[at].role != Role::User {
        return Err("Only your own messages can be edited or sent again.".into());
    }
    let project = project_by_id(&state, &chat.project_id)?;
    if let Some(t) = text {
        let t = t.trim().to_string();
        if t.is_empty() {
            return Err("Type a message first.".into());
        }
        let m = &mut chat.messages[at];
        // The skill of the old text does not belong to the new one. Matched by its fixed wording, not by
        // looking the skill up again: it may have been changed or deleted since the message was sent.
        if m.content.starts_with('/') {
            m.attachments.retain(|a| !(a.name.starts_with("Skill: ") && a.text.starts_with("The user invoked the skill \"")));
        }
        let old_title = title_from(&m.content);
        m.content = t;
        let add = skill_attachment(&state, project.as_ref(), &m.content);
        m.attachments.extend(add);
        // The first message names the chat (as on send), unless the user renamed it.
        if at == 0 && (chat.title == old_title || chat.title == "New chat") {
            chat.title = title_from(&chat.messages[0].content);
        }
    }
    // Refused before anything changes on disk.
    let direct = direct_request(&state, &chat, project.as_ref(), &chat.messages[at].content)?;
    chat.messages.truncate(at + 1);
    drop_stale_summary(&mut chat, true);
    chat.suggest = None;
    // The other AI's session still holds the dropped messages: it starts a new one, seeded with the history.
    if let Some(a) = chat.agent.as_mut() {
        a.session = None;
        a.upto = None;
    }
    chat.updated = now_ms();
    // A saved prompt cache of the old conversation must not come back.
    state.engine.forget_chat(&chat_id);
    // What approval cards allowed in this chat is asked again (nothing records which turn allowed what,
    // so all of it goes, not only the removed turns' share).
    forget_card_grants(&state.grant_stores(), &chat_id);
    // Nothing is saved here, for an edit too: the run saves the chat with its first message, and until
    // then (dead server, early Stop, a crash) the disk keeps the old text and the later messages.
    start_run(&state, slot, chat.clone(), project, on_event, Some(before), direct);
    Ok(chat)
}

#[tauri::command]
fn stop(state: State<'_, AppState>, chat_id: String) {
    if let Some(h) = state.runs.lock().unwrap().get(&chat_id) {
        h.cancel.cancel();
    }
    // Stop also ends Mac app control in this chat: apps must be allowed again.
    if let Some(m) = state.mac.lock().unwrap().remove(&chat_id) {
        m.lock().unwrap().forget();
    }
}

// ---------- voice-first: talk key, ask bar, Voice chat, notes per app (talk_host.rs, bhai_core::talk) ----------

#[derive(Serialize)]
struct TalkView {
    enabled: bool,
    key: String,
    label: String,
    speak_replies: bool,
    companion: bool,
    notes: std::collections::BTreeMap<String, Vec<String>>,
    /// Why the key is not active (taken by another app, Wayland…), or empty.
    problem: String,
}

static TALK_PROBLEM: Mutex<String> = Mutex::new(String::new());

fn talk_view(app: &tauri::AppHandle) -> TalkView {
    let s = app.state::<talk_host::TalkHost>().talk.get();
    TalkView {
        label: bhai_core::talk::key_label(&s.key),
        enabled: s.enabled,
        key: s.key,
        speak_replies: s.speak_replies,
        companion: s.companion,
        notes: s.notes,
        problem: TALK_PROBLEM.lock().unwrap().clone(),
    }
}

#[tauri::command]
fn talk_settings(app: tauri::AppHandle) -> TalkView {
    talk_view(&app)
}

#[tauri::command]
fn set_talk_settings(app: tauri::AppHandle, enabled: bool, key: String, speak_replies: bool, companion: bool) -> CmdResult<TalkView> {
    let talk = app.state::<talk_host::TalkHost>().talk.clone();
    let before = talk.get();
    talk.set_prefs(enabled, &key, speak_replies, companion).map_err(e2s)?;
    if let Err(e) = talk_host::apply_key(&app) {
        // The key could not be taken (another app holds it): the old key stays, saved and working.
        let _ = talk.set_prefs(before.enabled, &before.key, speak_replies, companion);
        return Err(e);
    }
    *TALK_PROBLEM.lock().unwrap() = String::new();
    Ok(talk_view(&app))
}

#[tauri::command]
fn set_app_notes(app: tauri::AppHandle, app_name: String, notes: Vec<String>) -> CmdResult<TalkView> {
    app.state::<talk_host::TalkHost>().talk.set_notes(&app_name, notes).map_err(e2s)?;
    Ok(talk_view(&app))
}

/// The one continuing Voice chat (his 1/a): made on first use, plain (no project), Work mode, pinned.
#[tauri::command]
fn voice_chat(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<String> {
    let host = app.state::<talk_host::TalkHost>();
    if let Some(id) = host.talk.get().voice_chat {
        if let Ok(mut c) = state.store.load_chat(&id) {
            if !c.archived {
                // The bar is for acting in apps: a Voice chat switched to Read only or Plan goes back to Work
                // (only between answers: a running chat keeps its mode until it ends).
                if c.mode != Mode::Work && !state.runs.lock().unwrap().contains_key(&id) {
                    c.mode = Mode::Work;
                    state.store.save_chat(&c).map_err(e2s)?;
                }
                return Ok(id);
            }
        }
    }
    let mut c = new_chat(state.clone(), None, Some(Mode::Work), None)?;
    c.title = "Voice".into();
    c.pinned = true;
    state.store.save_chat(&c).map_err(e2s)?;
    host.talk.set_voice_chat(Some(c.id.clone())).map_err(e2s)?;
    let _ = tauri::Emitter::emit_to(&app, "main", "chats-changed", ());
    Ok(c.id)
}

/// Guide mode for a chat (the ask bar's Guide switch): app control only looks and points.
#[tauri::command]
fn set_guide(state: State<'_, AppState>, chat_id: String, on: bool) {
    let p = state.perms.lock().unwrap().entry(chat_id).or_default().clone();
    p.guide.store(on, Ordering::SeqCst);
}

/// Start at login is on, but the system holds it back: where the user can allow it (None: fine).
#[tauri::command]
fn login_blocked(state: State<'_, AppState>) -> Option<String> {
    state.settings.lock().unwrap().start_at_login.then(login::blocked_where).flatten().map(str::to_string)
}

/// Opens the system's own list of login items (macOS Login Items, Windows Startup apps).
#[tauri::command]
fn login_open_settings() {
    login::open_settings();
}

/// The app that was in front when the talk key went down (None: unknown, or BHAI itself).
#[tauri::command]
fn talk_target(app: tauri::AppHandle) -> Option<talk_host::Target> {
    app.state::<talk_host::TalkHost>().target()
}

/// Is the talk key held right now? (A bar that was just created asks on mount, so the first press still records.)
#[tauri::command]
fn talk_held(app: tauri::AppHandle) -> bool {
    app.state::<talk_host::TalkHost>().held.load(Ordering::SeqCst)
}

#[tauri::command]
fn askbar_hide(app: tauri::AppHandle) {
    talk_host::hide_askbar(&app);
}

/// "Open in BHAI" from the ask bar: the main window shows that chat.
#[tauri::command]
fn open_chat_in_main(app: tauri::AppHandle, chat_id: String) {
    show_main(&app);
    let _ = tauri::Emitter::emit_to(&app, "main", "open-chat", chat_id);
}

#[tauri::command]
fn running_chats(state: State<'_, AppState>) -> Vec<String> {
    state.runs.lock().unwrap().keys().cloned().collect()
}

#[tauri::command]
fn answer_approval(state: State<'_, AppState>, chat_id: String, approval_id: String, decision: String, reason: Option<String>) -> CmdResult<()> {
    let d = match decision.as_str() {
        "allow" => Decision::Allow,
        "allow_all" => Decision::AllowAllEdits,
        "allow_site" => Decision::AllowSite,
        "allow_always" => Decision::AllowAlways,
        "deny" => Decision::Deny(reason.unwrap_or_default().chars().take(2000).collect()),
        _ => return Err("bad decision".into()),
    };
    let runs = state.runs.lock().unwrap();
    let h = runs.get(&chat_id).ok_or("This chat is not running.")?;
    if h.approvals.answer(&approval_id, d) {
        Ok(())
    } else {
        Err("That request is no longer waiting.".into())
    }
}

/// BHAI's commands answer only BHAI's own page. Web pages in the browser panel (or any other web view)
/// are refused before any command code runs. The ask bar (talk_host::ASKBAR) is BHAI's own page too (same
/// bundled code, same CSP, no remote content); the companion window gets no commands.
fn only_main<F>(inner: F) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static
where
    F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static,
{
    move |invoke| {
        if !matches!(invoke.message.webview_ref().label(), "main" | talk_host::ASKBAR) {
            invoke.resolver.reject("not allowed");
            return true;
        }
        inner(invoke)
    }
}

// ---------- browser panel (the user's own controls; the AI goes through bhai-core::browser) ----------

#[tauri::command]
fn browser_layout(app: tauri::AppHandle, rect: Option<browser_host::Rect>) {
    app.state::<Arc<browser_host::BrowserHost>>().layout(rect);
}

#[tauri::command]
async fn browser_go(app: tauri::AppHandle, url: String) -> CmdResult<()> {
    let b = app.state::<Arc<browser_host::BrowserHost>>().inner().clone();
    b.go(&url).await.map_err(e2s)
}

#[tauri::command]
fn browser_nav(app: tauri::AppHandle, action: String) -> CmdResult<()> {
    app.state::<Arc<browser_host::BrowserHost>>().nav(&action).map_err(e2s)
}

/// The paid AIs' subscription limits. Claude Code's comes from its last run in BHAI (it reports it only then);
/// Codex's and Gemini's are read fresh when `refresh` is set (free: no model is called), else from the last read.
#[tauri::command]
async fn agent_limits(state: State<'_, AppState>, refresh: bool) -> CmdResult<Vec<bhai_core::limits::Limit>> {
    use bhai_core::limits;
    let store = limits::Store::in_dir(&data_root());
    if refresh {
        let fresh = tauri::async_runtime::spawn_blocking(|| bhai_core::agents::read_limits(now_ms())).await.map_err(e2s)?;
        for l in fresh {
            let _ = store.put(l);
        }
    }
    let now = now_ms();
    let mut out: Vec<limits::Limit> = store.load().into_iter().filter(|l| l.agent != "claude").collect();
    for a in state.usage.agent_summaries(now) {
        if a.id != "claude" {
            continue;
        }
        let Some(l) = &a.limit else { continue };
        let at = l.get("at").and_then(|v| v.as_i64()).unwrap_or(now);
        let event = serde_json::json!({ "type": "rate_limit_event", "rate_limit_info": l.get("info").cloned().unwrap_or_default() });
        out.extend(limits::parse_claude_event(&event, at));
    }
    Ok(out.iter().map(|l| limits::effective(l, now)).collect())
}

#[tauri::command]
fn usage_summary(state: State<'_, AppState>) -> bhai_core::usage::Summary {
    state.usage.summary(now_ms())
}

#[tauri::command]
fn browser_new_tab(app: tauri::AppHandle) -> CmdResult<()> {
    let b = app.state::<Arc<browser_host::BrowserHost>>();
    b.new_tab(None).map(|_| ()).map_err(e2s)
}

#[tauri::command]
fn browser_select_tab(app: tauri::AppHandle, id: u32) -> CmdResult<()> {
    app.state::<Arc<browser_host::BrowserHost>>().select_tab(id).map_err(e2s)
}

#[tauri::command]
fn browser_open_external(app: tauri::AppHandle) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let url = app.state::<Arc<browser_host::BrowserHost>>().active_url().ok_or("No web page is open.")?;
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// The user's pick in the browser menu: page size and light/dark (sizes are checked like the AI's).
#[tauri::command]
fn browser_set_view(app: tauri::AppHandle, view: bhai_core::browser::View) -> CmdResult<()> {
    let args = serde_json::json!({ "width": view.width, "height": view.height, "color_scheme": view.scheme });
    let v = bhai_core::browser::View::from_args(&args).map_err(e2s)?;
    app.state::<Arc<browser_host::BrowserHost>>().set_user_view(v);
    Ok(())
}

#[tauri::command]
fn browser_close_others(app: tauri::AppHandle) {
    app.state::<Arc<browser_host::BrowserHost>>().close_others();
}

#[tauri::command]
fn browser_clear_data(app: tauri::AppHandle) -> CmdResult<()> {
    app.state::<Arc<browser_host::BrowserHost>>().clear_data().map_err(e2s)
}

#[tauri::command]
fn browser_close_tab(app: tauri::AppHandle, id: u32) {
    app.state::<Arc<browser_host::BrowserHost>>().close_tab(id);
}

#[tauri::command]
fn browser_close(app: tauri::AppHandle) {
    app.state::<Arc<browser_host::BrowserHost>>().close();
}

#[tauri::command]
fn browser_state(app: tauri::AppHandle) -> browser_host::BrowserState {
    app.state::<Arc<browser_host::BrowserHost>>().state()
}

#[derive(Serialize)]
struct PermsView {
    edits: bool,
    commands: bool,
    bypass: bool,
}

/// What this chat may do without asking. "Accept edits" = edits; "Auto" = edits + commands that are not
/// risky. Takes effect at once, also during an answer (a waiting approval it covers is answered).
#[tauri::command]
fn set_permission(state: State<'_, AppState>, chat_id: String, edits: bool, commands: bool, bypass: Option<bool>) {
    let bypass = bypass.unwrap_or(false);
    state.menu.lock().unwrap().insert(chat_id.clone(), (edits, commands, bypass));
    let p = state.perms.lock().unwrap().entry(chat_id).or_default().clone();
    p.set(edits, commands, bypass);
}

#[tauri::command]
fn permission_state(state: State<'_, AppState>, chat_id: String) -> PermsView {
    let p = state.perms.lock().unwrap().get(&chat_id).cloned();
    let get = |f: fn(&bhai_core::agent::Perms) -> &AtomicBool| p.as_deref().is_some_and(|p| f(p).load(Ordering::SeqCst));
    PermsView { edits: get(|p| &p.edits), commands: get(|p| &p.commands), bypass: get(|p| &p.bypass) }
}

#[tauri::command]
async fn compact_chat(state: State<'_, AppState>, chat_id: String) -> CmdResult<Chat> {
    // Holding the slot keeps sends, renames and deletes out until the summary is saved; Stop cancels it.
    let slot = reserve(&state, &chat_id, "Wait for the answer to finish first.")?;
    let mut chat = state.store.load_chat(&chat_id).map_err(e2s)?;
    if chat.messages.len() < 2 {
        return Err("Nothing to compact yet.".into());
    }
    let s = state.settings.lock().unwrap().clone();
    if let Some(t) = state.tuning.lock().unwrap().as_ref() {
        t.cancel();
    }
    // Never next to a picture being drawn (both models together do not fit in memory).
    let _shared = tokio::select! {
        g = state.heavy.read() => g,
        _ = slot.cancel.cancelled() => return Err("Stopped.".into()),
    };
    let (s, _lease) = match chat.api.as_ref() {
        Some(api) => (s.for_api(api).map_err(e2s)?, None),
        None => engine_host::resolve(&state.engine, &state.tunes, &s, &state.models, false, &slot.cancel).await?,
    };
    agent::compact(&state.client, &s, &mut chat, &slot.cancel).await.map_err(e2s)?;
    state.store.save_chat(&chat).map_err(e2s)?;
    drop(slot);
    Ok(chat)
}

#[tauri::command]
async fn find_files(state: State<'_, AppState>, project_id: String, query: String) -> CmdResult<Vec<String>> {
    let p = project_by_id(&state, &Some(project_id))?.ok_or("no project")?;
    let q: String = query.chars().take(200).collect();
    tauri::async_runtime::spawn_blocking(move || {
        let root = ProjectRoot::new(&p.path).map_err(e2s)?;
        Ok(tools::find_files(&root, &q, 30))
    })
    .await
    .map_err(e2s)?
}

/// What "Take a screenshot" got. `pick`: the picture is the whole screen and BHAI's window now covers that
/// screen (Windows): the window lets the user drag the region, crops it, then calls `capture_restore`.
#[derive(Serialize)]
struct Shot {
    url: String,
    pick: bool,
}

fn png_data_url(bytes: &[u8]) -> String {
    use base64::Engine;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// macOS: interactive region capture (Space switches to window capture, Esc cancels).
/// Windows: the screen BHAI's window is on, then BHAI's own region overlay (see `capture.rs`).
/// Linux: the desktop's Screenshot portal (its own region picker), else an installed region tool.
#[tauri::command]
async fn capture_screenshot(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<Option<Shot>> {
    #[cfg(target_os = "macos")]
    {
        let dir = state.store.dir().join("tmp");
        store::make_private_dir(&dir).map_err(e2s)?;
        let file = dir.join(format!("shot-{}.png", new_id()));
        let win = app.get_window("main");
        if let Some(w) = &win {
            let _ = w.minimize();
        }
        let f2 = file.clone();
        let status = tauri::async_runtime::spawn_blocking(move || {
            std::process::Command::new("/usr/sbin/screencapture").args(["-i", "-x", "-t", "png"]).arg(&f2).stdin(std::process::Stdio::null()).status()
        })
        .await
        .map_err(e2s)?
        .map_err(e2s)?;
        if let Some(w) = &win {
            let _ = w.unminimize();
            let _ = w.set_focus();
        }
        if !status.success() || !file.exists() {
            let _ = std::fs::remove_file(&file);
            return Ok(None); // cancelled
        }
        let bytes = std::fs::read(&file).map_err(e2s);
        let _ = std::fs::remove_file(&file);
        let bytes = bytes?;
        Ok(Some(Shot { url: png_data_url(&bytes), pick: false }))
    }
    #[cfg(windows)]
    {
        let _ = &state;
        let win = app.get_window("main").ok_or("BHAI's window is not open")?;
        // The screen under the middle of BHAI's window (physical pixels, as the screen list counts them).
        let (cx, cy) = match (win.outer_position(), win.outer_size()) {
            (Ok(p), Ok(s)) => (p.x + s.width as i32 / 2, p.y + s.height as i32 / 2),
            _ => (0, 0),
        };
        let host = app.state::<Arc<browser_host::BrowserHost>>().inner().clone();
        host.hold_back(true);
        let _ = win.hide();
        // Let the system draw what is behind BHAI before the picture is taken.
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        let png = tauri::async_runtime::spawn_blocking(move || capture::screen_png(cx, cy)).await.map_err(e2s);
        let png = match png {
            Ok(Ok(b)) => b,
            Ok(Err(e)) | Err(e) => {
                let _ = win.show();
                let _ = win.set_focus();
                host.hold_back(false);
                return Err(e);
            }
        };
        // BHAI's window covers that screen and shows the picture; the user drags the region there.
        let _ = win.set_fullscreen(true);
        let _ = win.set_always_on_top(true);
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
        Ok(Some(Shot { url: png_data_url(&png), pick: true }))
    }
    #[cfg(target_os = "linux")]
    {
        let dir = state.store.dir().join("tmp");
        store::make_private_dir(&dir).map_err(e2s)?;
        let win = app.get_window("main");
        if let Some(w) = &win {
            let _ = w.minimize();
        }
        // Give the window time to get out of the way before the desktop's picker freezes the screen.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let r = capture::linux_region(&dir).await;
        if let Some(w) = &win {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
        Ok(r?.map(|b| Shot { url: png_data_url(&b), pick: false }))
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = (app, state);
        Err("Screen capture is not available on this system. Take a screenshot and paste it (Ctrl+V).".into())
    }
}

/// Windows: the region overlay is done (picked or cancelled): BHAI's window goes back to how it was.
#[tauri::command]
fn capture_restore(app: tauri::AppHandle) {
    #[cfg(windows)]
    {
        if let Some(w) = app.get_window("main") {
            let _ = w.set_always_on_top(false);
            let _ = w.set_fullscreen(false);
            let _ = w.set_focus();
        }
        app.state::<Arc<browser_host::BrowserHost>>().hold_back(false);
    }
    #[cfg(not(windows))]
    let _ = app;
}

#[tauri::command]
fn open_url(app: tauri::AppHandle, url: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) || url.len() > 4000 || url.chars().any(|c| c.is_control()) {
        return Err("Only web links (http/https) open from BHAI.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(e2s)
}

/// Settings › Mac app control (App control on Windows/Linux): may BHAI read other apps (accessibility) and take
/// window pictures? Asked from the bundled helper, which never prompts. Windows/Linux also get the helper's
/// os / session ("x11", "wayland", …) / note.
#[tauri::command]
async fn mac_control_status() -> CmdResult<serde_json::Value> {
    let helper = engine_host::sidecar(bhai_core::control::HELPER);
    if !bhai_core::mac::helper_present(&helper) {
        return Ok(serde_json::json!({"available": false, "accessibility": false, "screen": false}));
    }
    let v = tauri::async_runtime::spawn_blocking(move || bhai_core::control::run_helper(&helper, &["status"], None, std::time::Duration::from_secs(10)))
        .await
        .map_err(e2s)?
        .map_err(e2s)?;
    let flag = |k: &str| v.get(k).and_then(serde_json::Value::as_bool).unwrap_or(false);
    let text = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(|s| s.chars().take(600).collect::<String>());
    Ok(serde_json::json!({"available": true, "accessibility": flag("accessibility"), "screen": flag("screen"),
        "os": text("os"), "session": text("session"), "note": text("note")}))
}

/// Opens System Settings at Privacy & Security › Accessibility or › Screen Recording (fixed addresses only).
#[tauri::command]
fn mac_control_open_pane(which: String) -> CmdResult<()> {
    let url = match which.as_str() {
        "accessibility" => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        "screen" => "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        _ => return Err("unknown settings pane".into()),
    };
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open").arg(url).env_clear().status().map_err(e2s)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        Err("These are macOS settings.".into())
    }
}

// ---------- menu-bar app (same pattern as BHCapture / BHChat) ----------
// Closing the window only hides it: BHAI stays in the menu bar, and the Dock icon is shown only while
// the window is open. Windows/Linux: the same with the tray icon; a hidden window has no taskbar button,
// so nothing else needs switching there (`set_dock` is macOS-only).

#[cfg(target_os = "macos")]
extern "C" {
    fn bhai_refresh_menu_bar();
}

#[cfg(target_os = "macos")]
static DOCK_SHOWN: AtomicBool = AtomicBool::new(true);

fn set_dock(app: &tauri::AppHandle, show: bool) {
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::Ordering;
        if DOCK_SHOWN.swap(show, Ordering::SeqCst) == show {
            return;
        }
        let _ = app.set_activation_policy(if show { tauri::ActivationPolicy::Regular } else { tauri::ActivationPolicy::Accessory });
        if show {
            // Without this the app menus draw but do not open after the switch (macOS quirk).
            let _ = app.run_on_main_thread(|| unsafe { bhai_refresh_menu_bar() });
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, show);
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_window("main") {
        set_dock(app, true);
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn hide_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_window("main") {
        let _ = w.hide();
    }
    set_dock(app, false);
}

/// Stops everything BHAI started (background tasks, terminals, Claude/Codex/Gemini runs, the model engine), as
/// quitting does. Windows: before the update installer replaces files these programs hold open.
#[cfg(windows)]
pub(crate) async fn stop_helpers(app: &tauri::AppHandle) {
    app.state::<AppState>().tasks.stop_all();
    app.state::<terminal::Terminals>().close_all();
    bhai_core::agents::kill_all();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), app.state::<AppState>().mcp.stop_all()).await;
    let engine = app.state::<AppState>().engine.clone();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(12), engine.unload(true)).await;
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::TrayIconBuilder;
    use tauri::Emitter;
    let open_i = MenuItem::with_id(app, "open", "Open BHAI", true, None::<&str>)?;
    let new_i = MenuItem::with_id(app, "new-chat", "New Chat", true, None::<&str>)?;
    let ask_i = MenuItem::with_id(app, "ask", "Ask BHAI…", true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "quit", "Quit BHAI", true, None::<&str>)?;
    let status_i = MenuItem::with_id(app, "model-status", "Model: not loaded", false, None::<&str>)?;
    let unload_i = MenuItem::with_id(app, "unload", "Unload Model", false, None::<&str>)?;
    let update_i = MenuItem::with_id(app, "update", "Check for Updates…", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&open_i, &new_i, &ask_i, &PredefinedMenuItem::separator(app)?, &status_i, &unload_i, &PredefinedMenuItem::separator(app)?, &update_i, &quit_i],
    )?;
    app.manage(TrayItems { status: status_i, unload: unload_i, update: update_i });
    // macOS: a template image is recoloured with the menu bar; otherwise it vanishes in dark mode.
    #[cfg(target_os = "macos")]
    let tray = TrayIconBuilder::with_id("bhai").icon_templated(tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?).show_menu_on_left_click(true);
    // Windows/Linux: no template images; the black template would vanish on a dark taskbar or panel, so the
    // coloured app icon is used. Windows: left click opens BHAI, right click shows the menu (the usual
    // tray manners). Linux (AppIndicator): every click shows the menu.
    #[cfg(not(target_os = "macos"))]
    let tray = TrayIconBuilder::with_id("bhai")
        .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))?)
        .show_menu_on_left_click(cfg!(not(windows)))
        .on_tray_icon_event(|tray, ev| {
            if let tauri::tray::TrayIconEvent::Click { button: tauri::tray::MouseButton::Left, button_state: tauri::tray::MouseButtonState::Up, .. } = ev {
                show_main(tray.app_handle());
            }
        });
    let tray = tray
        .tooltip("BHAI")
        .menu(&menu)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "open" => show_main(app),
            "new-chat" => {
                show_main(app);
                let _ = app.emit_to("main", "tray-new-chat", ());
            }
            "ask" => talk_host::show_askbar(app, true),
            "quit" => app.exit(0),
            "update" => updater::from_tray(app),
            "unload" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = unload_now(&app.state::<AppState>()).await;
                });
            }
            _ => {}
        })
        .build(app)?;
    // Keep the tray alive: dropping it removes the icon from the menu bar.
    app.manage(tray);
    Ok(())
}

pub fn run() {
    #[cfg(not(target_os = "macos"))]
    wait_for_previous();
    let context = tauri::generate_context!();
    // One BHAI per data folder, by a lock file inside the private data folder (every system: std's file lock
    // is flock on macOS/Linux and LockFileEx on Windows). macOS: the single-instance plugin's socket lives in
    // /tmp, where another account could hold the name and keep BHAI from starting, so the lock alone decides.
    // Windows/Linux: the plugin (a per-session mutex / the session D-Bus) brings the first BHAI's window
    // forward. A second launch asks the first one to show its window and quits.
    // Taken first: a restore (below) must never run in two BHAIs at once.
    let _instance_lock = {
        let dir = data_root();
        let _ = bhai_core::store::make_private_dir(&dir);
        let lock = {
            let mut o = std::fs::OpenOptions::new();
            o.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            o.open(dir.join("bhai.lock"))
        };
        match lock {
            Ok(f) => match f.try_lock() {
                Ok(()) => Some(f),
                Err(std::fs::TryLockError::WouldBlock) => {
                    #[cfg(target_os = "macos")]
                    let _ = std::process::Command::new("/usr/bin/open").args(["-b", "com.biswashost.bhai"]).status();
                    #[cfg(not(target_os = "macos"))]
                    if std::env::var("BHAI_DATA_DIR").map(|v| v.is_empty()).unwrap_or(true) {
                        // Only the plugin: during build() it finds the running BHAI, tells it to show its
                        // window and ends this process. Nothing here is loaded or written.
                        let _ = tauri::Builder::default().plugin(tauri_plugin_single_instance::init(|_, _, _| {})).build(context);
                    }
                    std::process::exit(0);
                }
                Err(_) => None,
            },
            Err(_) => None,
        }
    };
    // A backup the user chose to restore was checked and unpacked last time: swap it in before anything loads.
    match bhai_core::backup::apply_pending(&data_root()) {
        Ok(true) => eprintln!("BHAI: restored the backup (the data it replaced is in restore-old-*)"),
        Ok(false) => {}
        Err(e) => eprintln!("BHAI: restoring the backup failed, the current data was kept: {e}"),
    }
    let store = match Store::open(data_root()) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            let msg = format!("BHAI cannot open its data folder: {e}");
            eprintln!("{msg}");
            // Windows: a window app has no console, so the reason is shown in a message box.
            #[cfg(windows)]
            {
                use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
                let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
                let (text, title) = (w(&msg), w("BHAI"));
                // SAFETY: both strings are NUL-terminated UTF-16 that live across the call.
                unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
            }
            std::process::exit(1);
        }
    };
    // A damaged settings/projects file stops the app with a message instead of being overwritten.
    let settings = store.load_settings().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let projects = store.load_projects().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let usage = {
        let s = store.clone();
        Arc::new(bhai_core::usage::Ledger::open(data_root().join("usage.json"), move || {
            s.list_chats().unwrap_or_default().iter().filter_map(|m| s.load_chat(&m.id).ok()).collect()
        }))
    };
    let tasks = bhai_core::tasks::Tasks::new();
    let state = AppState {
        web_always: Arc::new(bhai_core::web::AlwaysSites::load(data_root().join("web-sites.json"))),
        outside: home_dir()
            .and_then(|h| bhai_core::outside::Policy::new(&h, &[data_root()]).ok())
            .map(bhai_core::outside::Grants::new),
        devservers: bhai_core::devservers::DevServers::open(&data_root(), tasks.clone()),
        tasks,
        memory: Arc::new(bhai_core::memory::MemoryStore::new(&data_root())),
        import_scan: Mutex::new(None),
        sides: Default::default(),
        mac: Default::default(),
        servers: Arc::new(bhai_core::servers::Servers::new(&data_root())),
        mail: Arc::new(bhai_core::mail::Mail::new(&data_root())),
        mcp: Arc::new(bhai_core::mcp::Hub::new(&data_root())),
        heavy: Arc::new(tokio::sync::RwLock::new(())),
        usage,
        store,
        settings: Mutex::new(settings),
        projects: Mutex::new(projects),
        runs: Arc::new(Mutex::new(HashMap::new())),
        perms: Mutex::new(HashMap::new()),
        menu: Mutex::new(HashMap::new()),
        sites: Mutex::new(HashMap::new()),
        chrome_sites: Mutex::new(HashMap::new()),
        last_browser: Mutex::new(HashMap::new()),
        client: llm::client(),
        web: llm::web_client(),
        engine: {
            let e = Engine::new(engine_status_changed);
            e.set_kv_dir(data_root().join("kvcache-q8")); // 8-bit cache: never mix with old saves
            remove_old_kv_cache(&data_root().join("kvcache"));
            // Private copies of uploaded files left by an earlier run (Chrome reads them for up to an hour).
            bhai_core::browser::sweep_uploads(&data_root().join("tmp").join("uploads"), std::time::Duration::ZERO);
            e
        },
        models: engine_host::models_dir(&data_root()),
        tunes: Arc::new(engine_host::Tunes::open(&data_root())),
        tuning: Mutex::new(None),
        picked_models: Mutex::new(Default::default()),
        voice_dl: Mutex::new(None),
        bn_dl: Mutex::new(None),
        model_dl: Mutex::new(None),
    };

    #[cfg_attr(target_os = "macos", allow(unused_mut))]
    let mut builder = tauri::Builder::default();
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        if std::env::var("BHAI_DATA_DIR").map(|v| v.is_empty()).unwrap_or(true) {
            builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)));
        }
    }
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(talk_host::plugin())
        .manage(talk_host::TalkHost::new(Arc::new(bhai_core::talk::Talk::open(&data_root()))))
        .manage(state)
        .manage(terminal::Terminals::default())
        .setup(|app| {
            let _ = APP.set(app.handle().clone());
            // Scanned PDF pages are read by the same picture-text reader as screenshots.
            let _ = bhai_core::docs::OCR.set(picture_reader());
            app.manage(browser_host::BrowserHost::new(app.handle().clone()));
            app.manage(chrome_link::ChromeLink::start(app.handle().clone()));
            build_tray(app)?;
            // Started at login: menu bar / tray only, no window (the window is hidden in tauri.conf.json until here).
            if std::env::args().any(|a| a == login::ARG) {
                set_dock(app.handle(), false);
            } else {
                show_main(app.handle());
            }
            login::sync(app.handle(), false);
            if let Err(e) = talk_host::apply_key(app.handle()) {
                *TALK_PROBLEM.lock().unwrap() = e;
            }
            updater::start_background(app.handle());
            let _ = std::fs::create_dir_all(&app.state::<AppState>().models);
            // Unload the model after the idle time in Settings (read fresh each check).
            let handle = app.handle().clone();
            let engine = app.state::<AppState>().engine.clone();
            let _rt = tauri::async_runtime::handle().inner().enter();
            engine.spawn_idle_watch(move || {
                let mins = handle.state::<AppState>().settings.lock().unwrap().idle_unload_mins.max(1);
                std::time::Duration::from_secs(mins as u64 * 60)
            });
            // Connectors nobody used for 10 minutes are stopped (local ones end their program).
            let mcp = app.state::<AppState>().mcp.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    mcp.reap_idle().await;
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // The red close button hides the window; BHAI keeps running in the menu bar.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    hide_main(window.app_handle());
                }
            }
        })
        .invoke_handler(only_main(tauri::generate_handler![
            talk_settings,
            set_talk_settings,
            set_app_notes,
            voice_chat,
            talk_target,
            set_guide,
            talk_held,
            login_blocked,
            login_open_settings,
            askbar_hide,
            open_chat_in_main,
            app_info,
            quit_app,
            rename_project,
            fork_chat,
            promote_chat,
            servers_list,
            mail_accounts,
            mcp_list,
            plugins_list,
            plugins_scan,
            plugins_install,
            plugins_remove,
            mcp_save,
            mcp_delete,
            mcp_set_enabled,
            mcp_set_tool,
            mcp_start,
            mcp_sign_in,
            mcp_sign_out,
            mcp_import_scan,
            mcp_import_pick,
            mail_save,
            mail_delete,
            mail_test,
            mail_guess_host,
            web_always_list,
            web_always_remove,
            server_save,
            server_delete,
            ssh_key_generate,
            ssh_key_delete,
            ssh_key_pick,
            server_test,
            agents_status,
            agent_set_shown,
            set_chat_agent,
            set_chat_api,
            list_connections,
            save_connection,
            delete_connection,
            check_connection,
            set_picker_only,
            agents_usage,
            agent_sign_in,
            agent_install,
            backup_create,
            backup_stage,
            app_restart,
            memory_list,
            memory_save,
            memory_set_off,
            memory_set_all_off,
            skill_undo,
            memory_delete,
            memory_undo,
            handoff_auto,
            skill_save,
            skill_delete,
            skill_import_scan,
            memory_import_scan,
            import_pick,
            skill_export,
            term_open,
            term_write,
            term_resize,
            term_buffer,
            term_list,
            term_close,
            command_is_risky,
            files_list,
            files_read,
            search_chats,
            tasks_list,
            task_output,
            task_stop,
            task_forget,
            devservers_list,
            devservers_save,
            devservers_delete,
            devservers_start,
            devservers_stop,
            chrome_state,
            chrome_setup,
            get_settings,
            save_settings,
            list_models,
            engine_status,
            unload_model,
            list_local_models,
            tune_status,
            tune_model,
            pick_model_file,
            voice_status,
            download_voice_model,
            cancel_voice_download,
            download_bangla_model,
            cancel_bangla_download,
            learn_voice,
            voice_learned,
            set_voice_learned,
            hub_search,
            hub_files,
            hub_download,
            cancel_model_download,
            delete_model,
            transcribe,
            read_document,
            list_projects,
            add_project,
            remove_project,
            list_chats,
            get_chat,
            new_chat,
            set_chat_options,
            set_chat_effort,
            rename_chat,
            set_chat_flags,
            set_image_overlay,
            move_chat,
            export_chat,
            agent_limits,
            made_save,
            step_picture,
            made_open,
            made_reveal,
            delete_chat,
            send_message,
            regenerate,
            rewind,
            stop,
            running_chats,
            answer_approval,
            set_permission,
            permission_state,
            compact_chat,
            find_files,
            capture_screenshot,
            capture_restore,
            open_url,
            mac_control_status,
            mac_control_open_pane,
            browser_layout,
            browser_go,
            browser_nav,
            browser_close,
            browser_new_tab,
            usage_summary,
            image_model,
            save_image,
            browser_save_screenshot,
            updater::update_info,
            updater::update_check,
            updater::update_set_auto,
            updater::update_install,
            updater::update_open_page,
            set_chat_image,
            picture_sources,
            set_picture_source,
            browser_select_tab,
            browser_close_tab,
            browser_open_external,
            browser_close_others,
            browser_set_view,
            browser_clear_data,
            browser_state
        ]))
        .build(context)
        .expect("error while building BHAI")
        .run(|app, event| {
            // Clicking the Dock icon (while it is shown) brings the window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main(app);
            }
            // Quit frees the model's memory before the process ends (a crash frees it via the engine's guard).
            if let tauri::RunEvent::Exit = event {
                app.state::<AppState>().tasks.stop_all();
                app.state::<terminal::Terminals>().close_all();
                // Claude Code / Codex runs end with BHAI: an "allow edits" run must not keep changing files.
                bhai_core::agents::kill_all();
                let engine = app.state::<AppState>().engine.clone();
                let mcp = app.state::<AppState>().mcp.clone();
                // Bounded: quitting never hangs on the engine. If this times out the guard still stops the
                // server when BHAI's process ends (its pipe closes). Local connectors end too (stdin closes).
                tauri::async_runtime::block_on(async move {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), mcp.stop_all()).await;
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(12), engine.unload(true)).await;
                });
            }
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bhai_core::model::{Summary, ToolCall};

    fn said(role: Role, text: &str) -> Message {
        let mut m = Message::new(role);
        m.content = text.into();
        m
    }
    fn calls(ids: &[&str]) -> Message {
        let mut m = Message::new(Role::Assistant);
        m.tool_calls = ids.iter().map(|i| ToolCall { id: i.to_string(), name: "read_file".into(), arguments: "{}".into() }).collect();
        m
    }
    fn result(id: &str) -> Message {
        let mut m = said(Role::Tool, "ok");
        m.tool_call_id = Some(id.into());
        m
    }
    fn chat_of(messages: Vec<Message>) -> Chat {
        let mut c: Chat = serde_json::from_value(serde_json::json!({"id": new_id(), "title": "t", "mode": "work", "created": 0, "updated": 0})).unwrap();
        c.messages = messages;
        c
    }
    fn roles(c: &Chat) -> String {
        c.messages.iter().map(|m| match m.role { Role::User => 'u', Role::Assistant => 'a', Role::Tool => 't' }).collect()
    }
    /// The user messages the model would get, in order.
    fn sent_user_texts(c: &Chat) -> Vec<String> {
        let b = bhai_core::context::build(c, "sys", 32768, 0, false);
        b.messages.iter().filter(|m| m["role"] == "user").map(|m| m["content"].as_str().unwrap_or("").to_string()).collect()
    }

    #[test]
    fn a_summary_that_covers_the_message_asked_again_is_dropped() {
        // Compact on a chat whose last message got no answer: the summary covers all three messages.
        let mut c = chat_of(vec![said(Role::User, "q0"), said(Role::Assistant, "a0"), said(Role::User, "q1")]);
        c.summary = Some(Summary { upto: 3, text: "old summary".into() });
        // The rig can fail: with that summary left in place the request never reaches the model.
        assert!(sent_user_texts(&c).is_empty());
        // Nothing was removed, so a plain copy (fork) keeps it…
        let mut fork = c.clone();
        drop_stale_summary(&mut fork, false);
        assert!(fork.summary.is_some());
        // …but Retry / Edit / Regenerate on "q1" must send "q1" itself, not a summary of it.
        c.messages[2].content = "q1 edited".into();
        drop_stale_summary(&mut c, true);
        assert!(c.summary.is_none());
        assert_eq!(sent_user_texts(&c), ["q0", "q1 edited"]);
    }

    #[test]
    fn a_summary_of_earlier_messages_only_is_kept_and_one_past_the_end_goes() {
        let mut c = chat_of(vec![said(Role::User, "q0"), said(Role::Assistant, "a0"), said(Role::User, "q1")]);
        c.summary = Some(Summary { upto: 2, text: "s".into() });
        drop_stale_summary(&mut c, true);
        assert!(c.summary.is_some());
        assert_eq!(sent_user_texts(&c), ["q1"]);
        // Messages it covered are gone.
        c.messages.truncate(1);
        drop_stale_summary(&mut c, false);
        assert!(c.summary.is_none());
    }

    #[test]
    fn a_fork_never_ends_in_an_unfinished_tool_call() {
        // Saved while answering: the second step has two calls and one result so far.
        let mut c = chat_of(vec![said(Role::User, "q"), calls(&["1"]), result("1"), calls(&["2", "3"]), result("2")]);
        assert!(cut_unfinished(&mut c.messages));
        assert_eq!(roles(&c), "uat");
        // The call was saved, its result not yet.
        let mut c = chat_of(vec![said(Role::User, "q0"), said(Role::Assistant, "a0"), said(Role::User, "q1"), calls(&["1"])]);
        assert!(cut_unfinished(&mut c.messages));
        assert_eq!(roles(&c), "uau");
        // Finished chats stay whole: a normal turn, two steps open at once (Claude Code / Codex), and an
        // old turn that lost its result (a crash) followed by a finished one.
        for whole in [
            vec![said(Role::User, "q"), calls(&["1"]), result("1"), said(Role::Assistant, "done")],
            vec![said(Role::User, "q"), calls(&["a"]), calls(&["b"]), result("a"), result("b"), said(Role::Assistant, "done")],
            vec![said(Role::User, "q0"), calls(&["lost"]), said(Role::User, "q1"), said(Role::Assistant, "a1")],
            vec![],
        ] {
            let mut c = chat_of(whole);
            let before = roles(&c);
            assert!(!cut_unfinished(&mut c.messages));
            assert_eq!(roles(&c), before);
        }
    }

    #[test]
    fn no_new_answer_puts_the_whole_chat_back() {
        let mut before = chat_of(vec![said(Role::User, "old text"), said(Role::Assistant, "a0"), said(Role::User, "q1"), said(Role::Assistant, "a1")]);
        before.title = "old text".into();
        before.summary = Some(Summary { upto: 2, text: "s".into() });
        before.suggest = Some("next".into());
        before.updated = 1000;
        // What an edited rewind ran with: new text, new title, no later messages, no summary.
        let mut done = before.clone();
        done.messages.truncate(1);
        done.messages[0].content = "new text".into();
        done.title = "new text".into();
        done.summary = None;
        done.suggest = None;
        done.effort = Some("high".into());
        done.updated = now_ms() + 60_000;
        let back = put_back(before.clone(), &done);
        assert_eq!(serde_json::to_value(&back.messages).unwrap(), serde_json::to_value(&before.messages).unwrap());
        assert_eq!((back.title.as_str(), back.suggest.as_deref()), ("old text", Some("next")));
        assert_eq!(back.summary.as_ref().map(|s| s.upto), Some(2));
        // The thinking level picked during the run stays; the copy is newer than any the window holds.
        assert_eq!(back.effort.as_deref(), Some("high"));
        assert!(back.updated > done.updated);
    }

    #[test]
    fn a_rewind_forgets_what_cards_granted_and_keeps_the_menu_level() {
        use bhai_core::browser::Sites;
        let (perms, menu) = (Mutex::new(HashMap::new()), Mutex::new(HashMap::new()));
        let (panel, chrome) = (Mutex::new(HashMap::<String, Sites>::new()), Mutex::new(HashMap::<String, Sites>::new()));
        let (last_browser, mac) = (Mutex::new(HashMap::new()), Mutex::new(HashMap::new()));
        // A file outside the project, in a home folder of its own.
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("bhai-grants-{}", new_id()));
        let home = base.join("home");
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        let file = home.join("Downloads").join("brief.txt");
        std::fs::write(&file, "x").unwrap();
        let outside = bhai_core::outside::Grants::new(bhai_core::outside::Policy::new(&home, &[]).unwrap());
        let stores = GrantStores { perms: &perms, menu: &menu, sites: [&panel, &chrome], last_browser: &last_browser, outside: Some(&outside), mac: &mac };

        // What approval cards granted in chats "a" and "b".
        for id in ["a", "b"] {
            let p: Arc<bhai_core::agent::Perms> = Default::default();
            p.edits.store(true, Ordering::SeqCst); // "Allow all edits in this chat"
            perms.lock().unwrap().insert(id.to_string(), p);
            for store in [&panel, &chrome] {
                let s: Sites = Default::default();
                {
                    let st = &mut *s.lock().unwrap();
                    for set in [&mut st.allowed, &mut st.approved, &mut st.links, &mut st.web, &mut st.web_links, &mut st.servers, &mut st.mail, &mut st.mcp, &mut st.written] {
                        set.insert("https://example.com".into());
                    }
                    st.links_from = "https://example.com".into();
                    st.tok = "tok".into();
                    st.shot = Some(Default::default());
                }
                store.lock().unwrap().insert(id.to_string(), s);
            }
            last_browser.lock().unwrap().insert(id.to_string(), Arc::new(Mutex::new(Some(true))));
            outside.grant(id, &file).unwrap();
            let m: bhai_core::mac::Shared = Default::default();
            m.lock().unwrap().session.allow_app("com.apple.Notes");
            mac.lock().unwrap().insert(id.to_string(), m);
        }
        let mac_a = mac.lock().unwrap()["a"].clone();
        assert!(outside.allows("a", &file) && mac_a.lock().unwrap().session.app_allowed("com.apple.Notes"));

        forget_card_grants(&stores, "a");

        // No menu choice was made in "a": back to asking for edits.
        let level = |id: &str| {
            let p = perms.lock().unwrap()[id].clone();
            (p.edits.load(Ordering::SeqCst), p.commands.load(Ordering::SeqCst), p.bypass.load(Ordering::SeqCst))
        };
        assert_eq!(level("a"), (false, false, false));
        for store in [&panel, &chrome] {
            let s = store.lock().unwrap()["a"].clone();
            let st = s.lock().unwrap();
            assert!(st.allowed.is_empty() && st.approved.is_empty() && st.links.is_empty() && st.web.is_empty() && st.web_links.is_empty() && st.servers.is_empty());
            assert!(st.links_from.is_empty() && st.tok.is_empty() && st.shot.is_none());
            // Running a file this chat wrote still asks.
            assert!(st.written.contains("https://example.com"));
        }
        assert_eq!(*last_browser.lock().unwrap()["a"].lock().unwrap(), None);
        assert!(!outside.allows("a", &file));
        assert!(!mac.lock().unwrap().contains_key("a") && !mac_a.lock().unwrap().session.app_allowed("com.apple.Notes"));

        // Another chat keeps everything.
        assert_eq!(level("b"), (true, false, false));
        assert!(panel.lock().unwrap()["b"].lock().unwrap().allowed.contains("https://example.com"));
        assert!(chrome.lock().unwrap()["b"].lock().unwrap().servers.contains("https://example.com"));
        assert_eq!(*last_browser.lock().unwrap()["b"].lock().unwrap(), Some(true));
        assert!(outside.allows("b", &file));
        assert!(mac.lock().unwrap()["b"].lock().unwrap().session.app_allowed("com.apple.Notes"));

        // The level picked in the chat's own menu survives a rewind (here Auto, as `set_permission` stores it).
        menu.lock().unwrap().insert("b".to_string(), (true, true, false));
        perms.lock().unwrap()["b"].set(true, true, false);
        forget_card_grants(&stores, "b");
        assert_eq!(level("b"), (true, true, false));
        assert!(!outside.allows("b", &file));

        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(home.join("Downloads"));
        let _ = std::fs::remove_dir(&home);
        let _ = std::fs::remove_dir(&base);
    }
}
