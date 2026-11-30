#import <XCTest/XCTest.h>
#import "Sku.h"

@interface SkuTests : XCTestCase
@end

@implementation SkuTests

- (void)testValidCode {
    XCTAssertTrue(SkuIsValid(@"ABC-1234"));
}

- (void)testWrongLengthOrShape {
    XCTAssertFalse(SkuIsValid(@"ABC-12"));
    XCTAssertFalse(SkuIsValid(@"ABCD1234"));
}

@end
