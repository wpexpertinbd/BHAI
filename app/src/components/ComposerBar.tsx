import { useEffect, useState } from "react";
import { ChevronDown } from "lucide-react";
import { PopMenu, type MenuItem } from "./PopMenu";
import { api } from "../lib/api";
import type { LimitInfo } from "./LimitBar";
import type { AgentStatus, ChatAgent, ChatApi, ConnectionView, ImageModelInfo, LocalModel, ModelInfo } from "../lib/types";

export type Permission = "read" | "plan" | "ask" | "accept" | "auto" | "bypass";

interface Props {
  running: boolean;
  /** Builtin engine: the local model files; external: the server's model ids. */
  builtin: boolean;
  modelId: string;
  localModel: string;
  serverModels: ModelInfo[];
  onModel: (value: string) => void;
  efforts: string[];
  defaultEffort: string | null;
  effort: string | null;
  onEffort: (e: string | null) => void;
  /** null = no menu (picture mode). */
  permission: Permission | null;
  onPermission: (p: Permission) => void;
  used: number | null;
  limit: number;
  canCompact: boolean;
  compacting: boolean;
  onCompact: () => void;
  onModelSettings: () => void;
  onManageModels: () => void;
  /** The installed image model (null = none): picking it makes this chat draw pictures. */
  imageModel: ImageModelInfo | null;
  imageMode: boolean;
  imageSize: string;
  onImage: (on: boolean, size: string) => void;
  /** Claude Code / Codex: installed, signed in and shown (Settings). */
  agents: AgentStatus[];
  /** Subscription limits of the paid AIs, when known. */
  limits?: LimitInfo[];
  /** The other AI answering this chat (null = BHAI's own model). */
  chatAgent: ChatAgent | null;
  /** They work in a folder: only chats in a project can use them. */
  inProject: boolean;
  onAgent: (a: ChatAgent | null) => void;
  /** Saved API connections (the ones switched on are offered) and this chat's choice among them. */
  connections: ConnectionView[];
  chatApi: ChatApi | null;
  onApi: (a: ChatApi | null) => void;
  /** Per provider ("builtin", "claude", "codex", "gemini"): the only models shown; absent = all. */
  pickerOnly: Record<string, string[]>;
  /** The menu was opened: fetch the connections again (they change in Settings). */
  onPickerOpen?: () => void;
}

/** Models an API lists that cannot chat (speech, text to speech, embeddings, guards, images): never offered. Same list as the core's llm::is_chat_model. */
const NOT_CHAT = ["whisper", "tts", "transcribe", "embed", "guard", "moderation", "rerank", "dall-e", "gpt-image", "orpheus", "playai", "imagen", "veo-", "aqa", "native-audio", "grok-2-image", "sora"];
export const isChatModel = (id: string) => !NOT_CHAT.some((w) => id.toLowerCase().includes(w));

/** A provider's models as the picker shows them: all, or only the chosen ones (the one in use always stays). */
export function shownIds(ids: string[], only: string[] | undefined | null, keep?: string): string[] {
  if (!only) return ids;
  return ids.filter((id) => only.includes(id) || id === keep);
}

/** The model an agent uses when the chat names none: the user's own default in that AI, else its first. */
function agentModel(a: AgentStatus | undefined, ca: ChatAgent): string {
  return ca.model || a?.default_model || "";
}

const SIZES: { key: string; label: string; desc: string }[] = [
  { key: "1024x1024", label: "Square", desc: "1024 × 1024" },
  { key: "1344x768", label: "Wide", desc: "1344 × 768" },
  { key: "768x1344", label: "Tall", desc: "768 × 1344" },
  { key: "768x768", label: "Small", desc: "768 × 768 · fastest" },
];

/** "Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS" → "Qwen4 35B": the family and size, as Claude shows "Opus 5.5". */
export function shortModel(name: string): string {
  const base = name.replace(/\.gguf$/i, "").split(/[\\/]/).pop() ?? name;
  const parts = base.split(/[-_ ]+/).filter(Boolean);
  const size = parts.findIndex((p) => /^\d+(\.\d+)?[bm]$/i.test(p));
  const pick = size >= 0 ? parts.slice(0, size + 1) : parts.slice(0, 2);
  return pick.join(" ") || name;
}

