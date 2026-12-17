// bhai-control: lets BHAI look at and work in ONE other Mac app through the accessibility interface (buttons and
// fields by name first, screen points only as a fallback). One command per run, a JSON object on stdout; a refusal
// or failure is {"error": "..."} with a non-zero exit. Never prompts for a permission, never reads a password field.
//
//   status                                         {"accessibility": bool, "screen": bool}
//   apps                                           {"apps": [{name, bundle_id, pid, frontmost, refused}]}
//   tree  <bundle> [--max N] [--menus]             {app, pid, window{title,frame,id}, snapshot, focus{i,fp}, count, cut, elements[...]}
//   press <bundle> <snapshot> <i> <fp> [--max N] [--menus]       {ok, did, changed}
//   focus <bundle> <snapshot> <i> <fp> [--max N] [--menus]       {ok, did, changed}
//   set   <bundle> <snapshot> <i> <fp> --text-stdin [--max N] [--menus]   {ok, did, changed}
//   type  <bundle> --text-stdin --snapshot S [--max N] [--menus] [--focused <i> <fp>]   {ok, did, typed}
//   key   <bundle> <combo> --snapshot S --focused <i> <fp> [--max N] [--menus]   {ok, did}   combo e.g. cmd+s, return, down
//   click <bundle> <x> <y> --snapshot S --frame x,y,w,h [--max N] [--menus]   {ok, did}   screen points
//   scroll <bundle> <x> <y> <dy>                   {ok, did}       lines, positive = down
//   shot  <bundle> <out.png>                       {ok, file, window_id, frame, width, height, scale}
//
// The snapshot ties an approved action to what the look showed. It has two halves, "<content>-<context>":
// - context: WHICH window and document the look was of (the window's number, title, kind and file, the selected
//   rows and tabs, the words of a sheet, dialog or pop-over). Every action re-walks the window first and is refused
//   ("changed") when the context is not the same: a "Delete" approved for one document never runs on another.
// - content: a hash of every element's fingerprint (role|subrole|label|parent label). Same hash = same numbering.
//   When only the content changed, a press/set finds its element again only if its fingerprint matches exactly ONE
//   element; a click by position needs the content unchanged too, and the window where the picture showed it.
// The keyboard is tied to the look as well (`focus` of tree, --focused): a key is pressed only while the same
// element has the keyboard as in the look (or nothing has it, as in the look), and typed text follows the keyboard
// to another field only through a Tab or Return of the approved text itself.
import Foundation
import AppKit
import ApplicationServices
import Carbon
import CoreGraphics
import ImageIO
import ScreenCaptureKit

// ---------- output ----------

func emit(_ obj: [String: Any], code: Int32) -> Never {
    var data = (try? JSONSerialization.data(withJSONObject: obj, options: [])) ?? Data("{\"error\":\"output\"}".utf8)
    data.append(0x0a)
    FileHandle.standardOutput.write(data)
    exit(code)
}
func done(_ obj: [String: Any]) -> Never { emit(obj, code: 0) }
func fail(_ msg: String) -> Never { emit(["error": msg], code: 1) }

// ---------- refusals (defence in depth: BHAI's own Rust side checks first) ----------

let refusedExact: Set<String> = [
    "com.apple.securityagent", "com.apple.loginwindow", "com.apple.keychainaccess", "com.apple.passwords",
    "com.apple.systemuiserver", "com.apple.dock", "com.apple.controlcenter", "com.apple.notificationcenterui",
    "com.apple.usernotificationcenter", "com.apple.coreservices.uiagent", "com.apple.screensharing",
]
let refusedPrefixes = ["com.biswashost.bhai", "com.agilebits.", "com.1password.", "com.bitwarden.", "com.lastpass.",
                       "com.dashlane.", "org.keepassxc.", "com.keepassium.", "com.keepersecurity.", "me.proton.pass",
                       "com.nordpass.", "in.sinew.enpass", "com.siber.roboform"]
let refusedWords = ["keepass", "1password", "bitwarden", "lastpass", "dashlane", "enpass", "nordpass", "roboform"]
// Readable, never acted on: a model must not grant itself permissions in System Settings.
let readOnlyExact: Set<String> = ["com.apple.systempreferences", "com.apple.settings"]

func refused(_ bundle: String) -> Bool {
    let b = bundle.lowercased()
    return refusedExact.contains(b) || refusedPrefixes.contains { b.hasPrefix($0) } || refusedWords.contains { b.contains($0) }
}

// ---------- app lookup ----------

func findApp(_ bundle: String) -> NSRunningApplication {
    if bundle.isEmpty || refused(bundle) { fail("refused") }
    let apps = NSRunningApplication.runningApplications(withBundleIdentifier: bundle).filter { $0.activationPolicy == .regular && !$0.isTerminated }
    guard let app = apps.first else { fail("not running: \(bundle)") }
    return app
}

func needAX() {
    if !AXIsProcessTrusted() { fail("no accessibility permission") }
}

func appElement(_ pid: pid_t) -> AXUIElement {
    let el = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(el, 1.5)
    return el
}

// ---------- AX reading ----------

func attr(_ el: AXUIElement, _ name: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(el, name as CFString, &v) == .success ? v : nil
}
func str(_ el: AXUIElement, _ name: String) -> String? {
    guard let s = attr(el, name) as? String else { return nil }
    let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
    return t.isEmpty ? nil : t
}
func flag(_ el: AXUIElement, _ name: String) -> Bool? { (attr(el, name) as? NSNumber)?.boolValue }
func elems(_ el: AXUIElement, _ name: String) -> [AXUIElement] { (attr(el, name) as? [AXUIElement]) ?? [] }
func elemAttr(_ el: AXUIElement, _ name: String) -> AXUIElement? {
    guard let v = attr(el, name), CFGetTypeID(v) == AXUIElementGetTypeID() else { return nil }
    return (v as! AXUIElement)
}
func pidOf(_ el: AXUIElement) -> pid_t {
    var p: pid_t = 0
    return AXUIElementGetPid(el, &p) == .success ? p : -1
}
func frameOf(_ el: AXUIElement) -> CGRect? {
    guard let p = attr(el, kAXPositionAttribute), let s = attr(el, kAXSizeAttribute),
          CFGetTypeID(p) == AXValueGetTypeID(), CFGetTypeID(s) == AXValueGetTypeID() else { return nil }
    var pt = CGPoint.zero, sz = CGSize.zero
    guard AXValueGetValue(p as! AXValue, .cgPoint, &pt), AXValueGetValue(s as! AXValue, .cgSize, &sz) else { return nil }
    return CGRect(origin: pt, size: sz)
}
func cut(_ s: String, _ n: Int) -> String { s.count > n ? String(s.prefix(n)) + "…" : s }

