//! Data shared with the UI. Field names are the wire format (serde), mirrored in `app/src/lib/types.ts`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Questions only: the model may look at the project but never change it.
    Chat,
    /// Agent: may also edit files and run commands, each with the user's approval.
    Work,
    /// Plan first: looks around read-only and writes a plan; the user then starts the work.
    Plan,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON text exactly as the model produced it.
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Ok,
    Error,
    Denied,
}

/// What the UI shows for a finished tool call. The model gets `Message::content` instead.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRecord {
    pub name: String,
    /// One line: "Read src/app.ts (lines 1-120)", "$ npm test".
    pub summary: String,
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Output for display (already capped).
    #[serde(default)]
    pub output: String,
    /// Extra data for the UI (memory_save: {scope, name, project}).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// A file the user attached. `text` goes to the model; the UI shows only the name.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Stats {
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub tokens_per_second: f64,
    #[serde(default)]
    pub ms: u64,
    /// Prompt tokens the server reused from its cache (llama-server `timings.cache_n`).
    #[serde(default)]
    pub cached_tokens: u64,
    /// Time the server spent reading the uncached part of the prompt.
    #[serde(default)]
    pub prompt_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: Role,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    /// data: URLs (PNG/JPEG).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Stats>,
    /// OpenAI /responses: the answer's reasoning items (encrypted, opaque), sent back with its tool results so
    /// a reasoning model keeps its line of thought across tool steps (`store: false` keeps nothing on their side).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_items: Vec<serde_json::Value>,
    /// Set when the answer was cut short (stopped, error, length).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Words BHAI writes over a drawn picture (the picture itself stays as drawn; the window composes them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<TextOverlay>,
    #[serde(default)]
    pub created: i64,
}

impl Message {
    pub fn new(role: Role) -> Self {
        Message {
            id: crate::new_id(),
            role,
            content: String::new(),
            reasoning: String::new(),
            images: vec![],
            attachments: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool: None,
            stats: None,
            reasoning_items: vec![],
            note: None,
            overlay: None,
            created: crate::now_ms(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    /// Messages before this index are replaced by `text` when talking to the model.
    pub upto: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub title: String,
    pub mode: Mode,
    #[serde(default)]
    pub effort: Option<String>,
    pub created: i64,
    pub updated: i64,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub summary: Option<Summary>,
    /// The project overview (file tree + AGENTS.md excerpt) this chat's system prompt was built
    /// with. Kept so the prompt prefix stays byte-identical between turns and the model server can
    /// reuse its cache; refreshed when the chat is compacted (the prefix changes then anyway).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    /// The chat draws pictures (the image model) instead of answering with the chat model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_mode: bool,
    /// Picture size in image mode ("" = square 1024).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_size: String,
    /// A side chat: the id of the chat it sits beside (side chats are not listed in the sidebar).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
    /// Claude Code or Codex answers this chat instead of BHAI's own model (None = BHAI's model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<ChatAgent>,
    /// A saved API connection answers this chat (None = the built-in model). Ignored while `agent` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<ChatApi>,
    /// Shown at the top of the chat list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Hidden from the date groups (kept; listed under "Archived", found by Search, restorable).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// What the user would probably send next (the AI's own guess, see `suggest`): ghost text in the box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggest: Option<String>,
}

/// A chat's saved API connection and the model it uses there ("" = that connection's default model).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ChatApi {
    pub conn: String,
    #[serde(default)]
    pub model: String,
}

/// A saved OpenAI-compatible API (Groq, OpenAI, Claude API, LM Studio …). The key never goes to the window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Connection {
    pub id: String,
    pub name: String,
    /// Ends in /v1 (no trailing slash).
    pub base_url: String,
    pub api_key: String,
    /// Off = hidden from the model picker; chats that use it cannot send until it is on again.
    pub enabled: bool,
    /// Used when a chat names no model ("" = the first model the server lists).
    pub default_model: String,
    /// Picker shows every model of the connection, else only `shown`.
    pub show_all: bool,
    pub shown: Vec<String>,
    /// The connection's model ids from its last check (kept so the picker needs no request).
    pub models: Vec<String>,
    /// Tokens per request for this connection (0 = Settings' context length, else what the server reports).
    /// Also learned when the server refuses a request as too large (Groq's free plan).
    pub context: u32,
}

impl Default for Connection {
    fn default() -> Self {
        Connection { id: String::new(), name: String::new(), base_url: String::new(), api_key: String::new(), enabled: true, default_model: String::new(), show_all: true, shown: vec![], models: vec![], context: 0 }
    }
}

/// A connection as the window sees it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionView {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub has_api_key: bool,
    pub enabled: bool,
    pub default_model: String,
    pub show_all: bool,
    pub shown: Vec<String>,
    pub models: Vec<String>,
    pub context: u32,
    /// Thinking levels of the models that have them (the chat's thinking menu).
    pub efforts: std::collections::BTreeMap<String, Vec<String>>,
}

