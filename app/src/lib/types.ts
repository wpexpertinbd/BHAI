// Mirrors bhai-core/src/model.rs and agent::Event (serde field names).

export type Mode = "chat" | "work" | "plan";
export type Role = "user" | "assistant" | "tool";

export interface ToolCall { id: string; name: string; arguments: string }
export interface ToolRecord {
  name: string;
  summary: string;
  status: "ok" | "error" | "denied";
  diff?: string;
  output: string;
  meta?: Record<string, unknown>;
}
export interface Attachment { name: string; text: string }
export interface Stats { output_tokens: number; prompt_tokens: number; tokens_per_second: number; ms: number }

/** Words BHAI writes over a drawn picture: centre x/y and font height as fractions of the picture, colour #rrggbb. */
export interface TextOverlay { text: string; x: number; y: number; size: number; color: string; shadow: boolean }

export interface Message {
  id: string;
  role: Role;
  content: string;
  reasoning?: string;
  images?: string[];
  attachments?: Attachment[];
  tool_calls?: ToolCall[];
  tool_call_id?: string;
  tool?: ToolRecord;
  stats?: Stats;
  note?: string;
  overlay?: TextOverlay | null;
  created: number;
}

/** Claude Code / Codex as a chat's model (model "" = its default; effort null = the model's default). */
export interface ChatAgent { id: string; model: string; effort: string | null; fast?: boolean; session?: string | null }

/** A saved API connection as a chat's model (model "" = the connection's default model). */
export interface ChatApi { conn: string; model: string }

/** Settings › API connections (the key itself never reaches the window). */
export interface ConnectionView { id: string; name: string; base_url: string; has_api_key: boolean; enabled: boolean; default_model: string; show_all: boolean; shown: string[]; models: string[]; context: number; efforts?: Record<string, string[]> }
export interface ConnectionUpdate { id: string | null; name: string; base_url: string; api_key: string | null; enabled: boolean; default_model: string; show_all: boolean; shown: string[]; context: number }

export interface Chat {
  agent?: ChatAgent | null;
  api?: ChatApi | null;
  side_of?: string;
  pinned?: boolean;
  archived?: boolean;
  suggest?: string | null;
  image_mode?: boolean;
  image_size?: string;
  id: string;
  project_id: string | null;
  title: string;
  mode: Mode;
  effort: string | null;
  created: number;
  updated: number;
  messages: Message[];
  summary: { upto: number; text: string } | null;
}

export interface ChatMeta { id: string; project_id: string | null; title: string; mode: Mode; updated: number; side_of?: string; pinned?: boolean; archived?: boolean }
export interface Project { id: string; name: string; path: string; added: number }

export interface SettingsView {
  base_url: string;
  model: string;
  has_api_key: boolean;
  context_override: number;
  max_output_tokens: number;
  temperature: number | null;
  max_steps: number;
  command_timeout_secs: number;
  theme: "system" | "light" | "dark";
  default_mode: Mode;
  auto_compact: boolean;
  api_compact_at: number;
  suggest_next: boolean;
  handoff_ask: boolean;
  start_at_login: boolean;
  engine: "builtin" | "external";
  local_model: string;
  engine_ctx: number;
  idle_unload_mins: number;
  engine_mtp: "auto" | "on" | "off";
  ai_browser: "builtin" | "chrome";
  has_brave_key: boolean;
  voice_lang: "auto" | "en" | "bn" | "any";
  /** Model picker: per provider ("builtin", "claude", "codex", "gemini"), the only models shown; absent = all. */
  picker_only?: Record<string, string[]>;
}

export interface Tune {
  ctx: number;
  mtp: boolean;
  tps: number;
  base_tps: number;
  ubatch?: number;
  ngram?: boolean;
  edit_tps?: number;
  base_edit_tps?: number;
  prompt_tps?: number;
  base_prompt_tps?: number;
  at: number;
}

export type EngineStatus =
  | { state: "stopped" }
  | { state: "loading"; model: string }
  | { state: "ready"; model: string; ctx: number }
  | { state: "failed"; error: string };

export interface LocalModel {
  path: string;
  name: string;
  size_bytes: number;
  main_bytes: number;
  parts: number;
  mmproj: string | null;
}
export interface SettingsUpdate extends Omit<SettingsView, "has_api_key" | "has_brave_key"> { api_key: string | null; brave_key: string | null }

export interface ModelInfo {
  id: string;
  context_length: number | null;
  vision: boolean | null;
  efforts: string[];
  default_effort: string | null;
}

export interface AppInfo { version: string; os: string; data_dir: string; can_capture: boolean }

export type AgentEvent =
  | { type: "started"; message_id: string }
  | { type: "reasoning"; message_id: string; text: string }
  | { type: "content"; message_id: string; text: string }
  | { type: "tool_name"; message_id: string; name: string }
  | { type: "message"; message: Message }
  | { type: "approval"; approval_id: string; kind: ApprovalKind; summary: string; diff: string | null; command: string | null; image?: string; point?: [number, number] }
  | { type: "approval_cleared"; approval_id: string }
  | { type: "usage"; estimated: number; limit: number; model: string; vision: boolean | null }
  | { type: "notice"; text: string }
  | { type: "progress"; text: string }
  | { type: "compacted"; upto: number }
  | { type: "error"; text: string }
  | { type: "done" };

