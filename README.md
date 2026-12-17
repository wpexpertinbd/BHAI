<h1 align="center">BHAI</h1>

<p align="center">
  A free, open-source <b>local AI chat and coding agent</b> for <b>macOS, Windows and Linux</b>.<br>
  The model runs on your own computer — chat with it, or let it read, edit and test a project folder,<br>
  with every step shown and approved. No account, no cloud, no telemetry.
</p>

<p align="center"><i>Built and maintained by <a href="https://www.biswashost.com">BiswasHost</a> 🇧🇩</i></p>

<p align="center">
  <img src="docs/screenshot-main.png" alt="BHAI: chats on the left, the AI asking to approve a code change in the middle, the project's files on the right" width="900">
</p>

---

## 📦 Downloads

Everything is on the [**latest release**](https://github.com/wpexpertinbd/BHAI/releases/latest).

| OS | File | Notes |
|----|------|-------|
| 🍎 **macOS** 13.3+, Apple silicon | `BHAI-x.x.x.pkg` (or `.dmg`) | Not notarised — see [first launch](#-first-launch) |
| 🪟 **Windows** 10/11, x64 (runs on Arm too) | `BHAI-x.x.x-setup.exe` | Installs for your user only, no admin needed |
| 🐧 **Linux** x86_64 / arm64 | `bhai_x.x.x_amd64.deb` / `_arm64.deb`, or `.AppImage` | Ubuntu 22.04+, Debian 12+ or similar |

The GPU is used where there is one: Metal on a Mac, Vulkan on Windows and Linux (no Vulkan driver = the CPU,
slower but it works). A local model needs memory: pick one clearly smaller than your RAM (a 35B "A3B" model
at 3-bit runs well on 24 GB; a 1–4B model runs on almost anything).

Every release file has a `.sig` next to it: BHAI's updater installs only files signed with BiswasHost's key.

## 🚀 First launch

The apps are not signed with Apple or Microsoft certificates, so each system warns once.

**macOS**
1. Double-click **`BHAI-x.x.x.pkg`**. macOS says it can't check it — click **Done**.
2. Open **System Settings › Privacy & Security**, scroll down and click **Open Anyway**.
3. The installer opens; follow it. BHAI starts when it finishes.

**Windows**
1. Your browser may say the file "isn't commonly downloaded" — choose **Keep** (Edge: **⋯ › Keep › Keep anyway**).
2. Run **`BHAI-x.x.x-setup.exe`**. SmartScreen shows "Windows protected your PC" — click **More info › Run anyway**.
3. BHAI installs for your user (no admin prompt) and appears in the Start menu.

**Linux**
- `.deb`: `sudo apt install ./bhai_x.x.x_amd64.deb` (use the `_arm64.deb` on Arm). BHAI appears in your app menu.
- `.AppImage`: `chmod +x BHAI-x.x.x-x86_64.AppImage` and run it. Ubuntu 24.04+ needs `sudo apt install libfuse2t64` first.

You only do this once; updates install from inside BHAI. Voice input asks for the microphone the first time.

## ✨ Features

**Chat and code**
- **Projects are folders.** BHAI sees a compact file tree plus your `AGENTS.md` / `CLAUDE.md`, and can list,
  read and search files — also PDF, Word, Excel, PowerPoint and ZIP files, and text in pictures (Bangla too).
- **Permission modes per chat** — Read only, Plan, Ask first, Accept edits, Auto, Bypass — changeable while
  it works. Every edit shows a diff; every command shows the full command line.
- Readable activity ("Read 3 files, ran 2 commands ›"), a queue for messages sent while it answers,
  stop / regenerate / edit / fork, thinking shown collapsed, a context meter and **auto-compact**.
- Attach screenshots, pictures and files; **@-mention** project files; **voice input** (whisper, on-device,
  English and Bangla); make Word, Excel, PDF or plain files to share.
- **Side panels**: Changes (every file the AI changed, with diffs), Files, your own **Terminal** in the project
  folder, a **Side chat**, **Background tasks**, and **dev servers** per project (start, stop, open in the browser).
- **Memory and skills.** BHAI remembers how you work — global and per project — and shows "Saved to memory"
  with Undo. Skills are reusable instructions in the same SKILL.md format as Claude Code and Codex: import
  yours (or your Claude Code plugins), or export them.
- **Slash commands**: type `/` for the list (`/model`, `/think`, `/perm`, `/compact`, `/remember`, `/image` …).

**Models**
- **llama.cpp** inside the app — no other AI app needed. Download models from Hugging Face inside BHAI
  (resumable, SHA-256 checked) or add a `.gguf` you already have.
- **Auto-tune** per model on your computer, a prompt cache in RAM and on disk so switching chats doesn't
  re-read the history. **Idle = released**: the model unloads after a few idle minutes and on quit.
- **API connections**: OpenAI, Claude API, Gemini, Grok, OpenRouter, DeepSeek, Mistral, Groq, LM Studio,
  Ollama or any OpenAI-compatible server — picked per chat, with a usage tab for each.
- **Claude Code, Codex and Gemini CLI** as the chat model, or ask them for a review with `/claude`,
  `/codex`, `/gemini` — they appear once installed and signed in, and follow the chat's permission mode.
- **Pictures**: `/image a red fox in snow` — on your computer (Z-Image-Turbo) or through an API connection.

**Tools**
- **Browser**: a panel inside BHAI with tabs, that the AI can use (page sizes, light/dark, screenshots) — or
  **BHAI for Chrome**, one tab of your own Chrome. Page text is always treated as untrusted.
- **Internet**: web search and page reading; each new site asks once per chat (or "Allow always").
- **App control**: the AI can look at and use other apps (macOS Accessibility, Windows UI Automation, Linux
  AT-SPI). Typing and anything that may send, delete, pay or confirm always asks, even in Bypass; in Auto and
  Bypass only harmless moves run without a card (tabs, list rows, Next/Back/More buttons, scrolling, arrow keys).
- **Voice-first**: a talk key that works in every app, a floating ask bar, an on-screen pointer, Guide mode,
  instant commands and Esc-twice stop.
- **Mail** (IMAP: Gmail with an app password, your own domain …): list, search, read and write **drafts**.
  BHAI never sends, deletes or moves mail, and reading never marks anything as read.
- **Connectors (MCP)**: online servers (sign-in in your browser) and local ones; anything that sends, posts,
  pays or deletes asks every time.
- **Your servers over SSH**: ask "check disk space on s1". Every command asks first; anything that changes,
  deletes or restarts something asks every time.

**Everywhere**
- Tray / menu-bar app: closing the window keeps BHAI running; quitting stops the model. Starts at login (in the
  menu bar / tray, no window); switch it off in Settings › Start up.
- Usage page (tokens per day, week, month, year), **Backup & restore** to one password-locked file,
  light and dark, works on small windows too.
- **Updates itself** from GitHub Releases, signature-checked — nothing installs without your click.

## 📖 Using BHAI

- **Chat or Code.** *New › Chat* is a plain chat. *New › Open folder* makes a project: the AI can read it, and —
  depending on the permission mode — edit files and run commands in it.
- **Permission modes** (menu under the message box): **Read only** reads; **Plan** reads and writes a plan,
  then *Start building*; **Ask first** asks before every edit and command; **Accept edits** edits freely,
  commands ask; **Auto** runs safe commands too, risky ones (delete, push, sudo, sending data …) ask — and once
  the chat has read outside text (web pages, mail, connectors) every command asks; **Bypass** asks only for the
  always-ask list (browser and app clicks, server changes, sending things).
- **Models**: *Settings › Models* to download or add one; the picker above the message box switches per chat.
  *Settings › API connections* for API keys. Keys stay in BHAI's private files on your computer.
- **Handoff**: with several AIs working on one project, `/handoff` writes a short note of what was done and what
  is next; every AI reads it at the start.
- **Other AIs**: `/claude <task>`, `/codex <task>`, `/gemini <task>` run that CLI in the project, read-only unless
  you allow edits for that run. It uses that AI's own subscription.
- **Pictures**: `/image <description>`; put text you want on the picture in quotes — BHAI writes it with a real
  font (Bangla works), and you can move and restyle it.
- **Skills**: `/name` runs a skill; *Settings › Memory & skills* to import, tick on/off, edit or export.
- **Backup & restore**: *Settings › Backup & restore* — everything except downloaded models, locked with your
  password. Restore applies at the next start.
- **Servers, Mail, Connectors**: each has its own page in Settings. Nothing is sent anywhere until you add it.
- **Voice-first**: hold **⌃⇧Space** (Ctrl+Shift+Space on Windows/Linux) in any app, speak, let go. A small bar
  at the top of the screen shows what BHAI is doing; it works in its own *Voice* chat. Short requests ("scroll
  down", "next tab", "zoom in", "click Save", "type hello", "again") run at once without the model. The pointer
  button in the bar turns on **Guide mode**: BHAI points and explains instead of clicking. Press **Esc twice**
  to stop; touching the mouse or keyboard pauses it. *Settings › Voice-first* for the key, reading answers
  aloud, the pointer and your own notes per app. On Linux the talk key needs an X11 (Xorg) session.

## 🧩 BHAI for Chrome

1. In BHAI: **Settings › AI browser › Your Chrome › Set up Chrome…** (registers BHAI with Chrome, Brave,
   Edge and Chromium).
2. In Chrome: `chrome://extensions` → turn on **Developer mode** → **Load unpacked** → pick the folder BHAI
   shows (on a Mac, press **⇧⌘G** in the picker and paste it).
3. Settings shows **Connected**. Chrome shows its "is debugging this browser" bar while BHAI works; **Cancel**
   stops BHAI until you click the extension icon.

## 🛠 How it works

- `crates/bhai-core` — all logic in Rust: store, path confinement, tools, shell rules, model streaming, the
  agent loop, approvals, engines, downloads, browser, mail and connector rules.
- `crates/bhai-bridge` — `bhai-chrome-bridge`, Chrome's native-messaging host (Chrome ⇄ BHAI's private socket).
- `app/src-tauri` — the Tauri 2 shell: windows, tray, the built-in browser, the Chrome link.
- `app/src` — the React view. `extension/` — BHAI for Chrome (Manifest V3). `tools/` — small helpers
  (picture text, PDF writer, app control on Windows/Linux).

Build: `scripts/build-engine.sh` (engines from pinned sources), then `scripts/release-macos.sh`. Windows and
Linux are built by GitHub Actions (`.github/workflows/release.yml`). Tests: `cargo test -p bhai-core`.

## 🙏 Third-party

llama.cpp, whisper.cpp, stable-diffusion.cpp (MIT) and Tesseract (Apache-2.0) are built unchanged from
pinned sources; their licences ship inside the app. Models are not bundled and keep their own licences.

## 📄 License
MIT — see [`LICENSE`](LICENSE). Not affiliated with any AI company — see [`DISCLAIMER.md`](DISCLAIMER.md).
Security: [`SECURITY.md`](SECURITY.md).

## ☕ Support

This project is free and open-source. If it made your work easier, you can **buy me a coffee** — it
genuinely helps me keep building and maintaining free tools like this. 🙏

- **bKash/Nagad** (Personal · *Send Money*): **`01710378396`**

ধন্যবাদ! / Thank you!

<p align="center">Made with care by <a href="https://www.biswashost.com">BiswasHost</a> 🇧🇩</p>
