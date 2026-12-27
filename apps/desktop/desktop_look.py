"""Shared Tk styling for the small desktop client. Headless readers never import Tk."""

CARD = "#fafbff"
INK = "#192139"
SOFT = "#53617c"
ACCENT = "#4955dd"


def palette(root):
    from tkinter import ttk

    style = ttk.Style(root)
    if "clam" in style.theme_names() and style.theme_use() != "clam":
        style.theme_use("clam")
    root.configure(background=CARD)
    style.configure(".", background=CARD, foreground=INK, troughcolor=CARD)
    style.configure("Card.TFrame", background=CARD)
    style.configure("Card.TLabel", foreground=INK, background=CARD)
    style.configure("Key.Card.TLabel", foreground=SOFT)
    style.configure("Note.TLabel", foreground="#a03622")
    style.configure("TNotebook", background=CARD, borderwidth=0, tabmargins=0)
    style.configure("TNotebook.Tab", padding=(16, 7), lightcolor=CARD, darkcolor=CARD, borderwidth=0)
    style.map("TNotebook.Tab", background=[("selected", "#e7eaff"), ("!selected", CARD)],
              foreground=[("selected", ACCENT), ("!selected", SOFT)])
    style.configure("TEntry", padding=7, foreground=INK, fieldbackground="white",
                    bordercolor="#ccd3e4", lightcolor="white", darkcolor="white")
    style.map("TEntry", bordercolor=[("focus", ACCENT)])
    style.configure("TButton", padding=(5, 5), relief="flat", background="#edf0f8",
                    borderwidth=0, focuscolor="#bac4eb")
    style.map("TButton", background=[("pressed", "#d7dff9"), ("active", "#e3e9fc")])
    style.configure("Main.TButton", background=ACCENT, foreground="white", focuscolor="#b8bdff")
    style.map("Main.TButton", background=[("disabled", "#e7eaff"), ("active", "#3441c2")],
              foreground=[("disabled", SOFT), ("!disabled", "white")])
    style.configure("TSeparator", background="#dae2f2")


def icon(tk, root):
    """A small in-memory version of the application's chevron mark."""
    image = tk.PhotoImage(master=root, width=32, height=32)
    image.put("#545de8", to=(0, 0, 32, 32))
    for y in range(6, 25):
        offset = round((y - 6) * .54)
        for x in (16 - offset, 16 + offset):
            image.put("white", to=(x - 3, y, x + 3, y + 1))
        if y >= 18:
            width = (y - 16) // 2
            image.put("#98f7d4", to=(16 - width, y, 16 + width, y + 1))
    return image
