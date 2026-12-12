// Two separately bundled instances of this fixture own all windows used by the loopback.
import AppKit
import CoreGraphics

let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let role = CommandLine.arguments[2]
func url(_ name: String) -> URL { directory.appendingPathComponent(name) }
func exists(_ name: String) -> Bool { FileManager.default.fileExists(atPath: url(name).path) }
func write(_ name: String, _ value: String) {
    try! value.write(to: url(name), atomically: true, encoding: .utf8)
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
let display = NSScreen.screens[0]
let area = display.visibleFrame
let size = NSSize(width: floor(area.width * 0.22), height: floor(area.height * 0.24))
let first = NSRect(origin: NSPoint(x: area.minX + floor(area.width * 0.14),
                                  y: area.minY + floor(area.height * 0.33)), size: size)
let second = first.offsetBy(dx: floor(area.width * 0.36), dy: 0)
var windows: [NSWindow] = []
func show(_ frame: NSRect, _ color: NSColor) -> NSWindow {
    let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
    window.title = "Rdesk application capture fixture"
    window.isReleasedWhenClosed = false
    window.backgroundColor = color
    window.isOpaque = true
    window.hasShadow = false
    window.ignoresMouseEvents = true
    window.orderFrontRegardless()
    windows.append(window)
    return window
}

if role == "target" || role == "relaunch" {
    let window = show(first, NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1))
    write(role + "-window", String(window.windowNumber))
}
write(role + "-ready", String(ProcessInfo.processInfo.processIdentifier))
let timer = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in
    if exists("quit-" + role) {
        app.terminate(nil)
        return
    }
    if role == "target" && exists("add-window") && windows.count == 1 {
        _ = show(second, NSColor(srgbRed: 0, green: 1, blue: 0, alpha: 1))
        write("second-visible", "1")
    }
    if role == "cover" && exists("overlap") && !exists("overlap-visible") {
        let cover = windows.first ?? show(first, NSColor(srgbRed: 1, green: 0, blue: 1, alpha: 1))
        cover.orderFrontRegardless()
        // WindowServer lists frontmost first. Retain only the two fixture IDs and bounds.
        guard let targetID = try? String(contentsOf: url("target-window"), encoding: .utf8),
              let rows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]],
              let a = rows.firstIndex(where: { $0[kCGWindowNumber as String] as? Int == cover.windowNumber }),
              let b = rows.firstIndex(where: { $0[kCGWindowNumber as String] as? Int == Int(targetID) }),
              a < b,
              let ab = rows[a][kCGWindowBounds as String] as? NSDictionary,
              let bb = rows[b][kCGWindowBounds as String] as? NSDictionary,
              let coverRect = CGRect(dictionaryRepresentation: ab),
              let targetRect = CGRect(dictionaryRepresentation: bb),
              !targetRect.isEmpty, coverRect.contains(targetRect) else { return }
        write("overlap-visible", "WindowServer verified full overlap and z-order")
    }
}
RunLoop.main.add(timer, forMode: .common)
app.run()
