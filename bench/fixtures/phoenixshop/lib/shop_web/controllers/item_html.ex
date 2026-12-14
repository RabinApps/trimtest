defmodule ShopWeb.ItemHTML do
  use ShopWeb, :html

  embed_templates "item_html/*"

  def label(item), do: String.upcase(item.name)
end
