// Disposable target for the opt-in macOS desktop integration test.
// All state is synthetic. Record event kinds, never text or key values.
import AppKit

let interactive = CommandLine.arguments.contains("--interactive")

func record(_ marker: String) {
    FileHandle.standardOutput.write(Data((marker + "\n").utf8))
}

final class Pad: NSView {
    override func mouseDown(with event: NSEvent) { record("down") }
    override func mouseUp(with event: NSEvent) { record("up") }
    override func rightMouseDown(with event: NSEvent) { record("right-down") }
    override func rightMouseUp(with event: NSEvent) { record("right-up") }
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
    var monitor: Any?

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
        let pad = Pad(frame: NSRect(x: 15, y: 10, width: 328, height: 120))
        pad.setAccessibilityElement(true)
        pad.setAccessibilityLabel("Fixture pad")
        pad.setAccessibilityRole(.group)
        content.addSubview(pad)
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
            if event.type == .keyDown { record("key-down") }
            if event.type == .keyUp { record("key-up") }
            if event.type == .flagsChanged {
                record(event.modifierFlags.contains(.command) ? "command-down" : "command-up")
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
