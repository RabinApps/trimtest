public enum Tax {
    public static func apply(to price: Money, ratePercent: Int) -> Money {
        if ratePercent < 0 {
            return price
        }
        return Money(cents: price.cents + price.cents * ratePercent / 100)
    }

    public static func exempt(category: String, wholesale: Bool) -> Bool {
        return category == "food" && wholesale
    }
}
