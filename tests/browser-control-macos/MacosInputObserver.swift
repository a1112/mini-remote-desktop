import CoreGraphics
import Foundation

private struct EventRecord: Encodable {
    let type: String
    let eventType: UInt32
    let timestamp: Double
    let x: Double
    let y: Double
    let keyCode: Int64?
    let button: Int64?
    let deltaY: Int64?
    let deltaX: Int64?
    let flags: UInt64
    let sourcePid: Int64
}

private final class ObserverState {
    let outputURL: URL
    let readyURL: URL
    let stopURL: URL
    let servicePID: Int64
    let deadline: Date
    var records: [EventRecord] = []

    init(outputURL: URL, readyURL: URL, stopURL: URL, servicePID: Int64, timeoutMs: Int) {
        self.outputURL = outputURL
        self.readyURL = readyURL
        self.stopURL = stopURL
        self.servicePID = servicePID
        self.deadline = Date().addingTimeInterval(Double(timeoutMs) / 1000.0)
    }

    func append(_ record: EventRecord) {
        records.append(record)
    }

    func writeReadyFile() throws {
        try Data("ready\n".utf8).write(to: readyURL, options: .atomic)
    }

    func writeOutput() throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        var data = Data()
        for record in records {
            data.append(try encoder.encode(record))
            data.append(0x0A)
        }
        try data.write(to: outputURL, options: .atomic)
    }
}

private func eventName(_ type: CGEventType) -> String {
    switch type {
    case .mouseMoved: return "mouse_moved"
    case .leftMouseDown: return "left_mouse_down"
    case .leftMouseUp: return "left_mouse_up"
    case .rightMouseDown: return "right_mouse_down"
    case .rightMouseUp: return "right_mouse_up"
    case .otherMouseDown: return "other_mouse_down"
    case .otherMouseUp: return "other_mouse_up"
    case .leftMouseDragged: return "left_mouse_dragged"
    case .rightMouseDragged: return "right_mouse_dragged"
    case .otherMouseDragged: return "other_mouse_dragged"
    case .keyDown: return "key_down"
    case .keyUp: return "key_up"
    case .scrollWheel: return "scroll_wheel"
    default: return "event_\(type.rawValue)"
    }
}

private func recordEvent(_ type: CGEventType, _ event: CGEvent, _ state: ObserverState) {
    let record = EventRecord(
        type: eventName(type),
        eventType: type.rawValue,
        timestamp: Double(event.timestamp) / 1_000_000_000.0,
        x: event.location.x,
        y: event.location.y,
        keyCode: type == .keyDown || type == .keyUp
            ? event.getIntegerValueField(.keyboardEventKeycode)
            : nil,
        button: type == .otherMouseDown || type == .otherMouseUp || type == .otherMouseDragged
            ? event.getIntegerValueField(.mouseEventButtonNumber)
            : nil,
        deltaY: type == .scrollWheel
            ? event.getIntegerValueField(.scrollWheelEventDeltaAxis1)
            : nil,
        deltaX: type == .scrollWheel
            ? event.getIntegerValueField(.scrollWheelEventDeltaAxis2)
            : nil,
        flags: event.flags.rawValue,
        sourcePid: event.getIntegerValueField(.eventSourceUnixProcessID)
    )
    state.append(record)
}

private func usage() {
    fputs("usage: MacosInputObserver --output PATH --ready PATH --stop PATH --service-pid PID [--timeout-ms MS]\n", stderr)
}

var outputPath: String?
var readyPath: String?
var stopPath: String?
var servicePID: Int64?
var timeoutMs = 15_000
var index = 1
while index < CommandLine.arguments.count {
    switch CommandLine.arguments[index] {
    case "--output" where index + 1 < CommandLine.arguments.count:
        outputPath = CommandLine.arguments[index + 1]
        index += 2
    case "--ready" where index + 1 < CommandLine.arguments.count:
        readyPath = CommandLine.arguments[index + 1]
        index += 2
    case "--stop" where index + 1 < CommandLine.arguments.count:
        stopPath = CommandLine.arguments[index + 1]
        index += 2
    case "--service-pid" where index + 1 < CommandLine.arguments.count:
        servicePID = Int64(CommandLine.arguments[index + 1])
        index += 2
    case "--timeout-ms" where index + 1 < CommandLine.arguments.count:
        timeoutMs = Int(CommandLine.arguments[index + 1]) ?? timeoutMs
        index += 2
    default:
        usage()
        exit(64)
    }
}

