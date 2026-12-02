import AppKit
import CoreGraphics
import Foundation

/// A small foreground AppKit target used by the macOS browser-control acceptance
/// test. It never creates input events. It only records events that WindowServer
/// delivered to this process and identifies the event source PID carried by
/// Quartz. The acceptance driver supplies the mrd-service PID and only events
/// originating from that process count towards the result.

struct DesktopDisplay: Encodable {
    let frameX: Double
    let frameY: Double
    let frameWidth: Double
    let frameHeight: Double
    let scale: Double
    let quartzScaleX: Double
    let quartzScaleY: Double
    let pixelWidth: Int
    let pixelHeight: Int
}

struct ReadyState: Encodable {
    let schemaVersion: Int
    let coordinateSystem: String
    let servicePid: Int32
    let windowFrame: CGRectCodable
    let windowFrameAppKit: CGRectCodable
    let controlFrame: CGRectCodable
    let controlFrameAppKit: CGRectCodable
    let controlPoint: PointCodable
    let controlPointAppKit: PointCodable
    let quartzDisplayBounds: CGRectCodable
    let nsScreenFrame: CGRectCodable
    let display: DesktopDisplay
    let pid: Int32
}

struct CGRectCodable: Encodable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double

    init(_ rect: NSRect) {
        x = rect.origin.x
        y = rect.origin.y
        width = rect.size.width
        height = rect.size.height
    }
}

struct PointCodable: Encodable {
    let x: Double
    let y: Double

    init(_ point: NSPoint) {
        x = point.x
        y = point.y
    }
}

/// AppKit uses a bottom-left origin in points while Quartz input coordinates
/// use the display's top-left origin in pixels. Keep both representations in
/// the readiness document so a browser driver cannot silently guess.
private func appKitPointToQuartz(_ point: NSPoint, screenFrame: NSRect, displayBounds: CGRect, scaleX: CGFloat, scaleY: CGFloat) -> CGPoint {
    CGPoint(
        x: displayBounds.minX + (point.x - screenFrame.minX) * scaleX,
        y: displayBounds.minY + displayBounds.height - (point.y - screenFrame.minY) * scaleY
    )
}

private func appKitRectToQuartz(_ rect: NSRect, screenFrame: NSRect, displayBounds: CGRect, scaleX: CGFloat, scaleY: CGFloat) -> CGRect {
    let topLeft = appKitPointToQuartz(
        NSPoint(x: rect.minX, y: rect.maxY),
        screenFrame: screenFrame,
        displayBounds: displayBounds,
        scaleX: scaleX,
        scaleY: scaleY
    )
    return CGRect(
        x: topLeft.x,
        y: topLeft.y,
        width: rect.width * scaleX,
        height: rect.height * scaleY
    )
}

struct EventRecord: Encodable {
    let sequence: Int
    let type: String
    let timestamp: Double
    let sourcePid: Int64
    let accepted: Bool
    let x: Double
    let y: Double
    let keyCode: Int64?
    let button: Int64?
    let deltaY: Int64?
    let deltaX: Int64?
}

struct OutputState: Encodable {
    let schemaVersion: Int
    let servicePid: Int32
    let processPid: Int32
    let acceptedCount: Int
    let ignoredCount: Int
    let receivedText: String
    let isKeyWindow: Bool
    let isFirstResponder: Bool
    let activationCount: Int
    let records: [EventRecord]
    let stopped: Bool
    let timedOut: Bool
}

final class ControlTargetView: NSView {
    let state: TargetState

    init(state: TargetState, frame: NSRect) {
        self.state = state
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = NSColor(calibratedRed: 0.04, green: 0.08, blue: 0.14, alpha: 1).cgColor
        layer?.cornerRadius = 16
    }

    required init?(coder: NSCoder) {
        fatalError("MacosControlTarget is a test fixture and is not decoded from a storyboard")
    }

    override var acceptsFirstResponder: Bool { true }

