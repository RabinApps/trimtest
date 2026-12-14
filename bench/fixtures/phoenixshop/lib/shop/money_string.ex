# A foreign protocol (String.Chars lives in Elixir itself) implemented for a local struct, in its own file:
# no module in this file is named by any caller, so only the protocol dispatch reaches it.
defimpl String.Chars, for: Shop.Money do
  def to_string(%{cents: cents, currency: currency}) do
    whole = div(cents, 100)
    frac = rem(cents, 100)
    pad = if frac < 10, do: "0", else: ""
    "#{whole}.#{pad}#{frac} #{currency}"
  end
end

# A protocol that belongs to a dependency (phoenix_html): the .heex template interpolates a Money, and this
# impl is what turns it into markup. Nothing in lib/ or test/ names it.
defimpl Phoenix.HTML.Safe, for: Shop.Money do
  def to_iodata(money), do: Plug.HTML.html_escape_to_iodata(to_string(money))
end
