namespace Shop.Core;

// Visible to the test assembly only, through InternalsVisibleTo.
internal static class Secret
{
    internal static int Offset() => 7;
}
