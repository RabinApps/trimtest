require "acme_engine/engine"

module AcmeEngine
  # Set by the host application (the dummy app's initializer sets it): nothing in lib/ or app/ names that file.
  mattr_accessor :tax_rate, default: 0.1
end