/// What the window sends to add (no id) or change a connection. `api_key` as in `SettingsUpdate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionUpdate {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub default_model: String,
    pub show_all: bool,
    #[serde(default)]
    pub shown: Vec<String>,
    #[serde(default)]
    pub context: u32,
}

const MAX_CONNECTIONS: usize = 30;
const MAX_MODEL_IDS: usize = 500;

/// "https://api.groq.com/openai/v1" → "Groq": a first name for a migrated or unnamed connection.
pub fn connection_name(url: &str) -> String {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', ':']).next().unwrap_or("");
    let parts: Vec<&str> = host.split('.').filter(|p| !matches!(*p, "api" | "www" | "")).collect();
    let main = if host.parse::<std::net::IpAddr>().is_ok() || host == "localhost" { host } else { parts.first().copied().unwrap_or(host) };
    match main {
        "openai" => "OpenAI".into(),
        "anthropic" => "Claude API".into(),
        "generativelanguage" => "Gemini".into(),
        "x" => "Grok".into(),
        "openrouter" => "OpenRouter".into(),
        "deepseek" => "DeepSeek".into(),
        "127.0.0.1" | "localhost" => format!("Local server{}", url.rsplit_once(':').and_then(|(_, p)| p.split('/').next()).map(|p| format!(" :{p}")).unwrap_or_default()),
        m => {
            let mut c = m.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

fn clean_ids(v: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for x in v {
        let x: String = x.trim().chars().take(300).collect();
        if !x.is_empty() && !out.contains(&x) && out.len() < MAX_MODEL_IDS {
            out.push(x);
        }
    }
    out
}

impl Connection {
    pub fn view(&self) -> ConnectionView {
        ConnectionView {
            id: self.id.clone(),
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            has_api_key: !self.api_key.is_empty(),
            enabled: self.enabled,
            default_model: self.default_model.clone(),
            show_all: self.show_all,
            shown: self.shown.clone(),
            models: self.models.clone(),
            context: self.context,
            efforts: self.models.iter().chain(std::iter::once(&self.default_model)).filter_map(|m| {
                let e = crate::llm::api_efforts(&self.base_url, m);
                (!e.is_empty()).then(|| (m.clone(), e))
            }).collect(),
        }
    }

    /// The model ids last listed by the server (checked, de-duplicated, capped).
    pub fn set_models(&mut self, ids: Vec<String>) {
        self.models = clean_ids(ids);
    }
}

/// The other AI a chat talks to, with its model, thinking level and its own ongoing session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ChatAgent {
    /// "claude" | "codex".
    pub id: String,
    /// "" = that AI's own default.
    #[serde(default)]
    pub model: String,
    /// None = that model's own default.
    #[serde(default)]
    pub effort: Option<String>,
    /// Claude Code's fast mode for this chat (uses the limit faster). Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fast: bool,
    /// Claude's session id / Codex's thread id, so follow-ups continue the same conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// How many chat messages that session has seen (the chat's length after its last answer): later ones are
    /// sent along; fewer (Regenerate, an edited message) means the chat was rewound and a new session starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upto: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMeta {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub mode: Mode,
    pub updated: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

impl From<&Chat> for ChatMeta {
    fn from(c: &Chat) -> Self {
        ChatMeta {
            id: c.id.clone(),
            project_id: c.project_id.clone(),
            title: c.title.clone(),
            mode: c.mode.clone(),
            updated: c.updated,
            side_of: c.side_of.clone(),
            pinned: c.pinned,
            archived: c.archived,
        }
    }
}

/// Text on a picture: where (centre, as fractions of the picture), how big (font height as a fraction of the
/// picture's width), colour (#rrggbb) and an outline/shadow so it reads on any background.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TextOverlay {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: String,
    #[serde(default = "yes")]
    pub shadow: bool,
}


impl TextOverlay {
    /// A first placement: near the top, sized so the longest line fits.
    pub fn new(text: &str) -> Self {
        let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1).max(1) as f32;
        TextOverlay { text: text.trim().to_string(), x: 0.5, y: 0.16, size: (1.5 / longest).clamp(0.04, 0.12), color: "#ffffff".into(), shadow: true }
    }

    /// Refuses anything the window could not draw sensibly.
    pub fn check(&self) -> std::result::Result<(), String> {
        if self.text.trim().is_empty() || self.text.chars().count() > crate::image::MAX_TEXT {
            return Err(format!("The text must be 1–{} characters.", crate::image::MAX_TEXT));
        }
        let ok = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        if !ok(self.x, 0.0, 1.0) || !ok(self.y, 0.0, 1.0) || !ok(self.size, 0.02, 0.3) {
            return Err("That position or size is outside the picture.".into());
        }
        let c = self.color.as_bytes();
        if c.len() != 7 || c[0] != b'#' || !c[1..].iter().all(u8::is_ascii_hexdigit) {
            return Err("The colour must look like #ffcc00.".into());
        }
        Ok(())
    }
}

/// A chat as Markdown (the ⋯ menu's Export): the conversation, with each tool step as one quoted line.
pub fn chat_markdown(c: &Chat) -> String {
    let mut out = format!("# {}\n\n", c.title.trim());
    for m in &c.messages {
        match m.role {
            Role::User => {
                out.push_str("## You\n\n");
                out.push_str(m.content.trim());
                for a in &m.attachments {
                    out.push_str(&format!("\n\n*Attached: {}*", a.name));
                }
                out.push_str("\n\n");
            }
            Role::Assistant if !m.content.trim().is_empty() => {
                out.push_str("## Assistant\n\n");
                out.push_str(m.content.trim());
                out.push_str("\n\n");
            }
            Role::Tool => {
                if let Some(t) = &m.tool {
                    let status = match t.status {
                        ToolStatus::Ok => "",
                        ToolStatus::Denied => " (declined)",
                        _ => " (failed)",
                    };
                    out.push_str(&format!("> {}{status}\n\n", t.summary.lines().next().unwrap_or("").trim()));
                }
            }
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Canonical absolute path, chosen by the user in a native folder dialog. Never set from the webview.
    pub path: String,
    pub added: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// OpenAI-compatible base URL, ending in /v1.
    pub base_url: String,
    /// Model id; empty = first model the server lists.
    pub model: String,
    /// Never sent to the UI (see `SettingsView`).
    pub api_key: String,
    /// 0 = ask the server (`context_length`), else this many tokens.
    pub context_override: u32,
    /// Built-in engine only, never saved: whether the running server has the model's vision file loaded
    /// (llama-server's model list does not say so reliably).
    #[serde(skip)]
    pub vision_now: Option<bool>,
    /// Set by `for_api`: this run talks to an API connection (thinking level sent only when the model lists it).
    #[serde(skip)]
    pub api: bool,
    /// Set by `for_api`: tokens past which the chat is compacted (0 = the model's own limit).
    #[serde(skip)]
    pub api_cap: u32,
    /// 0 = let the app choose (a quarter of the context, max 8192).
    pub max_output_tokens: u32,
    /// None = model's default.
    pub temperature: Option<f32>,
    /// Tool steps per answer before BHAI pauses (default 200).
    pub max_steps: u32,
    /// The old default of 40 steps was raised to 200 once (2026-12-09).
    #[serde(default)]
    pub steps_v2: bool,
    pub command_timeout_secs: u32,
    /// "system" | "light" | "dark".
    pub theme: String,
    /// Default mode for new chats in a project.
    pub default_mode: Mode,
    /// Summarise older messages on its own when the chat nears the context limit.
    #[serde(default = "yes")]
    pub auto_compact: bool,
    /// API connections (paid per token): a chat is compacted once it passes this many tokens, however large the
    /// model's window (each message resends the whole chat). 0 = only near the model's own limit.
    #[serde(default = "api_compact_default")]
    pub api_compact_at: u32,
    /// Show a suggested next message in the box after each answer.
    #[serde(default = "yes")]
    pub suggest_next: bool,
    /// After work that changed things, ask whether to update the project's handoff note (false = never ask:
    /// the user types /handoff when they want it; a project set to "Always" still updates by itself).
    #[serde(default = "yes")]
    pub handoff_ask: bool,
    /// Open BHAI (in the menu bar / tray, no window) when the user logs in. On by default; the OS's own login
    /// entry is made to match this at every start of an installed copy.
    #[serde(default = "yes")]
    pub start_at_login: bool,
    /// Where pictures are made: "auto", "local", or "api:<connection id>:<model>" (see `image::resolve`).
    #[serde(default = "auto")]
    pub picture_source: String,
    /// "builtin" = BHAI runs the model itself; "external" = use `base_url` (LM Studio, Ollama, …).
    /// Since 0.2.8 an external server is a saved connection chosen per chat, and this stays "builtin".
    #[serde(default = "builtin")]
    pub engine: String,
    /// Saved API connections (0.2.8); the built-in model and every enabled one are offered together.
    #[serde(default)]
    pub connections: Vec<Connection>,
    /// What new chats start with: the user's last pick in the model picker (None = the built-in model).
    #[serde(default)]
    pub new_chat_api: Option<ChatApi>,
    /// The single external server was moved into `connections` once.
    #[serde(default)]
    pub connections_v1: bool,
    /// Model picker: per provider ("builtin", "claude", "codex", "gemini"), the only models to show.
    /// No entry = show all of them. (A connection keeps its own choice in `Connection::shown`.)
    #[serde(default)]
    pub picker_only: std::collections::BTreeMap<String, Vec<String>>,
    /// The built-in engine's model file (part 1 of a split model). Empty = the first model found.
    #[serde(default)]
    pub local_model: String,
    /// Built-in engine context; 0 = sized from free memory.
    #[serde(default)]
    pub engine_ctx: u32,
    /// Unload the built-in model after this many idle minutes.
    #[serde(default = "five")]
    pub idle_unload_mins: u32,
    /// Speculative decoding with the model's MTP head: "auto" (what auto-tune measured), "on", "off".
    #[serde(default = "auto")]
    pub engine_mtp: String,
    /// The browser the AI uses: "builtin" (BHAI's own panel) or "chrome" (the user's Chrome, via the BHAI extension).
    #[serde(default = "builtin")]
    pub ai_browser: String,
    /// Brave Search API key for web_search; empty = DuckDuckGo. Never sent to the UI.
    #[serde(default)]
    pub brave_key: String,
    /// Voice input language: "auto" (English, or Bangla when it hears Bangla), "en", "bn", "any" (Whisper decides).
    #[serde(default = "auto")]
    pub voice_lang: String,
}

fn auto() -> String {
    "auto".into()
}

fn builtin() -> String {
    "builtin".into()
}

fn five() -> u32 {
    5
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            base_url: "http://127.0.0.1:8000/v1".into(),
            model: String::new(),
            api_key: String::new(),
            context_override: 0,
            vision_now: None,
            api: false,
            api_cap: 0,
            max_output_tokens: 0,
            temperature: None,
            max_steps: 200,
            steps_v2: true,
            command_timeout_secs: 120,
            theme: "system".into(),
            default_mode: Mode::Work,
            auto_compact: true,
            api_compact_at: api_compact_default(),
            suggest_next: true,
            handoff_ask: true,
            start_at_login: true,
            picture_source: auto(),
            engine: builtin(),
            connections: vec![],
            new_chat_api: None,
            connections_v1: false,
            picker_only: Default::default(),
            local_model: String::new(),
            engine_ctx: 0,
            idle_unload_mins: 5,
            engine_mtp: auto(),
            ai_browser: builtin(),
            brave_key: String::new(),
            voice_lang: auto(),
        }
    }
}

fn api_compact_default() -> u32 {
    100_000
}

fn yes() -> bool {
    true
}

/// Settings as the webview sees them: the API key is reduced to "is one stored".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsView {
    pub base_url: String,
    pub model: String,
    pub has_api_key: bool,
    pub context_override: u32,
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
    pub max_steps: u32,
    pub command_timeout_secs: u32,
    pub theme: String,
    pub default_mode: Mode,
    pub auto_compact: bool,
    pub api_compact_at: u32,
    pub suggest_next: bool,
    pub handoff_ask: bool,
    pub start_at_login: bool,
    pub engine: String,
    pub local_model: String,
    pub engine_ctx: u32,
    pub idle_unload_mins: u32,
    pub engine_mtp: String,
    pub ai_browser: String,
    pub has_brave_key: bool,
    pub voice_lang: String,
    #[serde(default)]
    pub picker_only: std::collections::BTreeMap<String, Vec<String>>,
}

