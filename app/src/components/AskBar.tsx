import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { ExternalLink, Mic, MousePointer2, Send, Square, X } from "lucide-react";
import { api, errText } from "../lib/api";
import { startRecording, type Recorder } from "../lib/voice";
import type { AgentEvent, PendingApproval } from "../lib/types";
import { speakAnswer, stopSpeaking } from "./MessageActions";
import { shownText } from "../lib/messageText";

// The floating ask bar (voice-first, 2026-12-17): hold the talk key in any app → listen → text → the one
// continuing Voice chat (Auto). Shows what BHAI is doing, its approval cards and Stop, without the main window.

type Phase = "idle" | "listening" | "hearing" | "working" | "done" | "error";

const WIDTH = 460;

export default function AskBar() {
  const [phase, setPhase] = useState<Phase>("idle");
  const [heard, setHeard] = useState("");
  const [answer, setAnswer] = useState("");
  const [step, setStep] = useState("");
  const [note, setNote] = useState("");
  const [approvals, setApprovals] = useState<PendingApproval[]>([]);
  const [text, setText] = useState("");
  const [keyLabel, setKeyLabel] = useState("");
  // Guide mode: BHAI only points and explains, never clicks or types (kept on this computer).
  const [guide, setGuide] = useState(() => localStorage.getItem("bhai.guide") === "1");
  const chatId = useRef<string | null>(null);
  const rec = useRef<Recorder | null>(null);
  const holding = useRef(false);
  const box = useRef<HTMLDivElement>(null);
  const hideTimer = useRef<number | undefined>(undefined);
  const hovering = useRef(false);
  // A request is being heard or answered (read by the talk-key listener, which outlives renders).
  const working = useRef(false);
  useEffect(() => {
    working.current = phase === "working" || phase === "hearing";
  }, [phase]);

  // Theme like the main window.
  useEffect(() => {
    void api.getSettings().then((s) => {
      const dark = s.theme === "dark" || (s.theme === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
      document.documentElement.dataset.theme = dark ? "dark" : "light";
    });
    void api.talkSettings().then((t) => setKeyLabel(t.label));
  }, []);

  // The window is as tall as what it shows.
  useLayoutEffect(() => {
    const h = Math.min(520, Math.max(76, Math.ceil(box.current?.getBoundingClientRect().height ?? 120)));
    void getCurrentWindow().setSize(new LogicalSize(WIDTH, h)).catch(() => {});
  });

  const later = useCallback((ms: number) => {
    window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(() => {
      if (!hovering.current) void api.askbarHide();
    }, ms);
  }, []);

  const send = useCallback(
    async (said: string) => {
      const t = said.trim();
      if (!t) {
        setPhase("idle");
        later(1500);
        return;
      }
      window.clearTimeout(hideTimer.current);
      stopSpeaking();
      setHeard(t);
      setAnswer("");
      setStep("");
      setNote("");
      setApprovals([]);
      setPhase("working");
      try {
        const id = await api.voiceChat();
        chatId.current = id;
        // His 2/a: the Voice chat works in Auto (plain clicks free; typing/sending/deleting/paying ask).
        await api.setPermission(id, true, true, false);
        await api.setGuide(id, guide);
        const target = await api.talkTarget();
        const attachments = target ? [{ name: "App in front", text: `When the user spoke, the app in front was ${target.name} (${target.id}). "This", "here" or "it" usually means that app.` }] : [];
        if (guide)
          attachments.push({ name: "Guide mode", text: "Guide mode is on: do not click, type or press anything in other apps. Look at the app, point at the right place with mac_point, and explain in a few short steps what the user should do." });
        let last = "";
        const onEvent = (e: AgentEvent) => {
          switch (e.type) {
            case "content":
              setAnswer((a) => a + e.text);
              break;
            case "message":
              if (e.message.role === "assistant") {
                if (e.message.content) {
                  last = e.message.content;
                  setAnswer(e.message.content);
                }
                if (e.message.tool_calls?.length) setStep("");
              } else if (e.message.role === "tool" && e.message.tool?.summary) {
                setStep(e.message.tool.summary);
              }
              break;
            case "tool_name":
              setStep("Working…");
              break;
            case "progress":
              if (e.text) setStep(e.text);
              break;
            case "notice":
              setNote(e.text);
              break;
            case "approval":
              setApprovals((a) => [...a.filter((x) => x.approval_id !== e.approval_id), e]);
              void getCurrentWindow().show();
              break;
            case "approval_cleared":
              setApprovals((a) => a.filter((x) => x.approval_id !== e.approval_id));
              break;
            case "error":
              setNote(e.text);
              break;
            case "done":
              break;
          }
        };
        await api.sendMessage(id, t, [], attachments, [], onEvent);
        setPhase("done");
        setStep("");
        const s = await api.talkSettings();
        if (s.speak_replies && last) speakAnswer("askbar", last);
        later(12000);
      } catch (e) {
        setNote(errText(e));
        setPhase("error");
      }
    },
    [later, guide],
  );

  // Talk key: down = listen, up = text → send.
  useEffect(() => {
    const onKey = async (down: boolean) => {
      if (down) {
        if (holding.current) return;
        // One request at a time: a press while BHAI works would clear its waiting card and then be refused.
        if (working.current) {
          setNote("BHAI is still working on the last request. Stop it first, or wait.");
          return;
        }
        holding.current = true;
        window.clearTimeout(hideTimer.current);
        stopSpeaking();
        setNote("");
        try {
          rec.current = await startRecording();
          // Let go before the mic opened: stop at once.
          if (!holding.current) {
            const r = rec.current;
            rec.current = null;
            r?.cancel();
            return;
          }
          setPhase("listening");
        } catch (e) {
          holding.current = false;
          setNote(`The microphone could not start: ${errText(e)}`);
          setPhase("error");
        }
        return;
      }
      holding.current = false;
      const r = rec.current;
      rec.current = null;
      if (!r) return;
      setPhase("hearing");
      try {
        const wav = await r.stop();
        const h = await api.transcribe(wav);
        await send(h.text);
      } catch (e) {
        setNote(errText(e));
        setPhase("error");
      }
    };
    const un = listen<{ down: boolean }>("talk-key", (ev) => void onKey(ev.payload.down));
    // A bar created by this very press missed its "down": ask whether the key is still held.
    void un.then(() => api.talkHeld()).then((held) => held && void onKey(true));
    const unE = listen("esc-once", () => setNote("Press Esc again to stop."));
    const unS = listen("stopped-all", () => {
      setNote("Stopped.");
      setApprovals([]);
      setPhase("done");
    });
    return () => {
      void un.then((f) => f());
      void unE.then((f) => f());
      void unS.then((f) => f());
    };
  }, [send]);

  // Esc inside the bar closes it (while nothing runs).
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.key === "Escape" && phase !== "working") void api.askbarHide();
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [phase]);

  const answerCard = async (a: PendingApproval, yes: boolean) => {
    if (!chatId.current) return;
    setApprovals((l) => l.filter((x) => x.approval_id !== a.approval_id));
    await api.answerApproval(chatId.current, a.approval_id, yes ? "allow" : "deny").catch((e) => setNote(errText(e)));
  };

  const status =
    phase === "listening" ? "Listening… let go when you're done" : phase === "hearing" ? "Turning your voice into text…" : phase === "working" ? step || "Thinking…" : "";

  return (
    <div
      ref={box}
      className="askbar"
      onMouseEnter={() => (hovering.current = true)}
      onMouseLeave={() => {
        hovering.current = false;
        if (phase === "done") later(4000);
      }}
    >
      <div className="askbar-row" data-tauri-drag-region>
        <span className={`askbar-dot ${phase}`} aria-hidden>
          <Mic size={14} />
        </span>
        <form
          className="askbar-form"
          onSubmit={(e) => {
            e.preventDefault();
            const t = text;
            setText("");
            void send(t);
          }}
        >
          <input
            className="askbar-input"
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder={phase === "listening" ? "Listening…" : `Ask BHAI${keyLabel ? `, or hold ${keyLabel} and speak` : ""}`}
            disabled={phase === "working"}
            aria-label="Ask BHAI"
          />
          {phase === "working" ? (
            <button type="button" className="askbar-btn danger" title="Stop (Esc twice)" onClick={() => chatId.current && void api.stop(chatId.current)}>
              <Square size={14} />
            </button>
          ) : (
            <button type="submit" className="askbar-btn" title="Send" disabled={!text.trim()}>
              <Send size={14} />
            </button>
          )}
        </form>
        <button
          className={`askbar-btn${guide ? " on" : ""}`}
          title={guide ? "Guide mode is on: BHAI only points and explains" : "Guide mode: BHAI points and explains instead of clicking"}
          aria-pressed={guide}
          onClick={() => {
            const g = !guide;
            setGuide(g);
            localStorage.setItem("bhai.guide", g ? "1" : "0");
          }}
        >
          <MousePointer2 size={14} />
        </button>
        {chatId.current && (
          <button className="askbar-btn" title="Open in BHAI" onClick={() => chatId.current && void api.openChatInMain(chatId.current)}>
            <ExternalLink size={14} />
          </button>
        )}
        <button className="askbar-btn" title="Close" onClick={() => void api.askbarHide()}>
          <X size={14} />
        </button>
      </div>
      {heard && phase !== "listening" && <div className="askbar-heard">“{heard}”</div>}
      {status && <div className="askbar-status">{status}</div>}
      {approvals.map((a) => (
        <div key={a.approval_id} className="askbar-card">
          <div className="askbar-card-text">{a.summary}</div>
          {a.command && <pre className="askbar-card-cmd">{a.command}</pre>}
          <div className="askbar-card-btns">
            <button className="btn" onClick={() => void answerCard(a, false)}>
              Deny
            </button>
            <button className="btn primary" onClick={() => void answerCard(a, true)}>
              Allow
            </button>
          </div>
        </div>
      ))}
      {answer && <div className="askbar-answer">{shownText(answer)}</div>}
      {note && <div className="askbar-note">{note}</div>}
    </div>
  );
}
