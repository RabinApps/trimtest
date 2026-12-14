defmodule ShopWeb.Endpoint do
  use Phoenix.Endpoint, otp_app: :shop

  plug Plug.Parsers, parsers: [:urlencoded], pass: ["*/*"]
  plug ShopWeb.Router
end