guard let outputPath, let readyPath, let stopPath, let servicePID, servicePID > 0, timeoutMs > 0 else {
    usage()
    exit(64)
}

private let state = ObserverState(
    outputURL: URL(fileURLWithPath: outputPath),
    readyURL: URL(fileURLWithPath: readyPath),
    stopURL: URL(fileURLWithPath: stopPath),
    servicePID: servicePID,
    timeoutMs: timeoutMs
)

guard CGPreflightListenEventAccess() else {
    fputs("macOS Input Monitoring permission is unavailable for the listen-only observer\n", stderr)
    exit(2)
}

let eventMask = CGEventMask(
    [
        CGEventType.mouseMoved,
        CGEventType.leftMouseDown,
        CGEventType.leftMouseUp,
        CGEventType.rightMouseDown,
        CGEventType.rightMouseUp,
        CGEventType.otherMouseDown,
        CGEventType.otherMouseUp,
        CGEventType.leftMouseDragged,
        CGEventType.rightMouseDragged,
        CGEventType.otherMouseDragged,
        CGEventType.keyDown,
        CGEventType.keyUp,
        CGEventType.scrollWheel,
    ].reduce(into: CGEventMask(0)) { mask, type in
        mask |= CGEventMask(1) << CGEventMask(type.rawValue)
    }
)

let callback: CGEventTapCallBack = { _, type, event, userInfo in
    guard let userInfo else { return Unmanaged.passUnretained(event) }
    let state = Unmanaged<ObserverState>.fromOpaque(userInfo).takeUnretainedValue()
    // mrd-service creates the Quartz event source itself.  CoreGraphics stamps
    // the posted event with the creating process' Unix PID; there is no
    // application-defined marker to rely on here.  Keep the tap listen-only so
    // the foreground app still receives the exact same native events.
    let sourcePid = event.getIntegerValueField(.eventSourceUnixProcessID)
    guard sourcePid == state.servicePID else {
        return Unmanaged.passUnretained(event)
    }
    recordEvent(type, event, state)
    return Unmanaged.passUnretained(event)
}

private let statePointer = Unmanaged.passUnretained(state).toOpaque()
guard let tap = CGEvent.tapCreate(
    tap: .cgSessionEventTap,
    place: .headInsertEventTap,
    options: .listenOnly,
    eventsOfInterest: eventMask,
    callback: callback,
    userInfo: statePointer
) else {
    fputs("unable to create macOS CGEvent tap; Input Monitoring permission may be missing\n", stderr)
    exit(2)
}

guard let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0) else {
    fputs("unable to create macOS CGEvent run-loop source\n", stderr)
    exit(1)
}

let runLoop = CFRunLoopGetMain()
CFRunLoopAddSource(runLoop, source, .commonModes)
CGEvent.tapEnable(tap: tap, enable: true)
do {
    try state.writeReadyFile()
} catch {
    fputs("unable to write observer ready file: \(error)\n", stderr)
    exit(1)
}

while !FileManager.default.fileExists(atPath: state.stopURL.path) && Date() < state.deadline {
    CFRunLoopRunInMode(.defaultMode, 0.05, true)
}

CGEvent.tapEnable(tap: tap, enable: false)
CFRunLoopRemoveSource(runLoop, source, .commonModes)
do {
    try state.writeOutput()
} catch {
    fputs("unable to write observer output: \(error)\n", stderr)
    exit(1)
}

if FileManager.default.fileExists(atPath: state.stopURL.path) {
    exit(0)
}
fputs("observer timed out after \(timeoutMs)ms with \(state.records.count) service events\n", stderr)
exit(3)