func isSecure(role: String, subrole: String) -> Bool { role == "AXSecureTextField" || subrole == "AXSecureTextField" }

// Roles worth showing. Rows/cells only with a name; static text only with text.
let actionRoles: Set<String> = ["AXButton", "AXLink", "AXTextField", "AXTextArea", "AXSecureTextField", "AXCheckBox",
                                "AXRadioButton", "AXPopUpButton", "AXMenuButton", "AXComboBox", "AXDisclosureTriangle",
                                "AXSlider", "AXIncrementor", "AXMenuItem", "AXMenuBarItem", "AXColorWell", "AXTab"]
// Children of these are never interesting on their own (a button's label text, a pop-up's closed menu).
let leafRoles: Set<String> = ["AXButton", "AXLink", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton",
                              "AXComboBox", "AXStaticText", "AXTextField", "AXTextArea", "AXSecureTextField", "AXSlider",
                              "AXIncrementor", "AXDisclosureTriangle", "AXColorWell", "AXImage"]

// A name for an element: title, description, linked title element, placeholder, help, then (for controls without
// any) the first text or image description a level or two down. A table row is named by its cells, joined.
func label(_ el: AXUIElement, role: String) -> String {
    if role == "AXStaticText" { return str(el, kAXValueAttribute) ?? str(el, kAXDescriptionAttribute) ?? "" }
    if let t = str(el, kAXTitleAttribute) ?? str(el, kAXDescriptionAttribute) { return t }
    if let te = elemAttr(el, kAXTitleUIElementAttribute), let t = str(te, kAXValueAttribute) ?? str(te, kAXTitleAttribute) { return t }
    if role == "AXRow" {
        let kids = elems(el, kAXChildrenAttribute)
        let cells = kids.prefix(8).filter { (str($0, kAXRoleAttribute) ?? "") == "AXCell" }.compactMap { cellText($0) }
        if !cells.isEmpty { return cut(cells.joined(separator: " — "), 200) }
    }
    if let t = str(el, kAXPlaceholderValueAttribute) ?? str(el, kAXHelpAttribute) { return t }
    if actionRoles.contains(role) || role == "AXRow" || role == "AXCell" {
        for c in elems(el, kAXChildrenAttribute).prefix(8) {
            if let t = cellText(c) { return t }
            for g in elems(c, kAXChildrenAttribute).prefix(4) where (str(g, kAXRoleAttribute) ?? "") == "AXStaticText" {
                if let t = str(g, kAXValueAttribute) { return t }
            }
        }
    }
    return ""
}

// The text an element shows: its own text, or that of a direct child (text, name field, picture description).
// A password field's value is never read.
func cellText(_ el: AXUIElement) -> String? {
    func own(_ e: AXUIElement) -> String? {
        let r = str(e, kAXRoleAttribute) ?? ""
        if isSecure(role: r, subrole: str(e, kAXSubroleAttribute) ?? "") { return nil }
        switch r {
        case "AXStaticText", "AXTextField": return str(e, kAXValueAttribute) ?? str(e, kAXTitleAttribute)
        case "AXImage": return str(e, kAXDescriptionAttribute)
        default: return nil
        }
    }
    if let t = own(el) { return t }
    if let t = str(el, kAXTitleAttribute) ?? str(el, kAXDescriptionAttribute) { return t }
    for c in elems(el, kAXChildrenAttribute).prefix(6) { if let t = own(c) { return t } }
    return nil
}

func valueText(_ el: AXUIElement) -> String? {
    guard let v = attr(el, kAXValueAttribute) else { return nil }
    if let s = v as? String { return s.isEmpty ? nil : cut(s, 200) }
    if let n = v as? NSNumber { return n.stringValue }
    return nil
}

struct Found {
    let el: AXUIElement
    let role: String
    let subrole: String
    let title: String
    let value: String?
    let enabled: Bool
    let focused: Bool
    let frame: CGRect
    let secure: Bool
    let fp: String
}

final class Walker {
    let pid: pid_t
    let maxCount: Int
    let deadline = Date().addingTimeInterval(6)
    var found: [Found] = []
    // What the look was "about", beyond the elements: the selected rows and tabs (the open note, message or file)
    // and the words of a sheet, dialog or pop-over (the question its buttons answer). Part of the snapshot's context.
    var context: [String] = []
    var visited = 0
    var truncated = false
    var winFrame = CGRect.null
    init(pid: pid_t, max: Int) { self.pid = pid; self.maxCount = max }

    var full: Bool {
        if found.count >= maxCount || visited >= 30000 || Date() > deadline { truncated = true; return true }
        return false
    }

    func add(_ el: AXUIElement, role: String, subrole: String, title: String, parent: String, frame: CGRect) {
        let secure = isSecure(role: role, subrole: subrole)
        // A password field's value is never read, not even into memory here.
        let value: String? = (secure || role == "AXStaticText" || role == "AXRow" || role == "AXCell" || role == "AXMenuItem"
                              || role == "AXMenuBarItem" || role == "AXButton" || role == "AXLink") ? nil : valueText(el)
        let fp = [role, subrole, cut(title, 120), cut(parent, 60)].joined(separator: "|")
        found.append(Found(el: el, role: role, subrole: subrole, title: cut(title, 200), value: value,
                           enabled: flag(el, kAXEnabledAttribute) ?? true, focused: flag(el, kAXFocusedAttribute) ?? false,
                           frame: frame, secure: secure, fp: fp))
    }