/// What the UI sends back. `api_key`: None = keep the stored one; Some("") = delete it; Some(k) = replace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsUpdate {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    pub context_override: u32,
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
    pub max_steps: u32,
    pub command_timeout_secs: u32,
    pub theme: String,
    pub default_mode: Mode,
    #[serde(default = "yes")]
    pub auto_compact: bool,
    /// API connections (paid per token): a chat is compacted once it passes this many tokens, however large the
    /// model's window (each message resends the whole chat). 0 = only near the model's own limit.
    #[serde(default = "api_compact_default")]
    pub api_compact_at: u32,
    /// Show a suggested next message in the box after each answer.
    #[serde(default = "yes")]
    pub suggest_next: bool,
    /// After work that changed things, ask whether to update the project's handoff note (false = never ask:
    /// the user types /handoff when they want it; a project set to "Always" still updates by itself).
    #[serde(default = "yes")]
    pub handoff_ask: bool,
    #[serde(default = "yes")]
    pub start_at_login: bool,
    #[serde(default = "builtin")]
    pub engine: String,
    #[serde(default)]
    pub local_model: String,
    #[serde(default)]
    pub engine_ctx: u32,
    #[serde(default = "five")]
    pub idle_unload_mins: u32,
    #[serde(default = "auto")]
    pub engine_mtp: String,
    /// The browser the AI uses: "builtin" (BHAI's own panel) or "chrome" (the user's Chrome, via the BHAI extension).
    #[serde(default = "builtin")]
    pub ai_browser: String,
    /// None = keep the stored Brave key; Some("") = delete it; Some(k) = replace.
    #[serde(default)]
    pub brave_key: Option<String>,
    #[serde(default = "auto")]
    pub voice_lang: String,
}

