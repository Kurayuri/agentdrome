"""Small AppKit bridge for an existing 64-bit Aqua Tk main loop."""
from contextlib import contextmanager
import ctypes as c
import sys
import threading

ID = c.c_void_p
BOOL = c.c_bool


class Cocoa:
    """Use a fixed prototype for every Objective-C call, including CGFloat on arm64."""

    def __init__(self):
        if (sys.platform != "darwin" or c.sizeof(ID) != 8
                or threading.current_thread() is not threading.main_thread()):
            raise OSError("AppKit requires the macOS main thread")
        self.appkit = c.CDLL("/System/Library/Frameworks/AppKit.framework/AppKit")
        self.objc = c.CDLL("/usr/lib/libobjc.A.dylib")
        self.cls = self.symbol("objc_getClass", ID, c.c_char_p)
        self.selector = self.symbol("sel_registerName", ID, c.c_char_p)
        self.object_class = self.symbol("object_getClass", ID, ID)
        self.responds = self.symbol("class_respondsToSelector", BOOL, ID, ID)
        self.get = self.message(ID)
        self.send = self.message(None)
        self.set = self.message(None, ID)
        self.init = self.message(ID, ID)
        self.toggle = self.message(None, BOOL)
        self.flag = self.message(BOOL)
        self.string = self.message(ID, c.c_char_p)
        self.make_status = self.message(ID, c.c_double)
        self.make_entry = self.message(ID, ID, ID, ID)
        self.count = self.message(c.c_size_t)
        self.at = self.message(ID, c.c_size_t)
        self.remove = self.message(None, c.c_size_t)

    def symbol(self, name, result, *args):
        return c.CFUNCTYPE(result, *args)((name, self.objc))

    def message(self, result, *args):
        dispatch = self.symbol("objc_msgSend", result, ID, ID, *args)

        def invoke(target, name, *values):
            selector = self.selector(name)
            if not target or not selector or not self.responds(self.object_class(target), selector):
                raise OSError("AppKit method unavailable")
            value = dispatch(target, selector, *values)
            if result is ID and not value:
                raise OSError("AppKit object unavailable")
            return value
        return invoke

    def text(self, value):
        return self.string(self.cls(b"NSString"), b"stringWithUTF8String:", value.encode("utf-8"))

    @contextmanager
    def pool(self):
        pool = self.get(self.cls(b"NSAutoreleasePool"), b"new")
        try:
            yield
        finally:
            self.send(pool, b"drain")


class Menu:
    """AppKit enqueues sender objects. Tk consumes their fixed actions on its own loop.

    An ordered set is the menu target. Its addObject: accepts the sender and
    coalesces repeated clicks. There are no Python callbacks in AppKit, no
    second event loop and no process-wide Objective-C class registration.
    """

    def __init__(self, *, dashboard):
        self.objc = api = Cocoa()
        self.item = self.events = self.menu = None
        self.entries = {}
        # Never create a standalone NSApplication. Tk owns the application.
        if not ID.in_dll(api.appkit, "NSApp").value:
            raise OSError("Aqua application unavailable")
        with api.pool():
            try:
                self.bar = api.get(api.cls(b"NSStatusBar"), b"systemStatusBar")
                # NSVariableStatusItemLength
                item = api.make_status(self.bar, b"statusItemWithLength:", -1.0)
                self.item = api.get(item, b"retain")
                button = api.get(self.item, b"button")
                api.set(button, b"setTitle:", api.text("AD"))
                api.set(button, b"setToolTip:", api.text("Agentdrome"))
                self.events = api.get(api.cls(b"NSMutableOrderedSet"), b"new")
                self.menu = api.init(api.get(api.cls(b"NSMenu"), b"alloc"), b"initWithTitle:", api.text("Agentdrome"))
                api.toggle(self.menu, b"setAutoenablesItems:", False)
                self.header = self.add("Agentdrome")
                self.separator()
                self.add("显示摘要", "reveal")
                self.refresh = self.add("刷新摘要", "refresh")
                self.dashboard = self.add("打开本机看板", "dashboard") if dashboard else None
                self.separator()
                self.add("退出小窗", "quit")
                api.set(self.item, b"setMenu:", self.menu)
                if not self.visible():
                    raise OSError("macOS status item hidden")
            except Exception:
                self.close()
                raise

    def add(self, label, action=None):
        api = self.objc
        selector = api.selector(b"addObject:") if action else None
        entry = api.make_entry(self.menu, b"addItemWithTitle:action:keyEquivalent:",
                               api.text(label), selector, api.text(""))
        if action:
            api.set(entry, b"setTarget:", self.events)
            self.entries[entry] = action
        api.toggle(entry, b"setEnabled:", bool(action))
        return entry

    def separator(self):
        api = self.objc
        api.set(self.menu, b"addItem:", api.get(api.cls(b"NSMenuItem"), b"separatorItem"))

    def visible(self):
        return bool(self.item) and self.objc.flag(self.item, b"isVisible")

    def update(self, label, *, refresh, connected):
        api = self.objc
        with api.pool():
            api.set(self.header, b"setTitle:", api.text("Agentdrome · " + label))
            api.toggle(self.refresh, b"setEnabled:", refresh)
            if self.dashboard:
                api.toggle(self.dashboard, b"setEnabled:", connected)

    def poll(self):
        api = self.objc
        if not api.count(self.events, b"count"):
            return None
        entry = api.at(self.events, b"objectAtIndex:", 0)
        api.remove(self.events, b"removeObjectAtIndex:", 0)
        return self.entries.get(entry)

    def close(self):
        api = self.objc
        if self.item:
            api.set(self.item, b"setMenu:", None)
            api.set(self.bar, b"removeStatusItem:", self.item)
            api.send(self.item, b"release")
            self.item = None
        # The menu target must outlive all of the items that refer to it.
        if self.menu:
            api.send(self.menu, b"release")
            self.menu = None
        if self.events:
            api.send(self.events, b"release")
            self.events = None