    // `row` = the name of the table row being walked: its cells and texts are already in that name, so only the
    // controls inside it (buttons, check boxes, triangles) are added on their own.
    // `modal` = inside a sheet, dialog or pop-over.
    func walk(_ el: AXUIElement, depth: Int, parent: String, row: String?, modal: Bool = false) {
        if depth > 40 || full { return }
        visited += 1
        if pidOf(el) != pid { return }                       // only this app's own elements
        let role = str(el, kAXRoleAttribute) ?? ""
        if role == "AXScrollBar" || role == "AXImage" { return }       // scrolling is mac_scroll's job
        let subrole = str(el, kAXSubroleAttribute) ?? ""
        let frame = frameOf(el) ?? .zero
        // Off-window content (scrolled away): skip it and everything under it. Zero-size containers still descend.
        if frame.width > 0, frame.height > 0, !winFrame.isNull, !frame.intersects(winFrame.insetBy(dx: -4, dy: -4)) { return }
        if flag(el, "AXHidden") == true { return }
        var title = ""
        var mine = parent
        if actionRoles.contains(role) || role == "AXStaticText" || role == "AXRow" || role == "AXCell" {
            title = label(el, role: role)
            var useful: Bool
            switch role {
            case "AXStaticText": useful = !title.isEmpty && row == nil
            case "AXRow": useful = !title.isEmpty
            case "AXCell": useful = !title.isEmpty && row == nil
            case "AXTextField":
                // A row's own name field (Finder's rename box) repeats the row name.
                useful = !(row != nil && !isSecure(role: role, subrole: subrole) && (cellText(el).map { row!.contains($0) } ?? false))
            default: useful = !(title.isEmpty && (frame.width == 0 || frame.height == 0))
            }
            if useful { add(el, role: role, subrole: subrole, title: title, parent: parent, frame: frame) }
            // Context (see `context`): a selected row is named by its text, or by its place when it has none.
            if role == "AXRow" || role == "AXCell" {
                if flag(el, kAXSelectedAttribute) == true {
                    let name = title.isEmpty ? "#" + ((attr(el, kAXIndexAttribute) as? NSNumber)?.stringValue ?? "?") : cut(title, 120)
                    context.append("S|\(role)|\(name)")
                }
            } else if role == "AXTab" || subrole == "AXTabButton" {
                if valueText(el) == "1" { context.append("S|\(role)|\(cut(title, 120))") }
            } else if role == "AXStaticText" && modal && useful {
                context.append("T|\(cut(title, 120))")
            }
        } else if let t = str(el, kAXTitleAttribute) ?? str(el, kAXDescriptionAttribute) {
            mine = t                                         // groups, toolbars, sheets: context for fingerprints
        }
        if leafRoles.contains(role) { return }
        if !title.isEmpty { mine = title }
        var kids: [AXUIElement] = []
        if role == "AXTable" || role == "AXOutline" { kids = elems(el, kAXVisibleRowsAttribute) }
        if kids.isEmpty { kids = elems(el, kAXChildrenAttribute) }
        let inRow = role == "AXRow" ? title : row
        let inModal = modal || role == "AXSheet" || role == "AXPopover"
        for c in kids {
            if full { return }
            walk(c, depth: depth + 1, parent: mine, row: inRow, modal: inModal)
        }
    }

    // The menu bar: menu bar items and their menu items, two levels of submenus. The Apple menu (shut down, log out,
    // force quit, other apps), the Services menu (runs other apps) and AutoFill (passwords, cards) are never included.
    func walkMenus(_ app: AXUIElement) {
        guard let bar = elemAttr(app, kAXMenuBarAttribute) else { return }
        for (n, item) in elems(bar, kAXChildrenAttribute).enumerated() {
            if n == 0 || full { continue }
            if pidOf(item) != pid { continue }
            let t = str(item, kAXTitleAttribute) ?? ""
            if t.isEmpty { continue }
            add(item, role: "AXMenuBarItem", subrole: "", title: t, parent: "", frame: frameOf(item) ?? .zero)
            for menu in elems(item, kAXChildrenAttribute) { menuItems(menu, parent: t, depth: 0) }
        }
    }
    func menuItems(_ menu: AXUIElement, parent: String, depth: Int) {
        if depth > 2 { return }
        for mi in elems(menu, kAXChildrenAttribute) {
            if full { return }
            visited += 1
            guard pidOf(mi) == pid, let t = str(mi, kAXTitleAttribute) else { continue }   // separators have no title
            if t == "Services" || t == "AutoFill" { continue }        // AutoFill = passwords and cards
            add(mi, role: "AXMenuItem", subrole: str(mi, kAXSubroleAttribute) ?? "", title: t, parent: parent, frame: frameOf(mi) ?? .zero)
            for sub in elems(mi, kAXChildrenAttribute) { menuItems(sub, parent: t, depth: depth + 1) }
        }
    }
}

func mainWindow(_ app: AXUIElement) -> AXUIElement? {
    if let w = elemAttr(app, kAXFocusedWindowAttribute) { return w }
    if let w = elemAttr(app, kAXMainWindowAttribute) { return w }
    return elems(app, kAXWindowsAttribute).first
}

// FNV-1a over a list of strings: equal hash = the same strings in the same order.
func fnv(_ parts: [String]) -> String {
    var h: UInt64 = 0xcbf29ce484222325
    for p in parts {
        for b in p.utf8 { h ^= UInt64(b); h = h &* 0x100000001b3 }
        h ^= 0x1f; h = h &* 0x100000001b3
    }
    return String(format: "%016llx", h)
}

// Over all fingerprints: equal hash = same elements in the same order.
func snapshotHash(_ f: [Found]) -> String { fnv(f.map { $0.fp }) }

struct Snap {
    let walker: Walker
    let window: AXUIElement?
    let windowTitle: String
    let windowFrame: CGRect
    let windowNumber: CGWindowID        // 0 = unknown (not on screen)
    let windowKind: String              // role|subrole
    let document: String                // the window's file, when the app says
}

// Which window and document a look was of: see the top of the file.
func contextHash(_ s: Snap) -> String {
    fnv(["W|\(s.windowNumber)", s.windowTitle, s.windowKind, s.document] + s.walker.context)
}
func token(_ s: Snap) -> String { snapshotHash(s.walker.found) + "-" + contextHash(s) }

func cgWindows() -> [[String: Any]] {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        fail("cannot list windows")
    }
    return list
}
func cgOwner(_ w: [String: Any]) -> pid_t { (w[kCGWindowOwnerPID as String] as? Int).map { pid_t($0) } ?? -1 }
func cgNumber(_ w: [String: Any]) -> CGWindowID { (w[kCGWindowNumber as String] as? Int).map { CGWindowID($0) } ?? 0 }
func cgBounds(_ w: [String: Any]) -> CGRect? {
    guard let bd = w[kCGWindowBounds as String] as? NSDictionary else { return nil }
    return CGRect(dictionaryRepresentation: bd)
}
func near(_ a: CGRect, _ b: CGRect, _ d: CGFloat) -> Bool {
    abs(a.minX - b.minX) < d && abs(a.minY - b.minY) < d && abs(a.width - b.width) < d && abs(a.height - b.height) < d
}

typealias AXWindowNumber = @convention(c) (AXUIElement, UnsafeMutablePointer<CGWindowID>) -> AXError

