defmodule Shop.MoneyTest do
  use ExUnit.Case, async: true
  alias Shop.Money

  test "adds cents" do
    assert Money.add(Money.new(100), Money.new(250)).cents == 350
  end
end
