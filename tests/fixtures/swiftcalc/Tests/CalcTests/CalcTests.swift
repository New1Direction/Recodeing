import XCTest
@testable import Calc

final class CalcTests: XCTestCase {
    func testAdd() {
        XCTAssertEqual(Calc.add(2, 3), 5)
    }
}