// The window server's number of an accessibility window: one window keeps it for its whole life, and no other
// window has it. Asked from the accessibility library when it can tell; else the app's front-most on-screen window
// with exactly that frame. 0 = unknown.
func windowNumber(_ win: AXUIElement, pid: pid_t) -> CGWindowID {
    if let sym = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "_AXUIElementGetWindow") {
        var id: CGWindowID = 0
        if unsafeBitCast(sym, to: AXWindowNumber.self)(win, &id) == .success, id != 0 { return id }
    }
    guard let f = frameOf(win), f.width > 0, f.height > 0 else { return 0 }
    for w in cgWindows() where cgOwner(w) == pid {
        if let r = cgBounds(w), near(r, f, 1.5) { return cgNumber(w) }
    }
    return 0
}

func takeSnapshot(_ app: NSRunningApplication, max: Int, menus: Bool) -> Snap {
    needAX()
    let ax = appElement(app.processIdentifier)
    let w = Walker(pid: app.processIdentifier, max: max)
    let win = mainWindow(ax)
    var title = "", frame = CGRect.zero, kind = "", doc = ""
    var number: CGWindowID = 0
    if let win = win, pidOf(win) == app.processIdentifier {
        title = str(win, kAXTitleAttribute) ?? ""
        frame = frameOf(win) ?? .zero
        let subrole = str(win, kAXSubroleAttribute) ?? ""
        kind = (str(win, kAXRoleAttribute) ?? "") + "|" + subrole
        doc = str(win, kAXDocumentAttribute) ?? ""
        number = windowNumber(win, pid: app.processIdentifier)
        if frame.width > 0 { w.winFrame = frame }
        w.walk(win, depth: 0, parent: "", row: nil, modal: subrole == "AXDialog" || subrole == "AXSystemDialog")
    }
    if menus { w.walkMenus(ax) }
    if win == nil && !menus { fail("no window: the app has no open window") }
    return Snap(walker: w, window: win, windowTitle: title, windowFrame: frame, windowNumber: number, windowKind: kind, document: doc)
}

let changedMsg = "changed: the window changed since BHAI looked; look again"

// Before any approved action: walks the window again and compares it with the look the approval was for.
// A different window, document, selection or dialog text = refused. Returns the new walk and whether the
// content (every element, in order) is the same too.
func recheck(_ app: NSRunningApplication, snapshot: String, max maxN: Int, menus: Bool) -> (Snap, Bool) {
    let parts = snapshot.split(separator: "-", omittingEmptySubsequences: false).map(String.init)
    guard parts.count == 2, !parts[0].isEmpty, !parts[1].isEmpty else { fail(changedMsg) }
    let s = takeSnapshot(app, max: min(max(maxN, 1), 2000), menus: menus)
    if contextHash(s) != parts[1] { fail(changedMsg) }
    return (s, snapshotHash(s.walker.found) == parts[0])
}

// Element number `i` of the look. Same content: it must still be that fingerprint at that number. Changed content:
// only when exactly ONE element has the fingerprint (a second "Delete" in another row is not "the same button").
func locate(_ f: [Found], same: Bool, i: Int, fp: String) -> Found? {
    if same { return (i >= 1 && i <= f.count && f[i - 1].fp == fp) ? f[i - 1] : nil }
    let m = f.filter { $0.fp == fp }
    return m.count == 1 ? m[0] : nil
}

func rect(_ r: CGRect) -> [Double] { [Double(r.origin.x), Double(r.origin.y), Double(r.width), Double(r.height)].map { ($0 * 10).rounded() / 10 } }

// ---------- arguments ----------

var args = Array(CommandLine.arguments.dropFirst())
func option(_ name: String) -> String? {
    guard let i = args.firstIndex(of: name), i + 1 < args.count else { return nil }
    let v = args[i + 1]
    args.removeSubrange(i...(i + 1))
    return v
}
func switchOn(_ name: String) -> Bool {
    guard let i = args.firstIndex(of: name) else { return false }
    args.remove(at: i)
    return true
}
func readStdin(limit: Int) -> String {
    let data = FileHandle.standardInput.readDataToEndOfFile()
    if data.count > limit * 4 { fail("text too long") }
    guard let s = String(data: data, encoding: .utf8) else { fail("text is not UTF-8") }
    if s.count > limit { fail("text too long") }
    return s
}

// The element a press/set/focus means, in the window and document the look showed (`recheck`, `locate`).
func pick(_ app: NSRunningApplication) -> (Found, Bool) {
    let maxN = Int(option("--max") ?? "400") ?? 400
    let menus = switchOn("--menus")
    guard args.count >= 5, let i = Int(args[3]) else { fail("usage: <cmd> <bundle> <snapshot> <i> <fp>") }
    let (s, same) = recheck(app, snapshot: args[2], max: maxN, menus: menus)
    guard let e = locate(s.walker.found, same: same, i: i, fp: args[4]) else { fail(changedMsg) }
    return (e, !same)
}

// --snapshot S [--max N] [--menus] of type, key and click: the look the approval was for.
func lookOptions() -> (String, Int, Bool) {
    let maxN = Int(option("--max") ?? "400") ?? 400
    let menus = switchOn("--menus")
    guard let snap = option("--snapshot") else { fail("usage: --snapshot <snapshot> is missing") }
    return (snap, maxN, menus)
}

// ---------- focus / front ----------

func frontPid() -> pid_t {
    let sys = AXUIElementCreateSystemWide()
    AXUIElementSetMessagingTimeout(sys, 1.0)
    if let a = elemAttr(sys, kAXFocusedApplicationAttribute) { return pidOf(a) }
    return NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
}

