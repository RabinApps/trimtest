module AcmeEngine
  module Pricing
    def self.total(cents)
      cents + (cents * AcmeEngine.tax_rate).round
    end
  end
end
