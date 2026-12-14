class DummyCartsController < ActionController::Base
  def show
    render plain: DummyCart.label(params[:cents].to_i)
  end
end
