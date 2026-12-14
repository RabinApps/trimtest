require "rails_helper"

RSpec.describe AcmeEngine::Pricing do
  it "adds the host app's tax rate" do
    expect(AcmeEngine::Pricing.total(100)).to eq(120)
  end
end
