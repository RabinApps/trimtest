"""A shop in a page of WebKitGTK, as Tauri shows one on Linux. Its bugs are errors in the page, which WebKitGTK writes nowhere."""
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gtk, WebKit2

PAGE = """<title>Shop</title>
<p id="count">0</p>
<button onclick="count.textContent = ++cart">Add</button>
<button onclick="if (cart) null.short">Short</button>
<button onclick="if (cart) Promise.reject(new RangeError('cart ' + cart))">Send</button>
<button onclick="console.error(new TypeError('handled'))">Log</button>
<script>
  let cart = 0;
</script>
"""
view = WebKit2.WebView()
view.load_html(PAGE, "http://localhost/shop.html")
window = Gtk.Window(title="Shop")
window.connect("destroy", Gtk.main_quit)
window.add(view)
window.show_all()
Gtk.main()