/// scheme://host:port, lowercased ("http://127.0.0.1:8000/v1" → "http://127.0.0.1:8000").
/// Parsed with the same URL parser the HTTP client uses, so the two can never disagree about the host.
/// An unparsable URL gets a unique value, so it never "matches" the stored origin.
pub fn origin(url: &str) -> String {
    match reqwest::Url::parse(url.trim()) {
        Ok(u) => format!("{}://{}:{}", u.scheme(), u.host_str().unwrap_or(""), u.port_or_known_default().unwrap_or(0)),
        Err(_) => format!("invalid:{}", crate::new_id()),
    }
}

impl Settings {
    /// Once: the single external server (0.2.7 and older) becomes the first saved connection, and new chats
    /// keep using it if it was the active engine. Returns whether anything changed.
    pub fn migrate_connections(&mut self) -> bool {
        if self.connections_v1 {
            return false;
        }
        self.connections_v1 = true;
        let was_external = self.engine == "external";
        if was_external || !self.api_key.is_empty() {
            let c = Connection {
                id: crate::new_id(),
                name: connection_name(&self.base_url),
                base_url: self.base_url.clone(),
                api_key: std::mem::take(&mut self.api_key),
                default_model: self.model.clone(),
                ..Default::default()
            };
            if was_external {
                self.new_chat_api = Some(ChatApi { conn: c.id.clone(), model: String::new() });
            }
            self.connections.push(c);
        }
        self.engine = "builtin".into();
        true
    }

    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// The settings a chat on this connection runs with: its address, key and model. Refused when the
    /// connection was removed or is switched off.
    pub fn for_api(&self, api: &ChatApi) -> crate::Result<Settings> {
        let c = self.connection(&api.conn).ok_or_else(|| crate::Error::msg("This chat's API connection was removed. Pick another model."))?;
        if !c.enabled {
            return Err(crate::Error::msg(format!("The connection “{}” is switched off (Settings › API connections). Switch it on or pick another model.", c.name)));
        }
        let mut s = self.clone();
        s.engine = "external".into();
        s.base_url = c.base_url.clone();
        s.api_key = c.api_key.clone();
        s.model = if api.model.is_empty() { c.default_model.clone() } else { api.model.clone() };
        if c.context > 0 {
            s.context_override = c.context;
        }
        // Paid per token: a chat is kept below the compact size (the run summarises older messages past it).
        if s.auto_compact && s.api_compact_at > 0 && (s.context_override == 0 || s.context_override > s.api_compact_at) {
            s.api_cap = s.api_compact_at;
        }
        s.api = true;
        s.vision_now = None;
        s.connections = vec![];
        Ok(s)
    }

