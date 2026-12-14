module AcmeEngine
  # `Pricing` is never required: Zeitwerk loads app/models/acme_engine/pricing.rb on first reference.
  class ItemsController < ActionController::Base
    def show
      render plain: Pricing.total(params[:cents].to_i)
    end
  end
end
