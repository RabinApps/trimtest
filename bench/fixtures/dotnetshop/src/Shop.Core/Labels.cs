namespace Shop.Core;

[AttributeUsage(AttributeTargets.Method)]
public sealed class LabelAttribute : Attribute
{
    public string Text { get; }
    public LabelAttribute(string text) => Text = text;
}

public static class Receipt
{
    [Label("due")]
    public static string Render(Money m) => $"{m.Currency} {Pricing.Total(m.Cents)}";

    public static string LabelOf() =>
        ((LabelAttribute)Attribute.GetCustomAttribute(typeof(Receipt).GetMethod(nameof(Render))!, typeof(LabelAttribute))!).Text;
}