func bringToFront(_ app: NSRunningApplication) {
    let pid = app.processIdentifier
    if frontPid() == pid { return }
    let ax = appElement(pid)
    AXUIElementSetAttributeValue(ax, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    if #available(macOS 14.0, *) { app.activate() } else { app.activate(options: [.activateIgnoringOtherApps]) }
    let until = Date().addingTimeInterval(2)
    while Date() < until {
        if frontPid() == pid { RunLoop.current.run(until: Date().addingTimeInterval(0.15)); return }
        RunLoop.current.run(until: Date().addingTimeInterval(0.05))
    }
    fail("could not bring the app to the front")
}

// The front-most on-screen window under a point must belong to the app (nothing covers the spot). With `window`
// (a click by position): it must be exactly that window, not another window, sheet or pop-over of the same app.
// BHAI's own click-through pointer overlay (window numbers from BHAI, BHAI_SKIP_WINDOWS), never another app's.
let skipWindows: Set<Int> = Set((ProcessInfo.processInfo.environment["BHAI_SKIP_WINDOWS"] ?? "").split(separator: ",").compactMap { Int($0) })

func checkPointOwned(_ pid: pid_t, _ p: CGPoint, window: CGWindowID? = nil) {
    for w in cgWindows() {
        if let a = w[kCGWindowAlpha as String] as? Double, a <= 0.01 { continue }
        if cgOwner(w) == getppid(), skipWindows.contains(Int(cgNumber(w))) { continue }
        guard let r = cgBounds(w), r.contains(p) else { continue }
        if cgOwner(w) != pid { fail("covered: another app's window is over that spot") }
        if let want = window, cgNumber(w) != want { fail(changedMsg) }
        return
    }
    fail("outside: that spot is not in one of this app's windows")
}

let eventSource = CGEventSource(stateID: .hidSystemState)

func clickAt(_ app: NSRunningApplication, _ p: CGPoint, window: CGWindowID? = nil) {
    bringToFront(app)
    checkPointOwned(app.processIdentifier, p, window: window)
    guard let move = CGEvent(mouseEventSource: eventSource, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left),
          let down = CGEvent(mouseEventSource: eventSource, mouseType: .leftMouseDown, mouseCursorPosition: p, mouseButton: .left),
          let up = CGEvent(mouseEventSource: eventSource, mouseType: .leftMouseUp, mouseCursorPosition: p, mouseButton: .left) else { fail("cannot make a click") }
    down.setIntegerValueField(.mouseEventClickState, value: 1)
    up.setIntegerValueField(.mouseEventClickState, value: 1)
    move.post(tap: .cghidEventTap)
    usleep(40_000)
    down.post(tap: .cghidEventTap)
    usleep(30_000)
    up.post(tap: .cghidEventTap)
}

// ---------- keys ----------

let keyCodes: [String: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14,
    "r": 15, "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27,
    "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "l": 37, "j": 38, "'": 39, "k": 40, ";": 41,
    "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "`": 50,
    "return": 36, "enter": 76, "tab": 48, "space": 49, "delete": 51, "backspace": 51, "forwarddelete": 117,
    "escape": 53, "esc": 53, "left": 123, "right": 124, "down": 125, "up": 126, "home": 115, "end": 119,
    "pageup": 116, "pagedown": 121,
    "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97, "f7": 98, "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111,
]

// "cmd+shift+s" -> (key code, flags, normal form). Unknown names, two keys or modifiers alone are refused.
func parseCombo(_ combo: String) -> (CGKeyCode, CGEventFlags, String) {
    var flags = CGEventFlags()
    var mods: [String] = []
    var key: String?
    for raw in combo.lowercased().split(separator: "+", omittingEmptySubsequences: false).map({ $0.trimmingCharacters(in: .whitespaces) }) {
        switch raw {
        case "cmd", "command", "⌘": flags.insert(.maskCommand); mods.append("cmd")
        case "shift", "⇧": flags.insert(.maskShift); mods.append("shift")
        case "alt", "opt", "option", "⌥": flags.insert(.maskAlternate); mods.append("alt")
        case "ctrl", "control", "⌃": flags.insert(.maskControl); mods.append("ctrl")
        case "": if key == nil { key = "+" } else { fail("unknown key") }   // "cmd++" is not supported
        default:
            if key != nil { fail("one key at a time") }
            key = raw
        }
    }
    guard let k = key, let code = keyCodes[k] else { fail("unknown key: \(combo)") }
    let form = (Set(mods).sorted() + [k]).joined(separator: "+")
    // System-wide combos that leave the app: switch apps, Spotlight, force quit, lock, log out.
    let blocked: Set<String> = ["cmd+tab", "cmd+shift+tab", "cmd+space", "ctrl+space", "alt+cmd+escape", "alt+cmd+esc",
                                "cmd+ctrl+q", "cmd+shift+q", "alt+cmd+shift+q", "alt+cmd+shift+escape", "cmd+ctrl+space",
                                "cmd+grave", "cmd+`", "cmd+h", "alt+cmd+h", "cmd+ctrl+f"]
    if blocked.contains(form) { fail("refused: \(form) acts outside the app") }
    return (code, flags, form)
}

func postKey(_ pid: pid_t, _ code: CGKeyCode, _ flags: CGEventFlags) {
    guard let d = CGEvent(keyboardEventSource: eventSource, virtualKey: code, keyDown: true),
          let u = CGEvent(keyboardEventSource: eventSource, virtualKey: code, keyDown: false) else { fail("cannot make a key press") }
    d.flags = flags
    u.flags = flags
    d.postToPid(pid)
    usleep(8_000)
    u.postToPid(pid)
    usleep(8_000)
}

func focusedElement(_ pid: pid_t) -> AXUIElement? {
    guard let f = elemAttr(appElement(pid), kAXFocusedUIElementAttribute), pidOf(f) == pid else { return nil }
    return f
}

func refuseSecureFocus(_ pid: pid_t) {
    if IsSecureEventInputEnabled() { fail("secure: a password field has the keyboard") }
    if let f = focusedElement(pid), isSecure(role: str(f, kAXRoleAttribute) ?? "", subrole: str(f, kAXSubroleAttribute) ?? "") {
        fail("secure")
    }
}

// Checked before EVERY typed character and key of `type`: this app is still in front, no password field has the
// keyboard, and some field of this app does. Anything else stops the typing right there (nothing more is posted).
func typingTarget(_ pid: pid_t, typed: Int) -> AXUIElement {
    let after = typed > 0 ? "stopped after \(typed) characters" : ""
    if frontPid() != pid { fail(typed > 0 ? "stopped: another app came to the front after \(typed) characters" : "could not bring the app to the front") }
    if IsSecureEventInputEnabled() { fail("secure: " + after) }
    guard let f = focusedElement(pid) else {
        fail(typed > 0 ? "stopped: no field has the keyboard any more after \(typed) characters" : "no field has the keyboard in this app")
    }
    if isSecure(role: str(f, kAXRoleAttribute) ?? "", subrole: str(f, kAXSubroleAttribute) ?? "") { fail("secure: " + after) }
    return f
}

// Tab and Return are handled by the app a moment after they are posted: the keyboard moves to another field, a
// dialog opens, a form is sent. Nothing more is typed until the app has answered and the focus has stopped moving
// (two readings the same); `typingTarget` then checks where the keyboard ended up.
func settleFocus(_ pid: pid_t) {
    usleep(100_000)
    var last = focusedElement(pid)
    let until = Date().addingTimeInterval(1.5)
    while Date() < until {
        usleep(50_000)
        let now = focusedElement(pid)
        if let a = last, let b = now, CFEqual(a, b) { return }
        if last == nil && now == nil { return }
        last = now
    }
}

// What has the keyboard in the app, as the look records it and `key` checks it (number, fingerprint):
// - (n, fp): element number n of this walk, the very same element;
// - (0, "-"): nothing in this app has the keyboard;
// - (0, "role|subrole|name|x,y,w,h"): something the walk does not list (a list, a web page, a scroll area), by what
//   it is and its place inside the window.
func focusOf(_ s: Snap, _ pid: pid_t) -> (Int, String) {
    guard let f = focusedElement(pid) else { return (0, "-") }
    if let n = s.walker.found.firstIndex(where: { CFEqual($0.el, f) }) { return (n + 1, s.walker.found[n].fp) }
    let role = str(f, kAXRoleAttribute) ?? ""
    var place = "?"
    if let r = frameOf(f) {
        place = [r.origin.x - s.windowFrame.origin.x, r.origin.y - s.windowFrame.origin.y, r.width, r.height]
            .map { String(Int($0.rounded())) }.joined(separator: ",")
    }
    return (0, [role, str(f, kAXSubroleAttribute) ?? "", cut(label(f, role: role), 120), place].joined(separator: "|"))
}

// Is the keyboard still where the look had it? `i`, `fp` = the look's `focusOf`; `s`, `same` = the walk of now.
// A listed element is found again like a pressed one (`locate`) and must be the one that has the keyboard now;
// "nothing" and an unlisted element must read exactly as in the look. Anything else is a no.
func sameFocus(_ s: Snap, same: Bool, pid: pid_t, i: Int, fp: String) -> Bool {
    let (ni, nfp) = focusOf(s, pid)
    if i == 0 { return ni == 0 && nfp == fp }
    guard ni > 0, let e = locate(s.walker.found, same: same, i: i, fp: fp) else { return false }
    return CFEqual(e.el, s.walker.found[ni - 1].el)
}

// --focused <i> <fp> of type and key: what had the keyboard in the look. Read before the other options.
func focusedOption() -> (Int, String)? {
    guard let k = args.firstIndex(of: "--focused") else { return nil }
    guard k + 2 < args.count, let i = Int(args[k + 1]), i >= 0 else { fail("usage: --focused <i> <fp>") }
    let v = (i, args[k + 2])
    args.removeSubrange(k...(k + 2))
    return v
}

// What `type` may post: text, Return (a line break) and Tab. Any other control character, and the function-key
// codes (U+F700…), would act as a key press (Escape, Delete, arrows) hidden inside "text": refused.
func typable(_ text: String) -> Bool {
    for s in text.unicodeScalars {
        if s == "\n" || s == "\r" || s == "\t" { continue }
        if s.properties.generalCategory == .control || (0xF700...0xF7FF).contains(s.value) { return false }
    }
    return true
}

// ---------- screenshot ----------

func windowId(_ app: NSRunningApplication) -> (CGWindowID, CGRect) {
    let pid = app.processIdentifier
    var axFrame = CGRect.null
    var wanted: CGWindowID = 0
    if AXIsProcessTrusted(), let w = mainWindow(appElement(pid)) {
        if let f = frameOf(w) { axFrame = f }
        wanted = windowNumber(w, pid: pid)      // the same window `tree` reads
    }
    let list = cgWindows()
    if wanted != 0, let w = list.first(where: { cgNumber($0) == wanted && cgOwner($0) == pid }), let r = cgBounds(w), r.width > 0, r.height > 0 {
        return (wanted, r)
    }
    var best: (CGWindowID, CGRect)?
    for w in list {
        guard (w[kCGWindowOwnerPID as String] as? Int).map({ pid_t($0) }) == pid, (w[kCGWindowLayer as String] as? Int) == 0,
              let id = w[kCGWindowNumber as String] as? Int, let bd = w[kCGWindowBounds as String] as? NSDictionary,
              let r = CGRect(dictionaryRepresentation: bd), r.width > 40, r.height > 40 else { continue }
        if !axFrame.isNull, abs(r.minX - axFrame.minX) < 3, abs(r.minY - axFrame.minY) < 3, abs(r.width - axFrame.width) < 3 {
            return (CGWindowID(id), r)
        }
        if best == nil || r.width * r.height > best!.1.width * best!.1.height { best = (CGWindowID(id), r) }
    }
    guard let b = best else { fail("no window: the app has no window on screen") }
    return b
}

typealias LegacyCapture = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?

func capture(_ wid: CGWindowID, _ pid: pid_t) -> CGImage {
    if #available(macOS 14.0, *) {
        var image: CGImage?
        var problem = "the picture could not be taken"
        var finished = false
        SCShareableContent.getExcludingDesktopWindows(true, onScreenWindowsOnly: true) { content, _ in
            guard let content, let w = content.windows.first(where: { $0.windowID == wid }),
                  w.owningApplication?.processID == pid else { problem = "no window"; finished = true; return }
            let filter = SCContentFilter(desktopIndependentWindow: w)
            let cfg = SCStreamConfiguration()
            let scale = CGFloat(filter.pointPixelScale)
            cfg.width = max(1, Int(w.frame.width * scale))
            cfg.height = max(1, Int(w.frame.height * scale))
            cfg.showsCursor = false
            cfg.ignoreShadowsSingleWindow = true
            SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg) { img, _ in
                image = img
                finished = true
            }
        }
        let until = Date().addingTimeInterval(10)
        while !finished && Date() < until { RunLoop.current.run(until: Date().addingTimeInterval(0.02)) }
        guard let img = image else { fail(problem) }
        return img
    }
    // macOS 13: the old call, looked up at run time (the current SDK no longer declares it).
    guard let sym = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else { fail("cannot take pictures on this macOS") }
    let f = unsafeBitCast(sym, to: LegacyCapture.self)
    // .optionIncludingWindow = 1 << 3; imageOption: boundsIgnoreFraming (1) | bestResolution (8)
    guard let img = f(.null, 1 << 3, wid, 1 | 8)?.takeRetainedValue() else { fail("the picture could not be taken") }
    return img
}