    override func becomeFirstResponder() -> Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        let title = "Rdesk macOS browser-control target"
        let detail = state.lastKeyCode.map { "Last key code: \($0)" } ?? "Waiting for browser input"
        let received = state.receivedText.isEmpty ? "Received text: (none)" : "Received text: \(state.receivedText)"
        let hint = "Pointer and keyboard events are recorded from WindowServer"
        let attributes: [NSAttributedString.Key: Any] = [
            .foregroundColor: NSColor.white,
            .font: NSFont.systemFont(ofSize: 22, weight: .semibold),
        ]
        let detailAttributes: [NSAttributedString.Key: Any] = [
            .foregroundColor: NSColor(calibratedWhite: 0.82, alpha: 1),
            .font: NSFont.systemFont(ofSize: 16),
        ]
        let receivedAttributes: [NSAttributedString.Key: Any] = [
            .foregroundColor: NSColor(calibratedRed: 0.38, green: 0.94, blue: 0.76, alpha: 1),
            .font: NSFont.monospacedSystemFont(ofSize: 15, weight: .medium),
        ]
        let hintAttributes: [NSAttributedString.Key: Any] = [
            .foregroundColor: NSColor(calibratedWhite: 0.58, alpha: 1),
            .font: NSFont.systemFont(ofSize: 12),
        ]
        (title as NSString).draw(at: NSPoint(x: 28, y: bounds.height - 58), withAttributes: attributes)
        (detail as NSString).draw(at: NSPoint(x: 28, y: bounds.height - 100), withAttributes: detailAttributes)
        (received as NSString).draw(at: NSPoint(x: 28, y: bounds.height - 138), withAttributes: receivedAttributes)
        (hint as NSString).draw(at: NSPoint(x: 28, y: 24), withAttributes: hintAttributes)
    }

    private func receive(_ event: NSEvent, type: String, button: Int64? = nil, deltaY: Int64? = nil, deltaX: Int64? = nil) {
        state.record(event: event, type: type, button: button, deltaY: deltaY, deltaX: deltaX)
        needsDisplay = true
    }

    override func mouseMoved(with event: NSEvent) {
        receive(event, type: "mouse_moved")
    }

    override func mouseDragged(with event: NSEvent) {
        receive(event, type: "left_mouse_dragged")
    }

    override func rightMouseDragged(with event: NSEvent) {
        receive(event, type: "right_mouse_dragged")
    }

    override func otherMouseDragged(with event: NSEvent) {
        receive(event, type: "other_mouse_dragged", button: Int64(event.buttonNumber))
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        receive(event, type: "left_mouse_down", button: 0)
    }

    override func mouseUp(with event: NSEvent) {
        receive(event, type: "left_mouse_up", button: 0)
    }

    override func rightMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        receive(event, type: "right_mouse_down", button: 1)
    }

    override func rightMouseUp(with event: NSEvent) {
        receive(event, type: "right_mouse_up", button: 1)
    }

    override func otherMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        receive(event, type: "other_mouse_down", button: Int64(event.buttonNumber))
    }

    override func otherMouseUp(with event: NSEvent) {
        receive(event, type: "other_mouse_up", button: Int64(event.buttonNumber))
    }

    override func scrollWheel(with event: NSEvent) {
        receive(
            event,
            type: "scroll_wheel",
            deltaY: Int64(event.scrollingDeltaY.rounded()),
            deltaX: Int64(event.scrollingDeltaX.rounded())
        )
    }

    override func keyDown(with event: NSEvent) {
        receive(event, type: "key_down")
    }

    override func keyUp(with event: NSEvent) {
        receive(event, type: "key_up")
    }
}

final class TargetState {
    let outputURL: URL
    let servicePid: Int32
    var records: [EventRecord] = []
    var acceptedCount = 0
    var ignoredCount = 0
    var lastKeyCode: Int64?
    var receivedText = ""
    var isKeyWindow = false
    var isFirstResponder = false
    var activationCount = 0

    init(outputURL: URL, servicePid: Int32) {
        self.outputURL = outputURL
        self.servicePid = servicePid
    }

    func record(event: NSEvent, type: String, button: Int64? = nil, deltaY: Int64? = nil, deltaX: Int64? = nil) {
        let sourcePid = event.cgEvent?.getIntegerValueField(.eventSourceUnixProcessID) ?? 0
        let accepted = sourcePid == Int64(servicePid)
        if accepted {
            acceptedCount += 1
        } else {
            ignoredCount += 1
        }
        let keyCode = (event.type == .keyDown || event.type == .keyUp)
            ? Int64(event.keyCode)
            : nil
        if accepted, let keyCode {
            lastKeyCode = keyCode
        }
        if accepted, type == "key_down", let characters = event.characters, !characters.isEmpty {
            // This is deliberately sourced from accepted service events only.
            // Keep evidence bounded in case a driver accidentally holds a key.
            // The fixture deliberately sends the harmless A key. Normalize
            // Caps Lock/layout casing so the evidence remains stable while
            // still proving text came from an accepted service key event.
            receivedText.append(contentsOf: characters.lowercased())
            if receivedText.count > 256 {
                receivedText = String(receivedText.suffix(256))
            }
        }
        let location = event.cgEvent?.location ?? event.locationInWindow
        records.append(EventRecord(
            sequence: records.count + 1,
            type: type,
            timestamp: event.timestamp,
            sourcePid: sourcePid,
            accepted: accepted,
            x: location.x,
            y: location.y,
            keyCode: keyCode,
            button: button,
            deltaY: deltaY,
            deltaX: deltaX
        ))
        writeOutput(stopped: false, timedOut: false)
    }

