"""Takes the website's pictures of the desktop app and of the Spawn window,
light and dark (Windows only):

    python site/_app.py computers screen settings   # the demo of --test dashboard
    python site/_app.py team ticket        # the demo of --test server_edition
    python site/_app.py window card        # no demo; card uses the others

Their demo must run (docs/development.md), one at a time because both write
`target/demo/link`, and the debug builds of the app and
of `spawn-tray` must be there. A small relay stands between the app and the
demo: it gives the demo's computers a kind and a load, hides the name of the
computer the demo runs on, and answers for the screen of a computer with
`_desk.html`, so no real screen is ever in a picture. Needs Playwright,
Microsoft Edge and ffmpeg.
"""

import base64
import ctypes
import hashlib
import json
import os
import re
import socket
import struct
import subprocess
import sys
import threading
import time
from ctypes import wintypes
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).parent.parent
DEMO = ROOT / "target" / "demo"
OUT = ROOT / "site" / "img"
APP = ROOT / "target/desktop/debug/spawn-desktop.exe"
TRAY = ROOT / "target/debug/spawn-tray.exe"
AGENT = ROOT / "target/debug/examples/pretend_agent.exe"
CODE = "813542116"  # what `pretend_agent` shows in the Spawn window
HERE = socket.gethostname()
LOOKS = (("light", ""), ("dark", "-dark"))
# How each computer of the demo is drawn, and how busy it is.
KINDS = {
    "GRACE'S LAPTOP": ("portable", 18, 46, 7),
    "FRONT DESK": ("screen", 34, 58, 30),
    "STUDIO PC": ("screen", 71, 63, 3),
    "WAREHOUSE": ("box", 12, 39, 410),
    "BUILD 01": ("box", 92, 77, 410),
}

user32, gdi32 = ctypes.windll.user32, ctypes.windll.gdi32
user32.SetProcessDPIAware()


# ---------------------------------------------------------------- the relay


def dress(value):
    if isinstance(value, list):
        return [dress(item) for item in value]
    if not isinstance(value, dict):
        return value.replace(HERE, "RECEPTION-PC").replace(HERE.capitalize(), "RECEPTION-PC") if isinstance(value, str) else value
    value = {key: dress(item) for key, item in value.items()}
    if "drawing" in value and value.get("name") in KINDS:
        kind, cpu, memory, hours = KINDS[value["name"]]
        value["drawing"] = kind
        value["load"] = {"cpu_percent": cpu, "memory_percent": memory, "uptime_s": hours * 3600 + 900}
    return value


def head_of(stream):
    lines = []
    while (line := stream.readline()) not in (b"\r\n", b""):
        lines.append(line.decode("latin-1").rstrip("\r\n"))
    return lines


def show_screen(connection, lines, film):
    """The service's side of a live screen: allowed, then the picture."""
    key = next(line.split(":", 1)[1].strip() for line in lines if line.lower().startswith("sec-websocket-key:"))
    accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
    connection.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())

    def send(kind, data):
        size = len(data)
        length = bytes([size]) if size < 126 else b"\x7e" + struct.pack(">H", size) if size < 65536 else b"\x7f" + struct.pack(">Q", size)
        connection.sendall(bytes([0x80 | kind]) + length + data)

    send(1, json.dumps({"allowed": {"control": True}}).encode())
    send(1, json.dumps({"monitors": {"count": 1, "shown": 0, "width": 1920, "height": 1280}}).encode())
    for number in range(1, 200):
        send(2, b"\x01" + struct.pack("<I", number) + film)
        time.sleep(0.1)


def serve(connection, port, film):
    stream = connection.makefile("rb")
    try:
        while lines := head_of(stream):
            if "/screen/live" in lines[0]:
                return show_screen(connection, lines, film)
            size = sum(int(line.split(":")[1]) for line in lines if line.lower().startswith("content-length:"))
            body = stream.read(size)
            sent = [lines[0]]
            for line in lines[1:]:
                name = line.split(":")[0].lower()
                if name == "host":
                    line = f"Host: 127.0.0.1:{port}"
                elif name == "origin":
                    line = f"Origin: http://127.0.0.1:{port}"
                if name not in ("connection", "accept-encoding"):
                    sent.append(line)
            demo = socket.create_connection(("127.0.0.1", port))
            demo.sendall("\r\n".join([*sent, "Connection: close", "", ""]).encode("latin-1") + body)
            whole = b""
            while part := demo.recv(65536):
                whole += part
            top, body = whole.split(b"\r\n\r\n", 1)
            kept = top.decode("latin-1").split("\r\n")
            if any(line.lower() == "transfer-encoding: chunked" for line in kept):
                plain = b""
                while body:
                    size, body = body.split(b"\r\n", 1)
                    plain, body = plain + body[: int(size, 16)], body[int(size, 16) + 2 :]
                body = plain
            try:
                body = json.dumps(dress(json.loads(body))).encode()
            except ValueError:
                pass
            kept = [line for line in kept if line.split(":")[0].lower() not in ("content-length", "transfer-encoding", "connection")]
            connection.sendall("\r\n".join([*kept, f"Content-Length: {len(body)}", "", ""]).encode("latin-1") + body)
    except OSError:
        pass
    finally:
        connection.close()