/** An API model id as people say it: "claude-opus-5-5" → "Claude Opus 5.5", "openai/gpt-oss-120b" → "GPT OSS 120B",
 *  "gpt-6.2-sol" → "GPT 6.2 Sol", "claude-haiku-4-5-20251001" → "Claude Haiku 4.5". */
export function apiModelName(id: string): string {
  const UPPER = new Set(["gpt", "oss", "ai", "vl", "tts", "api"]);
  const parts = (id.split("/").pop() ?? id).split(/[-_ ]+/).filter((t) => t && !/^\d{8}$/.test(t));
  const out: string[] = [];
  for (const t of parts) {
    const prev = out[out.length - 1];
    // "5" "5" → "5.5": a version written with dashes.
    if (/^\d$/.test(t) && prev && /^\d+$/.test(prev)) {
      out[out.length - 1] = `${prev}.${t}`;
      continue;
    }
    if (/^\d+(\.\d+)?[bmk]$/i.test(t)) out.push(t.toUpperCase());
    else if (UPPER.has(t.toLowerCase())) out.push(t.toUpperCase());
    else out.push(t.charAt(0).toUpperCase() + t.slice(1));
  }
  return out.join(" ") || id;
}

const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
const EFFORT_DESC: Record<string, string> = {
  off: "Answers straight away",
  low: "Quick answers, little thinking",
  medium: "Balanced",
  high: "Thinks it through",
  xhigh: "Thinks longest; slowest",
  max: "Most thinking; uses your limit fastest",
  ultra: "Codex's deepest level; uses your limit fastest",
};

const PERMS: { key: Permission; label: string; desc: string }[] = [
  { key: "read", label: "Read only", desc: "Looks at the project, never changes it" },
  { key: "plan", label: "Plan", desc: "Looks around and writes a plan first; you start the work" },
  { key: "ask", label: "Ask first", desc: "Asks before every edit and command" },
  { key: "accept", label: "Accept edits", desc: "Edits files without asking; commands still ask" },
  { key: "auto", label: "Auto", desc: "Edits, everyday commands, reading websites and plain app clicks run without asking; risky ones (delete, sudo, git push, uploads, database drops, typing in apps…) still ask" },
  { key: "bypass", label: "Bypass permissions", desc: "Runs every edit and command and reads websites without asking, even risky ones" },
];

/** The same six levels in a chat without a project folder: no files to edit or commands to run here. */
const PLAIN_DESC: Record<Permission, string> = {
  read: "Answers only; never uses your apps",
  plan: "Writes a plan first; you start the work",
  ask: "Asks before every website, app action and server command",
  accept: "Same as Ask first here: no project files to edit",
  auto: "Reads websites and makes plain app clicks without asking; typing, sending, deleting and paying still ask",
  bypass: "Reads websites and makes plain app clicks without asking; typing, sending, deleting and paying still ask",
};

/** The chat mode a permission needs: changing it changes the model's tools, so only between answers. */
export function modeOf(p: Permission | null): "chat" | "plan" | "work" {
  return p === "read" ? "chat" : p === "plan" ? "plan" : "work";
}

