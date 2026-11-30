import XCTest
import Core
@testable import Inventory

final class StockTests: XCTestCase {
    func testValue() {
        XCTAssertEqual(Stock(units: 4, unitPrice: Money(cents: 250)).value(), Money(cents: 1000))
    }

    func testCanFill() {
        let s = Stock(units: 5, unitPrice: Money(cents: 1))
        XCTAssertTrue(s.canFill(5))
        XCTAssertFalse(s.canFill(6))
        XCTAssertFalse(s.canFill(0))
    }

    func testRemove() {
        var s = Stock(units: 5, unitPrice: Money(cents: 1))
        XCTAssertTrue(s.remove(2))
        XCTAssertEqual(s.units, 3)
        XCTAssertFalse(s.remove(9))
        XCTAssertEqual(s.units, 3)
    }
}
