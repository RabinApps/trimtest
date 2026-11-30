import AppKit

// A host process for the test bundle: it must stay alive, so run the loop without showing anything.
let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
app.run()
