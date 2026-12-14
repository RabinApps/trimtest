defmodule Shop.Money do
  defstruct [:cents, :currency]

  def new(cents, currency \\ "USD"), do: %__MODULE__{cents: cents, currency: currency}

  def add(%__MODULE__{cents: a} = m, %__MODULE__{cents: b}), do: %{m | cents: a + b}
end
