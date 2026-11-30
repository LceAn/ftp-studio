"""FTP Studio 入口：内嵌 HTTP 服务 + pywebview 桌面窗口。"""
from __future__ import annotations

import argparse
import socket
import sys
import threading
import time
import webbrowser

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


def ensure_default_user(cfg: AppConfig) -> None:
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
            directories=[],
            permissions="elradfmw",
            description="默认管理员账号，请尽快修改密码",
        )
    )
    cfg.save()


def run(cfg: AppConfig, browser: bool = False, no_server: bool = False) -> None:
    bus = EventBus()
    manager = FTPManager(cfg, bus)
    app = create_app(cfg, manager, bus)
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
        try:
            import webview
        except ImportError:
            print("pywebview 未安装，回退到浏览器模式")
            webbrowser.open(url)
            try:
                while True:
                    time.sleep(1)
            except KeyboardInterrupt:
                pass
            return

        window = webview.create_window(
            "FTP Studio",
            url,
            width=1280,
            height=820,
            min_size=(980, 620),
            background_color="#0b0e14",
            confirm_close=True,
        )

        def on_closing() -> None:
            manager.stop()
            server.should_exit = True

        window.events.closing += on_closing
        webview.start(debug=False)


def main() -> None:
    parser = argparse.ArgumentParser(description="FTP Studio - 现代 FTP 服务器")
    parser.add_argument("--browser", action="store_true", help="用系统浏览器打开而不是桌面窗口")
    parser.add_argument("--no-server", action="store_true", help="启动时不自动开启 FTP 服务")
    parser.add_argument("--reset-password", metavar="USERNAME", help="重置指定用户密码（交互输入）")
    parser.add_argument("--config", help="指定配置文件路径")
    args = parser.parse_args()

    path = CONFIG_PATH
    if args.config:
        from pathlib import Path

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
    ensure_default_user(cfg)
    run(cfg, browser=args.browser, no_server=args.no_server)


if __name__ == "__main__":
    main()
