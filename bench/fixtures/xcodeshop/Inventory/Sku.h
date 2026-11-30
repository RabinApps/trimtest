#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

/// Checks a stock-keeping unit code: three letters, a dash, four digits.
BOOL SkuIsValid(NSString *code);

NS_ASSUME_NONNULL_END