def relay(link, film):
    """Starts the relay; returns a file with a link through it, renewed."""
    port = int((DEMO / link).read_text().split("/")[2].split(":")[1])
    listener = socket.create_server(("127.0.0.1", 0))
    own = listener.getsockname()[1]

    def listen():
        while True:
            threading.Thread(target=serve, args=(listener.accept()[0], port, film), daemon=True).start()

    threading.Thread(target=listen, daemon=True).start()
    used = set()

    def fresh():
        # A link works once, and for a minute: wait for the next one.
        for _ in range(120):
            now = (DEMO / link).read_text()
            if f":{port}/" in now and now not in used:
                used.add(now)
                file = DEMO / f"{link}-relay"
                file.write_text(now.replace(f":{port}/", f":{own}/"))
                return file
            time.sleep(0.25)
        raise SystemExit("the demo gives no new link")

    return fresh


def film():
    """One picture of `_desk.html`, as the H.264 a computer would send."""
    from playwright.sync_api import sync_playwright

    still = ROOT / "target" / "desk.png"
    with sync_playwright() as p:
        edge = p.chromium.launch(channel="msedge")
        page = edge.new_page(viewport={"width": 1280, "height": 854}, device_scale_factor=1.5)
        page.goto((ROOT / "site/_desk.html").as_uri())
        page.screenshot(path=still)
        edge.close()
    return subprocess.run(
        ["ffmpeg", "-v", "error", "-i", still, "-vf", "scale=1920:1280:out_color_matrix=bt709:out_range=tv", "-pix_fmt", "yuv420p",
         "-c:v", "libx264", "-profile:v", "main", "-tune", "zerolatency", "-crf", "8", "-frames:v", "1", "-f", "h264", "-"],
        check=True, capture_output=True,
    ).stdout  # fmt: skip


# ------------------------------------------------------------- the programs


class Program:
    """A program with a window, pressed and pictured without touching the
    mouse, the keyboard or any other window."""

    def __init__(self, *command, **environment):
        # Not with this person's own settings of the app.
        file = ROOT / "target" / f"app-settings-{os.getpid()}.json"
        file.unlink(missing_ok=True)
        own = {"SPAWN_APP_SETTINGS": str(file)}
        self.process = subprocess.Popen([str(part) for part in command], env={**os.environ, **own, **environment})
        for _ in range(150):
            time.sleep(0.1)
            if self.find():
                break
        time.sleep(3)
        self.find()

    def find(self):
        self.window, largest = None, 40_000

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def each(window, _):
            nonlocal largest
            owner, size = wintypes.DWORD(), wintypes.RECT()
            user32.GetWindowThreadProcessId(window, ctypes.byref(owner))
            user32.GetClientRect(window, ctypes.byref(size))
            if owner.value == self.process.pid and user32.IsWindowVisible(window) and size.right * size.bottom > largest:
                self.window, largest = window, size.right * size.bottom
            return True

        user32.EnumWindows(each, 0)
        return self.window

    def click(self, x, y):
        at = y << 16 | x
        for message, held in ((0x200, 0), (0x201, 1), (0x202, 0)):
            user32.PostMessageW(self.window, message, held, at)
            time.sleep(0.08)
        time.sleep(0.5)

    def point(self, x, y):
        user32.PostMessageW(self.window, 0x200, 0, y << 16 | x)
        time.sleep(0.3)

    def digits(self, text):
        for letter in text:
            user32.PostMessageW(self.window, 0x100, ord(letter), 1)
            user32.PostMessageW(self.window, 0x101, ord(letter), 1)
            time.sleep(0.04)

    def picture(self):
        size = wintypes.RECT()
        user32.GetClientRect(self.window, ctypes.byref(size))
        width, height = size.right, size.bottom
        user32.GetDC.restype = gdi32.CreateCompatibleDC.restype = gdi32.CreateCompatibleBitmap.restype = ctypes.c_void_p
        screen = ctypes.c_void_p(user32.GetDC(None))
        canvas = ctypes.c_void_p(gdi32.CreateCompatibleDC(screen))
        bitmap = ctypes.c_void_p(gdi32.CreateCompatibleBitmap(screen, width, height))
        gdi32.SelectObject(canvas, bitmap)
        user32.PrintWindow(self.window, canvas, 3)
        header = struct.pack("<IiiHHIIiiII", 40, width, -height, 1, 32, 0, 0, 0, 0, 0, 0)
        pixels = ctypes.create_string_buffer(width * height * 4)
        gdi32.GetDIBits(canvas, bitmap, 0, height, pixels, header, 0)
        gdi32.DeleteObject(bitmap)
        gdi32.DeleteDC(canvas)
        user32.ReleaseDC(None, screen)
        return Image.frombytes("RGB", (width, height), pixels.raw, "raw", "BGRX")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.kill()
        self.process.wait()
        (ROOT / "target" / f"app-settings-{os.getpid()}.json").unlink(missing_ok=True)


