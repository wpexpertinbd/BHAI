import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { Download, Folder, FolderOpen, MessageSquare, PanelLeft, PanelLeftOpen, PanelRight } from "lucide-react";
import { ModelsDialog } from "./components/Models";
import { UpdateBanner } from "./components/Updates";
import { UsageDialog, UsageStrip } from "./components/Usage";
import { BrowserPane, type PanelPos } from "./components/BrowserPane";
import { ChangesPanel, FilesPanel, PanelHead, PanelLauncher, TasksPanel, chatChanges, panelForKey } from "./components/Panels";
import { TerminalPanel } from "./components/TerminalPanel";
import { SideChat } from "./components/SideChat";
import { ProjectsPage, SearchDialog } from "./components/Library";
import { MemoryDialog } from "./components/MemoryDialog";
import { ServersDialog } from "./components/ServersDialog";
import { api, errText } from "./lib/api";
import { BUILTIN, PERM_WORDS, memoryName, type SlashCmd } from "./lib/slash";
import { isMac, keys } from "./lib/platform";
import type { AgentEvent, AgentStatus, AppInfo, Chat, ChatAgent, ChatApi, ConnectionView, ImageModelInfo, ChatMeta, LiveRun, MemScope, Message, Mode, ModelInfo, PanelKind, Project, SettingsView } from "./lib/types";
import { Sidebar } from "./components/Sidebar";
import { Splitter } from "./components/Splitter";
import type { LimitInfo } from "./components/LimitBar";
import { ActivityGroup, ApprovalCard, AssistantMessage, FileCard, MemoryNote, StepContext, ToolCard, UserMessage } from "./components/Messages";
import { MessageActions, MessageEditor } from "./components/MessageActions";
import { ImageText } from "./components/ImageText";
import { ControlBar } from "./components/ControlBar";
import { Composer, type Outgoing } from "./components/Composer";
import { RunCodeContext, type RunCode } from "./components/RunCode";
import { QuestionCard } from "./components/QuestionCard";
import { askUserAtEnd, parseQuestions, replyFor } from "./lib/questions";
import { handoffAsk, handoffRewind } from "./lib/handoff";
import { ComposerBar, modeOf, type Permission } from "./components/ComposerBar";
import { Confirm, Modal, MoveChat, Rename, SettingsDialog } from "./components/Dialogs";

/** Must match bhai_core::mac::CONTROL_PROGRESS. */
const CONTROL_PROGRESS = "BHAI is controlling ";
/** "Loading the model…" and "Loading the model with picture support…": progress lines, gone once the model answers. */
const WAITING = "Waiting for the server's rate limit";
const isLoadingNotice = (n: string) => n.startsWith("Loading the model") || n.startsWith(WAITING);
/** The rate-limit line goes away as soon as the retried request answers (same array when there is none). */
const dropWaiting = (notices: string[]) => (notices.some((n) => n.startsWith(WAITING)) ? notices.filter((n) => !n.startsWith(WAITING)) : notices);

const emptyLive = (): LiveRun => ({ streaming: null, toolName: null, approvals: [], usage: null, notices: [], error: null, running: true });

type Dialog =
  | { kind: "settings" }
  | { kind: "usage" }
  | { kind: "models" }
  | { kind: "confirm"; title: string; text: string; action: string; danger?: boolean; onYes: () => void }
  | { kind: "rename"; chat: ChatMeta }
  | { kind: "move"; chat: ChatMeta }
  | { kind: "imagetext"; chatId: string; message: Message }
  | { kind: "image"; url: string }
  | { kind: "search" }
  | { kind: "memory"; tab?: "memory" | "skills" }
  | { kind: "servers" }
  | { kind: "help" }
  | null;

