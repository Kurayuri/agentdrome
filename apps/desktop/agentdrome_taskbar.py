"""Cross-platform desktop summary. Windows can also read an explicit WSL host."""
from datetime import datetime
from pathlib import Path
import random
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from desktop_labels import group_note, lines
from desktop_look import icon, palette
from desktop_model import Report
from desktop_connect import ConnectionPicker, Source, local_source, once, settings
from desktop_dashboard import Dashboard
from desktop_wire import MIN_PERIOD, SharedReport, fresh


STATES = {
    "checking": ("读取中", "正在读取所选摘要"),
    "unavailable": ("暂不可用", "请等待几秒再刷新，或检查程序路径"),
    "rate_limited": ("刷新限流", "请等待下次自动刷新"),
    "offline": ("服务离线", "请检查宿主和连接地址"),
    "timeout": ("读取超时", "未及时收到摘要，请稍后刷新"),
    "expired": ("授权失效", "请选择「连接」重新授权"),
    "invalid": ("摘要无效", "请检查服务版本和连接地址"),
    "stale": ("摘要过期", "请同步两端时钟并刷新"),
    "online": ("在线", ""),
    "partial": ("部分缺失", "部分数据不可用"),
}


def task_state(jobs):
    if jobs is None:
        return "任务未知"
    if jobs.failed:
        return "采集异常"
    if jobs.running:
        return "采集中"
    if jobs.uncertain:
        return "任务待核对"
    return "采集成功" if jobs.last_success is not None else "暂无记录"