def save(name, picture):
    picture.save(OUT / f"{name}.webp", quality=90, method=6)
    print(name, picture.size)


def app(fresh, look):
    return Program(APP, SPAWN_LINK_FILE=str(fresh()), SPAWN_LOOK=look)


def computers(fresh, look, end):
    with app(fresh, look) as window:
        window.digits(CODE)
        time.sleep(0.5)
        save("computers" + end, window.picture())


def team(fresh, look, end):
    with app(fresh, look) as window:
        save("team" + end, window.picture())


def screen(fresh, look, end):
    with app(fresh, look) as window:
        window.click(110, 412)  # FRONT DESK
        time.sleep(1.5)
        window.click(1427, 82)  # View screen
        time.sleep(3)
        window.point(900, 940)  # off the button that was pressed
        save("screen" + end, window.picture())


def ticket(fresh, look, end):
    with app(fresh, look) as window:
        window.click(110, 136)  # Tickets
        time.sleep(1)
        window.click(700, 155)  # the first one
        time.sleep(1)
        save("ticket" + end, window.picture().crop((0, 0, 1550, 720)))


def settings(fresh, look, end):
    with app(fresh, look) as window:
        window.click(110, 917)  # Settings
        time.sleep(1)
        # As if this look were the chosen one.
        window.click(1000 if look == "light" else 1290, 250)
        window.point(900, 700)
        save("settings" + end, window.picture().crop((0, 0, 1550, 640)))


def window(_, look, end):
    agent = subprocess.Popen([AGENT, "none"])
    try:
        time.sleep(0.7)
        with Program(TRAY, "--channel", "spawn-pretend", SPAWN_LOOK=look) as opened:
            save("window" + end, opened.picture())
    finally:
        agent.kill()


def card(*_):
    """The picture shown with a link to the website."""
    from playwright.sync_api import sync_playwright

    css = re.sub(r"url\(fonts/", f"url({(ROOT / 'site/fonts').as_uri()}/", (ROOT / "site/site.css").read_text("utf-8"))
    file = ROOT / "target" / "card.html"
    file.write_text(f"""<!doctype html><meta charset="utf-8"><style>{css}
      body {{ width: 1200px; height: 630px; overflow: hidden; }}
      .hero {{ padding: 56px 64px; height: 630px; }} .hero h1 {{ font-size: 76px; padding-top: 30px; }}
      .brand {{ font-size: 32px; }} .brand img {{ width: 42px; }}
      .hero .shot {{ position: absolute; }} .a {{ left: 64px; top: 356px; width: 880px; }} .b {{ right: 64px; top: 190px; width: 300px; }}
    </style><div class="hero"><div class="brand"><img src="{(ROOT / 'site/icon.svg').as_uri()}">Spawn</div>
    <h1><span>They read you a code.</span><span>You fix their computer.</span></h1>
    <div class="shot a"><img src="{(OUT / 'computers.webp').as_uri()}"></div><div class="shot b"><img src="{(OUT / 'window.webp').as_uri()}"></div></div>""", "utf-8")
    with sync_playwright() as p:
        edge = p.chromium.launch(channel="msedge")
        page = edge.new_page(viewport={"width": 1200, "height": 630})
        page.emulate_media(color_scheme="light")
        page.goto(file.as_uri())
        page.wait_for_timeout(400)
        page.screenshot(path=OUT / "card.png")
        edge.close()


if __name__ == "__main__":
    wanted = sys.argv[1:]
    fresh = None
    if not {"window", "card"}.issuperset(wanted):
        fresh = relay("server-link" if {"team", "ticket"} & set(wanted) else "link", film())
    takes = {"computers": computers, "screen": screen, "team": team, "ticket": ticket, "settings": settings, "window": window, "card": card}
    for name in wanted:
        for look, end in LOOKS[:1] if name == "card" else LOOKS:
            takes[name](fresh, look, end)