export function ComposerBar(p: Props) {
  const [local, setLocal] = useState<LocalModel[] | null>(null);
  // Loaded up front, so the button names the model in use even before the menu is opened.
  useEffect(() => {
    if (p.builtin && !p.localModel) api.listLocalModels().then(setLocal).catch(() => setLocal([]));
  }, [p.builtin, p.localModel]);
  // No model chosen in Settings = the first model found (what the engine loads): show and tick that one.
  const activeLocal = p.localModel || local?.[0]?.path || "";
  const chatModel = p.builtin ? (activeLocal ? shortModel(local?.find((m) => m.path === activeLocal)?.name ?? activeLocal) : "No model") : shortModel(p.modelId || "Model");
  const ca = p.chatAgent;
  const agent = ca ? p.agents.find((a) => a.id === ca.id) : undefined;
  const agentName = ca ? (agent?.name ?? ({ claude: "Claude Code", codex: "Codex", gemini: "Gemini" } as Record<string, string>)[ca.id] ?? ca.id) : "";
  const agentModelId = ca ? agentModel(agent, ca) : "";
  // Claude's default model is not named: its levels are the same for every model, so the first one's apply.
  const agentModelInfo = agent?.models.find((m) => m.id === agentModelId) ?? (ca && ca.id !== "codex" ? agent?.models[0] : undefined);
  const capi = ca ? null : p.chatApi;
  const conn = capi ? p.connections.find((c) => c.id === capi.conn) : undefined;
  const apiModel = capi ? capi.model || conn?.default_model || "" : "";
  const current = p.imageMode && p.imageModel ? (p.imageModel.online ? p.imageModel.name : p.imageModel.name.replace(/-/g, " ")) : ca ? agentName : capi ? (apiModel ? apiModelName(apiModel) : conn?.name ?? "Connection") : chatModel;

  const modelItems = (): MenuItem[] => {
    // Leaving picture mode or another AI changes the chat itself: only between answers.
    const leave = () => {
      if (p.imageMode) p.onImage(false, p.imageSize);
      if (ca) p.onAgent(null);
    };
    const localShown = (local ?? []).filter((m) => shownIds([m.path], p.pickerOnly.builtin, activeLocal).length);
    const list: MenuItem[] = p.builtin
      ? localShown.map((m) => ({
          key: m.path,
          label: shortModel(m.name),
          desc: `${m.name} · ${(m.size_bytes / 1e9).toFixed(1)} GB`,
          checked: !p.imageMode && !ca && !capi && m.path === activeLocal,
          // A model change counts from the next message.
          disabled: p.running && (p.imageMode || !!ca || !!capi),
          onPick: () => {
            // set_chat_api(null) also leaves picture mode and the other AI in one step; two calls would race.
            if (capi) p.onApi(null);
            else leave();
            if (m.path !== activeLocal) p.onModel(m.path);
          },
        }))
      : p.serverModels.filter((m) => isChatModel(m.id)).map((m) => ({
          key: m.id,
          label: shortModel(m.id),
          desc: m.id,
          checked: !p.imageMode && !ca && m.id === p.modelId,
          disabled: p.running && (p.imageMode || !!ca),
          onPick: () => {
            leave();
            if (m.id !== p.modelId) p.onModel(m.id);
          },
        }));
    for (const c of p.connections.filter((c) => c.enabled)) {
      const ids = (c.show_all ? c.models : c.shown).filter(isChatModel);
      const usedHere = capi?.conn === c.id ? apiModel : undefined;
      const list2 = ids.length ? ids : [c.default_model];
      for (const id of usedHere && !list2.includes(usedHere) ? [...list2, usedHere] : list2) {
        const isDefault = !id || id === c.default_model;
        list.push({
          key: `__api_${c.id}_${id}`,
          label: id ? apiModelName(id) : c.name,
          desc: `${c.name}${id ? ` · ${id}` : " · its default model"}${isDefault && id ? " (default)" : ""}`,
          checked: !p.imageMode && !ca && capi?.conn === c.id && apiModel === id,
          disabled: p.running,
          // set_chat_api also leaves picture mode and the other AI, in one step (two calls would race for the chat).
          onPick: () => p.onApi({ conn: c.id, model: id === c.default_model ? "" : id }),
        });
      }
    }
    for (const a of p.agents) {
      const used = Math.max(-1, ...(p.limits?.find((l) => l.agent === a.id)?.windows.map((w) => w.used_percent) ?? []));
      list.push({
        key: `__agent_${a.id}`,
        label: used >= 0 ? `${a.name} · ${Math.round(used)}% used${used >= 90 ? " (almost out)" : ""}` : a.name,
        desc: p.inProject
          ? `${a.method ? (a.method.toLowerCase().includes("subscription") || a.method.toLowerCase().includes("key") || a.method.toLowerCase().includes("account") ? a.method : `${a.method} subscription`) : "Your own account"} · ${a.version.replace(/\s*\(.*\)$/, "").replace(/^codex-cli\s+/, "")}`
          : "Works in a project folder: start a chat with Code",
        checked: !p.imageMode && ca?.id === a.id,
        disabled: p.running || !p.inProject,
        onPick: () => {
          if (ca?.id === a.id && !p.imageMode) return;
          p.onAgent({ id: a.id, model: "", effort: null });
        },
      });
    }
    if (p.imageModel) {
      list.push({
        key: "__image",
        label: p.imageModel.online ? `Pictures · ${p.imageModel.name}` : p.imageModel.name.replace(/-/g, " "),
        desc: p.imageModel.online ? "Makes pictures online · uses your API credit (Settings › Pictures)" : `Makes pictures from your text on this computer · ${(p.imageModel.size_bytes / 1e9).toFixed(1)} GB`,
        checked: p.imageMode,
        disabled: p.running && !p.imageMode,
        onPick: () => !p.imageMode && p.onImage(true, p.imageSize),
      });
    }
    if (p.builtin) list.push({ key: "__models", label: "Download or manage models…", onPick: p.onManageModels });
    list.push({ key: "__settings", label: "Model settings…", onPick: p.onModelSettings });
    return list;
  };

  const effortLabel = p.effort ? cap(p.effort) : p.defaultEffort ? cap(p.defaultEffort) : "Default";
  const pct = p.used !== null && p.limit ? Math.min(100, Math.round((p.used / p.limit) * 100)) : null;
  const r = 7;
  const circ = 2 * Math.PI * r;

  return (
    <div className="composer-status">
      <PopMenu
        label="Model"
        title="Change model"
        heading="Model"
        align="right"
        onOpen={() => {
          if (p.builtin) api.listLocalModels().then(setLocal).catch(() => setLocal([]));
          p.onPickerOpen?.();
        }}
        trigger={
<span className="status-strong">{current}</span>
        }
        items={modelItems}
      />
      {p.imageMode && (
        <PopMenu
          label="Picture size"
          title="Picture size"
          heading="Size"
          disabled={p.running}
          align="right"
          trigger={
            <>
              <span className="status-soft">{(SIZES.find((s) => s.key === (p.imageSize || "1024x1024")) ?? SIZES[0]).label}</span>
              <ChevronDown size={13} />
            </>
          }
          items={() => SIZES.map((s) => ({ key: s.key, label: s.label, desc: s.desc, checked: (p.imageSize || "1024x1024") === s.key, onPick: () => p.onImage(true, s.key === "1024x1024" ? "" : s.key) }))}
        />
      )}
      {!p.imageMode && ca && (
        <PopMenu
          label={`${agentName} model`}
          title={`${agentName} model`}
          heading={agentName}
          disabled={p.running}
          align="right"
          trigger={
            <>
              <span className="status-soft">{agentModelId || "Default"}</span>
              <ChevronDown size={13} />
            </>
          }
          items={() => [
            ...(agent?.default_model || ca.id === "claude"
              ? []
              : [{ key: "", label: "Default", desc: `What ${agentName} uses unless told otherwise`, checked: !ca.model, onPick: () => p.onAgent({ ...ca, model: "" }) }]),
            ...(agent?.models ?? []).filter((m) => shownIds([m.id], p.pickerOnly[ca.id], agentModelId).length).map((m) => ({
              key: m.id,
              label: m.id,
              desc: m.id === agent?.default_model ? `Your default in ${agentName}` : undefined,
              checked: m.id === agentModelId,
              onPick: () => {
                const keep = ca.effort && m.efforts.includes(ca.effort) ? ca.effort : null;
                p.onAgent({ ...ca, model: m.id, effort: keep });
              },
            })),
          ]}
        />
      )}
      {!p.imageMode && ca && (agentModelInfo?.efforts.length ?? 0) > 0 && (
        <PopMenu
          label="Thinking level"
          title="Thinking level"
          heading="Thinking"
          disabled={p.running}
          align="right"
          trigger={
            <>
              <span className="status-soft">
                {ca.effort ? cap(ca.effort) : agent?.default_effort ? cap(agent.default_effort) : agentModelInfo?.default_effort ? cap(agentModelInfo.default_effort) : "Default"}
                {ca.id === "claude" && ca.fast ? " · Fast" : ""}
              </span>
              <ChevronDown size={13} />
            </>
          }
          items={() => {
            const def = agent?.default_effort || agentModelInfo?.default_effort || "";
            return [
              { key: "", label: `Default${def ? ` (${cap(def)})` : ""}`, desc: `What ${agentName} uses unless told otherwise`, checked: !ca.effort, onPick: () => p.onAgent({ ...ca, effort: null }) },
              ...(agentModelInfo?.efforts ?? []).map((e) => ({ key: e, label: cap(e), desc: EFFORT_DESC[e], checked: ca.effort === e, onPick: () => p.onAgent({ ...ca, effort: e }) })),
              ...(ca.id === "claude"
                ? [{ key: "__fast", label: "Fast", desc: "Faster answers; uses your limit faster. Needs extra usage switched on in your Claude account.", checked: !!ca.fast, onPick: () => p.onAgent({ ...ca, fast: !ca.fast }) }]
                : []),
            ];
          }}
        />
      )}
      {!p.imageMode && !ca && p.efforts.length > 0 && (
        <PopMenu
          label="Thinking level"
          title="Thinking level"
          heading="Thinking"
          align="right"
          trigger={
            <>
              <span className="status-soft">{effortLabel}</span>
              <ChevronDown size={13} />
            </>
          }
          items={() => [
            { key: "", label: `Default${p.defaultEffort ? ` (${cap(p.defaultEffort)})` : ""}`, desc: "What this model uses unless told otherwise", checked: !p.effort, onPick: () => p.onEffort(null) },
            ...p.efforts.map((e) => ({ key: e, label: cap(e), desc: EFFORT_DESC[e], checked: p.effort === e, onPick: () => p.onEffort(e) })),
          ]}
        />
      )}
      {!p.imageMode && p.permission && (
        <PopMenu
          label="Permissions"
          title={p.inProject ? "What BHAI may do in this project" : "What BHAI may do in this chat"}
          heading="Permissions"
          align="right"
          triggerClass={`pill-btn ${p.permission === "accept" ? "pill-on" : ""}`}
          trigger={<span>{PERMS.find((x) => x.key === p.permission)!.label}</span>}
          items={() =>
            PERMS.map((x, i) => ({
              key: x.key,
              label: x.label,
              // Read only changes which tools the model has: that waits for the answer to end.
              desc: p.running && modeOf(x.key) !== modeOf(p.permission) ? "After this answer" : p.inProject ? x.desc : PLAIN_DESC[x.key],
              kbd: String(i + 1),
              checked: p.permission === x.key,
              disabled: p.running && modeOf(x.key) !== modeOf(p.permission),
              onPick: () => p.onPermission(x.key),
            }))
          }
        />
      )}
      {!p.imageMode && pct !== null && (
        <PopMenu
          label="Context"
          title={`${pct}% of the context in use`}
          heading="Context"
          align="right"
          triggerClass="pill-btn ring-btn"
          trigger={
            <svg width="18" height="18" viewBox="0 0 18 18" className={pct > 90 ? "hot" : pct > 70 ? "warm" : ""}>
              <circle cx="9" cy="9" r={r} className="ring-bg" />
              <circle cx="9" cy="9" r={r} className="ring-fg" strokeDasharray={circ} strokeDashoffset={circ * (1 - pct / 100)} transform="rotate(-90 9 9)" />
            </svg>
          }
          items={() =>
            p.canCompact
              ? [{ key: "compact", label: p.compacting ? "Compacting…" : "Compact now", desc: "Summarise the conversation so far to free up room", disabled: p.running || p.compacting, onPick: p.onCompact }]
              : []
          }
          footer={
            <div className="pop-foot">
              ~{p.used!.toLocaleString()} of {p.limit.toLocaleString()} tokens ({pct}%)
              <div className="pop-bar">
                <div style={{ width: `${pct}%` }} className={pct > 90 ? "hot" : pct > 70 ? "warm" : ""} />
              </div>
            </div>
          }
        />
      )}
    </div>
  );
}