    /// Adds (no id) or changes a connection; returns its id.
    pub fn apply_connection(&mut self, u: ConnectionUpdate) -> crate::Result<String> {
        let url = u.base_url.trim().trim_end_matches('/').to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) || url.len() > 500 || reqwest::Url::parse(&url).is_err() {
            return Err(crate::Error::msg("The address must start with http:// or https://"));
        }
        let name: String = u.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
        let name = if name.is_empty() { connection_name(&url) } else { name };
        let idx = match &u.id {
            Some(id) => self.connections.iter().position(|c| &c.id == id).ok_or_else(|| crate::Error::msg("That connection no longer exists"))?,
            None => {
                if self.connections.len() >= MAX_CONNECTIONS {
                    return Err(crate::Error::msg(format!("At most {MAX_CONNECTIONS} connections")));
                }
                self.connections.push(Connection { id: crate::new_id(), ..Default::default() });
                self.connections.len() - 1
            }
        };
        let c = &mut self.connections[idx];
        // A stored key belongs to its server: a new address without a new key forgets the old key.
        let moved = !c.base_url.is_empty() && origin(&url) != origin(&c.base_url);
        if moved {
            c.models.clear();
        }
        c.base_url = url;
        c.name = name;
        match u.api_key {
            Some(k) => c.api_key = k.trim().to_string(),
            None if moved => c.api_key.clear(),
            None => {}
        }
        c.enabled = u.enabled;
        c.default_model = u.default_model.trim().chars().take(300).collect();
        c.show_all = u.show_all;
        c.shown = clean_ids(u.shown);
        c.context = u.context.min(2_000_000);
        Ok(c.id.clone())
    }

    /// A server refused a request as too large: its connection keeps the smaller size (never grows it).
    pub fn learn_context(&mut self, conn: &str, tokens: u32) -> bool {
        match self.connections.iter_mut().find(|c| c.id == conn) {
            Some(c) if tokens >= 1024 && (c.context == 0 || tokens < c.context) => {
                c.context = tokens;
                true
            }
            _ => false,
        }
    }

    /// Model picker: show only `ids` of a provider (None = all of them).
    pub fn set_picker_only(&mut self, provider: &str, ids: Option<Vec<String>>) -> crate::Result<()> {
        if !matches!(provider, "builtin" | "claude" | "codex" | "gemini") {
            return Err(crate::Error::msg("Unknown provider"));
        }
        match ids {
            None => {
                self.picker_only.remove(provider);
            }
            Some(v) => {
                self.picker_only.insert(provider.to_string(), clean_ids(v));
            }
        }
        Ok(())
    }

    /// Removes a connection; new chats stop starting with it.
    pub fn remove_connection(&mut self, id: &str) {
        self.connections.retain(|c| c.id != id);
        if self.new_chat_api.as_ref().is_some_and(|a| a.conn == id) {
            self.new_chat_api = None;
        }
    }

    pub fn view(&self) -> SettingsView {
        SettingsView {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            has_api_key: !self.api_key.is_empty(),
            context_override: self.context_override,
            max_output_tokens: self.max_output_tokens,
            temperature: self.temperature,
            max_steps: self.max_steps,
            command_timeout_secs: self.command_timeout_secs,
            theme: self.theme.clone(),
            default_mode: self.default_mode.clone(),
            auto_compact: self.auto_compact,
            api_compact_at: self.api_compact_at,
            suggest_next: self.suggest_next,
            handoff_ask: self.handoff_ask,
            start_at_login: self.start_at_login,
            engine: self.engine.clone(),
            local_model: self.local_model.clone(),
            engine_ctx: self.engine_ctx,
            idle_unload_mins: self.idle_unload_mins,
            engine_mtp: self.engine_mtp.clone(),
            ai_browser: self.ai_browser.clone(),
            has_brave_key: !self.brave_key.is_empty(),
            voice_lang: self.voice_lang.clone(),
            picker_only: self.picker_only.clone(),
        }
    }

    pub fn apply(&mut self, u: SettingsUpdate) -> crate::Result<()> {
        let url = u.base_url.trim().trim_end_matches('/').to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) || url.len() > 500 {
            return Err(crate::Error::msg("Server address must start with http:// or https://"));
        }
        if !matches!(u.engine_mtp.as_str(), "auto" | "on" | "off") {
            return Err(crate::Error::msg("Unknown speed-up setting"));
        }
        if !matches!(u.engine.as_str(), "builtin" | "external") {
            return Err(crate::Error::msg("Unknown engine"));
        }
        let local_model = u.local_model.trim().to_string();
        if !local_model.is_empty() {
            crate::engine::describe_model(std::path::Path::new(&local_model)).map_err(|e| crate::Error::msg(format!("Model file: {e}")))?;
        }
        if !matches!(u.theme.as_str(), "system" | "light" | "dark") {
            return Err(crate::Error::msg("Unknown theme"));
        }
        if let Some(t) = u.temperature {
            if !(0.0..=2.0).contains(&t) {
                return Err(crate::Error::msg("Temperature must be between 0 and 2"));
            }
        }
        // A stored key belongs to its server: if the address moves to another origin and no new key is
        // typed, forget the old key rather than send it to the new place.
        let moved = origin(&url) != origin(&self.base_url);
        self.base_url = url;
        self.model = u.model.trim().chars().take(300).collect();
        match u.api_key {
            Some(k) => self.api_key = k.trim().to_string(),
            None if moved => self.api_key.clear(),
            None => {}
        }
        self.context_override = u.context_override.min(2_000_000);
        self.max_output_tokens = u.max_output_tokens.min(200_000);
        self.temperature = u.temperature;
        self.max_steps = u.max_steps.clamp(1, 1000);
        self.steps_v2 = true;
        self.command_timeout_secs = u.command_timeout_secs.clamp(5, 3600);
        self.theme = u.theme;
        self.default_mode = u.default_mode;
        self.auto_compact = u.auto_compact;
        self.api_compact_at = u.api_compact_at.min(2_000_000);
        self.suggest_next = u.suggest_next;
        self.handoff_ask = u.handoff_ask;
        self.start_at_login = u.start_at_login;
        self.engine = u.engine;
        self.local_model = local_model;
        self.engine_ctx = if u.engine_ctx == 0 { 0 } else { u.engine_ctx.clamp(2048, 1_048_576) };
        self.idle_unload_mins = u.idle_unload_mins.clamp(1, 240);
        self.engine_mtp = u.engine_mtp;
        self.ai_browser = if u.ai_browser == "chrome" { "chrome".into() } else { "builtin".into() };
        if let Some(k) = u.brave_key {
            let k = k.trim();
            if k.len() > 200 || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                return Err(crate::Error::msg("That does not look like a Brave Search API key"));
            }
            self.brave_key = k.to_string();
        }
        self.voice_lang = if matches!(u.voice_lang.as_str(), "en" | "bn" | "any") { u.voice_lang } else { "auto".into() };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_chats_load_and_export_reads_well() {
        // A chat saved before Pin/Archive existed loads as neither; the flags are only written when set.
        let old = r#"{"id":"a","title":"T","mode":"chat","created":1,"updated":1,"messages":[
            {"id":"1","role":"user","content":"hello"},
            {"id":"2","role":"assistant","content":"hi there"}]}"#;
        let c: Chat = serde_json::from_str(old).unwrap();
        assert!(!c.pinned && !c.archived);
        assert!(!serde_json::to_string(&c).unwrap().contains("pinned"));
        let md = chat_markdown(&c);
        assert!(md.starts_with("# T\n"));
        assert!(md.contains("## You\n\nhello") && md.contains("## Assistant\n\nhi there"));
    }

    #[test]
    fn external_server_becomes_a_connection_once() {
        let mut s = Settings { engine: "external".into(), base_url: "https://api.groq.com/openai/v1".into(), api_key: "k1".into(), model: "m1".into(), ..Default::default() };
        assert!(s.migrate_connections());
        assert_eq!(s.engine, "builtin");
        assert!(s.api_key.is_empty(), "the key lives only in the connection now");
        let c = &s.connections[0];
        assert_eq!((c.name.as_str(), c.api_key.as_str(), c.default_model.as_str(), c.enabled), ("Groq", "k1", "m1", true));
        assert_eq!(s.new_chat_api.as_ref().map(|a| a.conn.clone()), Some(c.id.clone()));
        let run = s.for_api(s.new_chat_api.as_ref().unwrap()).unwrap();
        assert_eq!((run.engine.as_str(), run.base_url.as_str(), run.api_key.as_str(), run.model.as_str()), ("external", "https://api.groq.com/openai/v1", "k1", "m1"));
        assert!(!s.migrate_connections(), "runs once");
        // Built-in with no key: nothing to move.
        let mut b = Settings::default();
        assert!(b.migrate_connections());
        assert!(b.connections.is_empty() && b.new_chat_api.is_none());
    }

    #[test]
    fn connections_keep_their_key_to_their_own_address() {
        let mut s = Settings::default();
        let u = |id: Option<String>, url: &str, key: Option<&str>| ConnectionUpdate { id, name: String::new(), base_url: url.into(), api_key: key.map(str::to_string), enabled: true, default_model: String::new(), show_all: false, shown: vec!["a".into(), "a".into(), " ".into()], context: 0 };
        let id = s.apply_connection(u(None, "https://api.openai.com/v1/", Some("sk"))).unwrap();
        let c = s.connection(&id).unwrap().clone();
        assert_eq!((c.name.as_str(), c.base_url.as_str(), c.shown.clone()), ("OpenAI", "https://api.openai.com/v1", vec!["a".to_string()]));
        // Same origin, no key typed: kept.
        s.apply_connection(u(Some(id.clone()), "https://api.openai.com/v2", None)).unwrap();
        assert_eq!(s.connection(&id).unwrap().api_key, "sk");
        // Another server, no key typed: forgotten.
        s.apply_connection(u(Some(id.clone()), "https://evil.example/v1", None)).unwrap();
        assert!(s.connection(&id).unwrap().api_key.is_empty());
        assert!(s.apply_connection(u(None, "ftp://x", None)).is_err());
        assert!(s.apply_connection(u(Some("nope".into()), "https://x.y/v1", None)).is_err());
        // Off = a chat on it cannot run; removed = also refused, and new chats stop using it.
        s.new_chat_api = Some(ChatApi { conn: id.clone(), model: String::new() });
        let mut off = u(Some(id.clone()), "https://evil.example/v1", None);
        off.enabled = false;
        s.apply_connection(off).unwrap();
        assert!(s.for_api(&ChatApi { conn: id.clone(), model: "x".into() }).is_err());
        s.remove_connection(&id);
        assert!(s.new_chat_api.is_none() && s.for_api(&ChatApi { conn: id, model: String::new() }).is_err());
        assert_eq!(connection_name("http://127.0.0.1:1234/v1"), "Local server :1234");
        assert_eq!(connection_name("https://generativelanguage.googleapis.com/v1beta/openai"), "Gemini");
        assert_eq!(connection_name("https://api.x.ai/v1"), "Grok");
        // A learned request limit only ever shrinks the connection's size, and reaches its runs.
        let id2 = s.apply_connection(u(None, "https://api.groq.com/openai/v1", Some("g"))).unwrap();
        assert!(s.learn_context(&id2, 7200));
        assert!(!s.learn_context(&id2, 9000));
        assert!(!s.learn_context(&id2, 100));
        let run = s.for_api(&ChatApi { conn: id2.clone(), model: "m".into() }).unwrap();
        assert_eq!(run.context_override, 7200);
        assert!(run.api);
        assert_eq!(run.api_cap, 0, "a learned limit below the compact size needs no cap");
        let id3 = s.apply_connection(u(None, "https://api.openai.com/v1", Some("o"))).unwrap();
        let run = s.for_api(&ChatApi { conn: id3.clone(), model: "gpt-6.2-sol".into() }).unwrap();
        assert_eq!(run.api_cap, 100_000);
        s.auto_compact = false;
        assert_eq!(s.for_api(&ChatApi { conn: id3, model: "m".into() }).unwrap().api_cap, 0);
        assert_eq!(connection_name("https://api.anthropic.com/v1"), "Claude API");
    }

    fn upd(url: &str, key: Option<&str>) -> SettingsUpdate {
        let s = Settings::default();
        SettingsUpdate {
            base_url: url.into(),
            model: String::new(),
            api_key: key.map(str::to_string),
            context_override: 0,
            max_output_tokens: 0,
            temperature: None,
            max_steps: s.max_steps,
            command_timeout_secs: s.command_timeout_secs,
            theme: "system".into(),
            default_mode: Mode::Work,
            auto_compact: true,
            api_compact_at: api_compact_default(),
            suggest_next: true,
            handoff_ask: true,
            start_at_login: true,
            engine: "builtin".into(),
            local_model: String::new(),
            engine_ctx: 0,
            idle_unload_mins: 5,
            engine_mtp: "auto".into(),
            ai_browser: "builtin".into(),
            brave_key: None,
            voice_lang: "auto".into(),
        }
    }

    #[test]
    fn key_stays_with_its_server() {
        let mut s = Settings::default();
        s.apply(upd("https://api.example.com/v1", Some("sk-1"))).unwrap();
        s.apply(upd("https://api.example.com/v1/", None)).unwrap();
        assert_eq!(s.api_key, "sk-1", "same origin keeps the key");
        s.apply(upd("https://evil.example.net/v1", None)).unwrap();
        assert_eq!(s.api_key, "", "a new origin must drop the stored key");
        s.apply(upd("https://evil.example.net/v1", Some("sk-2"))).unwrap();
        assert_eq!(s.api_key, "sk-2");
        assert_eq!(origin("HTTP://Host:8000/v1"), origin("http://host:8000"));
        assert_ne!(origin("http://host:8000/v1"), origin("http://host:8001/v1"));
        // Codex re-review: a backslash/userinfo trick must not keep the key for another host.
        assert_ne!(origin("http://evil.example/v1"), origin("http://good.example\\@evil.example/v1"));
        let mut s = Settings::default();
        s.apply(upd("http://evil.example/v1", Some("sk-1"))).unwrap();
        s.apply(upd("http://good.example\\@evil.example/v1", None)).unwrap();
        assert_eq!(s.api_key, "", "the key must not follow a URL whose real host differs");
    }
}
