"""Build the native node archive and test a fresh extraction on its target OS."""
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
FRAMEWORK = runpy.run_path(str(ROOT / "scripts/framework"))
digest = FRAMEWORK["digest"]


def write_zip(folder, output):
    with zipfile.ZipFile(output, "w") as archive:
        for path in sorted(folder.rglob("*")):
            if path.is_file():
                entry = zipfile.ZipInfo(path.relative_to(folder.parent).as_posix())
                entry.create_system = 3
                entry.external_attr = (stat.S_IFREG | 0o644) << 16
                archive.writestr(entry, path.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)


def guide(target, version, executable, desktop_example):
    windows = target.endswith(("windows-gnu", "windows-msvc"))
    prefix = ".\\" if windows else "./"
    verify = """Get-FileHash -Algorithm SHA256 .\\SHA256SUMS
    Get-Content .\\SHA256SUMS | ForEach-Object {
        $expected, $name = $_ -split "  ", 2
        if ((Get-FileHash -LiteralPath $name -Algorithm SHA256).Hash -ne $expected) { throw $name }
    }""" if windows else "shasum -a 256 SHA256SUMS\n    shasum -a 256 -c SHA256SUMS"
    home, desktop_commands = desktop_example
    cmd = f'{prefix}{executable} --home {home}'
    return f"""# Agentdrome {version} · {target}

用于隔离试用的原生节点构建，未签名。使用普通用户权限，遵守系统签名检查。
请先从可信渠道核对压缩包及 SHA256SUMS 自身的摘要，保留宿主、插件与 web 目录的相对位置。
核对包内文件并确认示例数据目录尚不存在，然后在解压目录中进行操作。

    {verify}
    {cmd} init --role standalone --name Studio
    {cmd} serve

另开终端进入相同的解压目录，连接该节点。

    {cmd} ui

输出的私有链接仅供本机浏览器使用，不要对外转发。Ctrl+C 仅停止当前前台服务。
Codex 和 Antigravity 的默认实例提供本机状态、登录、账号验证和额度采集入口。
这些操作需要对应的本机客户端，实际可用性取决于客户端版本和登录状态。此包不含托管实例。
不要直接覆盖已有节点的程序文件或状态目录。

## 可选桌面摘要

需要 Python 3.10 或更新版本。保留 serve 终端，另开交互终端进入同一解压目录。
第一行只读取一次，第二行打开本机托盘或菜单栏（需 Tcl/Tk），第三行临时分享只读摘要。
按需逐行选择。自定义数据目录时，请把每条命令的 --home 改为与 serve 相同的绝对路径。

{desktop_commands}

分享只监听 127.0.0.1。查看端通过可信 SSH 转发或专用 HTTPS 代理连接。
在独立小窗中选择「共享摘要」，使用终端显示的 ads1_ 临时摘要码，切勿使用 ui 的私有链接。
摘要码持有者在有效期内可反复查看用量、费用、采集计划、近期任务和配对节点在线数。
仅交给受信任的查看者，勿保存至脚本或日志。在分享终端按 Ctrl+C 结束本次分享，节点继续运行。
仅本机查看时无需开启分享，也无需 WSL。
""".encode("utf-8")


def source_file(path):
    if path.resolve() != path or not path.is_file():
        raise SystemExit(f"Expected a regular distribution file: {path}")
    return path


