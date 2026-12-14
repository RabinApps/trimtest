class DummyCart
  def self.label(cents)
    "cart #{AcmeEngine::Pricing.total(cents)}"
  end
end
