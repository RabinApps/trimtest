"""A small shop made with GTK 3. Its argument says which bug it has."""
import os
import signal
import sys
import time

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

signal.signal(signal.SIGINT, signal.SIG_DFL)
bug = sys.argv[1] if len(sys.argv) > 1 else ""
if bug == "start" or (bug == "screen" and "WAYLAND_DISPLAY" in os.environ):
    os.abort()
cart = 0
eaten = []
paid = []


def show():
    label.set_text(str(cart))


def add(_):
    global cart
    cart += 1
    show()


def empty(_):
    global cart
    cart = 0
    show()


def pay(_):
    if bug == "both" and paid:
        os.abort()
    if bug == "both":
        paid.append(cart)
        raise ValueError("no money")
    if cart < 2:
        return
    if bug == "crash":
        os.abort()
    if bug == "error":
        raise ValueError(f"cannot pay for {cart}")
    if bug == "hang":
        time.sleep(1000)
    if bug == "memory":
        eaten.append(b"x" * 700_000_000)
    if bug == "exit":
        sys.exit(3)


def typed(entry):
    if bug == "text" and len(entry.get_text()) > 1000:
        os.abort()


def about(_):
    # Until it is closed, GTK does not answer those who ask what is on the screen.
    dialog = Gtk.MessageDialog(transient_for=window, modal=True, buttons=Gtk.ButtonsType.OK, text="A shop")
    dialog.run()
    dialog.destroy()


def ask(_):
    dialog = Gtk.MessageDialog(transient_for=window, modal=True, buttons=Gtk.ButtonsType.OK, text="Thank you")
    dialog.connect("response", answered)
    dialog.show()


def answered(dialog, _):
    dialog.destroy()
    # Only someone who reached past the dialog could have done this.
    if open(mark).read():
        os.abort()


def behind(_):
    if any(w.get_modal() and w.get_visible() for w in Gtk.Window.list_toplevels()):
        open(mark, "w").write("x")


mark = os.path.join(os.environ["HOME"], "mark")
# Every session has a home of its own, so this is never there.
assert not os.path.exists(mark)
open(mark, "w").close()
window = Gtk.Window(title="Shop")
box = Gtk.VBox()
window.add(box)
label = Gtk.Label(label="0")
box.add(label)
for name, action in (("Add", add), ("Empty", empty), ("Pay", pay), ("About", about), ("Ask", ask), ("Behind", behind)):
    button = Gtk.Button(label=name)
    button.connect("clicked", action)
    box.add(button)
entry = Gtk.Entry()
entry.connect("changed", typed)
box.add(entry)
window.connect("destroy", Gtk.main_quit)
window.show_all()
Gtk.main()