func downscaled(_ img: CGImage, longSide: Int) -> CGImage {
    let w = img.width, h = img.height
    let long = max(w, h)
    if long <= longSide { return img }
    let k = Double(longSide) / Double(long)
    let nw = max(1, Int(Double(w) * k)), nh = max(1, Int(Double(h) * k))
    guard let ctx = CGContext(data: nil, width: nw, height: nh, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return img }
    ctx.interpolationQuality = .high
    ctx.draw(img, in: CGRect(x: 0, y: 0, width: nw, height: nh))
    return ctx.makeImage() ?? img
}

// ---------- commands ----------

guard let cmd = args.first else { fail("usage: bhai-control status|apps|tree|press|focus|set|type|key|click|scroll|shot") }

switch cmd {
case "status":
    done(["accessibility": AXIsProcessTrusted(), "screen": CGPreflightScreenCaptureAccess()])

case "idle":
    // Seconds since the last hardware mouse/keyboard input (no permission needed). Events this helper posts
    // count too: the caller compares with when its own last action ended.
    let any = CGEventType(rawValue: ~0)!
    done(["idle": CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: any)])

case "apps":
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let list: [[String: Any]] = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular && !$0.isTerminated }.compactMap { a in
        guard let b = a.bundleIdentifier else { return nil }
        return ["name": a.localizedName ?? b, "bundle_id": b, "pid": Int(a.processIdentifier), "frontmost": a.processIdentifier == front, "refused": refused(b)]
    }
    done(["apps": list])

