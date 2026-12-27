"""Choose a native host or a read-only summary, with WSL only on explicit request."""
import argparse
import getpass
import os
from pathlib import Path
import re
import sys

from desktop_api import default_binary, default_home, refresh
from desktop_model import require
from desktop_remote import address, read, valid_code
from desktop_wire import Probe, encode


class Source:
    """Start a bounded single-use reader. Never put a grant in argv or the environment."""

    def __init__(self, label, args, code=None):
        self.label = label
        self.args = args
        self._code = code

    def __call__(self):
        return Probe(self.args, code=self._code)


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
    return Source("本机", args)


def remote_source(server, code):
    address(server)
    require(valid_code(code))
    return Source("共享摘要", reader_args() + ("--server", server, "--code-stdin"), code)


def settings(argv=None):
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
    parser.add_argument("--code-stdin", action="store_true", help="仅限 --once --server，从标准输入读取摘要码")
    args = parser.parse_args(argv)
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


def choose(root, server=None):
    """The address and grant are entered together. Neither is persisted."""
    from tkinter import ttk, filedialog, simpledialog

    class Connect(simpledialog.Dialog):
        def body(self, panel):
            panel.configure(padx=14, pady=12)
            tabs = self.tabs = ttk.Notebook(panel)
            tabs.pack(fill="both", expand=True)
            for remote, label in ((True, "共享摘要"), (False, "本机节点")):
                frame = ttk.Frame(tabs, padding=14)
                tabs.add(frame, text=label)
                frame.columnconfigure(0, weight=1)
                if remote:
                    self.url = self.field(frame, 0, "HTTPS 地址或 SSH 本机转发地址", server or "")
                    self.code = self.field(frame, 2, "临时摘要码", "", show="●")
                    hint = "确认访问地址可信。请使用 ads1_ 摘要码，不要粘贴控制台令牌。"
                else:
                    local = default_binary()
                    self.binary = self.field(frame, 0, "可信的 agentdrome 可执行文件",
                                             str(local) if local.is_file() else "")
                    self.home = self.field(frame, 2, "宿主数据目录（留空使用默认目录）", "")
                    for row, field, browse in ((1, self.binary, filedialog.askopenfilename),
                                               (3, self.home, filedialog.askdirectory)):
                        ttk.Button(frame, text="选择", width=6,
                                   command=lambda f=field, b=browse: self.select(f, b)).grid(row=row, column=1)
                    hint = "只读取已启动的宿主。仅有平台诊断程序时，请使用共享摘要。"
                ttk.Label(frame, text=hint, wraplength="285p", foreground="#526177").grid(
                    row=4, column=0, columnspan=2, sticky="w", pady=(6, 0))
            self.error = ttk.Label(panel, foreground="#962d1d")
            self.error.pack(anchor="w", pady=(8, 0))
            return self.code if server else self.url

        @staticmethod
        def field(frame, row, label, value, **kwargs):
            ttk.Label(frame, text=label).grid(row=row, column=0, columnspan=2, sticky="w")
            field = ttk.Entry(frame, width=42, **kwargs)
            field.insert(0, value)
            field.grid(row=row + 1, column=0, sticky="ew", pady=(5, 10), padx=(0, 5))
            return field

        def select(self, field, browse):
            if selected := browse(parent=self):
                field.delete(0, "end")
                field.insert(0, selected)

        def buttonbox(self):
            panel = ttk.Frame(self, padding=(14, 0, 14, 12))
            panel.pack(fill="x")
            ttk.Button(panel, text="连接", command=self.ok).pack(side="right")
            ttk.Button(panel, text="取消", command=self.cancel).pack(side="right", padx=8)
            self.bind("<Return>", self.ok)
            self.bind("<Escape>", self.cancel)

        def validate(self):
            remote = self.tabs.index("current") == 0
            try:
                self.result = (remote_source(self.url.get().strip(), self.code.get().strip())
                               if remote else local_source(self.binary.get(), self.home.get()))
            except (ValueError, OSError):
                self.error.configure(text="请核对分享地址和摘要码" if remote else "请核对本机程序和目录的绝对路径")
                return False
            return True

    return Connect(root, title="连接 Agentdrome").result
