import XCTest
@testable import Core

final class MoneyTests: XCTestCase {
    func testAdding() {
        XCTAssertEqual(Money(cents: 150).adding(Money(cents: 50)), Money(cents: 200))
    }

    func testIsFree() {
        XCTAssertTrue(Money(cents: 0).isFree())
        XCTAssertFalse(Money(cents: 1).isFree())
    }

    func testExceeds() {
        XCTAssertTrue(Money(cents: 11).exceeds(Money(cents: 10)))
        XCTAssertFalse(Money(cents: 10).exceeds(Money(cents: 10)))
    }
}
