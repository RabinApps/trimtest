using Shop.Core;
using Xunit;

namespace Shop.Tests;

public class PricingTests
{
    [Fact]
    public void TotalAddsTax() => Assert.Equal(110, Pricing.Total(100));

    [Fact]
    public void InternalsAreVisible() => Assert.Equal(7, Secret.Offset());
}
