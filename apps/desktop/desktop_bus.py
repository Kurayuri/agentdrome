"""Optional freedesktop integration. Only static labels and actions cross D-Bus."""
from gi.repository import Gio, GLib

WATCHER = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
MENU = "com.canonical.dbusmenu"
NOTIFICATIONS = "org.freedesktop.Notifications"
ITEM_PATH, MENU_PATH = "/StatusNotifierItem", "/Menu"
V = GLib.Variant
ACTIONS = {1: ("显示摘要", "show"), 2: ("刷新摘要", "refresh"), 3: ("用量与配额", "usage"),
           4: ("采集设置", "settings"), 5: ("退出桌面壳", "quit")}


def interface(name, properties, methods, signals=()):
    xml = [f'<node><interface name="{name}">']
    xml.extend(f'<property name="{key}" type="{kind}" access="read"/>' for key, kind in properties)
    for method, inputs, outputs in methods:
        xml.append(f'<method name="{method}">')
        xml.extend(f'<arg type="{kind}" direction="in"/>' for kind in inputs)
        xml.extend(f'<arg type="{kind}" direction="out"/>' for kind in outputs)
        xml.append('</method>')
    for signal, fields in signals:
        xml.append(f'<signal name="{signal}">')
        xml.extend(f'<arg type="{kind}"/>' for kind in fields)
        xml.append('</signal>')
    xml.append('</interface></node>')
    return Gio.DBusNodeInfo.new_for_xml("".join(xml)).interfaces[0]


INDICATOR = interface(ITEM, [
    ("Category", "s"), ("Id", "s"), ("Title", "s"), ("Status", "s"),
    ("WindowId", "u"), ("IconName", "s"), ("IconPixmap", "a(iiay)"),
    ("OverlayIconName", "s"), ("OverlayIconPixmap", "a(iiay)"),
    ("AttentionIconName", "s"), ("AttentionIconPixmap", "a(iiay)"),
    ("AttentionMovieName", "s"), ("ToolTip", "(sa(iiay)ss)"),
    ("ItemIsMenu", "b"), ("Menu", "o"),
], [
    ("Activate", ["i", "i"], []), ("SecondaryActivate", ["i", "i"], []),
    ("ContextMenu", ["i", "i"], []), ("Scroll", ["i", "s"], []),
], [("NewIcon", []), ("NewStatus", ["s"])])

DBUS_MENU = interface(MENU, [
    ("Version", "u"), ("TextDirection", "s"), ("Status", "s"), ("IconThemePath", "as"),
], [
    ("GetLayout", ["i", "i", "as"], ["u", "(ia{sv}av)"]),
    ("GetGroupProperties", ["ai", "as"], ["a(ia{sv})"]),
    ("GetProperty", ["i", "s"], ["v"]),
    ("Event", ["i", "s", "v", "u"], []),
    ("EventGroup", ["a(isvu)"], ["ai"]),
    ("AboutToShow", ["i"], ["b"]), ("AboutToShowGroup", ["ai"], ["ai", "ai"]),
])


def properties(item, names):
    if item == 0:
        values = {"children-display": V("s", "submenu")}
    else:
        values = {"label": V("s", ACTIONS[item][0]), "visible": V("b", True), "enabled": V("b", True)}
    return {k: v for k, v in values.items() if not names or k in names}


def menu_call(method, params, action):
    if method == "GetLayout":
        parent, depth, names = params
        children = [V("(ia{sv}av)", (item, properties(item, names), []))
                    for item in ACTIONS] if parent == 0 and depth != 0 else []
        return V("(u(ia{sv}av))", (1, (parent, properties(parent, names), children)))
    if method == "GetGroupProperties":
        ids, names = params
        return V("(a(ia{sv}))", ([(i, properties(i, names)) for i in ids or ACTIONS
                                    if i == 0 or i in ACTIONS],))
    if method == "GetProperty":
        return V("(v)", (properties(params[0], [params[1]])[params[1]],))
    if method == "AboutToShow":
        return V("(b)", (False,))
    if method == "AboutToShowGroup":
        return V("(aiai)", ([], [i for i in params[0] if i and i not in ACTIONS]))
    if method in ("Event", "EventGroup"):
        invalid = []
        for item, event, _, _ in [params] if method == "Event" else params[0]:
            if item not in ACTIONS:
                invalid.append(item)
            elif event == "clicked":
                GLib.idle_add(action, ACTIONS[item][1])
        return V("(ai)", (invalid,)) if method == "EventGroup" else None
    raise KeyError()