export default function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [imageModel, setImageModel] = useState<ImageModelInfo | null>(null);
  useEffect(() => {
    const load = () => void api.imageModel().then(setImageModel).catch(() => {});
    load();
    // Settings › Pictures changed where pictures are made.
    window.addEventListener("bhai-pictures-changed", load);
    return () => window.removeEventListener("bhai-pictures-changed", load);
  }, []);
  // Claude Code / Codex for the model menu: only the installed, signed-in ones the user did not hide.
  const [agentList, setAgentList] = useState<AgentStatus[]>([]);
  const [limits, setLimits] = useState<LimitInfo[]>([]);
  const refreshAgents = useCallback(() => {
    api
      .agentsStatus()
      .then((v) => setAgentList(v.agents.filter((a) => a.installed && a.signed_in && !v.hidden.includes(a.id))))
      .catch(() => setAgentList([]));
  }, []);
  useEffect(refreshAgents, [refreshAgents]);
  // Sidebar on wide windows: expanded unless the user collapsed it (remembered).
  const [sideCollapsed, setSideCollapsed] = useState(() => localStorage.getItem("bhai.sidebar") === "collapsed");
  // Panel widths (drag the edges), remembered on this computer.
  const savedW = (k: string, d: number) => {
    const n = Number(localStorage.getItem(k));
    return Number.isFinite(n) && n > 0 ? n : d;
  };
  const [sideW, setSideW] = useState(() => savedW("bhai.sideW", 270));
  const [browserW, setBrowserW] = useState(() => savedW("bhai.browserW", 560));
  const [resizing, setResizing] = useState(false);
  const [winW, setWinW] = useState(() => window.innerWidth);
  const [winH, setWinH] = useState(() => window.innerHeight);
  useEffect(() => {
    const on = () => {
      setWinW(window.innerWidth);
      setWinH(window.innerHeight);
    };
    window.addEventListener("resize", on);
    return () => window.removeEventListener("resize", on);
  }, []);
  useEffect(() => localStorage.setItem("bhai.sideW", String(sideW)), [sideW]);
  useEffect(() => localStorage.setItem("bhai.browserW", String(browserW)), [browserW]);
  // Where the side panel sits (browser menu › Move to…), its height at the bottom, and Expand (fills the window).
  const [panelPos, setPanelPos] = useState<PanelPos>(() => {
    const p = localStorage.getItem("bhai.panelPos");
    return p === "left" || p === "bottom" ? p : "right";
  });
  const [browserH, setBrowserH] = useState(() => savedW("bhai.browserH", 360));
  const [expanded, setExpanded] = useState(false);
  const expandedRef = useRef(false);
  expandedRef.current = expanded;
  useEffect(() => localStorage.setItem("bhai.panelPos", panelPos), [panelPos]);
  useEffect(() => localStorage.setItem("bhai.browserH", String(browserH)), [browserH]);
  const toggleSide = () =>
    setSideCollapsed((c) => {
      localStorage.setItem("bhai.sidebar", c ? "expanded" : "collapsed");
      return !c;
    });
  const [settings, setSettings] = useState<SettingsView | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [chats, setChats] = useState<ChatMeta[]>([]);
  const [chat, setChat] = useState<Chat | null>(null);
  const [live, setLive] = useState<Record<string, LiveRun>>({});
  const [models, setModels] = useState<ModelInfo[] | null>(null);
  const [connections, setConnections] = useState<ConnectionView[]>([]);
  const refreshConnections = useCallback(() => {
    api.listConnections().then(setConnections).catch(() => {});
  }, []);
  const [serverErr, setServerErr] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [dialog, setDialog] = useState<Dialog>(null);
  /** The user's message being edited (its id), if any. */
  const [editing, setEditing] = useState<string | null>(null);
  const [drawer, setDrawer] = useState(false);
  // The right side panel: one of the panels, the panel list ("menu"), or hidden.
  const [panel, setPanelRaw] = useState<PanelKind | "menu" | null>(null);
  const setPanel = useCallback((p: PanelKind | "menu" | null) => {
    if (p && p !== "menu") localStorage.setItem("bhai.panel", p);
    setPanelRaw(p);
  }, []);
  // Bumped to remount the terminal panel so it shows a terminal BHAI just opened (e.g. "Sign in…").
  const [termKey, setTermKey] = useState(0);
  const lastPanel = () => (localStorage.getItem("bhai.panel") as PanelKind | null) ?? "menu";
  const browserOpen = panel !== null;
  // The side chat shown in the panel (a chat of its own, kept beside the current one).
  const [side, setSide] = useState<Chat | null>(null);
  /** The Projects page is shown in the main area. */
  const [projectsOpen, setProjectsOpen] = useState(false);
  const sideId = useRef<string | null>(null);
  const [narrow, setNarrow] = useState(window.innerWidth < 760);
  const [perm, setPerm] = useState({ edits: false, commands: false, bypass: false });
  /** Messages typed while a chat was answering, sent one by one when it finishes (per chat). */
  const [queued, setQueued] = useState<Record<string, Outgoing[]>>({});
  const [compacting, setCompacting] = useState(false);
  const currentId = useRef<string | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  const showError = useCallback((m: string) => {
    setToast(m);
    window.setTimeout(() => setToast((t) => (t === m ? null : t)), 6000);
  }, []);

  const refreshChats = useCallback(() => {
    api.listChats().then(setChats).catch((e) => showError(errText(e)));
  }, [showError]);

  const refreshModels = useCallback(() => {
    api
      .listModels()
      .then((m) => {
        setModels(m);
        setServerErr(null);
      })
      .catch((e) => {
        setModels(null);
        setServerErr(errText(e));
      });
  }, []);

  // ---- boot
  useEffect(() => {
    api.appInfo().then(setInfo).catch((e) => showError(errText(e)));
    api.getSettings().then(setSettings).catch((e) => showError(errText(e)));
    api.listProjects().then(setProjects).catch((e) => showError(errText(e)));
    refreshChats();
    refreshModels();
    refreshConnections();
    const t = window.setInterval(refreshModels, 30_000);
    const onResize = () => setNarrow(window.innerWidth < 760);
    window.addEventListener("resize", onResize);
    // Suppress the webview's own context menu except in text fields and selections.
    const onCtx = (e: MouseEvent) => {
      const el = e.target as HTMLElement;
      if (el.closest("input, textarea") || (window.getSelection()?.toString() ?? "") !== "") return;
      e.preventDefault();
    };
    window.addEventListener("contextmenu", onCtx, true);
    return () => {
      window.clearInterval(t);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("contextmenu", onCtx, true);
    };
  }, [refreshChats, refreshModels, showError]);

  // ---- theme (page tokens + native widgets + the OS titlebar)
  useEffect(() => {
    if (!settings) return;
    const apply = () => {
      const dark = settings.theme === "dark" || (settings.theme === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
      document.documentElement.dataset.theme = dark ? "dark" : "light";
    };
    apply();
    void getCurrentWindow()
      .setTheme(settings.theme === "system" ? null : settings.theme)
      .catch(() => {});
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", apply);
    return () => mq.removeEventListener("change", apply);
  }, [settings]);

  // ---- live events
  const patchLive = useCallback((id: string, f: (r: LiveRun) => LiveRun) => {
    setLive((all) => ({ ...all, [id]: f(all[id] ?? emptyLive()) }));
  }, []);

  const handlerFor = useCallback(
    (chatId: string) => (e: AgentEvent) => {
      switch (e.type) {
        case "started":
          // The model is answering, so any "Loading the model…" line is over.
          patchLive(chatId, (r) => ({ ...r, notices: r.notices.filter((n) => !isLoadingNotice(n)), streaming: { id: e.message_id, role: "assistant", content: "", reasoning: "", created: Date.now() }, toolName: null }));
          break;
        case "reasoning":
          patchLive(chatId, (r) => (r.streaming?.id === e.message_id ? { ...r, notices: dropWaiting(r.notices), streaming: { ...r.streaming, reasoning: (r.streaming.reasoning ?? "") + e.text } } : r));
          break;
        case "content":
          patchLive(chatId, (r) => (r.streaming?.id === e.message_id ? { ...r, notices: dropWaiting(r.notices), streaming: { ...r.streaming, content: r.streaming.content + e.text } } : r));
          break;
        case "tool_name":
          patchLive(chatId, (r) => ({ ...r, notices: dropWaiting(r.notices), toolName: e.name }));
          break;
        case "message":
          patchLive(chatId, (r) => (r.streaming?.id === e.message.id ? { ...r, notices: dropWaiting(r.notices), streaming: null, toolName: null } : r));
          if (sideId.current === chatId && e.message.note !== "failed") {
            setSide((c) => {
              if (!c || c.id !== chatId) return c;
              const i = c.messages.findIndex((m) => m.id === e.message.id);
              const messages = i >= 0 ? c.messages.map((m, k) => (k === i ? e.message : m)) : [...c.messages, e.message];
              return { ...c, messages, updated: Date.now() };
            });
          }
          if (currentId.current === chatId && e.message.note !== "failed") {
            setChat((c) => {
              if (!c || c.id !== chatId) return c;
              const i = c.messages.findIndex((m) => m.id === e.message.id);
              const messages = i >= 0 ? c.messages.map((m, k) => (k === i ? e.message : m)) : [...c.messages, e.message];
              return { ...c, messages, updated: Date.now() };
            });
          }
          break;
        case "approval":
          patchLive(chatId, (r) => ({ ...r, approvals: [...r.approvals.filter((a) => a.approval_id !== e.approval_id), { approval_id: e.approval_id, kind: e.kind, summary: e.summary, diff: e.diff, command: e.command, image: e.image, point: e.point }] }));
          break;
        case "approval_cleared":
          patchLive(chatId, (r) => ({ ...r, approvals: r.approvals.filter((a) => a.approval_id !== e.approval_id) }));
          break;
        case "usage":
          patchLive(chatId, (r) => ({ ...r, usage: { estimated: e.estimated, limit: e.limit, model: e.model, vision: e.vision } }));
          break;
        case "notice":
          // Auto-compact is routine: a quiet status line while it runs, not a warning box.
          if (e.text.includes("auto-compact")) patchLive(chatId, (r) => ({ ...r, progress: "Making room: summarising older messages…" }));
          // A second rate-limit wait replaces the first line instead of stacking.
          else if (e.text.startsWith(WAITING)) patchLive(chatId, (r) => ({ ...r, notices: [...dropWaiting(r.notices), e.text] }));
          else patchLive(chatId, (r) => ({ ...r, notices: [...r.notices, e.text] }));
          break;
        case "progress":
          // "BHAI is controlling <app>" starts the control bar; the next progress line (empty) ends it.
          if (e.text.startsWith(CONTROL_PROGRESS)) patchLive(chatId, (r) => ({ ...r, control: e.text.slice(CONTROL_PROGRESS.length) }));
          else patchLive(chatId, (r) => ({ ...r, progress: e.text, control: undefined }));
          break;
        case "compacted":
          // Show the summary divider right away (the chat on disk now has the summary).
          if (currentId.current === chatId) api.getChat(chatId).then((c) => currentId.current === chatId && setChat(c)).catch(() => {});
          // The summary divider in the chat already says it; nothing else to show.
          patchLive(chatId, (r) => ({ ...r, progress: r.progress?.startsWith("Making room") ? undefined : r.progress }));
          break;
        case "error":
          patchLive(chatId, (r) => ({ ...r, error: e.text }));
          break;
        case "done":
          patchLive(chatId, (r) => ({ ...r, running: false, streaming: null, approvals: [], toolName: null, control: undefined, notices: r.notices.filter((n) => !isLoadingNotice(n)) }));
          refreshChats();
          if (sideId.current === chatId) api.getChat(chatId).then((c) => sideId.current === chatId && setSide(c)).catch(() => {});
          if (currentId.current === chatId) {
            api.getChat(chatId).then((c) => currentId.current === chatId && setChat(c)).catch(() => {});
            api.permissionState(chatId).then((p) => currentId.current === chatId && setPerm(p)).catch(() => {});
          }
          break;
      }
    },
    [patchLive, refreshChats],
  );

  // ---- navigation
  const openChat = useCallback(
    async (id: string) => {
      try {
        const c = await api.getChat(id);
        currentId.current = id;
        setChat(c);
        setProjectsOpen(false);
        stick.current = true;
        setDrawer(false);
        api.permissionState(id).then((p) => currentId.current === id && setPerm(p)).catch(() => {});
      } catch (e) {
        showError(errText(e));
      }
    },
    [showError],
  );

  const newChat = useCallback(
    async (projectId: string | null) => {
      try {
        // Plain chats start at the same default permission as Code chats (they have the menu too now).
        const c = await api.newChat(projectId, undefined);
        currentId.current = c.id;
        setChat(c);
        setProjectsOpen(false);
        setDrawer(false);
        setPerm({ edits: false, commands: false, bypass: false });
        refreshChats();
      } catch (e) {
        showError(errText(e));
      }
    },
    [refreshChats, showError],
  );

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      // ⌘. shows or hides the side panel (the browser), as in Claude.
      if ((e.metaKey || e.ctrlKey) && e.key === "." && !e.shiftKey && !e.altKey) {
        e.preventDefault();
        setPanelRaw((o) => (o ? null : lastPanel()));
      }
      // ⇧⌘\ makes the side panel fill the window (and back); Esc also brings it back.
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && (e.key === "\\" || e.key === "|" || e.code === "Backslash")) {
        e.preventDefault();
        setExpanded((x) => !x);
        return;
      }
      if (e.key === "Escape" && expandedRef.current && !document.querySelector(".modal-backdrop")) {
        e.preventDefault();
        setExpanded(false);
        return;
      }
      const pk = panelForKey(e);
      if (pk) {
        e.preventDefault();
        setPanelRaw((o) => {
          if (o === pk) return null;
          localStorage.setItem("bhai.panel", pk);
          return pk;
        });
      }
      // Ctrl+Q quits on Windows and Linux (macOS: ⌘Q in the app menu). Not inside the Terminal panel,
      // where Ctrl+Q belongs to the shell.
      if (!isMac && e.ctrlKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "q"
        && !(e.target instanceof Element && e.target.closest(".xterm"))) {
        e.preventDefault();
        api.quitApp().catch(() => {});
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k" && !e.shiftKey) {
        e.preventDefault();
        setDialog({ kind: "search" });
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "n") {
        e.preventDefault();
        // Like Claude's "+ New": the start screen asks what to start.
        goHome();
      }
      // Esc stops the answer (unless a dialog is open; it closes that instead).
      if (e.key === "Escape" && stopRef.current && !document.querySelector(".modal-backdrop")) {
        e.preventDefault();
        stopRef.current();
      }
    };
    window.addEventListener("keydown", k);
    // "New Chat" in the menu-bar menu.
    const unB = listen("browser-reveal", () => setPanel("browser"));
    const un = listen("tray-new-chat", () => void newChat(null));
    const unU = listen("open-updates", () => setDialog({ kind: "settings" }));
    // The ask bar: "Open in BHAI" and a new Voice chat.
    const unO = listen<string>("open-chat", (e) => void openChat(e.payload));
    const unC = listen("chats-changed", () => refreshChats());
    return () => {
      void unO.then((f) => f());
      void unC.then((f) => f());
      void unU.then((f) => f());
      window.removeEventListener("keydown", k);
      void un.then((f) => f());
      void unB.then((f) => f());
    };
  }, [chat?.project_id, newChat, openChat, refreshChats]);

  /** "+ New": no chat selected, so the start screen shows its chooser. Nothing is created until a pick. */
  function goHome() {
    currentId.current = null;
    setChat(null);
    setProjectsOpen(false);
    setDrawer(false);
  }

  async function addProject() {
    try {
      const p = await api.addProject();
      if (p) {
        setProjects(await api.listProjects());
        await newChat(p.id);
      }
    } catch (e) {
      showError(errText(e));
    }
  }

  // ---- sending
  const run = chat ? live[chat.id] : undefined;
  const running = !!run?.running;
  // Paid AI limits: read when the list of AIs is known and again after each of their answers (free to read).
  const warnedLimit = useRef<Set<string>>(new Set());
  const paidId = chat?.agent?.id;
  useEffect(() => {
    if (running || agentList.length === 0) return;
    let dead = false;
    api
      .agentLimits(true)
      .then((v) => {
        if (dead) return;
        setLimits(v);
        const mine = v.find((l) => l.agent === paidId);
        const used = mine ? Math.max(0, ...mine.windows.map((w) => w.used_percent)) : 0;
        if (mine && used >= 90 && !warnedLimit.current.has(mine.agent)) {
          warnedLimit.current.add(mine.agent);
          showError(`${agentList.find((a) => a.id === mine.agent)?.name ?? "This AI"} has used ${Math.round(used)}% of its limit. See Usage for when it resets.`);
        }
      })
      .catch(() => {});
    return () => {
      dead = true;
    };
  }, [running, agentList, paidId, showError]);
  // Handoff note: after work that changed something, ask once whether to update it (never updated unasked).
  const [handoffSkip, setHandoffSkip] = useState<Record<string, number>>({});
  // Where each chat stood when it was opened: old work never brings the bar back, only work done since.
  const handoffSeen = useRef<Record<string, number>>({});
  // Messages a rewind removed from before those checkpoints: still old work if they come back (no new answer).
  const handoffOld = useRef<Record<string, Set<string>>>({});
  const askHandoff = useMemo(() => {
    if (!chat || !chat.project_id || chat.messages.length === 0) return false;
    if (!(chat.id in handoffSeen.current)) handoffSeen.current[chat.id] = running ? 0 : chat.messages.length;
    if (running) return false;
    // Only changes made since the chat was opened, the last "Not now" or the last handoff update.
    const from = Math.max(handoffSkip[chat.id] ?? -1, handoffSeen.current[chat.id], 0);
    return handoffAsk(chat.messages, from, handoffOld.current[chat.id]);
  }, [chat, running, handoffSkip]);
  /** A rewind made the chat shorter: its checkpoints move back to the cut, or the new answer's work would not count. */
  function handoffRewound(id: string, messages: Message[], at: number) {
    if (!(id in handoffSeen.current)) return;
    const from = Math.max(handoffSkip[id] ?? -1, handoffSeen.current[id], 0);
    const r = handoffRewind(from, messages, at);
    if (r.from === from) return;
    const old = (handoffOld.current[id] ??= new Set());
    r.old.forEach((m) => old.add(m));
    handoffSeen.current[id] = Math.min(handoffSeen.current[id], r.from);
    setHandoffSkip((s) => (id in s && s[id] > r.from ? { ...s, [id]: r.from } : s));
  }
  // The project's own switch: update the handoff note without asking.
  const [handoffAuto, setHandoffAuto] = useState<Record<string, boolean>>({});
  const projId = chat?.project_id ?? null;
  useEffect(() => {
    if (!projId || projId in handoffAuto) return;
    api.handoffAuto(projId).then((on) => setHandoffAuto((a) => ({ ...a, [projId]: on }))).catch(() => {});
  }, [projId, handoffAuto]);
  const handoffSent = useRef("");
  useEffect(() => {
    if (!chat || askHandoff !== "files" || !projId || !handoffAuto[projId]) return;
    // By the last message, not by the count: after a rewind a new answer can end at the same length.
    const key = `${chat.id}:${chat.messages[chat.messages.length - 1]?.id}`;
    if (handoffSent.current === key) return;
    handoffSent.current = key;
    void send({ text: "/handoff", images: [], files: [], mentions: [] });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [askHandoff, chat, projId, handoffAuto]);
  const stopRef = useRef<(() => void) | null>(null);
  stopRef.current = running && chat ? () => void api.stop(chat.id) : null;

  // ---- side chat: one per main chat (remembered), read-only in the same project.
  const NO_CHAT = "0".repeat(32);
  async function newSide(fresh: boolean) {
    const owner = chat?.id ?? NO_CHAT;
    const key = `bhai.side.${owner}`;
    try {
      let c: Chat | null = null;
      const saved = fresh ? null : localStorage.getItem(key);
      if (saved) c = await api.getChat(saved).catch(() => null);
      if (!c) {
        c = await api.newChat(chat?.project_id ?? null, "chat", owner);
        localStorage.setItem(key, c.id);
      }
      // The user may have moved to another chat while this loaded: then this side chat isn't theirs any more.
      if ((currentId.current ?? NO_CHAT) !== owner) return;
      sideId.current = c.id;
      setSide(c);
    } catch (e) {
      showError(errText(e));
    }
  }
  useEffect(() => {
    if (panel !== "side") return;
    void newSide(false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [panel, chat?.id]);

  async function sendSide(o: Outgoing): Promise<boolean> {
    if (!side) return false;
    const id = side.id;
    setLive((all) => ({ ...all, [id]: emptyLive() }));
    try {
      const msg = await api.sendMessage(id, o.text, o.images, o.files, o.mentions, handlerFor(id));
      setSide((c) => (c && c.id === id ? { ...c, messages: [...c.messages, msg], title: c.messages.length ? c.title : msg.content.slice(0, 60) || c.title } : c));
      return true;
    } catch (e) {
      setLive((all) => ({ ...all, [id]: { ...emptyLive(), running: false } }));
      showError(errText(e));
      return false;
    }
  }

  /** ⋯ menu: Pin / Archive (the open chat keeps showing; the list moves it). */
  function flagChat(c: ChatMeta, flags: { pinned?: boolean; archived?: boolean }) {
    api
      .setChatFlags(c.id, flags)
      .then((n) => {
        if (currentId.current === n.id) setChat((old) => (old ? { ...old, pinned: n.pinned, archived: n.archived } : old));
        refreshChats();
        if (flags.archived) setToast(`Archived “${n.title}”. Find it under Archived at the bottom of the list.`);
      })
      .catch((e) => showError(errText(e)));
  }

  /** ⋯ menu › Open as side chat: that chat in the side panel, beside the one open now (remembered for it). */
  async function openAsSide(c: ChatMeta) {
    if (c.id === chat?.id) {
      showError("This chat is already open in the main view.");
      return;
    }
    try {
      const full = await api.getChat(c.id);
      localStorage.setItem(`bhai.side.${chat?.id ?? NO_CHAT}`, full.id);
      sideId.current = full.id;
      setSide(full);
      setDrawer(false);
      setPanel("side");
    } catch (e) {
      showError(errText(e));
    }
  }

  /** Send in a forked chat: copy this conversation into a new chat, open it, send there. */
  async function sendFork(o: Outgoing): Promise<boolean> {
    if (!chat) return false;
    try {
      const f = await api.forkChat(chat.id);
      currentId.current = f.id;
      setChat(f);
      refreshChats();
      const id = f.id;
      setLive((all) => ({ ...all, [id]: emptyLive() }));
      const msg = await api.sendMessage(id, o.text, o.images, o.files, o.mentions, handlerFor(id));
      setChat((c) => (c && c.id === id ? { ...c, messages: [...c.messages, msg] } : c));
      return true;
    } catch (e) {
      showError(errText(e));
      return false;
    }
  }

  async function send(o: Outgoing): Promise<boolean> {
    if (!chat) return false;
    const id = chat.id;
    const sw = /^\s*\/handoff\s+(auto|manual)\s*$/i.exec(o.text);
    if (sw) {
      if (!chat.project_id) {
        showError("The handoff note belongs to a project: open this chat in a project folder first.");
        return true;
      }
      const pid = chat.project_id;
      const on = sw[1].toLowerCase() === "auto";
      try {
        const now = await api.handoffAuto(pid, on);
        setHandoffAuto((a) => ({ ...a, [pid]: now }));
        setHandoffSkip((s) => ({ ...s, [id]: chat.messages.length }));
        showError(now ? "Handoff note: updated automatically for this project from now on. /handoff manual turns it off." : "Handoff note: updated only when you ask (/handoff).");
      } catch (e) {
        showError(String(e));
      }
      return true;
    }
    setLive((all) => ({ ...all, [id]: emptyLive() }));
    stick.current = true;
    try {
      const msg = await api.sendMessage(id, o.text, o.images, o.files, o.mentions, handlerFor(id));
      setChat((c) => (c && c.id === id ? { ...c, messages: [...c.messages, msg], title: c.messages.length ? c.title : msg.content.slice(0, 60) || c.title } : c));
      refreshChats();
      return true;
    } catch (e) {
      setLive((all) => ({ ...all, [id]: { ...emptyLive(), running: false } }));
      showError(errText(e));
      return false;
    }
  }

  // A queued message goes out as soon as its chat is free again (and the chat is open).
  useEffect(() => {
    if (!chat || running) return;
    const next = queued[chat.id]?.[0];
    if (!next) return;
    setQueued((q) => ({ ...q, [chat.id]: (q[chat.id] ?? []).slice(1) }));
    void send(next);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chat?.id, running, queued]);

  /** After a rewind: what approval cards allowed in the chat is forgotten, so the permission menu may show less. */
  function afterRewind(id: string, before: Message[], at: number) {
    handoffRewound(id, before, at);
    if (currentId.current === id) api.permissionState(id).then((p) => currentId.current === id && setPerm(p)).catch(() => {});
  }

  async function regenerate() {
    if (!chat) return;
    const id = chat.id;
    const before = chat.messages;
    setLive((all) => ({ ...all, [id]: emptyLive() }));
    try {
      const c = await api.regenerate(id, handlerFor(id));
      afterRewind(id, before, before.map((m) => m.role).lastIndexOf("user"));
      // The run may already have finished and reloaded a newer copy: never go back to this snapshot.
      setChat((prev) => (prev && prev.id === id && prev.updated > c.updated ? prev : c));
    } catch (e) {
      setLive((all) => ({ ...all, [id]: { ...emptyLive(), running: false } }));
      showError(errText(e));
    }
  }

  /** Back to one of the user's messages: later messages go, `text` (when given) replaces it, and it is asked again. */
  async function rewind(messageId: string, text: string | null, inSide = false) {
    const target = inSide ? side : chat;
    if (!target) return;
    const id = target.id;
    if (text !== null && /^\s*\/handoff\s+(auto|manual)\s*$/i.test(text)) {
      showError("That is a switch, not a message: type it in the message box below instead.");
      return;
    }
    if (!inSide) setEditing(null);
    setLive((all) => ({ ...all, [id]: emptyLive() }));
    if (!inSide) stick.current = true;
    try {
      const c = await api.rewind(id, messageId, text, handlerFor(id));
      afterRewind(id, target.messages, target.messages.findIndex((m) => m.id === messageId));
      // The run may already have finished and reloaded a newer copy: never go back to this snapshot.
      if (inSide) setSide((prev) => (prev && prev.id === id && prev.updated > c.updated ? prev : c));
      else setChat((prev) => (prev && prev.id === id && prev.updated > c.updated ? prev : c));
      refreshChats();
    } catch (e) {
      setLive((all) => ({ ...all, [id]: { ...emptyLive(), running: false } }));
      showError(errText(e));
    }
  }

  /** Fork from here: a new chat with the messages up to and including this one, opened like any fork. */
  function forkFrom(messageId: string, inSide = false) {
    const target = inSide ? side : chat;
    if (!target) return;
    void api
      .forkChat(target.id, messageId)
      .then((f) => {
        refreshChats();
        void openChat(f.id);
      })
      .catch((e) => showError(errText(e)));
  }

  async function saveImage(url: string) {
    try {
      if (await api.saveImage(url)) setToast("Picture saved.");
    } catch (e) {
      showError(errText(e));
    }
  }

  async function setAgent(a: ChatAgent | null) {
    if (!chat) return;
    try {
      const c = await api.setChatAgent(chat.id, a);
      setChat((old) => (old && old.id === c.id ? { ...old, agent: c.agent ?? null, api: c.api ?? null, image_mode: c.image_mode } : old));
    } catch (e) {
      showError(errText(e));
    }
  }

  // Thinking levels of an API chat's model (none = the model has no such option).
  function apiEfforts(a: ChatApi): string[] {
    const c = connections.find((x) => x.id === a.conn);
    return c?.efforts?.[a.model || c.default_model] ?? [];
  }

  async function setApi(a: ChatApi | null) {
    if (!chat) return;
    try {
      const c = await api.setChatApi(chat.id, a);
      setChat((old) => (old && old.id === c.id ? { ...old, api: c.api ?? null, agent: c.agent ?? null, image_mode: c.image_mode } : old));
    } catch (e) {
      showError(errText(e));
    }
  }

  async function setImage(on: boolean, size: string) {
    if (!chat) return;
    try {
      const c = await api.setChatImage(chat.id, on, size);
      setChat((old) => (old && old.id === c.id ? { ...old, image_mode: c.image_mode, image_size: c.image_size } : old));
    } catch (e) {
      showError(errText(e));
    }
  }

  async function setOptions(mode: Mode, effort: string | null) {
    if (!chat) return;
    try {
      const c = await api.setChatOptions(chat.id, mode, effort);
      setChat((old) => (old && old.id === c.id ? { ...old, mode: c.mode, effort: c.effort } : old));
      refreshChats();
    } catch (e) {
      showError(errText(e));
    }
  }

  // `/` commands: the built-in ones that fit this chat, then the user's skills (a skill never hides a built-in).
  const [skillCmds, setSkillCmds] = useState<SlashCmd[]>([]);
  const projForSkills = chat?.project_id ?? null;
  useEffect(() => {
    let off = false;
    const load = async () => {
      // A project skill wins over a global one of the same name.
      const lists = await Promise.all([...(projForSkills ? [api.memoryList("project", projForSkills)] : []), api.memoryList("global", null)]).catch(() => []);
      const seen = new Set(BUILTIN.map((c) => c.name));
      const out: SlashCmd[] = [];
      for (const l of lists)
        for (const s of l.skills)
          if (!s.off && !seen.has(s.name.toLowerCase())) {
            seen.add(s.name.toLowerCase());
            out.push({ name: s.name, desc: s.description || "Skill", kind: "send" });
          }
      if (off) return;
      setSkillCmds(out);
    };
    void load();
    return () => {
      off = true;
    };
  }, [projForSkills, dialog]);
  const slashCmds = useMemo(() => [...BUILTIN.filter((c) => !c.project || !!chat?.project_id), ...skillCmds], [chat?.project_id, skillCmds]);

  /** Opens one of the composer bar's menus (model, thinking, permissions) as if clicked. */
  function openBarMenu(label: string): boolean {
    const b = document.querySelector<HTMLButtonElement>(`.composer-wrap button[aria-label="${label}"]`);
    if (!b) return false;
    b.click();
    return true;
  }

  /** A window command from the composer. Returns whether it was done (the box is then cleared). */
  function runCommand(name: string, arg: string): boolean {
    if (!chat) return false;
    const c = chat;
    switch (name) {
      case "model":
        return openBarMenu("Model") || (showError("No model menu here."), false);
      case "think": {
        const levels = c.api ? apiEfforts(c.api) : activeModel?.efforts ?? [];
        // Claude Code, Codex and Gemini have their own levels: pick there.
        if (!arg || c.agent) return openBarMenu("Thinking level") || (showError("This model has no thinking levels."), false);
        const lv = arg.toLowerCase();
        if (!levels.includes(lv)) {
          showError(levels.length ? `Thinking levels here: ${levels.join(", ")}.` : "This model has no thinking levels.");
          return false;
        }
        api
          .setChatEffort(c.id, lv)
          .then((eff) => setChat((old) => (old && old.id === c.id ? { ...old, effort: eff } : old)))
          .catch((e) => showError(errText(e)));
        return true;
      }
      case "perm": {
        if (!arg) return openBarMenu("Permissions");
        const p = PERM_WORDS[arg.toLowerCase().replace(/[\s_-]/g, "")];
        if (!p) {
          showError("Use /perm read, plan, ask, accept, auto or bypass.");
          return false;
        }
        void setPermission(p);
        return true;
      }
      case "compact":
        if (c.messages.length < 2) {
          showError("Nothing to compact yet.");
          return false;
        }
        void compact();
        return true;
      case "fork":
        if (!c.messages.length) {
          showError("Nothing to fork yet.");
          return false;
        }
        void api
          .forkChat(c.id)
          .then((f) => {
            refreshChats();
            void openChat(f.id);
          })
          .catch((e) => showError(errText(e)));
        return true;
      case "export":
        void api
          .exportChat(c.id)
          .then((ok) => ok && setToast("Chat exported."))
          .catch((e) => showError(errText(e)));
        return true;
      case "remember": {
        if (!arg) {
          showError("Write what to remember, e.g. /remember always use -j 4 for builds");
          return false;
        }
        const scope: MemScope = c.project_id ? "project" : "global";
        const pid = c.project_id ?? null;
        // A save under an existing name replaces it: pick a free name.
        void api
          .memoryList(scope, pid)
          .then((l) => {
            const taken = new Set(l.memories.map((x) => x.name.toLowerCase()));
            const base = memoryName(arg);
            let n = base;
            for (let i = 2; taken.has(n.toLowerCase()); i++) n = `${base}-${i}`;
            return api.memorySave(scope, pid, n, arg.split("\n")[0]!.slice(0, 120), "feedback", arg);
          })
          .then((n) => setToast(`Saved to ${scope === "project" ? "this project's" : "global"} memory as “${n}”.`))
          .catch((e) => showError(errText(e)));
        return true;
      }
      case "memory":
        setDialog({ kind: "memory" });
        return true;
      case "skills":
        setDialog({ kind: "memory", tab: "skills" });
        return true;
      case "usage":
        setDialog({ kind: "usage" });
        return true;
      case "unload":
        void api
          .unloadModel()
          .then((was) => setToast(was ? "Model unloaded: its memory is free." : "No model was loaded."))
          .catch((e) => showError(errText(e)));
        return true;
      case "terminal":
      case "files":
      case "changes":
      case "browser":
        setPanel(name);
        return true;
      case "help":
        setDialog({ kind: "help" });
        return true;
      case "new":
        void newChat(c.project_id ?? null);
        return true;
    }
    return false;
  }

  async function compact() {
    if (!chat) return;
    setCompacting(true);
    try {
      setChat(await api.compactChat(chat.id));
    } catch (e) {
      showError(errText(e));
    } finally {
      setCompacting(false);
    }
  }

  async function setPermission(p: Permission) {
    if (!chat) return;
    try {
      const id = chat.id;
      const apply = async () => {
        // Read only / Plan / the rest change the model's tools: only between answers (the menu says so).
        const mode = modeOf(p);
        if (mode !== chat.mode) {
          if (running) return;
          await setOptions(mode, chat.effort);
        }
        const next = { edits: p === "accept" || p === "auto" || p === "bypass", commands: p === "auto" || p === "bypass", bypass: p === "bypass" };
        // Counts at once, also for a card that is waiting now.
        await api.setPermission(id, next.edits, next.commands, next.bypass);
        if (currentId.current === id) setPerm(next);
      };
      if (p === "bypass" && !perm.bypass) {
        setDialog({
          kind: "confirm",
          title: "Bypass permissions?",
          text: chat.project_id
            ? "In this chat BHAI will run every edit and every command without asking, even risky ones (deleting files, sudo, git push, database drops), and read websites and make plain app clicks without asking. Browser sites, typing in apps and app buttons that send, delete, pay or confirm still ask. Use it only in a project you can restore."
            : "In this chat BHAI will read websites and make plain app clicks without asking. Browser sites, typing in apps and app buttons that send, delete, pay or confirm still ask.",
          action: "Bypass",
          danger: true,
          onYes: () => void apply().catch((e) => showError(errText(e))),
        });
        return;
      }
      await apply();
    } catch (e) {
      showError(errText(e));
    }
  }

  /** "Never ask" on the handoff bar: the bar stops; /handoff still works (Settings turns asking back on). */
  async function neverAskHandoff() {
    if (!settings) return;
    try {
      const { has_api_key: _k, has_brave_key: _b, ...rest } = settings;
      setSettings(await api.saveSettings({ ...rest, api_key: null, brave_key: null, handoff_ask: false }));
      showError("Handoff note: BHAI won't ask any more. Type /handoff or “update handoff” when you want it (Settings › Answers turns asking back on).");
    } catch (e) {
      showError(errText(e));
    }
  }

  async function switchModel(value: string) {
    if (!settings) return;
    try {
      const { has_api_key: _k, has_brave_key: _b, ...rest } = settings;
      const builtin = settings.engine !== "external";
      const saved = await api.saveSettings({ ...rest, api_key: null, brave_key: null, ...(builtin ? { local_model: value } : { model: value }) });
      setSettings(saved);
      refreshModels();
    } catch (e) {
      showError(errText(e));
    }
  }

  // ---- derived
  const project = chat?.project_id ? projects.find((p) => p.id === chat.project_id) ?? null : null;
  const activeModel = useMemo(() => {
    if (!models?.length) return null;
    return models.find((m) => m.id === settings?.model) ?? models[0]!;
  }, [models, settings?.model]);
  const answered = useMemo(() => new Set((chat?.messages ?? []).filter((m) => m.role === "tool" && m.tool_call_id).map((m) => m.tool_call_id!)), [chat?.messages]);
  const usage = run?.usage;
  const ctxLimit = usage?.limit ?? (settings?.context_override || activeModel?.context_length || 0);
  const runningSet = useMemo(() => new Set(Object.entries(live).filter(([, r]) => r.running).map(([k]) => k)), [live]);
  const lastAssistantId = useMemo(() => [...(chat?.messages ?? [])].reverse().find((m) => m.role === "assistant")?.id, [chat?.messages]);

  // "Run" on a shell code block: a new terminal in this chat's project folder (home folder for a plain chat),
  // the command typed into it, and the Terminal panel shown. Only ever called from the user's own click.
  const runProject = useRef<string | null>(null);
  runProject.current = project?.id ?? null;
  const runInTerminal = useCallback(
    (command: string) => {
      void (async () => {
        try {
          const id = await api.termOpen(runProject.current, 80, 24);
          await api.termWrite(id, command.replace(/\r?\n/g, "\r") + "\r");
          setTermKey((k) => k + 1);
          setPanel("terminal");
        } catch (e) {
          showError(errText(e));
        }
      })();
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [setPanel],
  );
  const runCode = useMemo<RunCode>(() => ({ run: runInTerminal, where: project ? `in ${project.name}` : "in your home folder" }), [runInTerminal, project?.name]);

  // Closing multiple-choice questions of the last answer: a card, and a suggested reply for the composer.
  const lastMsg = chat?.messages[chat.messages.length - 1];
  // Typed in the answer ("1. … a) … b)"), or asked with the ask_user tool (that step ends the answer).
  const questions = useMemo(
    () => (running || !lastMsg ? null : lastMsg.role === "assistant" && lastMsg.content ? parseQuestions(lastMsg.content) : lastMsg.role === "tool" ? askUserAtEnd(chat?.messages ?? []) : null),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [running, lastMsg],
  );
  const stepCtx = useMemo(() => (chat ? { chat: chat.id, onImage: (url: string) => setDialog({ kind: "image", url }) } : null), [chat?.id]);
  const [qPicks, setQPicks] = useState<{ id: string; picks: Record<number, string> }>({ id: "", picks: {} });
  const picks = lastMsg && qPicks.id === lastMsg.id ? qPicks.picks : {};
  const suggestion = questions ? replyFor(questions.questions, picks) : null;
  /** Messages with each run of tool steps folded into one readable activity line (silent "calling tools" turns fold in too). */
  const items = useMemo(() => {
    type Item = { kind: "msg"; m: Message; i: number } | { kind: "group"; tools: Message[]; thoughts: string; i: number; key: string; end: boolean } | { kind: "memory"; m: Message } | { kind: "file"; m: Message };
    const out: Item[] = [];
    const msgs = chat?.messages ?? [];
    let tools: Message[] = [];
    let thoughts = "";
    let silent: { m: Message; i: number }[] = [];
    let start = -1;
    const flush = (end: boolean) => {
      if (tools.length) out.push({ kind: "group", tools, thoughts, i: start, key: tools[0]!.id, end });
      else for (const x of silent) out.push({ kind: "msg", ...x });
      // Memory saves stay visible (with Undo) instead of folding into the steps.
      for (const t of tools) if ((t.tool?.name === "memory_save" || t.tool?.name === "skill_save") && t.tool.status === "ok" && t.tool.meta) out.push({ kind: "memory", m: t });
      for (const t of tools) if (t.tool?.name === "make_file" && t.tool.status === "ok" && t.tool.meta) out.push({ kind: "file", m: t });
      tools = [];
      thoughts = "";
      silent = [];
      start = -1;
    };
    msgs.forEach((m, i) => {
      const isSilent = m.role === "assistant" && !m.content.trim() && !m.images?.length && !m.note && !(running && m.id === lastAssistantId);
      if (m.role === "tool" || isSilent) {
        if (start < 0) start = i;
        if (m.role === "tool") tools.push(m);
        else {
          silent.push({ m, i });
          if (m.reasoning?.trim()) thoughts += (thoughts ? "\n\n" : "") + m.reasoning.trim();
        }
        return;
      }
      flush(false);
      out.push({ kind: "msg", m, i });
    });
    flush(true);
    return out;
  }, [chat?.messages, running, lastAssistantId]);

  // ---- autoscroll (only while the reader is at the bottom)
  useEffect(() => {
    const el = scroller.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [chat?.messages, run?.streaming?.content, run?.streaming?.reasoning, run?.approvals.length, run?.notices.length]);

  const removeProject = (p: Project) =>
    setDialog({
      kind: "confirm",
      title: `Remove ${p.name}?`,
      text: "The project is removed from BHAI's list. Its files are not touched, and its chats stay in your chat list.",
      action: "Remove",
      onYes: () =>
        void api
          .removeProject(p.id)
          .then(() => api.listProjects().then(setProjects))
          .catch((e) => showError(errText(e))),
    });

  const sidebar = (
    <Sidebar
      projects={projects}
      chats={chats.filter((c) => !c.side_of)}
      currentId={chat?.id ?? null}
      running={runningSet}
      serverOk={models === null && !serverErr ? null : !serverErr}
      onOpen={(id) => void openChat(id)}
      onNewChat={(pid) => void newChat(pid)}
      projectsOpen={projectsOpen}
      onNew={goHome}
      onSearch={() => {
        setDrawer(false);
        setDialog({ kind: "search" });
      }}
      onProjects={() => {
        setDrawer(false);
        setProjectsOpen(true);
      }}
      onAddProject={() => void addProject()}
      chatActions={{
        onPin: (c) => flagChat(c, { pinned: !c.pinned }),
        onArchive: (c) => flagChat(c, { archived: !c.archived }),
        onRename: (c) => setDialog({ kind: "rename", chat: c }),
        onMove: (c) => setDialog({ kind: "move", chat: c }),
        onFork: (c) =>
          void api
            .forkChat(c.id)
            .then((f) => {
              refreshChats();
              void openChat(f.id);
            })
            .catch((e) => showError(errText(e))),
        onSide: (c) => void openAsSide(c),
        onExport: (c) =>
          void api
            .exportChat(c.id)
            .then((ok) => ok && setToast("Chat exported."))
            .catch((e) => showError(errText(e))),
        onDelete: (c) =>
          setDialog({
            kind: "confirm",
            title: "Delete this chat?",
            text: `“${c.title}” will be deleted. This cannot be undone. Project files are not touched.`,
            action: "Delete",
            danger: true,
            onYes: () =>
              void api
                .deleteChat(c.id)
                .then(() => {
                  if (currentId.current === c.id) {
                    currentId.current = null;
                    setChat(null);
                  }
                  refreshChats();
                })
                .catch((e) => showError(errText(e))),
          }),
      }}
      onSettings={() => setDialog({ kind: "settings" })}
      onUsage={() => setDialog({ kind: "usage" })}
      onServers={() => {
        setDrawer(false);
        setDialog({ kind: "servers" });
      }}
      onMemory={() => {
        setDrawer(false);
        setDialog({ kind: "memory" });
      }}
      onCollapse={narrow ? undefined : () => toggleSide()}
    />
  );

  const changes = useMemo(() => chatChanges(chat), [chat]);
  const head = (k: PanelKind) => <PanelHead kind={k} onMenu={() => setPanel("menu")} onHide={() => setPanel(null)} />;

  return (
    <div
      className={`app ${narrow ? "narrow" : ""}${!narrow && browserOpen ? ` panel-${panelPos}` : ""}${browserOpen && expanded ? " panel-expanded" : ""}`}
      style={
        {
          // The chat keeps at least 380 px: the panels shrink to fit a smaller window.
          "--side-w": `${Math.min(sideW, Math.max(200, winW - 380 - (browserOpen && panelPos !== "bottom" ? 320 : 0)))}px`,
          "--browser-w": `${Math.min(browserW, Math.max(320, winW - 380 - (sideCollapsed ? 0 : Math.min(sideW, 480))))}px`,
          "--browser-h": `${Math.min(browserH, Math.max(200, winH - 260))}px`,
        } as React.CSSProperties
      }
    >
      {!narrow && !sideCollapsed && (
        <div className="side-wrap">
          {sidebar}
          <Splitter side="left" label="Resize sidebar" width={sideW} min={200} max={Math.min(480, winW - 380 - (browserOpen ? 320 : 0))} reset={270} onChange={setSideW} onDrag={setResizing} />
        </div>
      )}
      {narrow && drawer && (
        <div className="drawer-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setDrawer(false)}>
          <div className="drawer">{sidebar}</div>
        </div>
      )}
      <main className="main">
        <UpdateBanner onOpen={() => setDialog({ kind: "settings" })} />
        {Object.entries(live)
          .filter(([, r]) => r.running && r.control)
          .slice(0, 1)
          .map(([id, r]) => (
            <ControlBar key={id} app={r.control!} onStop={() => void api.stop(id)} />
          ))}
        <header className="topbar">
          {narrow ? (
            <button className="icon-btn" aria-label="Open projects and chats" onClick={() => setDrawer(true)}>
              <PanelLeft size={18} />
            </button>
          ) : (
            sideCollapsed && (
              <button className="icon-btn" aria-label="Show sidebar" title="Show sidebar" aria-expanded={false} onClick={() => toggleSide()}>
                <PanelLeftOpen size={18} />
              </button>
            )
          )}
          {chat ? (
            <>
              <div className="title-block">
                <button className="chat-title-btn" title="Rename" onClick={() => setDialog({ kind: "rename", chat: { id: chat.id, project_id: chat.project_id, title: chat.title, mode: chat.mode, updated: chat.updated } })}>
                  {chat.title}
                </button>
                <span className="muted small with-ico">
                  {project ? (
                    <>
                      <Folder size={13} /> {project.name}
                    </>
                  ) : chat.project_id ? (
                    "project removed"
                  ) : (
                    "no project · plain chat"
                  )}
                </span>
              </div>
            </>
          ) : (
            <div className="title-block" />
          )}
          {!browserOpen && (
          <button
            className="icon-btn topbar-end"
            aria-label="Show side panel"
            aria-pressed={false}
            title={`Show side panel (${keys("⌘.")})`}
            onClick={() => setPanel(lastPanel())}
          >
            <PanelRight size={18} />
          </button>
          )}
        </header>

        {serverErr && (
          <div className="banner">
            <span>{serverErr}</span>
            <button className="btn sm" onClick={refreshModels}>
              Retry
            </button>
            <button className="btn sm" onClick={() => setDialog({ kind: "settings" })}>
              Settings
            </button>
          </div>
        )}

        {projectsOpen ? (
          <ProjectsPage
            projects={projects}
            chats={chats.filter((c) => !c.side_of)}
            onOpen={(id) => void openChat(id)}
            onNewChat={(pid) => void newChat(pid)}
            onAdd={() => void addProject()}
            onRemove={removeProject}
            onRenamed={() => void api.listProjects().then(setProjects)}
            onError={showError}
          />
        ) : !chat ? (
          <div className="welcome">
            <p className="muted">Chat and code with your local model{activeModel ? ` · ${activeModel.id}` : ""}.</p>
            <UsageStrip onOpen={() => setDialog({ kind: "usage" })} />
            {/* "+ New": choose what to start, like Claude's new-session picker. */}
            <div className="start-pick" role="list" aria-label="Start something new">
              <div className="start-pick-label">Start</div>
              <button className="start-row" role="listitem" onClick={() => void newChat(null)}>
                <MessageSquare size={16} />
                <span className="start-name">Chat</span>
                <span className="start-hint">a plain conversation, no folder</span>
              </button>
              {projects.length > 0 && <div className="start-pick-label">Code in a project</div>}
              {[...projects]
                .map((p) => ({ p, last: Math.max(0, ...chats.filter((c) => c.project_id === p.id).map((c) => c.updated)) }))
                .sort((a, b) => b.last - a.last)
                .slice(0, 8)
                .map(({ p }) => (
                  <button key={p.id} className="start-row" role="listitem" onClick={() => void newChat(p.id)} title={p.path}>
                    <Folder size={16} />
                    <span className="start-name">{p.name}</span>
                    <span className="start-hint">{p.path}</span>
                  </button>
                ))}
              <button className="start-row" role="listitem" onClick={() => void addProject()}>
                <FolderOpen size={16} />
                <span className="start-name">Open another folder…</span>
              </button>
            </div>
            {activeModel && (activeModel.context_length ?? 0) > 0 && (activeModel.context_length ?? 0) < 16384 && (
              <p className="warn small welcome-tip">
                Your model runs with a {Math.round((activeModel.context_length ?? 0) / 1024)}K context. Project work needs more room: use 32K or more.
              </p>
            )}
          </div>
        ) : (
          <>
            <RunCodeContext.Provider value={runCode}>
            <div
              className="thread"
              ref={scroller}
              onScroll={(e) => {
                const el = e.currentTarget;
                stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
              }}
            >
              <div className="thread-inner">
                <StepContext.Provider value={stepCtx}>
                {chat.messages.length === 0 && !running && (
                  <div className="empty-chat muted">
                    {project
                      ? chat.mode === "plan"
                        ? "Plan mode: BHAI looks around this project and writes a plan first; you start the work."
                        : chat.mode === "work"
                          ? `Work mode: BHAI can read, edit and run commands in this project. ${
                              perm.bypass
                                ? "Bypass permissions: nothing asks first."
                                : perm.commands
                                  ? "Auto: edits and everyday commands run; risky ones ask you first."
                                  : perm.edits
                                    ? "Edits run; every command asks you first."
                                    : "Every edit and command asks you first."
                            }`
                          : "Read only: BHAI can read this project but not change it."
                      : "Plain chat. Attach screenshots or files with the paperclip, paste, or drag them in."}
                  </div>
                )}
                {items.map((it) => {
                  if (it.kind === "memory") {
                    const meta = it.m.tool!.meta as { scope: "global" | "project"; name: string; project: string | null; stamp?: string | null };
                    const undo = it.m.tool!.name === "skill_save" ? api.skillUndo : api.memoryUndo;
                    return <MemoryNote key={`mem-${it.m.id}`} m={it.m} onUndo={() => undo(meta.scope, meta.project, meta.name, meta.stamp ?? null).catch((e) => { showError(errText(e)); throw e; })} />;
                  }
                  if (it.kind === "file") {
                    return <FileCard key={`file-${it.m.id}`} chat={chat.id} m={it.m} onError={(e) => showError(errText(e))} />;
                  }
                  if (it.kind === "group") {
                    return (
                      <div key={it.key}>
                        {chat.summary && chat.summary.upto === it.i && it.i > 0 && (
                          <div className="divider" title={chat.summary.text}>
                            Earlier messages summarised to save context
                          </div>
                        )}
                        <ActivityGroup tools={it.tools} thoughts={it.thoughts} live={running && it.end && !run?.streaming} />
                      </div>
                    );
                  }
                  const { m, i } = it;
                  const isEditing = m.role === "user" && editing === m.id && !running;
                  // The icon row: under the user's messages and under final answers (not steps, not tool-calling turns).
                  const hasRow = !isEditing && (m.role === "user" || (m.role === "assistant" && (!!m.content.trim() || !!m.images?.length) && !m.tool_calls?.length && !(running && m.id === lastAssistantId)));
                  return (
                  <div key={m.id} className={hasRow ? "msg-item has-actions" : "msg-item"}>
                    {chat.summary && chat.summary.upto === i && i > 0 && (
                      <div className="divider" title={chat.summary.text}>
                        Earlier messages summarised to save context
                      </div>
                    )}
                    {m.role === "user" ? (
                      <UserMessage
                        m={m}
                        onImage={(url) => setDialog({ kind: "image", url })}
                        editor={
                          isEditing ? (
                            <MessageEditor
                              initial={m.content}
                              onCancel={() => setEditing(null)}
                              // Unchanged text = the same as Retry (the old answer returns if no new one arrives).
                              onSave={(text) => void rewind(m.id, text.trim() === m.content.trim() ? null : text)}
                            />
                          ) : undefined
                        }
                      />
                    ) : m.role === "assistant" ? (
                      <AssistantMessage m={m} live={false} answeredCalls={answered} showPending={running && m.id === lastAssistantId && !run?.approvals.length} onImage={(url) => setDialog({ kind: "image", url })} onSaveImage={(url) => void saveImage(url)} onEditText={chat ? (msg) => setDialog({ kind: "imagetext", chatId: chat.id, message: msg }) : undefined} />
                    ) : (
                      <ToolCard m={m} />
                    )}
                    {hasRow && (
                      <MessageActions
                        m={m}
                        always={m.id === lastMsg?.id}
                        onEdit={!running && m.role === "user" ? () => setEditing(m.id) : undefined}
                        onRetry={!running && m.role === "user" ? () => void rewind(m.id, null) : undefined}
                        onFork={!running ? () => forkFrom(m.id) : undefined}
                        onRegenerate={!running && m.role === "assistant" && m.id === lastMsg?.id ? () => void regenerate() : undefined}
                        onError={(e) => showError(errText(e))}
                      />
                    )}
                  </div>
                  );
                })}
                </StepContext.Provider>
                {chat.summary && chat.summary.upto >= chat.messages.length && <div className="divider">Conversation summarised — new messages build on the summary</div>}
                {askHandoff && !(askHandoff === "files" && projId && handoffAuto[projId]) && settings?.handoff_ask !== false && (
                  <div className="handoff-ask" role="group" aria-label="Handoff note">
                    <span className="grow">Things changed in this chat. Update the project's handoff note, so the next AI knows where it stands?</span>
                    <button className="btn" onClick={() => void send({ text: "/handoff", images: [], files: [], mentions: [] })}>Update</button>
                    <button className="btn ghost" title="Update it automatically for this project from now on (/handoff manual turns it off)" onClick={() => void send({ text: "/handoff auto", images: [], files: [], mentions: [] }).then(() => send({ text: "/handoff", images: [], files: [], mentions: [] }))}>Always</button>
                    <button className="btn ghost" onClick={() => setHandoffSkip({ ...handoffSkip, [chat.id]: chat.messages.length })}>Not now</button>
                    <button className="btn ghost" title="Never ask again (Settings › Answers). Type /handoff or “update handoff” when you want it." onClick={() => void neverAskHandoff()}>Never ask</button>
                  </div>
                )}
                {questions && lastMsg && (
                  <QuestionCard
                    parsed={questions}
                    picks={picks}
                    onPick={(n, key) => setQPicks({ id: lastMsg.id, picks: { ...picks, [n]: key } })}
                    onSend={(text) => void send({ text, images: [], files: [], mentions: [] })}
                  />
                )}
                {run?.streaming && <AssistantMessage m={run.streaming as Message} live answeredCalls={answered} showPending={false} />}
                {run?.toolName && (
                  <div className="activity-head live-step">
                    <span className="spinner" aria-hidden />
                    {({ read_file: "Reading a file", list_files: "Looking at the folders", search: "Searching", edit_file: "Editing a file", write_file: "Writing a file", run_command: "Preparing a command", make_image: "Preparing the picture" } as Record<string, string>)[run.toolName] ?? (run.toolName.startsWith("browser_") ? "Using the browser" : "Working")}…
                  </div>
                )}
                {run?.approvals.map((a) => (
                  <ApprovalCard
                    key={a.approval_id}
                    a={a}
                    onAnswer={(d, reason) => {
                      void api
                        .answerApproval(chat.id, a.approval_id, d, reason)
                        .then(() => d === "allow_all" && setPerm((x) => ({ ...x, edits: true })))
                        .catch((e) => showError(errText(e)));
                    }}
                  />
                ))}
                {run?.running && run.progress && (
                  <div className="notice progress-line">
                    <span className="spinner-dot" /> {run.progress}
                  </div>
                )}
                {run?.notices.map((n, i) => (
                  <div key={i} className="notice notice-row">
                    <span className="grow">{n}</span>
                    {n.startsWith("Paused after") && !running && (
                      <button className="btn sm primary" onClick={() => void send({ text: "continue", images: [], files: [], mentions: [] })}>
                        Continue
                      </button>
                    )}
                  </div>
                ))}
                {chat.mode === "plan" && !running && chat.messages.length > 0 && chat.messages[chat.messages.length - 1]!.role === "assistant" && (
                  <div className="plan-go">
                    <span className="small muted grow">Happy with the plan?</span>
                    <button
                      className="btn sm primary"
                      onClick={() =>
                        void (async () => {
                          await setPermission("accept");
                          await send({ text: "The plan is approved. Build it now.", images: [], files: [], mentions: [] });
                        })()
                      }
                    >
                      Start building
                    </button>
                  </div>
                )}
                {run?.error && (
                  <div className="error-card">
                    <strong>Something went wrong.</strong> {run.error}
                    <div>
                      <button className="btn sm" onClick={() => void regenerate()}>
                        Try again
                      </button>
                    </div>
                  </div>
                )}
                {running && chat.messages[chat.messages.length - 1]?.role === "user" && !run?.streaming && <div className="typing pad-l"><span /><span /><span /></div>}
              </div>
            </div>
            </RunCodeContext.Provider>
            <div className="composer-wrap">
              <Composer
                projectId={project?.id ?? null}
                running={running}
                canCapture={!!info?.can_capture}
                visionOff={!chat.agent && activeModel?.vision === false}
                onSend={send}
                onQueue={(o) => setQueued((q) => ({ ...q, [chat.id]: [...(q[chat.id] ?? []), o] }))}
                queued={queued[chat.id] ?? []}
                onUnqueue={(i) => setQueued((q) => ({ ...q, [chat.id]: (q[chat.id] ?? []).filter((_, j) => j !== i) }))}
                onStop={() => void api.stop(chat.id)}
                onError={showError}
                onAddFolder={() => void addProject()}
                focusKey={chat.id}
                takesMentions
                onFork={chat.messages.length ? sendFork : undefined}
                imageMode={!!chat.image_mode && !!imageModel}
                suggestion={suggestion}
                guess={chat.suggest ?? null}
                commands={slashCmds}
                onCommand={runCommand}
              />
              <ComposerBar
                running={running}
                builtin={settings?.engine !== "external"}
                modelId={activeModel?.id ?? settings?.model ?? ""}
                localModel={settings?.local_model ?? ""}
                serverModels={models ?? []}
                onModel={(v) => void switchModel(v)}
                efforts={chat.api ? apiEfforts(chat.api) : activeModel?.efforts ?? []}
                defaultEffort={chat.api ? (apiEfforts(chat.api).includes("medium") ? "medium" : null) : activeModel?.default_effort ?? null}
                effort={chat.api && chat.effort && !apiEfforts(chat.api).includes(chat.effort) ? null : chat.effort}
                onEffort={(e) => {
                  const id = chat.id;
                  // Counts from the next model call, also while answering.
                  api
                    .setChatEffort(id, e)
                    .then((eff) => setChat((old) => (old && old.id === id ? { ...old, effort: eff } : old)))
                    .catch((err) => showError(errText(err)));
                }}
                permission={chat.mode === "chat" ? "read" : chat.mode === "plan" ? "plan" : perm.bypass ? "bypass" : perm.commands ? "auto" : perm.edits ? "accept" : "ask"}
                onPermission={(p) => void setPermission(p)}
                used={usage?.estimated ?? null}
                limit={ctxLimit}
                canCompact={chat.messages.length > 1}
                compacting={compacting}
                onCompact={() => void compact()}
                onModelSettings={() => setDialog({ kind: "settings" })}
                onManageModels={() => setDialog({ kind: "models" })}
                imageModel={imageModel}
                imageMode={!!chat.image_mode && !!imageModel}
                imageSize={chat.image_size ?? ""}
                onImage={(on, size) => void setImage(on, size)}
                agents={agentList}
                limits={limits}
                chatAgent={chat.agent ?? null}
                inProject={!!project}
                onAgent={(a) => void setAgent(a)}
                connections={connections}
                chatApi={chat.api ?? null}
                onApi={(a) => void setApi(a)}
                pickerOnly={settings?.picker_only ?? {}}
                onPickerOpen={refreshConnections}
              />
            </div>
          </>
        )}
      </main>
      {browserOpen && !narrow && !expanded && panelPos !== "bottom" && (
        <Splitter side={panelPos === "left" ? "left" : "right"} label="Resize side panel" width={browserW} min={320} max={Math.max(320, winW - 380 - (sideCollapsed ? 0 : Math.min(sideW, 480)))} reset={560} onChange={setBrowserW} onDrag={setResizing} />
      )}
      {browserOpen && !narrow && !expanded && panelPos === "bottom" && (
        <Splitter side="bottom" label="Resize side panel" width={browserH} min={200} max={Math.max(200, winH - 260)} reset={360} onChange={setBrowserH} onDrag={setResizing} />
      )}
      {panel === "browser" && (
        <BrowserPane
          suspended={!!dialog || drawer || resizing}
          pos={panelPos}
          onPos={(p) => {
            setPanelPos(p);
            setExpanded(false);
          }}
          expanded={expanded}
          onExpand={setExpanded}
          canPlace={!narrow}
          project={project ? { id: project.id, name: project.name } : null}
          onHide={() => setPanel(null)}
          onMenu={() => setPanel("menu")}
          onError={showError}
          onConfirm={(title, text, action, onYes) => setDialog({ kind: "confirm", title, text, action, danger: true, onYes })}
        />
      )}
      {panel === "menu" && <PanelLauncher changes={changes} onPick={(k) => setPanel(k)} onHide={() => setPanel(null)} />}
      {panel === "changes" && <ChangesPanel chat={chat} head={head("changes")} />}
      {panel === "files" && <FilesPanel project={project} head={head("files")} onError={showError} />}
      {panel === "terminal" && <TerminalPanel key={termKey} projectId={project?.id ?? null} head={head("terminal")} onError={showError} />}
      {panel === "tasks" && <TasksPanel head={head("tasks")} chatTitle={(id) => id.startsWith("devserver:") ? `dev server of ${projects.find((p) => `devserver:${p.id}` === id)?.name ?? "a project"}` : chats.find((c) => c.id === id)?.title ?? (chat?.id === id ? chat.title : "a chat")} onError={showError} />}
      {panel === "side" && (
        <SideChat
          head={head("side")}
          chat={side}
          run={side ? live[side.id] : undefined}
          canCapture={!!info?.can_capture}
          visionOff={!side?.agent && activeModel?.vision === false}
          onSend={sendSide}
          onRewind={(mid, text) => void rewind(mid, text, true)}
          onFork={(mid) => forkFrom(mid, true)}
          onStop={() => side && void api.stop(side.id)}
          onAnswer={(aid, d, reason) => side && void api.answerApproval(side.id, aid, d as "allow" | "deny", reason).catch((e) => showError(errText(e)))}
          onNew={() => void newSide(true)}
          onOpenMain={() => {
            if (!side) return;
            const id = side.id;
            const owner = side.side_of;
            api
              .promoteChat(id)
              .then(() => {
                if (owner) localStorage.removeItem(`bhai.side.${owner}`);
                setSide(null);
                sideId.current = null;
                setPanel("menu");
                refreshChats();
                void openChat(id);
              })
              .catch((e) => showError(errText(e)));
          }}
          onError={showError}
          onImage={(url) => setDialog({ kind: "image", url })}
        />
      )}

      {toast && (
        <div className="toast" role="alert" onClick={() => setToast(null)}>
          {toast}
        </div>
      )}

      {dialog?.kind === "settings" && settings && (
        <SettingsDialog
          initial={settings}
          dataDir={info?.data_dir ?? ""}
          version={info?.version ?? ""}
          onSaved={(s) => {
            setSettings(s);
            refreshModels();
          }}
          onClose={() => {
            setDialog(null);
            refreshConnections();
            // Sign-in or "Show in model list" may have changed there.
            refreshAgents();
          }}
          onModels={() => setDialog({ kind: "models" })}
          onAgentInstall={(id) => {
            api
              .agentInstall(id)
              .then(() => {
                setDialog(null);
                setTermKey((k) => k + 1);
                setPanel("terminal");
              })
              .catch((e) => showError(errText(e)));
          }}
          onAgentSignIn={(id) => {
            api
              .agentSignIn(id)
              .then(() => {
                setDialog(null);
                setTermKey((k) => k + 1);
                setPanel("terminal");
              })
              .catch((e) => showError(errText(e)));
          }}
        />
      )}
      {dialog?.kind === "usage" && <UsageDialog onClose={() => setDialog(null)} />}
      {dialog?.kind === "help" && (
        <Modal title="Commands" onClose={() => setDialog(null)}>
          <p className="muted small">Type / in the message box. Commands marked “here” act in the window and send nothing to the AI.</p>
          <div className="slash-help">
            {slashCmds.map((c) => (
              <div key={c.name} className="slash-help-row">
                <code>
                  /{c.name}
                  {c.args ? " " + c.args : ""}
                </code>
                <span className="small">
                  {c.desc}
                  {c.kind === "local" ? <span className="muted"> · here</span> : null}
                </span>
              </div>
            ))}
          </div>
        </Modal>
      )}
      {dialog?.kind === "models" && (
        <ModelsDialog
          activePath={settings?.local_model ?? ""}
          onUse={(path) => void switchModel(path)}
          onChanged={() => {
            void api.getSettings().then(setSettings);
            refreshModels();
          }}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "confirm" && <Confirm {...dialog} onClose={() => setDialog(null)} />}
      {dialog?.kind === "imagetext" && dialog.message.images?.[0] && (
        <ImageText
          url={dialog.message.images[0]}
          initial={dialog.message.overlay ?? null}
          onClose={() => setDialog(null)}
          onSave={(o) => {
            const { chatId, message } = dialog;
            api
              .setImageOverlay(chatId, message.id, o)
              .then((c) => {
                if (currentId.current === c.id) setChat(c);
              })
              .catch((e) => showError(errText(e)));
          }}
        />
      )}
      {dialog?.kind === "move" && (
        <MoveChat
          chat={dialog.chat}
          projects={projects}
          onClose={() => setDialog(null)}
          onMove={(pid) => {
            const id = dialog.chat.id;
            api
              .moveChat(id, pid)
              .then((c) => {
                if (currentId.current === c.id) setChat(c);
                refreshChats();
                const name = pid ? projects.find((p) => p.id === pid)?.name : null;
                setToast(name ? `Moved to ${name}.` : "Moved out of its project (now a plain chat).");
              })
              .catch((e) => showError(errText(e)));
          }}
        />
      )}
      {dialog?.kind === "rename" && (
        <Rename
          initial={dialog.chat.title}
          onClose={() => setDialog(null)}
          onSave={(t) => {
            const meta = dialog.chat;
            void api
              .renameChat(meta.id, t)
              .then((c) => {
                if (currentId.current === c.id) setChat((old) => (old ? { ...old, title: c.title } : old));
                refreshChats();
              })
              .catch((e) => showError(errText(e)));
          }}
        />
      )}
      {dialog?.kind === "memory" && (
        <MemoryDialog
          initialTab={dialog.tab}
          projects={projects}
          initialProject={chat?.project_id && projects.some((p) => p.id === chat.project_id) ? chat.project_id : null}
          onClose={() => setDialog(null)}
          onError={showError}
          onToast={(m) => {
            setToast(m);
            window.setTimeout(() => setToast((t) => (t === m ? null : t)), 6000);
          }}
        />
      )}
      {dialog?.kind === "servers" && <ServersDialog onClose={() => setDialog(null)} />}
      {dialog?.kind === "search" && (
        <SearchDialog
          projects={projects}
          onOpen={(id) => {
            setDialog(null);
            void openChat(id);
          }}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "image" && (
        <Modal title="Image" wide onClose={() => setDialog(null)}>
          <img className="lightbox" src={dialog.url} alt="" />
          <div className="modal-actions">
            <button className="btn primary" onClick={() => void saveImage(dialog.url)}>
              <Download size={16} /> Save…
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