class Taskbar:
    def __init__(self, root, start, interval, label="本机", *, picker=None):
        import tkinter as tk
        from tkinter import font, ttk

        self.root, self.start, self.interval = root, start, interval
        self.label, self.reconnect, self.closed = label, None, False
        self.picker = picker or ConnectionPicker()
        if isinstance(start, Source):
            self.picker.remember(start)
        self.shared = isinstance(start, Source) and start.shared
        self.tray = None
        self.dashboard = Dashboard(start.native if isinstance(start, Source) else None)
        self.expires = None
        self.probe = None
        self.next_read = 0
        self.retrying = False
        self.mark = icon(tk, root)
        root.iconphoto(True, self.mark)
        root.resizable(False, False)
        palette(root)
        frame = ttk.Frame(root, padding=(16, 12), style="Card.TFrame")
        frame.pack()
        header = ttk.Frame(frame, style="Card.TFrame")
        header.grid(row=0, column=0, columnspan=2, sticky="ew")
        self.brand = ttk.Label(header, font="TkHeadingFont",
                               style="Card.TLabel", compound="left", image=self.mark)
        self.brand.pack(side="left", padx=(0, 12))
        self.badge = tk.Label(header, padx=8, pady=3)
        self.badge.pack(side="right")
        self.large = font.nametofont("TkDefaultFont").copy()
        self.large.configure(size=17, weight="bold")
        self.hero = ttk.Label(frame, font=self.large, wraplength="246p", style="Card.TLabel")
        self.hero.grid(row=1, column=0, columnspan=2, sticky="w", pady=(10, 8))
        self.groups = ttk.Label(frame, wraplength="246p", style="Key.Card.TLabel")
        self.rows = {}
        self.keys = {}
        for i, (key, label) in enumerate([("tokens", "Token"), ("cost", "费用"),
                                          ("scheduled", "自动采集"), ("last", "最近成功"),
                                          ("peers", "配对节点")], 3):
            self.keys[key] = ttk.Label(frame, text=label, style="Key.Card.TLabel")
            self.keys[key].grid(row=i, column=0, sticky="nw", padx=(0, 14), pady=3)
            row = ttk.Label(frame, wraplength="190p", justify="right", anchor="e", style="Card.TLabel")
            row.grid(row=i, column=1, sticky="e", pady=3)
            self.rows[key] = row
        frame.columnconfigure(1, minsize="190p")
        ttk.Separator(frame).grid(row=8, columnspan=2, sticky="ew", pady=(10, 8))
        footer = ttk.Frame(frame, style="Card.TFrame")
        footer.grid(row=9, columnspan=2, sticky="ew")
        self.note = ttk.Label(footer, wraplength="125p", style="Key.Card.TLabel")
        self.note.pack(side="left")
        ttk.Button(footer, text="退出", width=5, command=self.close).pack(side="right")
        ttk.Button(footer, text="连接", width=5, command=self.change).pack(side="right", padx=(0, 4))
        self.button = ttk.Button(footer, text="刷新", width=6, command=self.refresh, style="Main.TButton")
        self.button.pack(side="right", padx=(4, 6))
        root.protocol("WM_DELETE_WINDOW", self.close)
        root.bind("<Control-q>", lambda _: self.close())
        for key in ("<F5>", "<Control-r>"):
            root.bind(key, lambda _: self.refresh())
        self.show(Report("checking", 0))
        self.tick()

    def attach_tray(self, notify):
        if sys.platform == "win32":
            from desktop_windows import attach
        elif sys.platform == "darwin":
            from desktop_macos import attach
        else:
            return
        self.tray = attach(self, native=self.dashboard.native, notify=notify)

    def reveal(self):
        self.root.deiconify()
        self.root.lift()

    def open_dashboard(self):
        self.dashboard.open()

    def show(self, report):
        try:
            data = lines(report)
        except (OverflowError, ValueError, OSError):
            # Windows local time can reject an otherwise valid timestamp.
            report = Report("invalid", 0)
            data = lines(report)
        self.report = report
        label = self.label
        ledger = False
        if isinstance(report, SharedReport):
            ledger = report.scope == "ledger"
            label = "中心全部来源" if ledger else "共享单机"
            self.expires = report.expires
        self.keys["scheduled"].configure(text="中心采集" if ledger else "自动采集")
        for widget in self.keys["peers"], self.rows["peers"]:
            if report.peers and report.peers.total:
                widget.grid()
            else:
                widget.grid_remove()
        self.brand.configure(text=f"  Agentdrome  /  {label}")
        status, note = STATES[report.status]
        title, hero, badge = status, status, "未更新"
        bg, fg = "#ffebe4", "#962d1d"
        groups = group_note(report.usage)
        self.groups.configure(text=groups)
        if groups:
            self.groups.grid(row=2, columnspan=2, sticky="w", pady=(0, 6))
        else:
            self.groups.grid_remove()
        if report.connected:
            hero = "今日用量未知" if report.usage is None else f"今日请求 {data['requests']} 次"
            if groups:
                hero = f"今日计量 {data['requests']} 条"
            title = f"{hero} · {task_state(report.jobs)}"
            badge = status
            bg, fg = "#dff5ee", "#116456"
            if report.status == "partial":
                title = status + " · " + title
                bg, fg = "#fff0c8", "#804900"
            if report.jobs and report.jobs.failed:
                badge = "缺项 · 采集异常" if report.status == "partial" else "采集异常"
                bg, fg = "#ffebe4", "#962d1d"
            note = datetime.fromtimestamp(report.checked_at).strftime("%H:%M:%S 更新")
            if isinstance(report, SharedReport):
                note += datetime.fromtimestamp(report.expires).strftime("\n%m-%d %H:%M 到期")
        elif report.status == "checking":
            badge, bg, fg = "读取中", "#e7e9ff", "#38419b"
        self.root.title(f"{title} · Agentdrome")
        self.root.iconname(self.root.title())
        self.badge.configure(text=badge, background=bg, foreground=fg)
        self.hero.configure(text=hero)
        self.note.configure(text=note)
        for key, row in self.rows.items():
            row.configure(text=data[key])
        if report.status == "expired" and self.shared:
            self.start = None
            self.retrying = False
            self.expires = None
            if self.probe is not None:
                self.probe.close()
                self.probe = None
            self.button.configure(state="disabled", text="刷新")
        if self.tray is not None:
            self.tray.update(self.report)

    def refresh(self):
        if self.probe is not None or self.start is None:
            return
        if self.expires is not None and self.expires <= time.time():
            self.show(Report("expired", 0))
            return
        if (self.retrying or self.report.status == "rate_limited") and time.monotonic() < self.next_read:
            return
        try:
            self.probe = self.start()
        except OSError:
            self.complete(Report("unavailable", 0))
            return
        self.button.configure(state="disabled", text="读取中")
        if self.retrying:
            self.note.configure(text="正在重试")

    def complete(self, result):
        self.probe = None
        limited = self.shared and result.status == "rate_limited"
        # One staggered retry per refresh, on the existing timer. Closing or
        # replacing this connection cannot leave a delayed reader behind.
        self.retrying = limited and not self.retrying
        delay = MIN_PERIOD + random.randrange(4) if self.retrying else self.interval
        self.next_read = time.monotonic() + delay
        self.button.configure(state="disabled" if limited else "normal", text="等待中" if limited else "刷新")
        if not self.retrying or not self.report.connected:
            self.show(result)
        elif self.tray is not None:
            self.tray.update(result)
        if self.retrying:
            # The ordinary freshness and expiry checks still clear the previous sample.
            self.badge.configure(text="刷新限流", background="#fff0c8", foreground="#804900")
            self.note.configure(text=f"将在 {delay} 秒后重试")

    def tick(self):
        if self.closed:
            return
        now = int(time.time())
        if self.expires is not None and self.expires <= now:
            self.show(Report("expired", 0))
        elif (current := fresh(self.report, now)) != self.report:
            self.show(current)
        if self.probe is None:
            if time.monotonic() >= self.next_read:
                self.refresh()
        elif (result := self.probe.poll()) is not None:
            self.complete(result)
        if self.dashboard.failed.is_set():
            self.dashboard.failed.clear()
            self.reveal()
            self.note.configure(text="未能打开本机看板，请检查节点和浏览器。")
        self.timer = self.root.after(200 if self.probe else 1000, self.tick)

    def change(self):
        import tkinter as tk

        if self.closed:
            return
        # Tk's modal loop keeps the existing reader, expiry checks and tray
        # alive. A tray quit can destroy the root while wait_window is running.
        try:
            selected = self.picker.pick(self.root, self.close)
        except tk.TclError:
            if not self.closed:
                raise
            return
        if selected is not None and not self.closed:
            self.reconnect = selected
            self.close()

    def close(self):
        if self.closed:
            return
        self.closed = True
        self.start = None
        self.retrying = False
        self.dashboard.close()
        if self.tray is not None:
            self.tray.close()
            self.tray = None
        self.root.after_cancel(self.timer)
        if self.probe is not None:
            self.probe.close()
        self.root.destroy()


