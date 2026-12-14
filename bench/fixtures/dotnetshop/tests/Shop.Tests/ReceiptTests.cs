using Shop.Core;
using Xunit;

namespace Shop.Tests;

public class ReceiptTests
{
    [Fact]
    public void Renders() => Assert.Equal("USD 220", Receipt.Render(new Money(200)));

    [Fact]
    public void ReadsTheAttribute() => Assert.Equal("due", Receipt.LabelOf());
}