def call(bus, name, path, api, method, args, callback):
    def done(connection, result):
        try:
            value = connection.call_finish(result)
        except GLib.Error:
            value = None
        callback(value)

    bus.call(name, path, api, method, args, None, Gio.DBusCallFlags.NONE, 3000, None, done)


def notify(bus, body, finished):
    call(bus, NOTIFICATIONS, "/org/freedesktop/Notifications", NOTIFICATIONS, "Notify",
         V("(susssasa{sv}i)", ("Agentdrome", 0, "dialog-warning", "Agentdrome", body, [], {}, -1)),
         lambda reply: finished(reply is not None))


class Tray:
    def __init__(self, bus, action, changed):
        self.bus, self.action, self.changed = bus, action, changed
        self.owner = None
        self.registered = self.ready = self.warning = False
        self.objects = [bus.register_object(path, info, self.method, self.get_property, None)
                        for path, info in [(ITEM_PATH, INDICATOR), (MENU_PATH, DBUS_MENU)]]
        self.signal = bus.signal_subscribe(WATCHER, WATCHER, None, WATCHER_PATH, None,
                                           Gio.DBusSignalFlags.NONE, self.host_changed)
        self.watch = Gio.bus_watch_name_on_connection(bus, WATCHER, Gio.BusNameWatcherFlags.NONE,
                                                      self.appeared, self.vanished)

    def get_property(self, bus, sender, path, api, name):
        if api == MENU:
            return {"Version": V("u", 3), "TextDirection": V("s", "ltr"),
                    "Status": V("s", "normal"), "IconThemePath": V("as", [])}[name]
        icon = "dialog-warning" if self.warning else "utilities-system-monitor"
        return {
            "Category": V("s", "ApplicationStatus"), "Id": V("s", "agentdrome"),
            "Title": V("s", "Agentdrome"), "WindowId": V("u", 0),
            "Status": V("s", "NeedsAttention" if self.warning else "Active"),
            "IconName": V("s", icon), "IconPixmap": V("a(iiay)", []),
            "OverlayIconName": V("s", ""), "OverlayIconPixmap": V("a(iiay)", []),
            "AttentionIconName": V("s", "dialog-warning"), "AttentionIconPixmap": V("a(iiay)", []),
            "AttentionMovieName": V("s", ""), "Menu": V("o", MENU_PATH), "ItemIsMenu": V("b", False),
            "ToolTip": V("(sa(iiay)ss)", (icon, [], "Agentdrome", "查看本机摘要")),
        }[name]

    def method(self, bus, sender, path, api, name, arguments, invocation):
        try:
            result = None
            if api == MENU:
                result = menu_call(name, arguments.unpack(), self.action)
            elif name in ("Activate", "ContextMenu", "SecondaryActivate"):
                GLib.idle_add(self.action, "refresh" if name == "SecondaryActivate" else "show")
            invocation.return_value(result)
        except (KeyError, TypeError, ValueError):
            invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Invalid menu request")

    def attention(self, warning):
        if self.warning != warning and not self.bus.is_closed():
            self.warning = warning
            status = "NeedsAttention" if warning else "Active"
            self.bus.emit_signal(None, ITEM_PATH, ITEM, "NewStatus", V("(s)", (status,)))
            self.bus.emit_signal(None, ITEM_PATH, ITEM, "NewIcon", None)

    def available(self, ready):
        self.ready = ready
        self.changed(ready)

    def appeared(self, bus, name, owner):
        self.owner = owner

        def registered(reply):
            if self.owner == owner:
                self.registered = reply is not None
                self.check_host()

        # Register this connection's object path, not a process-global name.
        call(bus, owner, WATCHER_PATH, WATCHER, "RegisterStatusNotifierItem",
             V("(s)", (ITEM_PATH,)), registered)

    def check_host(self):
        owner = self.owner

        def checked(reply):
            if self.owner == owner:
                self.available(reply is not None and reply.unpack() == (True,))

        if self.registered:
            call(self.bus, owner, WATCHER_PATH, "org.freedesktop.DBus.Properties", "Get",
                 V("(ss)", (WATCHER, "IsStatusNotifierHostRegistered")), checked)
        else:
            self.available(False)

    def host_changed(self, connection, sender, path, api, signal, params):
        if sender == self.owner and signal in ("StatusNotifierHostRegistered", "StatusNotifierHostUnregistered"):
            self.check_host()

    def vanished(self, bus, name):
        self.owner = None
        self.registered = False
        self.available(False)

    def close(self):
        self.owner = None
        Gio.bus_unwatch_name(self.watch)
        self.bus.signal_unsubscribe(self.signal)
        for item in self.objects:
            self.bus.unregister_object(item)
