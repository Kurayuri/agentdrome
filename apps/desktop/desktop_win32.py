"""Native Explorer notification icon, owned by a dedicated Win32 message loop.

The worker sees only fixed menu actions, an application bitmap and an optional
disconnect signal. Never pass a Tk object, report, endpoint or credential here.
"""
import ctypes as c
from ctypes import wintypes as w
from threading import Event, Thread


# Win32 uses pointer-sized WPARAM, LPARAM and LRESULT even on 64-bit Python.
_WNDPROC = getattr(c, "WINFUNCTYPE", c.CFUNCTYPE)(c.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM)


class WindowClass(c.Structure):
    _fields_ = [
        ("style", w.UINT), ("procedure", _WNDPROC), ("cls_extra", c.c_int), ("win_extra", c.c_int),
        ("instance", w.HINSTANCE), ("icon", w.HICON), ("cursor", w.HANDLE), ("brush", w.HBRUSH),
        ("menu_name", w.LPCWSTR), ("name", w.LPCWSTR),
    ]


class Message(c.Structure):
    # Include MSG.lPrivate on 32-bit Windows too.
    _fields_ = [
        ("window", w.HWND), ("message", w.UINT), ("wp", w.WPARAM), ("lp", w.LPARAM),
        ("time", w.DWORD), ("point", w.POINT), ("reserved", w.DWORD),
    ]


class NotifyIconData(c.Structure):
    _fields_ = [
        ("size", w.DWORD), ("window", w.HWND), ("identifier", w.UINT), ("flags", w.UINT),
        ("callback", w.UINT), ("icon", w.HICON), ("tip", w.WCHAR * 128),
        ("state", w.DWORD), ("mask", w.DWORD), ("info", w.WCHAR * 256),
        ("version", w.UINT), ("title", w.WCHAR * 64), ("info_flags", w.DWORD),
        ("guid", w.BYTE * 16), ("balloon_icon", w.HICON),
    ]


WM_CLOSE, WM_CANCELMODE, WM_CONTEXTMENU, WM_LBUTTONUP = 0x10, 0x1F, 0x7B, 0x202
ICON_MESSAGE, DISCONNECTED = 0x8001, 0x8002
NIN_SELECT, NIN_KEYSELECT, NIN_BALLOONUSERCLICK = 0x400, 0x401, 0x405
NIM_ADD, NIM_MODIFY, NIM_DELETE, NIM_SETFOCUS, NIM_SETVERSION = range(5)
NIF_MESSAGE, NIF_ICON, NIF_TIP, NIF_INFO, NIF_REALTIME, NIF_SHOWTIP = 1, 2, 4, 16, 64, 128
NOTIFYICON_VERSION_4 = 4
NIIF_INFO, NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME = 1, 16, 128
TPM_RIGHTBUTTON, TPM_NONOTIFY, TPM_RETURNCMD = 2, 0x80, 0x100
WS_POPUP = 0x80000000
ICON_ID = 1


def _bind(library, name, result, *arguments):
    function = getattr(library, name)
    function.restype = result
    function.argtypes = arguments
    return function