def stage(folder, target, version, binaries, web, script, notice, desktop):
    windows = "-windows-" in target
    suffix = ".exe" if windows else ""
    executable = "agentdrome" + suffix
    folder.mkdir()
    for name, path in binaries.items():
        if not re.fullmatch(r"agentdrome(?:-[a-z0-9-]+)?", name):
            raise SystemExit(f"Unexpected native program name: {name}")
        shutil.copyfile(source_file(path), folder / (name + suffix))
        (folder / (name + suffix)).chmod(0o755)
    if not (folder / executable).is_file():
        raise SystemExit("Missing the Agentdrome host")
    for path in sorted(web.rglob("*")):
        if path.is_dir() and not path.is_symlink():
            continue
        relative = path.relative_to(web).as_posix()
        if not re.fullmatch(r"index\.html|mark\.svg|assets/[-a-zA-Z0-9_.]+\.(?:css|js|svg|png|woff2)", relative):
            raise SystemExit(f"Unexpected web asset: {relative}")
        output = folder / "web" / relative
        output.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source_file(path), output)
    if not (folder / "web/index.html").is_file():
        raise SystemExit("Web bundle missing index.html")
    (folder / "scripts").mkdir()
    service = folder / "scripts" / script.name
    shutil.copyfile(source_file(script), service)
    service.chmod(0o755)
    if windows:
        scripts = service.parent / "windows"
        scripts.mkdir()
        for name in ("files.ps1", "tasks.ps1"):
            shutil.copyfile(source_file(script.parent / "windows" / name), scripts / name)
    app = folder / "apps/desktop"
    app.mkdir(parents=True)
    entry = app / "agentdrome-desktop"
    shutil.copyfile(source_file(desktop / entry.name), entry)
    entry.chmod(0o755)
    package = runpy.run_path(str(source_file(desktop / "package_desktop.py")))
    for name in (*package["FILES"], "desktop_share.py"):
        if not re.fullmatch(r"(?:desktop_[a-z][a-z0-9_]*|agentdrome_taskbar)\.py", name):
            raise SystemExit(f"Unexpected desktop file: {name}")
        shutil.copyfile(source_file(desktop / name), app / name)
    shutil.copyfile(source_file(notice), folder / "NOTICE")
    (folder / "README.zh-CN.md").write_bytes(guide(target, version, executable, package["native_example"](windows)))
    files = sorted(p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file())
    sums = "".join(f"{digest(folder / name)}  {name}\n" for name in files)
    (folder / "SHA256SUMS").write_bytes(sums.encode("ascii"))
    return executable


def check_files(folder, expected):
    actual = {p.relative_to(folder).as_posix(): digest(source_file(p))
              for p in folder.rglob("*") if not p.is_dir() or p.is_symlink()}
    if actual != expected:
        raise SystemExit("The native package manifest and extracted files differ")


def publish(folder, executable, output, smoke):
    """Test the shipped archive before moving any file into the output directory."""
    windows = executable.endswith(".exe")
    name = folder.name
    archive = folder.with_name(name + (".zip" if windows else ".tar.gz"))
    extracted = folder.parent / "recheck"
    expected = {line[66:]: line[:64] for line in (folder / "SHA256SUMS").read_text().splitlines()}
    expected["SHA256SUMS"] = digest(folder / "SHA256SUMS")
    check_files(folder, expected)
    if windows:
        write_zip(folder, archive)
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(extracted)
    else:
        FRAMEWORK["archive"](folder, archive)
        with tarfile.open(archive, "r:gz") as bundle:
            bundle.extractall(extracted, filter="data")
    root = extracted / name
    check_files(root, expected)
    smoke(root / executable)
    check_files(root, expected)
    for source, label in ((archive, archive.name), (root / "SHA256SUMS", name + "/SHA256SUMS")):
        checksum = digest(source)
        sidecar = archive.with_name(archive.name + (".sha256" if source == archive else ".manifest.sha256"))
        sidecar.write_bytes(f"{checksum}  {label}\n".encode("ascii"))
        sidecar.replace(output / sidecar.name)
        print(f"{checksum}  {label}", flush=True)
    archive.replace(output / archive.name)


def test_binary(binary):
    subprocess.run([sys.executable, "-B", "-I", ROOT / "tests/ci/test_native_node.py",
                    "--bin", binary, "-v"], check=True)


def package(target, output, release_build, verify_release):
    host = next(line.split()[1] for line in FRAMEWORK["capture"]("rustc", "-vV").splitlines()
                if line.startswith("host:"))
    if host != target or sys.platform not in {"darwin", "win32"}:
        raise SystemExit(f"Build and smoke-test on the matching native target ({target})")
    if not hasattr(tarfile, "data_filter"):
        raise SystemExit("Use Python with tarfile.data_filter (e.g. Python 3.12+)")
    windows = "-windows-" in target
    script = source_file(ROOT / "scripts" / ("windows-service.ps1" if windows else "macos-service"))
    version, binaries, roots = release_build(target, node=True)
    for path in binaries.values():
        verify_release(path.read_bytes(), path.name, target, roots)
    FRAMEWORK["web_build"]()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as temporary:
        folder = Path(temporary) / f"agentdrome-{version}-{target}"
        executable = stage(folder, target, version, binaries, ROOT / "apps/web/dist",
                           script, ROOT / "plugins/pricing/data/NOTICE", ROOT / "apps/desktop")
        publish(folder, executable, output, test_binary)
