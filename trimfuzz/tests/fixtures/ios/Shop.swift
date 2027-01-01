// A small app that breaks when someone pays for two things or more. build.sh chooses how.
import SwiftUI

@main
struct ShopApp: App {
    var body: some Scene {
        WindowGroup { ShopView() }
    }
}

struct ShopView: View {
    @State private var cart: [Int] = []
    @State private var note = ""

    var body: some View {
        VStack(spacing: 24) {
            Text("\(cart.count) in the cart")
            TextField("Note", text: $note).textFieldStyle(.roundedBorder)
            Button("Add") { cart.append(7) }
            Button("Remove") { cart = [] }
            Button("Pay") { pay(cart) }
            Button("Delete everything") { fatalError("trimfuzz tapped what it must avoid") }
        }
        .buttonStyle(.borderedProminent)
        .padding()
    }
}

@inline(never)
func pay(_ cart: [Int]) {
    guard cart.count >= 2 else { return }
    #if CRASH
    print(cart[cart.count])
    #elseif EXCEPTION
    NSException(name: .rangeException, reason: "no such thing in the cart", userInfo: nil).raise()
    #elseif HANG
    while true { usleep(1000) }
    #endif
}