case "tree":
    let maxN = Int(option("--max") ?? "400") ?? 400
    let menus = switchOn("--menus")
    guard args.count == 2 else { fail("usage: tree <bundle> [--max N] [--menus]") }
    let app = findApp(args[1])
    let s = takeSnapshot(app, max: min(max(maxN, 1), 2000), menus: menus)
    let list: [[String: Any]] = s.walker.found.enumerated().map { n, e in
        var o: [String: Any] = ["i": n + 1, "role": e.role, "subrole": e.subrole, "title": e.title, "enabled": e.enabled,
                                "focused": e.focused, "frame": rect(e.frame), "secure": e.secure, "fp": e.fp]
        if !e.secure, let v = e.value { o["value"] = v }
        return o
    }
    let (fi, ffp) = focusOf(s, app.processIdentifier)
    done(["app": app.localizedName ?? args[1], "pid": Int(app.processIdentifier),
          "window": ["title": s.windowTitle, "frame": rect(s.windowFrame), "id": Int(s.windowNumber)],
          "snapshot": token(s), "focus": ["i": fi, "fp": ffp] as [String: Any],
          "count": list.count, "cut": s.walker.truncated, "elements": list])

case "press", "focus", "set":
    let fromStdin = switchOn("--text-stdin")
    guard args.count >= 2 else { fail("usage") }
    if readOnlyExact.contains(args[1].lowercased()) { fail("refused: read only") }
    let app = findApp(args[1])
    if cmd == "set" && !fromStdin { fail("set needs --text-stdin") }
    let text = cmd == "set" ? readStdin(limit: 20000) : ""
    let (e, changed) = pick(app)
    if !e.enabled && cmd != "focus" { fail("disabled: that element is greyed out") }
    switch cmd {
    case "focus":
        if AXUIElementSetAttributeValue(e.el, kAXFocusedAttribute as CFString, kCFBooleanTrue) != .success { fail("cannot focus that element") }
        done(["ok": true, "did": "focus", "changed": changed])
    case "set":
        if e.secure || isSecure(role: str(e.el, kAXRoleAttribute) ?? "", subrole: str(e.el, kAXSubroleAttribute) ?? "") { fail("secure") }
        guard ["AXTextField", "AXTextArea", "AXComboBox"].contains(e.role) else { fail("not a text field") }
        var settable: DarwinBoolean = false
        guard AXUIElementIsAttributeSettable(e.el, kAXValueAttribute as CFString, &settable) == .success, settable.boolValue else { fail("that field cannot be written") }
        if AXUIElementSetAttributeValue(e.el, kAXValueAttribute as CFString, text as CFString) != .success { fail("could not set the text") }
        done(["ok": true, "did": "set", "changed": changed])
    default:
        var names: CFArray?
        let acts = (AXUIElementCopyActionNames(e.el, &names) == .success ? names as? [String] : nil) ?? []
        for a in ["AXPress", "AXConfirm", "AXPick", "AXShowMenu"] where acts.contains(a) {
            let r = AXUIElementPerformAction(e.el, a as CFString)
            if r == .success { done(["ok": true, "did": a, "changed": changed]) }
            // The app did it but did not answer in time (e.g. it opened a dialog): never press a second time.
            if r == .cannotComplete { done(["ok": true, "did": a + " (no reply)", "changed": changed]) }
        }
        if e.role == "AXRow" || e.role == "AXCell" {
            var settable: DarwinBoolean = false
            if AXUIElementIsAttributeSettable(e.el, kAXSelectedAttribute as CFString, &settable) == .success, settable.boolValue,
               AXUIElementSetAttributeValue(e.el, kAXSelectedAttribute as CFString, kCFBooleanTrue) == .success {
                done(["ok": true, "did": "select", "changed": changed])
            }
        }
        guard e.frame.width > 0, e.frame.height > 0 else { fail("cannot press that element") }
        clickAt(app, CGPoint(x: e.frame.midX, y: e.frame.midY))
        done(["ok": true, "did": "click", "changed": changed])
    }

case "type":
    // --focused <i> <fp>: the field the approval card named (the focused element of the look).
    let named = focusedOption()
    let (snapshot, maxN, menus) = lookOptions()
    guard switchOn("--text-stdin"), args.count == 2 else { fail("usage: type <bundle> --text-stdin --snapshot <snapshot>") }
    if readOnlyExact.contains(args[1].lowercased()) { fail("refused: read only") }
    needAX()
    let app = findApp(args[1])
    let text = readStdin(limit: 4000)
    if !typable(text) { fail("refused: the text has control characters; only text, Return and Tab can be typed") }
    // Still the window and document the look showed, and (when the card named a field) still that field.
    let (s, same) = recheck(app, snapshot: snapshot, max: maxN, menus: menus)
    var field: Found?
    if let (i, fp) = named, i > 0 {
        guard let e = locate(s.walker.found, same: same, i: i, fp: fp) else { fail(changedMsg) }
        if e.secure { fail("secure") }
        field = e
    }
    guard let (fi, ffp) = named else { fail("usage: type needs --focused <i> <fp>") }
    let pid = app.processIdentifier
    let wasFront = frontPid() == pid
    bringToFront(app)
    if !wasFront { settleFocus(pid) }
    // Coming to the front can put another window of the app on top: the look must still hold now.
    let (s2, same2) = recheck(app, snapshot: snapshot, max: maxN, menus: menus)
    // The keyboard is still exactly where the look had it (a listed field, or the same unlisted thing).
    if !sameFocus(s2, same: same2, pid: pid, i: fi, fp: ffp) { fail("changed: another field has the keyboard now; look again") }
    let first = typingTarget(pid, typed: 0)
    if let e = field, !(CFEqual(e.el, first) || flag(e.el, kAXFocusedAttribute) == true) {
        fail("changed: another field has the keyboard now; look again")
    }
    var typed = 0
    var settle = false              // the key just posted was a Tab or Return of the approved text
    var last = first
    for ch in text {
        // Before every single key: where is the keyboard now?
        if settle {
            // A Tab or Return may move it (the card says so): wait until it has arrived, the rest is typed there.
            settleFocus(pid)
            settle = false
            last = typingTarget(pid, typed: typed)
        } else if !CFEqual(typingTarget(pid, typed: typed), last) {
            // Any other move was the app's own doing: nobody approved typing into that field. Stop right here.
            fail("moved: stopped after \(typed) characters")
        }
        if ch == "\n" || ch == "\r\n" || ch == "\r" { postKey(pid, 36, []); settle = true }
        else if ch == "\t" { postKey(pid, 48, []); settle = true }
        else {
            let units = Array(String(ch).utf16)
            guard let d = CGEvent(keyboardEventSource: eventSource, virtualKey: 0, keyDown: true),
                  let u = CGEvent(keyboardEventSource: eventSource, virtualKey: 0, keyDown: false) else { fail("cannot make a key press") }
            d.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
            u.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
            d.postToPid(pid)
            usleep(3_000)
            u.postToPid(pid)
            usleep(3_000)
        }
        typed += 1
    }
    done(["ok": true, "did": "type", "typed": typed])

