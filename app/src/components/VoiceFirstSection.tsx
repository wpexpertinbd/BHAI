import { useEffect, useState } from "react";
import { api, errText, type TalkView } from "../lib/api";
import { isMac } from "../lib/platform";

/** Settings › Voice-first: the talk key, speaking replies, the on-screen pointer and the user's notes per app. */
export function VoiceFirstSection() {
  const [t, setT] = useState<TalkView | null>(null);
  const [key, setKey] = useState("");
  const [err, setErr] = useState("");
  const [saved, setSaved] = useState("");
  const [app, setApp] = useState("");
  const [notes, setNotes] = useState("");

  useEffect(() => {
    void api
      .talkSettings()
      .then((v) => {
        setT(v);
        setKey(v.key);
      })
      .catch((e) => setErr(errText(e)));
  }, []);

  if (!t) return err ? <p className="error small">{err}</p> : <p className="muted small">Loading…</p>;

  const save = async (next: Partial<TalkView>) => {
    setErr("");
    setSaved("");
    const v = { ...t, ...next };
    try {
      const r = await api.setTalkSettings(v.enabled, v.key, v.speak_replies, v.companion);
      setT(r);
      setKey(r.key);
      if (r.problem) setErr(r.problem);
    } catch (e) {
      setErr(errText(e));
    }
  };

  const saveNotes = async (name: string, text: string) => {
    setErr("");
    setSaved("");
    const list = text
      .split("\n")
      .map((l) => l.replace(/^\s*[-•]\s*/, "").trim())
      .filter(Boolean);
    try {
      const r = await api.setAppNotes(name, list);
      setT(r);
      setSaved(list.length ? `Notes for ${name} saved.` : `Notes for ${name} removed.`);
      setApp("");
      setNotes("");
    } catch (e) {
      setErr(errText(e));
    }
  };

  const apps = Object.keys(t.notes);
  return (
    <div className="mac-box">
      <p className="muted small">
        Hold the talk key in any app, speak, and let go: BHAI hears you (on this computer) and works in its own Voice chat, shown in a small bar
        at the top of the screen. Press Esc twice to stop it. Touching the mouse or keyboard pauses it until you stop. Short requests like
        "scroll down", "next tab", "zoom in", "click Save", "type hello" or "again" run at once without the AI model.
      </p>
      <label className="check">
        <input type="checkbox" checked={t.enabled} onChange={(e) => void save({ enabled: e.target.checked })} /> Talk key
      </label>
      <div className="row" style={{ flexWrap: "wrap", alignItems: "center" }}>
        <input
          className="input"
          value={key}
          onChange={(e) => setKey(e.target.value)}
          placeholder="ctrl+shift+space"
          aria-label="Talk key"
          style={{ maxWidth: 220 }}
        />
        <button className="btn sm" disabled={key.trim() === t.key} onClick={() => void save({ key: key.trim() })}>
          Set key
        </button>
        <span className="muted small">Now: {t.label}</span>
      </div>
      <p className="muted small">
        Write it like <code>ctrl+shift+space</code> or <code>{isMac ? "alt+space" : "ctrl+alt+b"}</code>: at least one of ctrl, alt, shift,{" "}
        {isMac ? "cmd" : "super"}, plus a letter, a number, space or F1–F12.
      </p>
      <label className="check">
        <input type="checkbox" checked={t.speak_replies} onChange={(e) => void save({ speak_replies: e.target.checked })} /> Read answers in the bar
        aloud (the computer's own voice, offline)
      </label>
      <label className="check">
        <input type="checkbox" checked={t.companion} onChange={(e) => void save({ companion: e.target.checked })} /> Show a pointer where BHAI is
        about to act (and where it points in Guide mode)
      </label>
      <h4>Notes per app</h4>
      <p className="muted small">
        Your own instructions for one app (for example "Always reply in English" for WhatsApp). BHAI reads them only when it works in that app. They
        never turn approvals off.
      </p>
      {apps.length > 0 && (
        <ul className="small">
          {apps.map((a) => (
            <li key={a}>
              <b>{a}</b>: {t.notes[a].join(" · ")}{" "}
              <button
                className="link-btn"
                onClick={() => {
                  setApp(a);
                  setNotes(t.notes[a].join("\n"));
                }}
              >
                Edit
              </button>
            </li>
          ))}
        </ul>
      )}
      <div style={{ display: "grid", gap: 8 }}>
        <input className="input" value={app} onChange={(e) => setApp(e.target.value)} placeholder="App name, e.g. WhatsApp" aria-label="App name" />
        <textarea
          className="input"
          rows={3}
          value={notes}
          onChange={(e) => setNotes(e.target.value)}
          placeholder="One note per line (empty removes the app's notes)"
          aria-label="Notes"
        />
        <div className="row">
          <button className="btn sm" disabled={!app.trim()} onClick={() => void saveNotes(app.trim(), notes)}>
            Save notes
          </button>
        </div>
      </div>
      {saved && <p className="muted small">{saved}</p>}
      {err && <p className="error small">{err}</p>}
    </div>
  );
}
