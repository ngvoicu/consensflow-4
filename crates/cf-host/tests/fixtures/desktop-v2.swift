// Disposable target for the opt-in macOS desktop integration test.
// All state is synthetic. Record event kinds, never text or key values.
import AppKit

let interactive = CommandLine.arguments.contains("--interactive")

func record(_ marker: String) {
    FileHandle.standardOutput.write(Data((marker + "\n").utf8))
}

// Independently check the buttons, released key and shortcut flags.
// The key code is used in memory only and never written to the event file.
func checkReleased(key: CGKeyCode? = nil) {
    for source in [CGEventSourceStateID.hidSystemState, .combinedSessionState] {
        if CGEventSource.buttonState(source, button: .left) ||
            CGEventSource.buttonState(source, button: .right) ||
            key.map({ CGEventSource.keyState(source, key: $0) }) == true ||
            !CGEventSource.flagsState(source).intersection([.maskShift, .maskCommand]).isEmpty {
            return
        }
    }
    record("released")
}

// Accept the AX request without changing the value. Readback must stay
// unverified, with no keyboard retry into the newly focused neighbor.
final class UnchangedField: NSTextField {
    weak var neighbor: NSTextField?
    override func setAccessibilityValue(_ value: Any?) {
        guard let neighbor = neighbor, window?.makeFirstResponder(neighbor) == true,
              neighbor.currentEditor() != nil else { exit(7) }
        record("ax-unchanged")
    }
}

final class Pad: NSView {
    func checkCursor(_ event: NSEvent) {
        guard let window = window else { return }
        let visible = window.convertPoint(fromScreen: NSEvent.mouseLocation)
        let point = event.locationInWindow
        if bounds.contains(convert(visible, from: nil)) && hypot(point.x - visible.x, point.y - visible.y) <= 2 {
            record("visible-pointer")
        }
    }
    override func mouseDown(with event: NSEvent) {
        checkCursor(event)
        record("down")
        if event.clickCount == 2 { record("double") }
    }
    override func mouseUp(with event: NSEvent) {
        record("up")
        checkReleased()
    }
    override func rightMouseDown(with event: NSEvent) {
        checkCursor(event)
        record("right-down")
    }
    override func rightMouseUp(with event: NSEvent) {
        record("right-up")
        checkReleased()
    }
    override func mouseDragged(with event: NSEvent) { record("drag") }
    override func draw(_ dirtyRect: NSRect) {
        NSColor.systemTeal.setFill()
        bounds.fill()
    }
}

