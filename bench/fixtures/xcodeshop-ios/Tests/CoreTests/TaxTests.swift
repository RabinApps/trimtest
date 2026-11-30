import XCTest
@testable import Core

final class TaxTests: XCTestCase {
    func testApply() {
        XCTAssertEqual(Tax.apply(to: Money(cents: 1000), ratePercent: 20), Money(cents: 1200))
    }

    func testNegativeRateLeavesPriceAlone() {
        XCTAssertEqual(Tax.apply(to: Money(cents: 1000), ratePercent: -5), Money(cents: 1000))
    }

    func testExemptNeedsBothConditions() {
        XCTAssertTrue(Tax.exempt(category: "food", wholesale: true))
        XCTAssertFalse(Tax.exempt(category: "food", wholesale: false))
        XCTAssertFalse(Tax.exempt(category: "toys", wholesale: true))
    }
}
