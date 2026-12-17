import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Check, Copy, GitFork, Pencil, RotateCcw, Square, Volume2 } from "lucide-react";
import type { Message } from "../lib/types";
import { keys } from "../lib/platform";
import { ago, shownText, speakable } from "../lib/messageText";

// ---- read aloud: one voice for the whole window ----

const canSpeak = typeof window !== "undefined" && "speechSynthesis" in window && typeof SpeechSynthesisUtterance !== "undefined";
let speaking: string | null = null;
const speakSubs = new Set<() => void>();
function setSpeaking(id: string | null) {
  if (speaking === id) return;
  speaking = id;
  speakSubs.forEach((f) => f());
}

/** Stops whatever is being read aloud. */
export function stopSpeaking() {
  if (!canSpeak) return;
  setSpeaking(null);
  window.speechSynthesis.cancel();
}

/** Reads an answer aloud (Markdown cleaned first); the ask bar's "Speak replies". */
export function speakAnswer(id: string, md: string) {
  if (canSpeak) speak(id, speakable(md));
}

function speak(id: string, text: string) {
  // Cancelling fires the old utterance's end/error: those only clear the state when it is still theirs.
  window.speechSynthesis.cancel();
  const u = new SpeechSynthesisUtterance(text);
  if (/[ঀ-৿]/.test(text)) {
    const bn = window.speechSynthesis.getVoices().find((v) => v.lang.toLowerCase().startsWith("bn"));
    if (bn) {
      u.voice = bn;
      u.lang = bn.lang;
    }
  }
  const done = () => {
    if (speaking === id) setSpeaking(null);
  };
  u.onend = done;
  u.onerror = done;
  setSpeaking(id);
  window.speechSynthesis.speak(u);
}

function useSpeaking(id: string): boolean {
  return useSyncExternalStore(
    (f) => {
      speakSubs.add(f);
      return () => speakSubs.delete(f);
    },
    () => speaking === id,
  );
}

// ---- "5 minutes ago": one timer for every row, only while rows are on screen ----

const tickSubs = new Set<() => void>();
let tick = 0;
let timer: number | null = null;
function useMinute(): number {
  return useSyncExternalStore(
    (f) => {
      tickSubs.add(f);
      if (timer === null) {
        timer = window.setInterval(() => {
          tick++;
          tickSubs.forEach((g) => g());
        }, 60_000);
      }
      return () => {
        tickSubs.delete(f);
        if (!tickSubs.size && timer !== null) {
          window.clearInterval(timer);
          timer = null;
        }
      };
    },
    () => tick,
  );
}

function When({ ms }: { ms: number }) {
  useMinute();
  const d = new Date(ms);
  return (
    <time className="msg-when" dateTime={d.toISOString()} title={d.toLocaleString(undefined, { dateStyle: "full", timeStyle: "short" })}>
      {ago(ms, Date.now())}
    </time>
  );
}

function Act({ label, onClick, children, pressed }: { label: string; onClick: () => void; children: React.ReactNode; pressed?: boolean }) {
  return (
    <button type="button" className="msg-act" aria-label={label} title={label} aria-pressed={pressed} onClick={onClick}>
      {children}
    </button>
  );
}

/**
 * The small icon row under a message. The buttons that change the chat (edit, retry, regenerate, fork) are
 * left out by passing no handler — the caller does that while the chat is answering.
 */
export function MessageActions({
  m,
  always,
  onEdit,
  onRetry,
  onRegenerate,
  onFork,
  onError,
}: {
  m: Message;
  /** Shown without hovering (the last message). */
  always: boolean;
  onEdit?: () => void;
  onRetry?: () => void;
  onRegenerate?: () => void;
  onFork?: () => void;
  onError: (e: unknown) => void;
}) {
  const [copied, setCopied] = useState(false);
  const copyTimer = useRef<number | null>(null);
  const isSpeaking = useSpeaking(m.id);
  const id = m.id;
  // Reading stops when this message leaves the screen (another chat opened, the message removed).
  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      if (speaking === id) stopSpeaking();
    },
    [id],
  );
  const text = shownText(m.content);
  const user = m.role === "user";
  return (
    <div className={`msg-actions${user ? " of-user" : ""}${always || isSpeaking ? " always" : ""}`} role="group" aria-label="Message actions">
      {user && onEdit && (
        <Act label="Edit and send again" onClick={onEdit}>
          <Pencil size={15} />
        </Act>
      )}
      {user && onRetry && (
        <Act label="Retry: ask this again" onClick={onRetry}>
          <RotateCcw size={15} />
        </Act>
      )}
      {!!text.trim() && (
        <Act
          label={copied ? "Copied" : "Copy"}
          onClick={() => {
            navigator.clipboard
              .writeText(text)
              .then(() => {
                setCopied(true);
                if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
                copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
              })
              .catch(onError);
          }}
        >
          {copied ? <Check size={15} /> : <Copy size={15} />}
        </Act>
      )}
      {onFork && (
        <Act label="Fork from here: a new chat up to this message" onClick={onFork}>
          <GitFork size={15} />
        </Act>
      )}
      {!user && onRegenerate && (
        <Act label="Regenerate this answer" onClick={onRegenerate}>
          <RotateCcw size={15} />
        </Act>
      )}
      {!user && canSpeak && !!text.trim() && (
        <Act
          label={isSpeaking ? "Stop reading" : "Read aloud"}
          pressed={isSpeaking}
          onClick={() => {
            if (isSpeaking) return stopSpeaking();
            const words = speakable(m.content);
            if (words) speak(m.id, words);
          }}
        >
          {isSpeaking ? <Square size={14} /> : <Volume2 size={15} />}
        </Act>
      )}
      {m.created > 0 && <When ms={m.created} />}
    </div>
  );
}

/** The user's message as a text box: Save & send drops every later message and asks again. */
export function MessageEditor({ initial, onSave, onCancel }: { initial: string; onSave: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState(initial);
  const box = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, []);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight + 2, 320)}px`;
  }, [text]);
  const ok = !!text.trim();
  return (
    <div className="msg-edit">
      <textarea
        ref={box}
        className="input msg-edit-box"
        aria-label="Edit your message"
        value={text}
        rows={2}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Escape") {
            e.preventDefault();
            onCancel();
          } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
            e.preventDefault();
            if (ok) onSave(text);
          }
        }}
      />
      <div className="msg-edit-foot">
        <span className="msg-edit-warn">Later messages in this chat will be removed.</span>
        <button type="button" className="btn sm" onClick={onCancel}>
          Cancel
        </button>
        <button type="button" className="btn sm primary" disabled={!ok} onClick={() => onSave(text)} title={`Save & send (${keys("⌘↵")})`}>
          Save &amp; send
        </button>
      </div>
    </div>
  );
}
