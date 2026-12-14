defmodule ShopWeb.ItemControllerTest do
  use ExUnit.Case, async: true
  import Phoenix.ConnTest
  import Plug.Conn, only: [put_req_header: 3]

  @endpoint ShopWeb.Endpoint

  setup_all do
    start_supervised!(ShopWeb.Endpoint)
    :ok
  end

  # Exercises router -> controller -> view module -> .heex template -> Catalog -> Money + protocol impl.
  test "shows an item through the router, the controller, the view and its template" do
    conn = get(build_conn(), "/shop/items/2")
    body = html_response(conn, 200)
    assert body =~ "<h1>GADGET</h1>"
    assert body =~ "Price: 19.99 USD"
  end

  test "unknown item is a 404" do
    conn = get(put_req_header(build_conn(), "accept", "text/html"), "/shop/items/9")
    assert response(conn, 404) == "no such item"
  end

  test "totals through the protocol" do
    conn = get(build_conn(), "/shop/total?ids=1,2")
    assert response(conn, 200) == "22.49 USD"
  end
end
