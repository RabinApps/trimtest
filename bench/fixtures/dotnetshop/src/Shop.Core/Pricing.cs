namespace Shop.Core;

public static class Pricing
{
    public static long Total(long subtotal) => subtotal + (long)Math.Round(subtotal * Rates.Tax);
}
