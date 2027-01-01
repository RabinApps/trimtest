// Taps, types and swipes in an app, as trimfuzz says. trimfuzz builds and starts this. See src/engines/ios/runner.rs.
import XCTest

/// What to do. Without `actions` it chooses them itself, from the seed.
struct Plan: Decodable {
    let app: String
    /// The app was started already, by one who reads what it prints.
    let running: Bool
    let trace: String
    let seed: UInt64
    let count: Int
    let seconds: Double
    let avoid: [String]
    let actions: [Action]?
}

/// One step. An element is known by its type and name, so that a replay still finds it when it has moved.
struct Action: Codable {
    var kind: String
    var type: String?
    var name: String?
    /// Which one, when several have this type and name.
    var nth: Int?
    var text: String?
    /// Where a swipe starts and ends, as parts of the screen.
    var from: [Double]?
    var to: [Double]?
}

/// SplitMix64, so that a seed gives the same choices on every system.
struct Random {
    var state: UInt64

    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }

    mutating func below(_ n: Int) -> Int { Int(next() % UInt64(n)) }

    mutating func pick<T>(_ items: [T]) -> T { items[below(items.count)] }

    mutating func part() -> Double { Double(below(81) + 10) / 100 }
}

/// Writes a line for each step before it is done, so that trimfuzz knows the last one before a crash.
final class Trace {
    private let file: FileHandle

    init(_ path: String) throws {
        file = try FileHandle(forWritingTo: URL(fileURLWithPath: path))
        file.seekToEndOfFile()
    }

    func write<T: Encodable>(_ key: String, _ value: T) {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        if var line = try? encoder.encode([key: value]) {
            line.append(10)
            file.write(line)
        }
    }
}

struct Element {
    let type: String
    let name: String
    let frame: CGRect
}

final class Fuzz: XCTestCase {
    static let controls: [XCUIElement.ElementType: String] = [
        .button: "button", .cell: "cell", .link: "link", .switch: "switch", .toggle: "toggle", .slider: "slider", .tab: "tab",
        .segmentedControl: "segment", .menuItem: "menu item", .checkBox: "check box", .stepper: "stepper",
    ]
    static let fields: [XCUIElement.ElementType: String] = [
        .textField: "text field", .secureTextField: "secure field", .searchField: "search field", .textView: "text view",
    ]
    /// These can react too, above all in apps that draw their own controls.
    static let others: [XCUIElement.ElementType: String] = [.staticText: "text", .image: "image", .other: "element"]
    static let texts = [
        "a", "0", "-1", "99999999999999999999", "1e999", "0.1", " ", "''\"", "%s%n", "<b>", "../", "\u{e9}\u{301}", "\u{1F469}\u{200D}\u{1F680}", "\u{202E}abc",
        "2026-02-30", "null", String(repeating: "x", count: 100),
    ]

    /// A step that does not work, for example because the element has just gone, is no reason to stop.
    override func record(_ issue: XCTIssue) {
        print("trimfuzz: \(issue.compactDescription)")
    }

    @MainActor
    func testFuzz() throws {
        continueAfterFailure = true
        guard let path = ProcessInfo.processInfo.environment["TRIMFUZZ_PLAN"] else { return }
        let plan = try JSONDecoder().decode(Plan.self, from: Data(contentsOf: URL(fileURLWithPath: path)))
        let trace = try Trace(plan.trace)
        let app = XCUIApplication(bundleIdentifier: plan.app)
        XCUIDevice.shared.orientation = .portrait
        if plan.running { app.activate() } else { app.launch() }
        let deadline = Date().addingTimeInterval(plan.seconds)
        guard app.wait(for: .runningForeground, timeout: 60) || app.state == .notRunning else {
            trace.write("end", "the app did not come to the front")
            return
        }
        trace.write("started", true)
        var session = Session(app: app, trace: trace, avoid: plan.avoid.compactMap { try? NSRegularExpression(pattern: $0, options: .caseInsensitive) }, random: Random(state: plan.seed))
        trace.write("end", session.run(plan, until: deadline))
    }
}

@MainActor
struct Session {
    let app: XCUIApplication
    let trace: Trace
    let avoid: [NSRegularExpression]
    var random: Random

    /// Says how it ended.
    mutating func run(_ plan: Plan, until deadline: Date) -> String {
        if let actions = plan.actions {
            for (at, action) in actions.enumerated() {
                if Date() > deadline { return "time" }
                guard alive() else { return "gone" }
                trace.write("do", action)
                // What it looks for may need a moment to appear.
                if !perform(action), !waitAndPerform(action) {
                    if !alive() { return "gone" }
                    trace.write("missed", at)
                }
            }
        } else {
            for _ in 0..<plan.count {
                if Date() > deadline { return "time" }
                guard alive() else { return "gone" }
                let action = choose()
                trace.write("do", action)
                _ = perform(action)
            }
        }
        // The last step may need a moment to bring the app down.
        Thread.sleep(forTimeInterval: 1)
        return alive() ? "done" : "gone"
    }

