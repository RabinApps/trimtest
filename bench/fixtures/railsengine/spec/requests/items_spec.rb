require "rails_helper"

RSpec.describe "engine and dummy routes", type: :request do
  it "serves the engine through the dummy mount" do
    get "/shop/items/200"
    expect(response.body).to eq("240")
  end

  it "serves the dummy's own controller" do
    get "/cart/100"
    expect(response.body).to eq("cart 120")
  end
end
