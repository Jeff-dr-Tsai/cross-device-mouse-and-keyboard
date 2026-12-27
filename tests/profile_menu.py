"""Linux smoke test for the CLI. Test-only profiles, localhost, no input sharing."""
from contextlib import ExitStack
import os
from pathlib import Path
import pty
import re
import select
import socket
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BIN = TARGET / "release/cross-device-mouse-and-keyboard"


class Menu:
    def __init__(self, stack, config, *args):
        self.master, slave = pty.openpty()
        stack.callback(os.close, self.master)
        with os.fdopen(slave, "rb") as terminal:
            self.proc = subprocess.Popen(
                [BIN, *args], stdin=terminal, stdout=terminal, stderr=terminal,
                env=dict(os.environ, XDG_CONFIG_HOME=str(config), XDG_STATE_HOME=str(config / "state")),
            )
        stack.callback(self.cleanup)
        self.buf = b""

    def cleanup(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()

    def expect(self, token):
        end = time.monotonic() + 8
        while token.encode() not in self.buf:
            left = end - time.monotonic()
            if left <= 0 or not select.select([self.master], [], [], left)[0]:
                raise TimeoutError(token)
            self.buf += os.read(self.master, 4096)
        result, self.buf = self.buf.split(token.encode(), 1)
        return result.decode()

    def send(self, text):
        os.write(self.master, (text + "\n").encode())

    def done(self):
        assert self.proc.wait(timeout=8) == 0


def main():
    with tempfile.TemporaryDirectory() as temp, ExitStack() as stack:
        configs = [Path(temp) / "host", Path(temp) / "join"]
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = str(sock.getsockname()[1])
        opts = ["--pair-only", "--port", port, "--remember"]
        host = Menu(stack, configs[0], "host", "--bind", "127.0.0.1", *opts, "工作站")
        host.expect("等待配對")
        join = Menu(stack, configs[1], "join", "127.0.0.1", *opts, "書桌")
        codes = []
        for m in (host, join):
            prompt = m.expect("其他輸入取消")
            assert "本次不啟動鍵鼠" in prompt
            codes.append(re.search(r"[A-F0-9]{8}(?:-[A-F0-9]{8}){3}", prompt).group())
        assert codes[0] == codes[1]
        for m in (host, join):
            m.send("yes")
        for m in (host, join):
            m.expect("已記住")
            m.done()
        # Start two fresh processes, select the saved profiles for a dry run.
        menus = [Menu(stack, path) for path in configs]
        for m in menus:
            m.expect("選擇功能")
            m.send("4")
            m.expect("輸入設定檔編號")
            m.send("1")
            m.expect("測試重連")
            m.send("1")
        for m in menus:
            text = m.expect("按 Enter 關閉")
            assert "測試通過" in text and "身分驗證成功" in text and "本次配對碼" not in text
            m.send("")
            m.done()
        for config in configs:
            m = Menu(stack, config)
            m.expect("選擇功能")
            m.send("4")
            m.expect("輸入設定檔編號")
            m.send("1")
            m.expect("忘記此設定檔")
            m.send("3")
            m.expect("輸入 forget")
            m.send("forget")
            m.expect("已忘記")
            m.send("")
            m.done()
            assert not list(config.rglob("*.cdmk-profile"))
    print("OK: enroll only → restart → menu reconnect without pairing → forget both")


if __name__ == "__main__":
    main()
