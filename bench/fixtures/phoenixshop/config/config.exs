import Config

config :phoenix, :json_library, Jason

config :shop, ShopWeb.Endpoint,
  secret_key_base: String.duplicate("a", 64),
  server: false,
  render_errors: [formats: [html: ShopWeb.ErrorHTML]]

config :logger, level: :warning
