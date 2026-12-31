"""FTP Studio 入口：内嵌 HTTP 服务 + 桌面应用窗口。

默认使用 Edge/Chrome 的 --app 模式：独立窗口、无地址栏、渲染可靠。
pywebview 作为可选引擎（--engine pywebview），在 WebView2 正常的机器上也可用。
"""
from __future__ import annotations

import argparse
import os
import socket
import subprocess
import sys
import threading
import time
import webbrowser
from pathlib import Path

import uvicorn

from .api import create_app
from .config import AppConfig, CONFIG_PATH, hash_password, new_user_id, User
from .server import EventBus, FTPManager


def free_port(start: int = 8765) -> int:
    for port in range(start, start + 100):
        with socket.socket() as s:
            try:
                s.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    raise RuntimeError("找不到可用端口")


def ensure_default_user(cfg: AppConfig, path: Path = CONFIG_PATH) -> None:
    """首次运行创建默认账号，避免用户不知道怎么登录。"""
    if cfg.users:
        return
    digest, salt = hash_password("admin123")
    cfg.users.append(
        User(
            id=new_user_id(),
            username="admin",
            password_hash=digest,
            salt=salt,
            description="默认管理员账号，请尽快修改密码",
        )
    )
    cfg.save(path)


def run(
    cfg: AppConfig, browser: bool = False, no_server: bool = False, engine: str = "edge",
    config_path: Path = CONFIG_PATH,
) -> None:
    bus = EventBus()
    manager = FTPManager(cfg, bus)
    app = create_app(cfg, manager, bus, config_path=config_path)
    port = free_port()
    url = f"http://127.0.0.1:{port}"

    server = uvicorn.Server(
        uvicorn.Config(app, host="127.0.0.1", port=port, log_level="warning", access_log=False)
    )
    t = threading.Thread(target=server.run, daemon=True, name="http-server")
    t.start()

    # 等待 HTTP 服务就绪
    for _ in range(50):
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                break
        except OSError:
            time.sleep(0.1)

    if cfg.ui.auto_start and not no_server:
        try:
            manager.start()
        except Exception as exc:
            bus.publish("error", message=f"自动启动失败: {exc}")

    if browser:
        print(f"\n  FTP Studio: {url}\n  按 Ctrl+C 退出\n")
        webbrowser.open(url)
        try:
            while True:
                time.sleep(1)
        except KeyboardInterrupt:
            pass
    else:
        if engine == "pywebview":
            _run_pywebview(url, manager, server)
        else:
            _run_native_app(url, manager, server, engine)


def _find_browser(engine: str) -> str | None:
    """找 Edge / Chrome 可执行文件。"""
    candidates: list[str] = []
    if engine in ("edge", "auto"):
        candidates += [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ]
    if engine in ("chrome", "auto"):
        candidates += [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            os.path.expanduser(r"~\AppData\Local\Google\Chrome\Application\chrome.exe"),
        ]
    for p in candidates:
        if os.path.exists(p):
            return p
    return None


def _run_native_app(url: str, manager: FTPManager, server: uvicorn.Server, engine: str) -> None:
    """用 Edge/Chrome 的 --app 模式打开独立桌面窗口。

    比 pywebview/WebView2 可靠：直接用系统已安装的浏览器引擎，
    不会出现 WebView2 初始化失败导致的黑屏。
    """
    exe = _find_browser(engine)
    if not exe:
        print("[WARN] 未找到 Edge/Chrome，回退到默认浏览器")
        webbrowser.open(url)
        _wait_forever()
        return

    # 用独立 profile，避免 Edge 把 URL 交给已有实例后自己退出
    profile = os.path.join(
        os.environ.get("LOCALAPPDATA", os.path.expanduser("~")),
        "FTP Studio",
        f"profile-{os.getpid()}",
    )
    os.makedirs(profile, exist_ok=True)
    args = [
        exe,
        f"--app={url}",
        "--window-size=1280,860",
        f"--user-data-dir={profile}",
        "--no-first-run",
        "--no-default-browser-check",
    ]
    try:
        proc = subprocess.Popen(args)
    except OSError as exc:
        print(f"[WARN] 启动桌面窗口失败: {exc}，回退到默认浏览器")
        webbrowser.open(url)
        _wait_forever()
        return

    print(f"\n  FTP Studio 桌面窗口已启动: {url}\n  关闭窗口即可退出\n")
    try:
        _wait_for_app_window(proc)
    except KeyboardInterrupt:
        pass
    finally:
        manager.stop()
        server.should_exit = True