export type ApprovalKind = "edit" | "command" | "browse" | "click" | "type" | "script" | "memory" | "server" | "server_danger" | "agent" | "agent_ro" | "agent_edit" | "fetch" | "outside" | "extract" | "mac" | "mac_app" | "mail" | "mail_draft" | "mcp" | "mcp_read" | "mcp_danger";
/** `image` + `point`: a screenshot with the spot to click (fractions of its width and height). */
export interface PendingApproval { approval_id: string; kind: ApprovalKind; summary: string; diff: string | null; command: string | null; image?: string; point?: [number, number] }

export interface ImageModelInfo { name: string; size_bytes: number; online: boolean }
export interface PictureChoices { current: string; now: string | null; choices: { value: string; label: string; detail: string; available: boolean }[] }
export interface UsageTotals { answers: number; messages: number; prompt_tokens: number; output_tokens: number; cached_tokens: number; ms: number; images: number }
export interface UsageSummary {
  today: UsageTotals; week: UsageTotals; month: UsageTotals; year: UsageTotals; all: UsageTotals;
  daily: [string, UsageTotals][]; monthly: [string, UsageTotals][]; yearly: [string, UsageTotals][]; first_day: string | null;
}
export interface BrowserTab { id: number; title: string; url: string }
/** How the browser shows the page: a size (CSS px) and light/dark; empty = normal. */
export interface PageView { width?: number; height?: number; scheme?: "light" | "dark" }
export interface BrowserState { open: boolean; url: string; title: string; loading: boolean; tabs: BrowserTab[]; active: number | null; view: PageView; user_view: PageView }

/** Live state of a chat that is answering (kept per chat, so switching chats loses nothing). */
export interface LiveRun {
  streaming: Message | null;
  toolName: string | null;
  approvals: PendingApproval[];
  usage: { estimated: number; limit: number; model: string; vision: boolean | null } | null;
  notices: string[];
  progress?: string;
  /** The app BHAI is acting in right now (Mac app control), for the "BHAI is controlling …" bar. */
  control?: string;
  error: string | null;
  running: boolean;
}

export interface DraftImage { id: string; url: string; name: string }
export interface DraftFile { id: string; name: string; text: string }

export interface HubModel { id: string; downloads: number; likes: number; gated: boolean }
export interface HubFile { path: string; size: number; sha256: string; save_as: string }
export interface HubChoice { key: string; name: string; note: string | null; files: HubFile[]; size: number; main_size: number }
export interface HubRepo { id: string; choices: HubChoice[]; projectors: HubFile[]; installed: string[]; ram_bytes: number; free_disk_bytes: number | null }
export interface ModelDownload { id: string; file: string; done: number; total: number }
export interface UpdateAvailable { version: string; asset_name: string | null; asset_url: string | null; asset_size: number; page_url: string }
export interface UpdateView { current: string; auto: boolean; status: "idle" | "checking" | "uptodate" | "available" | "downloading" | "ready" | "failed"; available: UpdateAvailable | null; error: string | null }

export interface ChromeState { connected: boolean; browser: string; version: string; url: string }

export interface DirEntry { name: string; path: string; dir: boolean; size: number }
export interface SearchHit { id: string; title: string; project_id: string | null; updated: number; snippet: string }
export interface TaskView {
  id: string;
  chat_id: string;
  command: string;
  title: string;
  cwd: string;
  started_ms: number;
  state: "running" | "exited" | "stopped";
  exit_code: number | null;
  ended_ms: number;
  bytes: number;
}
export type PanelKind = "browser" | "changes" | "files" | "terminal" | "side" | "tasks";

export type MemScope = "global" | "project";
export interface MemoryItem { scope: MemScope; name: string; description: string; kind: string; body: string; updated: number; off: boolean }
export interface SkillItem { scope: MemScope; name: string; description: string; body: string; updated: number; off: boolean }

export interface ServerItem { name: string; host: string; port: number; user: string; key: string | null; note: string }
export interface SshKey { path: string; label: string; public: string | null; bhai: boolean }
/** Settings › Mail: an account as the window sees it (never the password). */
export interface MailAccountView { id: string; name: string; email: string; host: string; port: number; user: string; has_password: boolean }
/** What the window sends to save one: an empty password keeps the stored one (same server and user only). */
export interface MailAccountForm { id: string; name: string; email: string; host: string; port: number; user: string; password: string }
/** Settings › Connectors (MCP): a connector as the window sees it (env / header VALUES never come back). */
export interface McpTool { name: string; title: string; description: string; on: boolean; class: "read" | "write" | "risky" }
export interface McpServer { id: string; name: string; kind: "stdio" | "http"; command: string; args: string[]; url: string; env_keys: string[]; header_keys: string[]; enabled: boolean; source: string; signed_in: boolean; status: string; tools: McpTool[]; log: string[] }
/** Saving one: a value left empty keeps the stored one for that name (same command / address only). */
export interface McpForm { id: string; name: string; kind: "stdio" | "http"; command: string; args: string[]; url: string; env: [string, string][]; headers: [string, string][]; enabled: boolean; source: string }
export interface McpFound { name: string; kind: string; detail: string; scope: string }
/** Plugins: a found plugin (parts unticked until picked) and an installed one. */
export interface PluginPart { id: number; kind: "skill" | "command" | "connector"; name: string; description: string; claude_only: boolean }
export interface PluginFound { name: string; version: string; description: string; author: string; skipped: string[]; parts: PluginPart[] }
export interface PluginInstalled { name: string; version: string; source: string; skills: string[]; connectors: string[]; added: number; scope: MemScope; project: string | null }

