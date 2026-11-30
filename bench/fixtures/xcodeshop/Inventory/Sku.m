#import "Sku.h"

BOOL SkuIsValid(NSString *code) {
    if (code.length != 8) {
        return NO;
    }
    return [code characterAtIndex:3] == '-';
}