final class Fixture: NSObject, NSApplicationDelegate {
    let win = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 360, height: 260),
                       styleMask: [.titled, .closable], backing: .buffered, defer: false)
    let status = NSTextField(labelWithString: "Active account A")
    var focusSwitch: DispatchSourceSignal?
    var monitor: Any?
    var decoy: NSWindow?
    var pendingKey: CGKeyCode?

    func applicationDidResignActive(_ note: Notification) {
        if CommandLine.arguments.contains("--move-on-deactivate") {
            let origin = win.frame.origin
            win.setFrameOrigin(NSPoint(x: origin.x + 16, y: origin.y))
            if win.frame.origin != origin { record("moved") }
        }
    }

    @objc func quota() {
        record("quota")
        status.stringValue = "Fixture A available 73%"
    }
    @objc func menuAction() { record("menu") }

    func applicationDidFinishLaunching(_ note: Notification) {
        let bar = NSMenu()
        for title in ["CF4Fixture", "Fixture"] {
            let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            let sub = NSMenu(title: title)
            if title == "Fixture" {
                let demo = sub.addItem(withTitle: "Quota Demo", action: #selector(menuAction), keyEquivalent: "1")
                demo.target = self
                let opener = sub.addItem(withTitle: "Deschise recent", action: nil, keyEquivalent: "")
                let nested = NSMenu(title: opener.title)
                nested.addItem(withTitle: "Nested data", action: #selector(menuAction), keyEquivalent: "").target = self
                opener.submenu = nested
            }
            item.submenu = sub
            bar.addItem(item)
        }
        NSApp.mainMenu = bar
        win.title = "CF4 disposable quota"
        win.isReleasedWhenClosed = false
        let content = win.contentView!
        var parent = content
        for _ in 0..<24 {
            let group = NSView(frame: parent.bounds)
            group.setAccessibilityElement(true)
            group.setAccessibilityRole(.group)
            parent.addSubview(group)
            parent = group
        }
        let button = NSButton(title: "Usage Model Quota", target: self, action: #selector(quota))
        button.frame = NSRect(x: 10, y: 210, width: 205, height: 35)
        parent.addSubview(button)
        status.frame = NSRect(x: 16, y: 180, width: 300, height: 24)
        content.addSubview(status)
        let sibling = NSButton(title: "Unavailable", target: nil, action: nil)
        sibling.frame = NSRect(x: 16, y: 144, width: 150, height: 26)
        sibling.isEnabled = false
        content.addSubview(sibling)
        if CommandLine.arguments.contains("--protected") {
            let secure = NSSecureTextField(frame: NSRect(x: 175, y: 144, width: 150, height: 26))
            secure.isEditable = false
            secure.isSelectable = false
            secure.stringValue = "synthetic-canary"
            content.addSubview(secure)
            guard !secure.acceptsFirstResponder else { exit(3) }
            record("unfocused-secure")
        }
        let pad = Pad(frame: NSRect(x: 15, y: 10, width: 328, height: 120))
        pad.setAccessibilityElement(true)
        pad.setAccessibilityLabel("Fixture pad")
        pad.setAccessibilityRole(.group)
        content.addSubview(pad)
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp]) { event in
            if event.type == .keyDown {
                if self.pendingKey != nil { record("unexpected") }
                self.pendingKey = event.keyCode
                switch event.modifierFlags.intersection([.shift, .command, .control, .option]) {
                case []: record("plain")
                case [.shift]: record("shifted")
                case [.command]: record("commanded")
                case [.command, .shift]: record("command-shifted")
                default: record("unexpected")
                }
                record("key-down")
            }
            if event.type == .keyUp {
                if self.pendingKey != event.keyCode { record("unexpected") }
                self.pendingKey = nil
                record("key-up")
                checkReleased(key: event.keyCode)
            }
            return event
        }
        win.center()
        if interactive {
            win.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
        } else {
            win.orderFrontRegardless()
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            guard !interactive || (self.win.isKeyWindow && NSApp.isActive) else { exit(2) }
            if CommandLine.arguments.contains("--unchanged") {
                let field = UnchangedField(frame: NSRect(x: 25, y: 80, width: 290, height: 30))
                field.setAccessibilityLabel("Fixture editor")
                content.addSubview(field)
                let neighbor = NSTextField(frame: NSRect(x: 25, y: 30, width: 290, height: 30))
                neighbor.setAccessibilityLabel("Fixture neighbor")
                content.addSubview(neighbor)
                field.neighbor = neighbor
                guard self.win.makeFirstResponder(field), field.currentEditor() != nil else { exit(5) }
            }
            if CommandLine.arguments.contains("--cell-editor") {
                // A focused editor inside an AXCell takes the guarded PID
                // keyboard route. Change first responder only on test request.
                let cell = NSView(frame: NSRect(x: 25, y: 80, width: 290, height: 30))
                cell.setAccessibilityElement(true)
                cell.setAccessibilityRole(.cell)
                content.addSubview(cell)
                let editor = NSTextField(frame: cell.bounds)
                editor.setAccessibilityLabel("Fixture editor")
                cell.addSubview(editor)
                let neighbor = NSTextField(frame: NSRect(x: 25, y: 30, width: 290, height: 30))
                neighbor.setAccessibilityLabel("Fixture neighbor")
                content.addSubview(neighbor)
                guard self.win.makeFirstResponder(editor), editor.currentEditor() != nil else { exit(5) }
                signal(SIGUSR1, SIG_IGN)
                let change = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .main)
                change.setEventHandler {
                    guard self.win.isKeyWindow, self.win.makeFirstResponder(neighbor),
                          neighbor.currentEditor() != nil, editor.currentEditor() == nil else { exit(6) }
                    record("neighbor")
                }
                self.focusSwitch = change
                change.resume()
            }
            if CommandLine.arguments.contains("--decoy") {
                let other = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 250, height: 180),
                                     styleMask: [.titled], backing: .buffered, defer: false)
                self.decoy = other
                other.title = self.win.title
                other.center()
                other.makeKeyAndOrderFront(nil)
                guard other.isKeyWindow else { exit(4) }
                record("decoy")
                _ = NotificationCenter.default.addObserver(forName: NSWindow.didBecomeKeyNotification,
                                                           object: self.win, queue: .main) { _ in
                    record("original")
                }
            }
            record("ready \(self.win.windowNumber)")
        }
        // Never leave an unattended window if the test parent exits abruptly.
        DispatchQueue.main.asyncAfter(deadline: .now() + 90) { NSApp.terminate(nil) }
    }
}

let app = NSApplication.shared
let fixture = Fixture()
app.setActivationPolicy(interactive ? .regular : .accessory)
app.delegate = fixture
app.run()
