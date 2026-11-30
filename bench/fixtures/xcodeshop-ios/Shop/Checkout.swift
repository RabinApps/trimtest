import Core
import Inventory

public struct Checkout {
    public var stock: Stock
    public let ratePercent: Int

    public init(stock: Stock, ratePercent: Int) {
        self.stock = stock
        self.ratePercent = ratePercent
    }

    public mutating func quote(units: Int) -> Money? {
        if !stock.remove(units) {
            return nil
        }
        let net = Money(cents: stock.unitPrice.cents * units)
        return Tax.apply(to: net, ratePercent: ratePercent)
    }

    public func needsApproval(_ total: Money) -> Bool {
        return total.exceeds(Money(cents: 100_000)) && !total.isFree()
    }
}
