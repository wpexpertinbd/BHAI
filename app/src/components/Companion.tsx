import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";

// The on-screen companion (voice-first, 2026-12-17): a click-through window over the screen that only draws a
// pointer flying to where BHAI is about to act ("act", blue) or is pointing at ("guide", green), with a label.

interface Point { x: number; y: number; label: string; kind: "act" | "guide" | "hide" }

export default function Companion() {
  const [p, setP] = useState<Point | null>(null);
  useEffect(() => {
    document.documentElement.style.background = "transparent";
    document.body.style.background = "transparent";
    const un = listen<Point>("companion", (e) => setP(e.payload.kind === "hide" ? null : e.payload));
    return () => void un.then((f) => f());
  }, []);
  if (!p) return null;
  const color = p.kind === "guide" ? "#1aa37a" : "#0d6efd";
  return (
    <div className="companion" style={{ transform: `translate(${p.x}px, ${p.y}px)` }}>
      <span className="companion-ring" style={{ borderColor: color }} />
      <svg className="companion-arrow" width="26" height="26" viewBox="0 0 24 24" aria-hidden>
        <path d="M3 2l7 19 2.6-7.4L20 11z" fill={color} stroke="#fff" strokeWidth="1.5" strokeLinejoin="round" />
      </svg>
      {p.label && <span className="companion-label" style={{ background: color }}>{p.label}</span>}
    </div>
  );
}