def run(parser, args):
    if args.once:
        return once(parser, args)
    source = None
    if args.distribution is not None:
        from desktop_wsl import command
        try:
            source = Source("WSL", command(args.distribution, args.release, args.home))
        except ValueError:
            parser.error("请核对 WSL 发行版名和 Linux 绝对路径")
        except OSError:
            parser.error("无法定位系统 wsl.exe")
    elif args.bin or args.home:
        try:
            source = local_source(args.bin, args.home)
        except (ValueError, OSError):
            parser.error("请核对可信本机程序与数据目录的绝对路径")
    try:
        import tkinter as tk
    except ImportError:
        parser.error("需要带 Tcl/Tk 的 Python")
    picker = ConnectionPicker(args.server)
    while True:
        try:
            root = tk.Tk()
        except tk.TclError:
            parser.error("需要图形桌面，或使用 --once")
        root.withdraw()
        if source is None:
            source = picker.pick(root)
        if source is None:
            root.destroy()
            return 0
        window = Taskbar(root, source, args.interval, source.label, picker=picker)
        if args.tray:
            window.attach_tray(args.notify)
        source = None
        root.deiconify()
        root.mainloop()
        source, window.reconnect = window.reconnect, None
        if source is None:
            return 0
        del window


if __name__ == "__main__":
    raise SystemExit(run(*settings()))
