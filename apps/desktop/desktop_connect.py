"""Choose a native host or a read-only summary, with WSL only on explicit request."""
import argparse
import getpass
import os
from pathlib import Path
import re
import sys

from desktop_api import default_binary, default_home, refresh
from desktop_look import CARD, icon, palette
from desktop_model import require
from desktop_remote import address, read, valid_code
from desktop_wire import Probe, encode


class Source:
    """Start a bounded single-use reader. Never put a grant in argv or the environment."""

    def __init__(self, label, args, code=None, *, native=None, server=None):
        self.label = label
        self.args = args
        self._code = code
        self.native = native if code is None else None
        self.server = server if code is not None else None

    @property
    def shared(self):
        return self._code is not None

    def __call__(self):
        return Probe(self.args, code=self._code, native=self.native is not None)


def native_paths(binary, home):
    binary = Path(binary) if binary else default_binary()
    home = Path(home) if home else default_home()
    for item in (binary, home):
        if item is None:
            continue
        require(item.is_absolute())
        if os.name == "nt":
            require(re.fullmatch("[a-zA-Z]:", item.drive))
    if os.name == "nt":
        require(binary.suffix.lower() == ".exe")
    require(binary.is_file() and os.access(binary, os.X_OK))
    return binary, home


def reader_args():
    script = Path(__file__).resolve().with_name("agentdrome_taskbar.py")
    return (sys.executable, "-I", "-B", str(script), "--once")


def local_source(binary, home):
    binary, home = native_paths(binary, home)
    args = reader_args() + ("--bin", str(binary))
    if home is not None:
        args += ("--home", str(home))
    return Source("本机", args, native=(binary, home))


def remote_source(server, code):
    address(server)
    require(valid_code(code))
    return Source("共享摘要", reader_args() + ("--server", server, "--code-stdin"), code, server=server)


