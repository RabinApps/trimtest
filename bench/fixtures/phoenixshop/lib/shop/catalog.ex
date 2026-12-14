defmodule Shop.Catalog do
  alias Shop.Money

  @items %{"1" => {"Widget", 250}, "2" => {"Gadget", 1999}}

  def get("" <> id) do
    case Map.fetch(@items, id) do
      {:ok, {name, cents}} -> {:ok, %{id: id, name: name, price: Money.new(cents)}}
      :error -> :error
    end
  end

  def total(ids) do
    ids
    |> Enum.flat_map(fn id -> with {:ok, item} <- get(id), do: [item.price], else: (_ -> []) end)
    |> Enum.reduce(Money.new(0), &Money.add(&2, &1))
  end
end
