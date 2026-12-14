require "rails"
require "action_controller/railtie"
require "acme_engine"

module Dummy
  class Application < Rails::Application
    config.root = File.expand_path("..", __dir__)
    config.load_defaults 6.1
    config.eager_load = false
    config.secret_key_base = "x" * 64
    config.logger = Logger.new(nil)
  end
end