def settings(argv=None, *, sharing_options=None):
    parser = argparse.ArgumentParser(
        description="Agentdrome 只读小窗。直接连接共享摘要，或读取已启动的本机宿主。",
        allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--server", help="只读摘要 HTTPS 地址或 http://127.0.0.1:转发端口")
    mode.add_argument("--bin", help="可信本机终端程序的绝对路径")
    mode.add_argument("--distribution", help="仅 Windows 可选，刷新会唤起指定的 WSL 发行版")
    parser.add_argument("--release", help="WSL 内可信 Linux 发行包的绝对目录")
    parser.add_argument("--home", help="本机或 WSL 运行中宿主的数据绝对目录")
    parser.add_argument("--interval", type=int, default=60, help="刷新间隔，15 至 60 秒")
    parser.add_argument("--once", action="store_true", help="输出一次本机或共享摘要 JSON 并退出")
    parser.add_argument("--tray", action="store_true", help="启用 Windows 通知区域或 macOS 菜单栏")
    parser.add_argument("--notify", action="store_true", help="允许托盘在断线时发送通用通知")
    parser.add_argument("--code-stdin", action="store_true", help="仅限 --once --server，从标准输入读取摘要码")
    if sharing_options is not None:
        sharing_options(parser.add_argument_group("在本机分享摘要（--home 需与 serve 一致）"))
    args = parser.parse_args(argv)
    if args.notify and not args.tray:
        parser.error("--notify 需同时开启 --tray")
    if args.tray and (args.once or sys.platform not in ("win32", "darwin")):
        parser.error("--tray 需要 Windows 或 macOS 图形桌面，不能与 --once 同用")
    if not 15 <= args.interval <= 60:
        parser.error("刷新间隔需在 15 至 60 秒之间")
    if (args.distribution is None) != (args.release is None):
        parser.error("WSL 需要同时指定 --distribution 和 --release")
    if args.distribution is not None and (sys.platform != "win32" or args.once):
        parser.error("WSL 仅适用于 Windows 图形小窗")
    if args.server is not None:
        if args.home is not None:
            parser.error("共享摘要不读取本机数据目录")
        try:
            address(args.server)
        except ValueError:
            parser.error("请提供 HTTPS 站点或本机转发地址，不要附带路径、账号或访问码")
    if args.code_stdin and not (args.once and args.server):
        parser.error("--code-stdin 需要同时指定 --once 和 --server")
    if args.bin == "" or args.home == "":
        parser.error("程序与目录参数不能为空")
    return parser, args


def once(parser, args):
    if args.server:
        if args.code_stdin:
            if sys.stdin.isatty():
                parser.error("请使用输入管道，或去掉 --code-stdin 以隐藏输入")
            code = sys.stdin.buffer.readline(64).rstrip(b"\r\n")
            if not code.isascii():
                parser.error("摘要码格式不正确")
            code = code.decode("ascii")
        else:
            if not sys.stdin.isatty():
                parser.error("需要交互输入摘要码，或使用 --code-stdin")
            code = getpass.getpass("摘要码（不回显） ")
        if not valid_code(code):
            parser.error("请输入以 ads1_ 开头的专用摘要码，请勿使用控制台令牌")
        report = read(args.server, code)
    else:
        try:
            binary, home = native_paths(args.bin, args.home)
        except (ValueError, OSError):
            parser.error("请核对可信本机程序与数据目录的绝对路径")
        report = refresh(binary, home).report
    print(encode(report).decode("ascii"))
    return 0 if report.connected else 1


class ConnectionPicker:
    """Keep only non-secret form defaults in memory across successful switches."""
    def __init__(self, server=None):
        self.server = server
        self.native = None
        self.local_first = self.open = False

    def remember(self, source):
        self.local_first = source.native is not None
        if self.local_first:
            self.native = source.native
        if source.shared:
            self.server = source.server

    def pick(self, root, on_quit=None):
        if self.open:
            return None
        self.open = True
        try:
            return choose(root, self.server, native=self.native, local_first=self.local_first, on_quit=on_quit)
        finally:
            self.open = False


def choose(root, server=None, *, native=None, local_first=False, on_quit=None):
    """The address and grant are entered together. Neither is persisted."""
    import tkinter as tk
    from tkinter import ttk, filedialog, simpledialog

    class Connect(simpledialog.Dialog):
        def body(self, panel):
            palette(self)
            panel.configure(padx=20, pady=12, background=CARD)
            self.mark = icon(tk, root)
            self.iconphoto(True, self.mark)
            header = ttk.Frame(panel)
            header.pack(fill="x", pady=(4, 14))
            ttk.Label(header, text="  Agentdrome", image=self.mark, compound="left",
                      font="TkHeadingFont").pack(side="left")
            ttk.Label(header, text="连接只读小窗", style="Key.Card.TLabel").pack(side="right")
            tabs = self.tabs = ttk.Notebook(panel)
            tabs.pack(fill="both", expand=True)
            for remote, label in ((True, "共享摘要"), (False, "本机节点")):
                frame = ttk.Frame(tabs, padding=(12, 16, 12, 12))
                tabs.add(frame, text=label)
                frame.columnconfigure(0, weight=1)
                if remote:
                    self.url = self.field(frame, 0, "HTTPS 地址或 http://127.0.0.1:转发端口", server or "")
                    self.code = self.field(frame, 2, "临时摘要码", "", show="●")
                    hint = "请确认地址可信，仅使用 ads1_ 开头的摘要码。\n关闭小窗后不会保存地址和摘要码。"
                else:
                    local, home = native or (default_binary(), None)
                    self.binary = self.field(frame, 0, "可信的 agentdrome 可执行文件",
                                             str(local) if native or local.is_file() else "")
                    self.home = self.field(frame, 2, "宿主数据目录（留空使用默认目录）", str(home or ""))
                    for row, field, browse in ((1, self.binary, filedialog.askopenfilename),
                                               (3, self.home, filedialog.askdirectory)):
                        ttk.Button(frame, text="选择", width=6,
                                   command=lambda f=field, b=browse: self.select(f, b)).grid(row=row, column=1)
                    hint = "只读取已启动的宿主。仅有平台诊断程序时，请使用共享摘要。"
                ttk.Label(frame, text=hint, wraplength="275p", style="Key.Card.TLabel").grid(
                    row=4, column=0, columnspan=2, sticky="w", pady=(6, 0))
            self.error = ttk.Label(panel, style="Note.TLabel")
            if local_first:
                tabs.select(1)
                return self.binary
            return self.code if server else self.url

        @staticmethod
        def field(frame, row, label, value, **kwargs):
            ttk.Label(frame, text=label).grid(row=row, column=0, columnspan=2, sticky="w")
            field = ttk.Entry(frame, width=40, exportselection=False, **kwargs)
            field.insert(0, value)
            field.grid(row=row + 1, column=0, sticky="ew", pady=(5, 10), padx=(0, 5))
            return field

        def select(self, field, browse):
            if selected := browse(parent=self):
                field.delete(0, "end")
                field.insert(0, selected)

        def buttonbox(self):
            panel = ttk.Frame(self, padding=(20, 0, 20, 16))
            panel.pack(fill="x")
            ttk.Button(panel, text="连接", style="Main.TButton", command=self.ok).pack(side="right")
            ttk.Button(panel, text="取消", command=self.cancel).pack(side="right", padx=8)
            self.bind("<Return>", self.ok)
            self.bind("<Escape>", self.cancel)
            self.bind("<Control-q>", lambda _: on_quit() if on_quit else self.cancel())

        def validate(self):
            remote = self.tabs.index("current") == 0
            try:
                self.result = (remote_source(self.url.get().strip(), self.code.get().strip())
                               if remote else local_source(self.binary.get(), self.home.get()))
            except (ValueError, OSError):
                self.error.configure(text="请核对分享地址和摘要码" if remote else "请核对本机程序和目录的绝对路径")
                self.error.pack(anchor="w", pady=(8, 0))
                return False
            return True

        def cancel(self, event=None):
            self.code.delete(0, "end")
            super().cancel(event)

    return Connect(root, title="连接 Agentdrome").result
