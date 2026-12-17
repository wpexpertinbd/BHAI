import { useCallback, useEffect, useState } from "react";
import { Monitor } from "lucide-react";
import { api, errText } from "../lib/api";
import { isLinux, isMac } from "../lib/platform";

type St = { available: boolean; accessibility: boolean; screen: boolean; os?: string | null; session?: string | null; note?: string | null };

/** The section's title: "Mac app control" on macOS, "App control" on Windows/Linux. */
export const appControlTitle = isMac ? "Mac app control" : "App control";

/** Settings › Mac app control: the two macOS permissions it needs, and where to turn them on.
 *  Windows/Linux (App control): what the helper reports, and on Linux how to switch accessibility on. */
export function MacControlSection() {
  const [st, setSt] = useState<St | null>(null);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(() => {
    setBusy(true);
    setErr("");
    api
      .macControlStatus()
      .then(setSt)
      .catch((e) => setErr(errText(e)))
      .finally(() => setBusy(false));
  }, []);
  useEffect(refresh, [refresh]);

  const open = (which: "accessibility" | "screen") => void api.macControlOpenPane(which).catch((e) => setErr(errText(e)));

  if (st && !st.available) return <p className="muted small">{appControlTitle} is not part of this build.</p>;
  const intro = (
    <p className="muted small">
      In Work mode BHAI's own model can look at another open app and press its buttons, fill its fields and type. The first look at each app in a chat asks you. After that every click, key and piece of typing asks, except in Auto and Bypass, where choosing a tab, list row or table cell, buttons named only like Next, Back, More or Show, scrolling and moving keys (arrows, Tab, Page Down…) run without a card. Every other button, typing, clicks by position and unnamed icons always ask. Browsers and {isMac ? "System Settings" : "system settings"} are look-only, terminals and code editors are never typed into, and password managers, money apps and password fields are never used.
    </p>
  );
  if (!isMac) {
    const wayland = st?.session === "wayland";
    const actions = (
      <div className="mac-actions">
        <button className="btn sm" disabled={busy} onClick={refresh}>
          Refresh
        </button>
      </div>
    );
    return (
      <div className="mac-box">
        {intro}
        <div className="mac-perm">
          <Monitor size={16} aria-hidden />
          <span className="grow min0">
            <b>Reading other apps</b> · {st ? st.accessibility ? <span className="mac-ok">ready</span> : <span className="mac-no">not available</span> : <span className="muted">checking…</span>}
            {st?.note ? <span className="muted small mac-why">{st.note}</span> : null}
          </span>
        </div>
        {isLinux && (
          <>
            <p className="muted small">
              If BHAI cannot read other apps, switch the desktop's accessibility on, then restart the apps BHAI should use:
            </p>
            <pre className="mac-cmd">
              <code>gsettings set org.gnome.desktop.interface toolkit-accessibility true</code>
            </pre>
          </>
        )}
        {isLinux && wayland && (
          <div className="muted small">
            On Wayland:
            <ul>
              <li>Work: reading an app's window, pressing its buttons, filling its text fields.</li>
              <li>Not possible (Wayland does not allow it): typing key by key, pressing keys, clicking by position, scrolling and window pictures. Log in with an "on Xorg" session for those.</li>
            </ul>
          </div>
        )}
        {actions}
        {err && <p className="error small">{err}</p>}
      </div>
    );
  }
  const row = (on: boolean | undefined, name: string, why: string, which: "accessibility" | "screen") => (
    <div className="mac-perm">
      <Monitor size={16} aria-hidden />
      <span className="grow min0">
        <b>{name}</b> · {st ? on ? <span className="mac-ok">granted</span> : <span className="mac-no">not granted</span> : <span className="muted">checking…</span>}
        <span className="muted small mac-why">{why}</span>
      </span>
      <button className="btn sm" onClick={() => open(which)}>
        Open {name}…
      </button>
    </div>
  );
  return (
    <div className="mac-box">
      {intro}
      {row(st?.accessibility, "Accessibility", "Needed to read an app's buttons and fields and to act in it.", "accessibility")}
      {row(st?.screen, "Screen Recording", "Only for window pictures, when the list of buttons is not enough.", "screen")}
      <p className="muted small">In System Settings turn on BHAI in each list. If BHAI is not listed, press + and choose BHAI in Applications. Then press Refresh.</p>
      <div className="mac-actions">
        <button className="btn sm" disabled={busy} onClick={refresh}>
          Refresh
        </button>
      </div>
      {err && <p className="error small">{err}</p>}
    </div>
  );
}
