"""Read a desktop report through the deliberately selected WSL transport."""
from pathlib import Path, PurePosixPath
import re

from desktop_model import require
from desktop_wire import LIMIT, MAX_AGE, Probe, decode, fresh

def system_wsl():
    # Never resolve wsl.exe via PATH, a working directory or a user option.
    import ctypes
    directory = ctypes.create_unicode_buffer(32768)
    size = ctypes.windll.kernel32.GetSystemDirectoryW(directory, len(directory))
    if not 0 < size < len(directory):
        raise OSError()
    return Path(directory.value) / "wsl.exe"


def linux_path(value):
    path = PurePosixPath(value)
    require(path.root == "/" and ".." not in path.parts and len(path.parts) > 1
            and len(value) <= 2048 and value.isprintable()
            and not any(c in value for c in '\\"'))
    return str(path)


def command(distribution, release, home=None):
    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_. -]{0,127}", distribution)
            and not distribution.endswith(" "))
    root = linux_path(release)
    extra = ("--home", linux_path(home)) if home is not None else ()
    return (str(system_wsl()), "--distribution", distribution, "--exec",
            root + "/apps/desktop/agentdrome-desktop", "--once", "--bin", root + "/agentdrome", *extra)