    /// Brings the app back when a step has led out of it. False when it has ended.
    func alive() -> Bool {
        if app.state == .runningForeground { return true }
        if app.state != .notRunning {
            trace.write("left", true)
            app.activate()
        }
        return app.state != .notRunning
    }

    func elements() -> [Element] {
        guard let root = try? app.snapshot() else { return [] }
        let screen = root.frame
        // From the top of the keyboard down, nothing belongs to the app. The keys for dictation and emoji lie below the
        // keyboard's own frame.
        var end = screen.maxY
        func look(_ node: XCUIElementSnapshot) {
            if node.elementType == .keyboard, node.frame.height > 1 { end = min(end, node.frame.minY) }
            node.children.forEach(look)
        }
        look(root)
        var found: [Element] = []
        func visit(_ node: XCUIElementSnapshot) {
            let known = Fuzz.controls[node.elementType] ?? Fuzz.fields[node.elementType] ?? Fuzz.others[node.elementType]
            let name = [node.identifier, node.label, node.placeholderValue ?? ""].first { !$0.isEmpty } ?? ""
            let centre = CGPoint(x: node.frame.midX, y: node.frame.midY)
            let nameless = Fuzz.others[node.elementType] != nil && name.isEmpty
            if let type = known, node.isEnabled, !nameless, node.frame.width > 1, node.frame.height > 1, screen.contains(centre), centre.y < end {
                found.append(Element(type: type, name: String(name.prefix(200)), frame: node.frame))
            }
            // The keys of the keyboard would be most of all elements.
            for child in node.children where child.elementType != .keyboard { visit(child) }
        }
        visit(root)
        return found
    }

    func avoided(_ element: Element) -> Bool {
        avoid.contains { $0.firstMatch(in: element.name, range: NSRange(element.name.startIndex..., in: element.name)) != nil }
    }

    mutating func choose() -> Action {
        let all = elements()
        let allowed = all.indices.filter { !avoided(all[$0]) }
        let of = { (types: Dictionary<XCUIElement.ElementType, String>.Values) in allowed.filter { types.contains(all[$0].type) } }
        let (controls, fields, others) = (of(Fuzz.controls.values), of(Fuzz.fields.values), of(Fuzz.others.values))
        let dice = random.below(100)
        func on(_ kind: String, _ index: Int, _ text: String? = nil) -> Action {
            let element = all[index]
            let nth = all[..<index].filter { $0.type == element.type && $0.name == element.name }.count
            return Action(kind: kind, type: element.type, name: element.name, nth: nth == 0 ? nil : nth, text: text)
        }
        if dice < 60, !controls.isEmpty { return on("tap", random.pick(controls)) }
        if dice < 80, !fields.isEmpty { 
            // Return closes the keyboard in most apps, or sends what was typed.
            return on("type", random.pick(fields), random.pick(Fuzz.texts) + (random.below(2) == 0 ? "\n" : ""))
        }
        if dice < 88, !others.isEmpty { return on("tap", random.pick(others)) }
        if dice == 98 { return Action(kind: "background") }
        if dice == 99 { return Action(kind: "rotate") }
        // From the left edge, which goes back in most apps, or anywhere.
        let from = random.below(3) == 0 ? [0.0, 0.5] : [random.part(), random.part()]
        return Action(kind: "swipe", from: from, to: [random.part(), from[0] == 0 ? 0.5 : random.part()])
    }

    func waitAndPerform(_ action: Action) -> Bool {
        for _ in 0..<4 {
            Thread.sleep(forTimeInterval: 0.5)
            if app.state == .notRunning { return false }
            if perform(action) { return true }
        }
        return false
    }

    /// False when the element is not there.
    func perform(_ action: Action) -> Bool {
        switch action.kind {
        case "tap", "type":
            let same = elements().filter { $0.type == action.type && $0.name == action.name }
            guard let element = same.dropFirst(action.nth ?? 0).first else { return false }
            let place = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: element.frame.midX, dy: element.frame.midY))
            place.tap()
            if action.kind == "type", app.state == .runningForeground { app.typeText(action.text ?? "") }
        case "swipe":
            guard let from = action.from, let to = action.to, from.count == 2, to.count == 2 else { return false }
            let start = app.coordinate(withNormalizedOffset: CGVector(dx: from[0], dy: from[1]))
            start.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: to[0], dy: to[1])))
        case "background":
            XCUIDevice.shared.press(.home)
            Thread.sleep(forTimeInterval: 1)
            app.activate()
        case "rotate":
            XCUIDevice.shared.orientation = XCUIDevice.shared.orientation == .portrait ? .landscapeLeft : .portrait
        default:
            return false
        }
        return true
    }
}
