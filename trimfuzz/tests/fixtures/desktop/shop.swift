// A small shop made with AppKit. Its argument says which bug it has. Built with `swiftc` alone.
import AppKit

let bug = CommandLine.arguments.dropFirst().first ?? ""

@MainActor
final class Shop: NSObject, NSApplicationDelegate, NSTextFieldDelegate {
    var cart = 0
    let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 300, height: 260), styleMask: [.titled, .closable], backing: .buffered, defer: false)

    func applicationDidFinishLaunching(_: Notification) {
        let all: [(String, Selector)] = [("Add", #selector(add)), ("Empty", #selector(empty)), ("Pay", #selector(pay)), ("About", #selector(about))]
        let field = NSTextField(string: "")
        let stack = NSStackView(views: all.map { NSButton(title: $0.0, target: self, action: $0.1) } + [field])
        stack.orientation = .vertical
        window.title = "Shop"
        window.contentView = stack
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_: NSApplication) -> Bool { true }

    @objc func add() { cart += 1 }
    @objc func empty() { cart = 0 }

    @objc func pay() {
        if cart < 2 { return }
        if bug == "crash" { fatalError("cannot pay") }
        if bug == "hang" { Thread.sleep(forTimeInterval: 1000) }
    }

    @objc func about() {
        let alert = NSAlert()
        alert.messageText = "A shop"
        alert.beginSheetModal(for: window)
    }
}

// It runs on the main thread, which the compiler does not know in a file with this name.
MainActor.assumeIsolated {
    let shop = Shop()
    NSApplication.shared.setActivationPolicy(.regular)
    NSApplication.shared.delegate = shop
    NSApplication.shared.run()
}