def _wait_for_app_window(proc: subprocess.Popen) -> None:
    """等桌面窗口关闭。

    Edge/Chrome 在 Windows 上常会 fork 后立即退出父进程，导致 proc.wait()
    提前返回、整个应用被关掉。这里改为轮询窗口是否还在，窗口消失才退出。
    """
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.windll.user32
    hwnd_found = None

    # 等窗口出现（最多 15 秒），之后等它消失
    deadline = time.time() + 15
    while time.time() < deadline:
        hwnd_found = _find_window_by_title("FTP Studio")
        if hwnd_found:
            break
        if proc.poll() is not None and time.time() > deadline - 10:
            # 进程退了且窗口没出现，可能启动失败
            break
        time.sleep(0.3)

    if not hwnd_found:
        # 没找到窗口，退化为等进程
        try:
            proc.wait()
        except KeyboardInterrupt:
            pass
        return

    while True:
        if not user32.IsWindow(hwnd_found) or not user32.IsWindowVisible(hwnd_found):
            break
        time.sleep(0.5)


def _find_window_by_title(title: str) -> int | None:
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.windll.user32
    WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    found: list[int] = []

    def cb(hwnd, _lparam):
        if not user32.IsWindowVisible(hwnd):
            return True
        length = user32.GetWindowTextLengthW(hwnd)
        if length == 0:
            return True
        buf = ctypes.create_unicode_buffer(length + 1)
        user32.GetWindowTextW(hwnd, buf, length + 1)
        if buf.value == title:
            found.append(hwnd)
            return False
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return found[0] if found else None


def _run_pywebview(url: str, manager: FTPManager, server: uvicorn.Server) -> None:
    """可选：pywebview 引擎（需要 WebView2 正常工作）。"""
    try:
        import webview
    except ImportError:
        print("[WARN] pywebview 未安装，回退到 Edge/Chrome 应用模式")
        _run_native_app(url, manager, server, "auto")
        return

    window = webview.create_window(
        "FTP Studio",
        url,
        width=1280,
        height=820,
        min_size=(980, 620),
        background_color="#f4f7fb",
        confirm_close=True,
    )

    def on_closing() -> None:
        manager.stop()
        server.should_exit = True

    window.events.closing += on_closing
    webview.start(debug=False)


def _wait_forever() -> None:
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        pass


def main() -> None:
    parser = argparse.ArgumentParser(description="FTP Studio - 现代 FTP 服务器")
    parser.add_argument("--browser", action="store_true", help="用系统浏览器打开而不是桌面窗口")
    parser.add_argument("--engine", choices=["edge", "chrome", "auto", "pywebview"], default="edge", help="桌面窗口引擎（默认 edge）")
    parser.add_argument("--no-server", action="store_true", help="启动时不自动开启 FTP 服务")
    parser.add_argument("--reset-password", metavar="USERNAME", help="重置指定用户密码（交互输入）")
    parser.add_argument("--config", help="指定配置文件路径")
    args = parser.parse_args()

    path = CONFIG_PATH
    if args.config:
        path = Path(args.config)

    if args.reset_password:
        cfg = AppConfig.load(path)
        user = next((u for u in cfg.users if u.username == args.reset_password), None)
        if not user:
            print(f"用户 {args.reset_password} 不存在")
            sys.exit(1)
        import getpass

        pwd = getpass.getpass("新密码: ")
        if not pwd:
            print("密码不能为空")
            sys.exit(1)
        user.password_hash, user.salt = hash_password(pwd)
        cfg.save(path)
        print("密码已更新")
        return

    cfg = AppConfig.load(path)
    ensure_default_user(cfg, path)
    # --engine 默认 edge；配置里也可以放 app_engine
    cfg.ui.app_engine = args.engine
    run(cfg, browser=args.browser, no_server=args.no_server, engine=args.engine, config_path=path)


if __name__ == "__main__":
    main()
