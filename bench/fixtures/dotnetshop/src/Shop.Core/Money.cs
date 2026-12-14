namespace Shop.Core;

// A record: the compiler writes the members, so the file has almost no lines of its own to cover.
public record Money(long Cents, string Currency = "USD");