    func updateFocus(window: NSWindow, view: NSView) {
        isKeyWindow = window.isKeyWindow
        isFirstResponder = window.firstResponder === view
    }

    func writeOutput(stopped: Bool, timedOut: Bool) {
        let state = OutputState(
            schemaVersion: 1,
            servicePid: servicePid,
            processPid: Int32(ProcessInfo.processInfo.processIdentifier),
            acceptedCount: acceptedCount,
            ignoredCount: ignoredCount,
            receivedText: receivedText,
            isKeyWindow: isKeyWindow,
            isFirstResponder: isFirstResponder,
            activationCount: activationCount,
            records: records,
            stopped: stopped,
            timedOut: timedOut
        )
        do {
            let data = try JSONEncoder().encode(state)
            try data.write(to: outputURL, options: .atomic)
        } catch {
            fputs("unable to write target state: \(error)\n", stderr)
        }
    }
}

private func usage() {
    fputs("usage: MacosControlTarget --output PATH --ready PATH --stop PATH --service-pid PID [--activate PATH] [--timeout-ms MS]\n", stderr)
}

private func argument(_ name: String, in arguments: [String]) -> String? {
    guard let index = arguments.firstIndex(of: name), index + 1 < arguments.count else { return nil }
    return arguments[index + 1]
}

let arguments = Array(CommandLine.arguments.dropFirst())
guard
    let outputPath = argument("--output", in: arguments),
    let readyPath = argument("--ready", in: arguments),
    let stopPath = argument("--stop", in: arguments),
    let servicePidValue = argument("--service-pid", in: arguments),
    let servicePid = Int32(servicePidValue),
    servicePid > 0
else {
    usage()
    exit(64)
}

let timeoutMs = Int(argument("--timeout-ms", in: arguments) ?? "30000") ?? 30_000
guard timeoutMs > 0 else {
    usage()
    exit(64)
}

let outputURL = URL(fileURLWithPath: outputPath)
let readyURL = URL(fileURLWithPath: readyPath)
let stopURL = URL(fileURLWithPath: stopPath)
let activateURL = argument("--activate", in: arguments).map(URL.init(fileURLWithPath:))
let targetState = TargetState(outputURL: outputURL, servicePid: servicePid)

let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.finishLaunching()

// NSScreen.screens is ordered with the primary display first. Prefer that
// display because the resident capture path's default `display:1` is the
// primary display and CGMainDisplayID() describes the same target.
let screen = NSScreen.screens.first ?? NSScreen.main
guard let screen else {
    fputs("no macOS screen is available\n", stderr)
    exit(2)
}
let visible = screen.visibleFrame
let contentSize = NSSize(width: 560, height: 300)
let origin = NSPoint(
    x: max(visible.minX + 24, visible.midX - contentSize.width / 2),
    y: max(visible.minY + 24, visible.midY - contentSize.height / 2)
)
let window = NSWindow(
    contentRect: NSRect(origin: origin, size: contentSize),
    styleMask: [.titled, .closable],
    backing: .buffered,
    defer: false
)
window.title = "Rdesk browser-control target"
window.isReleasedWhenClosed = false
window.acceptsMouseMovedEvents = true
window.level = .normal
let targetView = ControlTargetView(state: targetState, frame: NSRect(origin: .zero, size: contentSize))
window.contentView = targetView
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
window.makeKey()
window.makeFirstResponder(targetView)

