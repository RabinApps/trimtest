import XCTest
import Core
import Inventory
@testable import Shop

final class CheckoutTests: XCTestCase {
    func testQuoteAddsTax() {
        var c = Checkout(stock: Stock(units: 10, unitPrice: Money(cents: 100)), ratePercent: 10)
        XCTAssertEqual(c.quote(units: 3), Money(cents: 330))
        XCTAssertEqual(c.stock.units, 7)
    }

    func testQuoteRefusesWhatIsNotInStock() {
        var c = Checkout(stock: Stock(units: 2, unitPrice: Money(cents: 100)), ratePercent: 10)
        XCTAssertNil(c.quote(units: 3))
    }

    func testApprovalThreshold() {
        let c = Checkout(stock: Stock(units: 1, unitPrice: Money(cents: 1)), ratePercent: 0)
        XCTAssertTrue(c.needsApproval(Money(cents: 100_001)))
        XCTAssertFalse(c.needsApproval(Money(cents: 100_000)))
    }
}
