defmodule Shop.MoneyStringTest do
  use ExUnit.Case, async: true

  # Reaches lib/shop/money_string.ex only through String.Chars dispatch, never by name.
  test "interpolates through the protocol" do
    assert "#{Shop.Money.new(1999)}" == "19.99 USD"
    assert to_string(Shop.Money.new(205, "EUR")) == "2.05 EUR"
  end
end