class Api:
    """Declare all pointer widths explicitly and load only system DLLs."""
    def __init__(self):
        user, kernel, shell = (c.WinDLL(name, winmode=0x800)  # LOAD_LIBRARY_SEARCH_SYSTEM32
                               for name in ("user32.dll", "kernel32.dll", "shell32.dll"))
        self.instance = _bind(kernel, "GetModuleHandleW", w.HINSTANCE, w.LPCWSTR)
        self.register = _bind(user, "RegisterClassW", w.ATOM, c.POINTER(WindowClass))
        self.unregister = _bind(user, "UnregisterClassW", w.BOOL, w.LPCWSTR, w.HINSTANCE)
        self.created = _bind(user, "RegisterWindowMessageW", w.UINT, w.LPCWSTR)
        self.create = _bind(user, "CreateWindowExW", w.HWND, w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD,
                            c.c_int, c.c_int, c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, c.c_void_p)
        self.destroy = _bind(user, "DestroyWindow", w.BOOL, w.HWND)
        self.default = _bind(user, "DefWindowProcW", c.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
        self.post = _bind(user, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
        self.quit = _bind(user, "PostQuitMessage", None, c.c_int)
        self.receive = _bind(user, "GetMessageW", w.BOOL, c.POINTER(Message), w.HWND, w.UINT, w.UINT)
        self.dispatch = _bind(user, "DispatchMessageW", c.c_ssize_t, c.POINTER(Message))
        self.icon = _bind(user, "CreateIcon", w.HICON, w.HINSTANCE, c.c_int, c.c_int,
                          c.c_ubyte, c.c_ubyte, c.c_void_p, c.c_void_p)
        self.destroy_icon = _bind(user, "DestroyIcon", w.BOOL, w.HICON)
        self.notify = _bind(shell, "Shell_NotifyIconW", w.BOOL, w.DWORD, c.POINTER(NotifyIconData))
        self.menu = _bind(user, "CreatePopupMenu", w.HMENU)
        self.append = _bind(user, "AppendMenuW", w.BOOL, w.HMENU, w.UINT, c.c_size_t, w.LPCWSTR)
        self.destroy_menu = _bind(user, "DestroyMenu", w.BOOL, w.HMENU)
        self.foreground = _bind(user, "SetForegroundWindow", w.BOOL, w.HWND)
        self.cursor = _bind(user, "GetCursorPos", w.BOOL, c.POINTER(w.POINT))
        self.track = _bind(user, "TrackPopupMenu", w.UINT, w.HMENU, w.UINT, c.c_int, c.c_int, c.c_int,
                           w.HWND, c.c_void_p)


def _require(result):
    if not result:
        raise OSError("Windows notification area unavailable")
    return result


class ShellIcon:
    def __init__(self, emit, dashboard, pixels):
        if len(pixels) != 32 * 32 * 4:
            raise ValueError("bad icon size")
        self.api = Api()
        self.emit, self.pixels = emit, pixels
        self.entries = [("reveal", "打开摘要"), ("refresh", "刷新")]
        if dashboard:
            self.entries.append(("dashboard", "打开本机完整看板"))
        self.entries.append(("close", "退出"))
        self.stopping = Event()
        self.thread = Thread(target=self._run, name="Agentdrome tray", daemon=True)
        self.window = self.icon = self.menu = None
        self.added = False

    def start(self):
        self.thread.start()

    def disconnected(self):
        if self.window and not self.stopping.is_set():
            self.api.post(self.window, DISCONNECTED, 0, 0)

    def close(self):
        self.stopping.set()
        if window := self.window:
            # Wake GetMessage or dismiss a pending menu; the stop flag exits the pump.
            self.api.post(window, WM_CANCELMODE, 0, 0)
        if self.thread.is_alive():
            self.thread.join(timeout=.5)

    def _data(self):
        return NotifyIconData(size=c.sizeof(NotifyIconData), window=self.window, identifier=ICON_ID)

    def _publish(self):
        data = self._data()
        data.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP
        data.callback, data.icon, data.tip = ICON_MESSAGE, self.icon, "Agentdrome"
        # TaskbarCreated is also sent on some display changes where the icon
        # still exists. Only modify an icon previously added by this window.
        if not self.api.notify(NIM_ADD, c.byref(data)):
            _require(self.added and self.api.notify(NIM_MODIFY, c.byref(data)))
        self.added = True
        data.version = NOTIFYICON_VERSION_4
        _require(self.api.notify(NIM_SETVERSION, c.byref(data)))

    def _balloon(self):
        data = self._data()
        data.flags = NIF_INFO | NIF_REALTIME
        data.title = "Agentdrome"
        data.info = "连接已中断，请打开摘要检查连接。"
        data.info_flags = NIIF_INFO | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME
        self.api.notify(NIM_MODIFY, c.byref(data))

    def _show_menu(self):
        point = w.POINT()
        _require(self.api.cursor(c.byref(point)))
        self.api.foreground(self.window)
        flags = TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD
        choice = self.api.track(self.menu, flags, point.x, point.y, 0, self.window, None)
        self.api.post(self.window, 0, 0, 0)  # WM_NULL dismisses a cancelled popup.
        if 1 <= choice <= len(self.entries):
            self.emit(self.entries[choice - 1][0])
        else:
            self.api.notify(NIM_SETFOCUS, c.byref(self._data()))

    def _message(self, window, message, wp, lp):
        try:
            if message == WM_CLOSE:
                self.api.quit(0)
            elif message == self.taskbar_created and self.added:
                self._publish()
            elif message == DISCONNECTED:
                self._balloon()
            elif message == ICON_MESSAGE and (lp >> 16) & 0xffff == ICON_ID:
                event = lp & 0xffff
                if event == WM_CONTEXTMENU:
                    self._show_menu()
                elif event in (NIN_SELECT, NIN_KEYSELECT, WM_LBUTTONUP, NIN_BALLOONUSERCLICK):
                    self.emit("reveal")
            else:
                return self.api.default(window, message, wp, lp)
        except Exception:
            # No exception may cross the native window-procedure boundary.
            self.api.quit(1)
        return 0

    def _run(self):
        api = self.api
        name = f"AgentdromeTray{id(self):x}"
        registered = False
        try:
            instance = _require(api.instance(None))
            self.taskbar_created = _require(api.created("TaskbarCreated"))
            # Keep the native callback alive until the class is unregistered.
            klass = WindowClass(procedure=_WNDPROC(self._message), instance=instance, name=name)
            _require(api.register(c.byref(klass)))
            registered = True
            # A hidden top-level window can receive Explorer restart broadcasts.
            self.window = _require(api.create(0, name, "", WS_POPUP, 0, 0, 0, 0, None, None, instance, None))
            self.icon = _require(api.icon(instance, 32, 32, 1, 32, bytes(128), self.pixels))
            self.menu = _require(api.menu())
            for index, (_, caption) in enumerate(self.entries, 1):
                _require(api.append(self.menu, 0, index, caption))
            if self.stopping.is_set():
                return
            self._publish()
            self.emit("ready")
            message = Message()
            while not self.stopping.is_set() and api.receive(c.byref(message), None, 0, 0) > 0:
                api.dispatch(c.byref(message))
        except (OSError, TypeError, ValueError, c.ArgumentError):
            pass
        finally:
            if self.added:
                api.notify(NIM_DELETE, c.byref(self._data()))
            if self.menu:
                api.destroy_menu(self.menu)
            if self.icon:
                api.destroy_icon(self.icon)
            if self.window:
                api.destroy(self.window)
                self.window = None
            if registered:
                api.unregister(name, instance)
            if not self.stopping.is_set():
                self.emit("lost")
