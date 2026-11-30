public struct Money: Equatable {
    public let cents: Int
    public init(cents: Int) { self.cents = cents }

    public func adding(_ other: Money) -> Money {
        return Money(cents: cents + other.cents)
    }

    public func isFree() -> Bool {
        return cents == 0
    }

    public func exceeds(_ limit: Money) -> Bool {
        return cents > limit.cents
    }
}
