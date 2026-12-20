defmodule ShopWeb.ItemController do
  use ShopWeb, :controller

  # The controller renders through ItemHTML (a view module with embedded templates) without naming it:
  # `formats: [:html]` makes Phoenix derive ShopWeb.ItemHTML from the controller's name.
  def show(conn, %{"id" => id}) do
    case Shop.Catalog.get(id) do
      {:ok, item} -> render(conn, :show, item: item)
      :error -> conn |> put_status(404) |> text("no such item")
    end
  end

  def total(conn, %{"ids" => ids}) do
    text(conn, to_string(Shop.Catalog.total(String.split(ids, ","))))
  end
end
