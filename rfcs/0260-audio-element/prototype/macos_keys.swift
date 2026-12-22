// A window that prints when each key went down, by the keyboard's own time
// stamp (seconds since boot, the clock Core Audio's host time is on). Closes
// after 20 presses. Piped into `cpal-prototype keys`.
import AppKit

let wanted = 20
var pressed = 0
setbuf(stdout, nil)

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let window = NSWindow(
    contentRect: NSRect(x: 0, y: 0, width: 520, height: 200),
    styleMask: [.titled, .closable], backing: .buffered, defer: false)
window.title = "cpal prototype"
let label = NSTextField(labelWithString: "")
label.font = .systemFont(ofSize: 20)
label.alignment = .center
label.frame = NSRect(x: 10, y: 30, width: 500, height: 130)
label.maximumNumberOfLines = 4
window.contentView!.addSubview(label)

func show() {
    label.stringValue = "手指先放在 F 鍵上，用力按下去\n按住半秒再放開，大約一秒一次\n\n還要 \(wanted - pressed) 次"
}
show()
NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
    if !event.isARepeat {
        print("key \(event.timestamp)")
        pressed += 1
        show()
        if pressed == wanted {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { exit(0) }
        }
    }
    return nil
}
NotificationCenter.default.addObserver(
    forName: NSWindow.willCloseNotification, object: window, queue: nil) { _ in exit(0) }
print("now \(ProcessInfo.processInfo.systemUptime)")
window.center()
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
app.run()