let screenFrame = screen.frame
let backingScale = screen.backingScaleFactor
let quartzDisplayBounds = CGDisplayBounds(CGMainDisplayID())
let quartzScaleX = quartzDisplayBounds.width / max(screenFrame.width, 1)
let quartzScaleY = quartzDisplayBounds.height / max(screenFrame.height, 1)
let controlWindowRect = targetView.convert(targetView.bounds, to: nil)
let controlScreenRect = window.convertToScreen(controlWindowRect)
let controlQuartzRect = appKitRectToQuartz(
    controlScreenRect,
    screenFrame: screenFrame,
    displayBounds: quartzDisplayBounds,
    scaleX: quartzScaleX,
    scaleY: quartzScaleY
)
let controlQuartzPoint = appKitPointToQuartz(
    NSPoint(x: controlScreenRect.midX, y: controlScreenRect.midY),
    screenFrame: screenFrame,
    displayBounds: quartzDisplayBounds,
    scaleX: quartzScaleX,
    scaleY: quartzScaleY
)
let display = DesktopDisplay(
    frameX: screenFrame.origin.x,
    frameY: screenFrame.origin.y,
    frameWidth: screenFrame.width,
    frameHeight: screenFrame.height,
    scale: backingScale,
    quartzScaleX: quartzScaleX,
    quartzScaleY: quartzScaleY,
    pixelWidth: Int(CGDisplayPixelsWide(CGMainDisplayID())),
    pixelHeight: Int(CGDisplayPixelsHigh(CGMainDisplayID()))
)
let readyState = ReadyState(
    schemaVersion: 1,
    coordinateSystem: "quartz-global-top-left",
    servicePid: servicePid,
    windowFrame: CGRectCodable(appKitRectToQuartz(
        window.frame,
        screenFrame: screenFrame,
        displayBounds: quartzDisplayBounds,
        scaleX: quartzScaleX,
        scaleY: quartzScaleY
    )),
    windowFrameAppKit: CGRectCodable(window.frame),
    controlFrame: CGRectCodable(controlQuartzRect),
    controlFrameAppKit: CGRectCodable(controlScreenRect),
    controlPoint: PointCodable(controlQuartzPoint),
    controlPointAppKit: PointCodable(NSPoint(x: controlScreenRect.midX, y: controlScreenRect.midY)),
    quartzDisplayBounds: CGRectCodable(quartzDisplayBounds),
    nsScreenFrame: CGRectCodable(screenFrame),
    display: display,
    pid: Int32(ProcessInfo.processInfo.processIdentifier)
)
do {
    let data = try JSONEncoder().encode(readyState)
    try data.write(to: readyURL, options: .atomic)
    targetState.updateFocus(window: window, view: targetView)
    targetState.writeOutput(stopped: false, timedOut: false)
} catch {
    fputs("unable to write target readiness: \(error)\n", stderr)
    exit(1)
}

func pumpApplication(until: Date) {
    autoreleasepool {
        if let event = app.nextEvent(matching: .any, until: until, inMode: .default, dequeue: true) {
            app.sendEvent(event)
        }
        app.updateWindows()
    }
}

func activateTarget() {
    targetState.activationCount += 1
    app.activate(ignoringOtherApps: true)
    window.orderFrontRegardless()
    window.makeKey()
    window.makeFirstResponder(targetView)

    // Do not acknowledge the marker until WindowServer has made this target
    // key and the view is the actual first responder. This keeps a browser
    // driver from sending keyboard input to whichever app was foregrounded
    // during attended consent.
    let focusDeadline = Date().addingTimeInterval(1.5)
    while Date() < focusDeadline && (!window.isKeyWindow || window.firstResponder !== targetView) {
        pumpApplication(until: Date().addingTimeInterval(0.02))
    }
    targetState.updateFocus(window: window, view: targetView)
    targetState.writeOutput(stopped: false, timedOut: false)
}

func activationMarkerToken() -> String? {
    guard let attributes = try? FileManager.default.attributesOfItem(atPath: activateURL?.path ?? ""),
          let modified = attributes[.modificationDate] as? Date,
          let size = attributes[.size] as? NSNumber
    else {
        return nil
    }
    return "\(modified.timeIntervalSince1970):\(size.int64Value)"
}

let deadline = Date().addingTimeInterval(Double(timeoutMs) / 1000.0)
var activationToken: String?
while Date() < deadline && !FileManager.default.fileExists(atPath: stopURL.path) {
    if activateURL != nil, let token = activationMarkerToken(), token != activationToken {
        activationToken = token
        activateTarget()
    }
    pumpApplication(until: Date().addingTimeInterval(0.02))
    targetState.updateFocus(window: window, view: targetView)
}

let timedOut = !FileManager.default.fileExists(atPath: stopURL.path)
targetState.updateFocus(window: window, view: targetView)
targetState.writeOutput(stopped: !timedOut, timedOut: timedOut)
window.orderOut(nil)
app.setActivationPolicy(.prohibited)
exit(timedOut ? 3 : 0)