case "key":
    // --focused <i> <fp>: what had the keyboard in the look (`focus` of tree). Required: a key acts on whatever has
    // the keyboard (Return presses the focused button, Delete removes the selected thing, cmd+V pastes into the
    // focused field), so every key, shortcuts too, is pressed only while that is what the look showed.
    let named = focusedOption()
    let (snapshot, maxN, menus) = lookOptions()
    guard args.count == 3, let (fi, ffp) = named else { fail("usage: key <bundle> <combo> --snapshot <snapshot> --focused <i> <fp>") }
    if readOnlyExact.contains(args[1].lowercased()) { fail("refused: read only") }
    needAX()
    let app = findApp(args[1])
    let pid = app.processIdentifier
    let (code, flags, form) = parseCombo(args[2])
    // Still the window and document the look showed.
    _ = recheck(app, snapshot: snapshot, max: maxN, menus: menus)
    let wasFront = frontPid() == pid
    bringToFront(app)
    if !wasFront { settleFocus(pid) }       // coming to the front, the app hands the keyboard back to its window
    // Coming to the front can put another window of the app on top: the look must still hold now, checked again.
    let (s, same) = recheck(app, snapshot: snapshot, max: maxN, menus: menus)
    // No key goes to a password field: secure keyboard mode, or the focused element itself.
    refuseSecureFocus(pid)
    // Still the same element with the keyboard (or still none): read last, right before the key.
    if !sameFocus(s, same: same, pid: pid, i: fi, fp: ffp) { fail("changed: the keyboard is not where it was in the look; look again") }
    postKey(pid, code, flags)
    done(["ok": true, "did": form])

case "click", "scroll":
    // A click by position is for the picture of one look: --snapshot (that look) and --frame (where its window was).
    var look: (String, Int, Bool)?
    var pictured = CGRect.null
    if cmd == "click" {
        guard let fr = option("--frame")?.split(separator: ",").map({ Double($0) }), fr.count == 4, let fx = fr[0], let fy = fr[1], let fw = fr[2], let fh = fr[3],
              fx.isFinite, fy.isFinite, fw.isFinite, fh.isFinite, fw > 0, fh > 0 else { fail("usage: click needs --frame x,y,w,h") }
        pictured = CGRect(x: fx, y: fy, width: fw, height: fh)
        look = lookOptions()
    }
    guard args.count == (cmd == "click" ? 4 : 5), let x = Double(args[2]), let y = Double(args[3]), x.isFinite, y.isFinite else { fail("usage") }
    if readOnlyExact.contains(args[1].lowercased()) { fail("refused: read only") }
    needAX()
    let app = findApp(args[1])
    let p = CGPoint(x: x, y: y)
    if cmd == "click", let (snapshot, maxN, menus) = look {
        // The same window, document and content as in the picture, and the window still where the picture showed it:
        // otherwise the pixel means something else now.
        let (s, same) = recheck(app, snapshot: snapshot, max: maxN, menus: menus)
        guard same, s.windowNumber != 0, pictured.contains(p),
              let w = cgWindows().first(where: { cgNumber($0) == s.windowNumber && cgOwner($0) == app.processIdentifier }),
              let now = cgBounds(w), near(now, pictured, 1.5) else { fail(changedMsg) }
        clickAt(app, p, window: s.windowNumber)
        done(["ok": true, "did": "click"])
    }
    guard let dy = Int(args[4]), dy != 0 else { fail("usage: scroll <bundle> <x> <y> <dy>") }
    checkPointOwned(app.processIdentifier, p)
    let lines = Int32(max(-50, min(50, dy)))
    if let move = CGEvent(mouseEventSource: eventSource, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left) { move.post(tap: .cghidEventTap) }
    usleep(30_000)
    guard let s = CGEvent(scrollWheelEvent2Source: eventSource, units: .line, wheelCount: 1, wheel1: -lines, wheel2: 0, wheel3: 0) else { fail("cannot make a scroll") }
    s.location = p
    s.post(tap: .cghidEventTap)
    done(["ok": true, "did": "scroll \(lines)"])

case "shot":
    guard args.count == 3 else { fail("usage: shot <bundle> <out.png>") }
    let out = args[2]
    guard out.hasPrefix("/"), out.lowercased().hasSuffix(".png") else { fail("the picture path must be absolute and end in .png") }
    if FileManager.default.fileExists(atPath: out) { fail("the picture file already exists") }
    if !CGPreflightScreenCaptureAccess() { fail("no screen recording permission") }
    let app = findApp(args[1])
    let (wid, frame) = windowId(app)
    let img = downscaled(capture(wid, app.processIdentifier), longSide: 1600)
    guard let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: out) as CFURL, "public.png" as CFString, 1, nil) else { fail("cannot write the picture") }
    CGImageDestinationAddImage(dest, img, nil)
    guard CGImageDestinationFinalize(dest) else { fail("cannot write the picture") }
    chmod(out, 0o600)
    done(["ok": true, "file": out, "window_id": Int(wid), "frame": rect(frame), "width": img.width, "height": img.height,
          "scale": frame.width > 0 ? Double(img.width) / Double(frame.width) : 1.0])

default:
    fail("unknown command")
}
