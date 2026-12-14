Rails.application.routes.draw do
  mount AcmeEngine::Engine => "/shop"
  get "/cart/:cents", to: "dummy_carts#show"
end
