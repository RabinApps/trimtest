import SwiftUI

// A host process for the test bundle: it only has to launch and stay alive. SwiftUI supplies the scene lifecycle
// that current iOS SDKs require.
@main
struct ShopApp: App {
    var body: some Scene {
        WindowGroup { Text("Shop") }
    }
}