/** Claude Code / Codex on this computer (Settings › Other AIs; the model picker lists the signed-in ones). */
export interface AgentModel { id: string; efforts: string[]; default_effort: string }
export interface AgentStatus {
  id: string;
  name: string;
  installed: boolean;
  path: string | null;
  version: string;
  signed_in: boolean;
  method: string;
  expires: number | null;
  models: AgentModel[];
  default_model: string;
  default_effort: string;
  install: string;
  login: string;
  error: string | null;
}
export interface AgentsView { agents: AgentStatus[]; hidden: string[] }
export interface AgentTotals { runs: number; input_tokens: number; output_tokens: number; cached_tokens: number; cost_usd: number; ms: number }
export interface AgentUsage {
  id: string;
  today: AgentTotals;
  week: AgentTotals;
  month: AgentTotals;
  year: AgentTotals;
  all: AgentTotals;
  daily: [string, AgentTotals][];
  limit: { at: number; info: Record<string, unknown> } | null;
}

/**
 * The exit code of a command step that ran and ended with a non-zero code: not a failure of BHAI, shown as a
 * quiet grey "exit N". BHAI's own commands carry it in `meta.exit`; a paid AI's command steps may only have it
 * in the output's first line ("Exit code 2", as Claude Code reports it). Null for anything else (refused,
 * crashed, timed out, could not start: those stay red).
 */
export function exitCodeOf(t: Pick<ToolRecord, "name" | "status" | "output" | "meta">): number | null {
  if (t.status !== "error" || (t.name !== "run_command" && t.name !== "server_run")) return null;
  const m = t.meta?.exit;
  if (typeof m === "number" && Number.isInteger(m) && m !== 0) return m;
  const first = (t.output ?? "").trimStart().split("\n", 1)[0] ?? "";
  const x = /^(?:Error:\s*)?(?:Exit code|exit code|exit status)\s+(-?\d{1,4})\b/.exec(first);
  if (x) {
    const n = Number(x[1]);
    return n !== 0 ? n : null;
  }
  return null;
}

/** Steps that read or write files; their summaries name the file ("Read shots/home.png", "Write a.png, b.png"). */
const FILE_STEP = /^(?:Read|Write|Wrote|Edit|Edited|Created)\s+(.+)$/;
const PICTURE = /\.(?:png|jpe?g|webp|gif)$/i;

/**
 * Picture files a step read or wrote, from its summary (at most 4). Only a hint for the preview: the app checks
 * every path itself (inside the chat's project or scratch folder, real picture bytes).
 */
export function picturePaths(t: Pick<ToolRecord, "name" | "summary" | "status">): string[] {
  if (t.status === "denied" || !["read_file", "write_file", "edit_file"].includes(t.name)) return [];
  const m = FILE_STEP.exec(t.summary.trim());
  if (!m) return [];
  // "Read x.png (lines 1-20)" → "x.png"; several files are listed with ", ".
  const rest = m[1]!.replace(/\s+\(lines [^)]*\)$/, "");
  const parts = PICTURE.test(rest) ? [rest] : [];
  if (!parts.length || rest.includes(", ")) {
    parts.length = 0;
    for (const p of rest.split(", ")) if (PICTURE.test(p.trim())) parts.push(p.trim());
  }
  return [...new Set(parts)].slice(0, 4);
}

/** A skill found by Import… (only its number goes back to BHAI). */
export interface FoundSkill {
  id: number;
  name: string;
  description: string;
  place: string;
  claude_only: boolean;
}

/** A memory (file or file section) found by Import from Claude Code / Codex. */
export interface FoundMemory {
  id: number;
  source: string;
  name: string;
  description: string;
  kind: string;
  chars: number;
  ticked: boolean;
  updated: number;
  private: boolean;
  part_count: number;
}

/** A project's dev server (saved by the user, or from the project's .claude/launch.json). */
export interface DevServer {
  id: string;
  name: string;
  command: string;
  port: number;
  folder: string;
  source: "saved" | "launch.json";
  running: boolean;
  answering: boolean;
  url: string;
  needs_ok: boolean;
  task_id: string | null;
}
export interface DevServerForm { id?: string; name: string; command: string; port: number; folder: string }
