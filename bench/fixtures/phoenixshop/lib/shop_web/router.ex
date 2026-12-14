defmodule ShopWeb.Router do
  use Phoenix.Router

  pipeline :browser do
    plug :accepts, ["html"]
  end

  # `scope "/shop", ShopWeb` prefixes every controller below with ShopWeb: the router never names
  # ShopWeb.ItemController in full, so a tracer that only reads fully-qualified module names loses the edge.
  scope "/shop", ShopWeb do
    pipe_through :browser
    get "/items/:id", ItemController, :show
    get "/total", ItemController, :total
  end
end
