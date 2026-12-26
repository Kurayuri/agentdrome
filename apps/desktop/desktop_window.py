"""GTK 3 UI. Closing this process never manages the background host."""
from datetime import datetime
import signal
import sys
import threading
import time

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gio, GLib, Gtk

from desktop_bus import Tray, notify
from desktop_labels import STATUS, group_note, lines
from desktop_model import Alerts, local_day


def session_bus():
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        bus.set_exit_on_close(False)
        return bus
    except GLib.Error:
        return None


def label(text="", style=None, right=False):
    widget = Gtk.Label(label=text, xalign=1 if right else 0)
    widget.set_justify(Gtk.Justification.RIGHT if right else Gtk.Justification.LEFT)
    widget.set_line_wrap(True)
    if style:
        widget.get_style_context().add_class(style)
    return widget


class Desktop:
    def __init__(self, fetch, interval=60, tray=False, notifications=False, opener=None):
        self.fetch = fetch
        self.open_uri = opener or Gtk.show_uri_on_window
        self.closed = self.busy = False
        self.report = self.tray = self.alerts = None
        self.window = Gtk.Window(title="Agentdrome")
        self.window.set_name("agentdrome-summary")
        self.window.set_default_size(450, -1)
        self.window.set_icon_name("utilities-system-monitor")
        self.window.connect("delete-event", self.dismiss)
        self.window.connect("key-press-event", self.keyboard)
        self.build()
        self.window.show_all()
        self.bus = session_bus()
        if self.bus:
            self.bus.connect("closed", self.bus_closed)
            if tray:
                self.tray = Tray(self.bus, self.action, self.tray_changed)
            self.notifications.set_active(notifications)
        else:
            self.bus_closed()
        self.interval = interval
        self.day = local_day(time.time())
        self.timer = GLib.timeout_add_seconds(1, self.tick)
        self.refresh()

    def build(self):
        theme = Gtk.CssProvider()
        theme.load_from_data(b"""
            #agentdrome-summary .primary { font-size: 22px; font-weight: 700; }
            #agentdrome-summary .strong { font-weight: 600; }
            #agentdrome-summary .note { font-size: 12px; opacity: 0.78; }
        """)
        Gtk.StyleContext.add_provider_for_screen(
            self.window.get_screen(), theme, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        self.title = Gtk.HeaderBar(title="Agentdrome", subtitle="正在读取本机摘要", show_close_button=True)
        self.window.set_titlebar(self.title)
        self.retry = Gtk.Button.new_from_icon_name("view-refresh-symbolic", Gtk.IconSize.BUTTON)
        self.retry.set_tooltip_text("刷新本机摘要 (Ctrl+R)")
        self.retry.connect("clicked", lambda *_: self.refresh())
        self.title.pack_end(self.retry)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14, border_width=18)
        self.window.add(box)

        box.add(label("今日 · 本机会话与导入", "strong"))
        grid = Gtk.Grid(column_spacing=16, row_spacing=10)
        self.labels = {}
        fields = [("requests", "请求次数"), ("tokens", "Token 合计"), ("sources", "已计量分项"),
                  ("cost", "费用（USD）"), ("scheduled", "自动采集"), ("last", "最近采集成功"),
                  ("peers", "配对节点")]
        for i, (key, name) in enumerate(fields):
            caption = label(name, "dim-label")
            if key == "requests":
                self.count_label = caption
            grid.attach(caption, 0, i, 1, 1)
            style = "primary" if key == "requests" else "strong" if key == "tokens" else None
            value = label("—", style, right=True)
            value.set_hexpand(True)
            value.set_max_width_chars(34)
            grid.attach(value, 1, i, 1, 1)
            self.labels[key] = value
        box.add(grid)
        self.groups = label(style="note")
        self.groups.set_no_show_all(True)
        box.add(self.groups)
        box.add(Gtk.Separator())
        row = Gtk.Box(spacing=10, homogeneous=True)
        self.pages = []
        for key, text, shortcut in [("usage", "打开用量看板", "Ctrl+U"), ("settings", "采集设置", "Ctrl+,")]:
            button = Gtk.Button(label=text)
            button.set_tooltip_text(shortcut)
            button.connect("clicked", lambda _, action=key: self.action(action))
            if key == "usage":
                button.get_style_context().add_class("suggested-action")
            row.add(button)
            self.pages.append(button)
        box.add(row)
        self.help = label("如需登录，请在本机终端运行 agentdrome ui。", "note")
        box.add(self.help)
        footer = Gtk.Box(spacing=10)
        self.notifications = Gtk.CheckButton(label="本次运行允许桌面通知")
        self.notifications.set_tooltip_text("仅提醒服务不可用、节点离线和采集失败，不显示名称和用量。")
        self.notifications.connect("toggled", self.opt_in)
        footer.pack_start(self.notifications, False, False, 0)
        quit_button = Gtk.Button(label="退出桌面壳")
        quit_button.set_tooltip_text("不影响后台服务 (Ctrl+Q)")
        quit_button.connect("clicked", lambda *_: self.quit())
        footer.pack_end(quit_button, False, False, 0)
        box.add(footer)
        self.hint = label("关闭窗口不会停用后台服务。", "note")
        box.add(self.hint)

    def keyboard(self, widget, event):
        key = Gdk.keyval_to_lower(event.keyval)
        if key == Gdk.KEY_F5:
            self.refresh()
            return True
        if event.state & Gtk.accelerator_get_default_mod_mask() == Gdk.ModifierType.CONTROL_MASK:
            action = {Gdk.KEY_r: "refresh", Gdk.KEY_u: "usage",
                      Gdk.KEY_comma: "settings", Gdk.KEY_q: "quit"}.get(key)
            if action:
                self.action(action)
                return True
        return False

    def action(self, name):
        if self.closed:
            return
        if name == "show":
            self.window.present()
        elif name == "quit":
            self.quit()
        elif name in ("usage", "settings"):
            self.refresh(name)
        elif name == "refresh":
            self.refresh()

    def tray_changed(self, ready):
        if self.closed:
            return
        self.hint.set_text("关闭窗口将保留托盘。退出桌面壳不影响服务。" if ready else
                           "未检测到可用托盘，关闭窗口将退出桌面壳。")
        if not ready and not self.window.get_visible():
            self.window.present()

    def bus_closed(self, *_):
        if self.closed:
            return
        self.bus = None
        self.notifications.set_active(False)
        self.notifications.set_sensitive(False)
        if self.tray:
            self.tray.ready = False
        self.tray_changed(False)
        self.hint.set_text("桌面总线不可用，托盘与通知已关闭。")

    def opt_in(self, button):
        self.alerts = Alerts() if button.get_active() and self.bus else None
        if self.report:
            self.deliver()

    def deliver(self):
        if not self.alerts or not self.bus:
            return
        body = self.alerts.update(self.report)
        if body:
            generation = self.alerts

            def done(ok):
                if not ok and not self.closed and self.alerts is generation:
                    self.notifications.set_active(False)
                    self.help.set_text("无法发送桌面通知，已关闭。请检查系统通知服务。")

            notify(self.bus, body, done)

    def tick(self):
        # Wall clock for the day boundary (including resume), monotonic for
        # ordinary refreshes. A busy reader leaves one new-day read due.
        now = time.time()
        if not self.day[0] <= now < self.day[1]:
            self.day = local_day(now)
            self.next_read = 0
            if self.report:
                self.display(self.report.current_usage(now))
        if time.monotonic() >= self.next_read:
            self.refresh()
        return GLib.SOURCE_CONTINUE

    def refresh(self, page=None):
        if self.closed or self.busy:
            return
        self.busy = True
        self.next_read = time.monotonic() + self.interval
        for button in [self.retry, *self.pages]:
            button.set_sensitive(False)

        def worker():
            # The GTK thread receives only validated counts, states and port.
            view = self.fetch()
            GLib.idle_add(self.render, view, page)

        threading.Thread(target=worker, daemon=True, name="desktop-summary").start()

    def display(self, report):
        self.report = report
        at = datetime.fromtimestamp(report.checked_at).strftime("%H:%M:%S")
        self.title.set_subtitle(f"{STATUS[report.status]} · {at}")
        note = group_note(report.usage)
        self.count_label.set_text("计量总数" if note else "请求次数")
        self.groups.set_text(note)
        self.groups.set_visible(bool(note))
        for key, value in lines(report).items():
            self.labels[key].set_text(value)
        if self.tray:
            self.tray.attention(report.status != "online" or any(report.issues().values()))

    def render(self, view, page):
        if self.closed:
            return
        self.busy = False
        report = view.report.current_usage(time.time())
        self.retry.set_sensitive(True)
        for button in self.pages:
            button.set_sensitive(report.connected)
        self.display(report)
        self.deliver()
        if page:
            if report.connected:
                try:
                    self.open_uri(self.window, view.address(page), Gdk.CURRENT_TIME)
                    self.help.set_text("浏览器如需登录，请在本机终端运行 agentdrome ui。")
                    return
                except GLib.Error:
                    self.help.set_text("无法打开浏览器，请在本机终端运行 agentdrome ui。")
            self.window.present()

    def dismiss(self, *_):
        if self.tray and self.tray.ready:
            self.window.hide()
        else:
            self.quit()
        return True

    def quit(self, *_):
        if not self.closed:
            self.closed = True
            GLib.source_remove(self.timer)
            if self.tray:
                self.tray.close()
            self.window.destroy()
            if Gtk.main_level():
                Gtk.main_quit()


def run(fetch, args):
    if not Gtk.init_check(None)[0]:
        print("无法连接 Linux 图形桌面，请使用 --once。", file=sys.stderr)
        return 2
    app = Desktop(fetch, args.interval, args.tray, args.notify)
    for sig in (signal.SIGINT, signal.SIGTERM):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, app.quit)
    Gtk.main()
    return 0
