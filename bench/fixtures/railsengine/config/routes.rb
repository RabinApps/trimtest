AcmeEngine::Engine.routes.draw do
  get "items/:cents", to: "items#show"
end
