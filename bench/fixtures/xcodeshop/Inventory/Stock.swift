import Core

public struct Stock {
    public private(set) var units: Int
    public let unitPrice: Money

    public init(units: Int, unitPrice: Money) {
        self.units = units
        self.unitPrice = unitPrice
    }

    public func value() -> Money {
        return Money(cents: unitPrice.cents * units)
    }

    public func canFill(_ order: Int) -> Bool {
        return order > 0 && order <= units
    }

    public mutating func remove(_ n: Int) -> Bool {
        if !canFill(n) {
            return false
        }
        units = units - n
        return true
    }
}
