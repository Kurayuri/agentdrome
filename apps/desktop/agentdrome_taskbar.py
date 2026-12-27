"""Cross-platform desktop summary. Windows can also read an explicit WSL host."""
from datetime import datetime
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from desktop_labels import group_note, lines
from desktop_model import Report
from desktop_connect import Source, choose, local_source, once, settings
from desktop_wire import SharedReport, fresh


STATES = {
    "checking": ("读取中", "正在读取所选摘要"),
    "unavailable": ("暂不可用", "请等待几秒再刷新，或检查程序路径"),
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


class Taskbar:
    def __init__(self, root, start, interval, label="本机"):
        import tkinter as tk
        from tkinter import font, ttk

        self.root, self.start, self.interval = root, start, interval
        self.label, self.reconnect = label, False
        self.probe = None
        self.next_read = 0
        self.mark = icon(tk, root)
        root.iconphoto(True, self.mark)
        root.resizable(False, False)
        style = ttk.Style(root)
        style.configure("Card.TFrame", background="#fafbff")
        style.configure("Card.TLabel", foreground="#192139", background="#fafbff")
        style.configure("Key.Card.TLabel", foreground="#53617c")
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
        for i, (key, label) in enumerate([("tokens", "Token"), ("cost", "费用"),
                                          ("scheduled", "自动采集"), ("last", "最近成功")], 3):
            ttk.Label(frame, text=label, style="Key.Card.TLabel").grid(
                row=i, column=0, sticky="nw", padx=(0, 14), pady=3)
            row = ttk.Label(frame, wraplength="190p", justify="right", anchor="e", style="Card.TLabel")
            row.grid(row=i, column=1, sticky="e", pady=3)
            self.rows[key] = row
        frame.columnconfigure(1, minsize="190p")
        ttk.Separator(frame).grid(row=7, columnspan=2, sticky="ew", pady=(10, 8))
        footer = ttk.Frame(frame, style="Card.TFrame")
        footer.grid(row=8, columnspan=2, sticky="ew")
        self.note = ttk.Label(footer, wraplength="125p", style="Key.Card.TLabel")
        self.note.pack(side="left")
        ttk.Button(footer, text="退出", width=5, command=self.close).pack(side="right")
        ttk.Button(footer, text="连接", width=5, command=self.change).pack(side="right", padx=(0, 4))
        self.button = ttk.Button(footer, text="刷新", width=6, command=self.refresh)
        self.button.pack(side="right", padx=(4, 6))
        root.protocol("WM_DELETE_WINDOW", self.close)
        root.bind("<Control-q>", lambda _: self.close())
        for key in ("<F5>", "<Control-r>"):
            root.bind(key, lambda _: self.refresh())
        self.show(Report("checking", 0))
        self.tick()

    def show(self, report):
        try:
            data = lines(report)
        except (OverflowError, ValueError, OSError):
            # Windows local time can reject an otherwise valid timestamp.
            report = Report("invalid", 0)
            data = lines(report)
        self.report = report
        label = self.label
        if isinstance(report, SharedReport):
            label = "中心全部来源" if report.scope == "ledger" else "共享单机"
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
        elif report.status == "checking":
            badge, bg, fg = "读取中", "#e7e9ff", "#38419b"
        self.root.title(f"{title} · Agentdrome")
        self.root.iconname(self.root.title())
        self.badge.configure(text=badge, background=bg, foreground=fg)
        self.hero.configure(text=hero)
        self.note.configure(text=note)
        for key, row in self.rows.items():
            row.configure(text=data[key])

    def refresh(self):
        if self.probe is not None or self.start is None:
            return
        try:
            self.probe = self.start()
        except OSError:
            self.show(Report("unavailable", 0))
            self.next_read = time.monotonic() + self.interval
            return
        self.button.configure(state="disabled", text="读取中")

    def tick(self):
        if (current := fresh(self.report, int(time.time()))) != self.report:
            self.show(current)
        if self.report.status == "expired" and self.label == "共享摘要":
            self.start = None
            if self.probe is not None:
                self.probe.close()
                self.probe = None
            self.button.configure(state="disabled", text="刷新")
        if self.probe is None:
            if time.monotonic() >= self.next_read:
                self.refresh()
        elif (result := self.probe.poll()) is not None:
            self.probe = None
            self.button.configure(state="normal", text="刷新")
            self.next_read = time.monotonic() + self.interval
            self.show(result)
        self.timer = self.root.after(200 if self.probe else 1000, self.tick)

    def change(self):
        self.reconnect = True
        self.close()

    def close(self):
        self.root.after_cancel(self.timer)
        if self.probe is not None:
            self.probe.close()
        self.root.destroy()


def main():
    parser, args = settings()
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
    while True:
        try:
            root = tk.Tk()
        except tk.TclError:
            parser.error("需要图形桌面，或使用 --once")
        root.withdraw()
        if source is None:
            source = choose(root, args.server)
        if source is None:
            root.destroy()
            return 0
        window = Taskbar(root, source, args.interval, source.label)
        source = None
        root.deiconify()
        root.mainloop()
        if not window.reconnect:
            return 0
        del window


if __name__ == "__main__":
    raise SystemExit(main())
