"""Pictures of the real desktop app and Spawn window for the promo video.

    python videos/promo/takes.py home gauges light run screen files ticket chat_page window

A made-up Spawn service answers the app, so every computer, file, ticket and
name in the pictures is invented and no installed Spawn is touched.
Writes target/promo/*.png. Windows only; needs the debug builds of the app,
of `spawn-tray` and of its example `pretend_agent`.
"""

import base64
import ctypes
import hashlib
import json
import os
import struct
import subprocess
import sys
import threading
import time
from ctypes import wintypes
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "site"))
from _app import AGENT, APP, TRAY, Program, film, user32  # noqa: E402

OUT = ROOT / "target" / "promo"
LINK = OUT / f"link-{os.getpid()}"
LIVE, BUSY = {"words": "Connected", "class": "live"}, {"words": "Running", "class": "busy"}
DONE = {"words": "Finished", "class": "live"}
FILM = b""
now = {"call": 0, "run": threading.Event(), "chat": 0, "ticket": 1, "sent": []}


def frame(title):
    return {"title": title, "user": "alex", "csrf": "x", "place": None, "can_join": True, "controllers": False,
            "tickets": 2, "assistant": True, "update": None}  # fmt: skip


def computer(at, name, code, drawing, cpu, memory, hours, system="Windows"):
    return {"id": f"n_{at}", "name": name, "detail": system, "state": LIVE, "code": code, "since": "", "asks": False,
            "drawing": drawing, "load": {"cpu_percent": cpu, "memory_percent": memory, "uptime_s": hours * 3600 + 900}}  # fmt: skip


COMPUTERS = [
    computer(1, "FRONT DESK", "251 891 996", "screen", 34, 58, 30),
    computer(2, "GRACE'S LAPTOP", "596 429 541", "portable", 18, 46, 7),
    computer(3, "BUILD 01", "336 376 853", "box", 92, 77, 410, "Linux"),
    computer(4, "STUDIO PC", "702 318 465", "screen", 71, 63, 3),
    computer(5, "WORKSHOP", "418 250 937", "board", 9, 31, 620, "Linux"),
    computer(6, "SAM'S LAPTOP", "863 095 274", "portable", 27, 52, 2),
]
LOADS = [dict(shown["load"]) for shown in COMPUTERS]
ROWS = [
    ("Invoices", True, ""), ("Photos", True, ""), ("Delivery notes.pdf", False, "1.2 MB, 2 hours ago"),
    ("Opening hours.docx", False, "48 KB, 1 day ago"), ("Price list.xlsx", False, "212 KB, 3 days ago"),
    ("Shop front.jpg", False, "3.4 MB, 5 days ago"), ("Staff rota.xlsx", False, "96 KB, 6 days ago"),
]  # fmt: skip
COMMAND = "Restart-Service Spooler -PassThru; Get-PrintJob 'Office printer'"
PRINTED = [
    "", "Status   Name      DisplayName", "------   ----      -----------", "Running  Spooler   Print Spooler", "", "",
    "Id  DocumentName               JobStatus", "--  ------------               ---------", "14  Delivery notes, Monday     Printing",
    "15  Deliveries this week       Normal", "16  Opening hours for the door Normal", "",
]  # fmt: skip


def plain(text):
    return [{"text": text, "strong": False, "code": False}]


def chat():
    step = now["chat"]
    ran = {"command": {"computer": "FRONT DESK", "command": "Get-PrintJob -PrinterName 'Office printer'", "state": DONE, "note": "", "job": "j_1",
           "output": "Id  Document                     JobStatus\n--  --------                     ---------\n14  Delivery notes, Monday       Error\n15  Deliveries this week         Waiting", "errors": ""}}  # fmt: skip
    parts = [{"person": "The front desk can't print. Can you find out why?"}]
    if step >= 1:
        parts.append(ran)
    if step >= 2:
        parts.append({"model": [{"text": [{"text": "One document is stuck", "strong": True, "code": False}, *plain(" and blocks the rest. I can clear it, and the others will print.")]}]})
    held = {"id": "h_1", "computer": "FRONT DESK", "command": "Remove-PrintJob -PrinterName 'Office printer' -ID 14", "why": "This command deletes something."}
    if step >= 4:
        parts.append({"command": {"computer": "FRONT DESK", "command": held["command"], "state": DONE, "note": "", "job": "j_2", "output": "", "errors": ""}})
        parts.append({"model": [{"text": plain("Done. The printer is working through the other two now.")}]})
    return {"frame": frame("Assistant"), "id": "a_1", "title": "Front desk can't print", "parts": parts,
            "working": {"words": [], "runs": None, "stopping": False} if step in (0, 1) else None, "held": held if step == 3 else None,
            "note": None, "chats": [{"id": "a_1", "title": "Front desk can't print", "when": "just now"}],
            "models": [{"id": "m_1", "words": "My own model", "chosen": True}], "can_set_up": True, "error": None}  # fmt: skip


def page(path):
    path, _, query = path.partition("?")
    if path == "/":
        full = now.get("full", 1)
        for shown, real in zip(COMPUTERS, LOADS):
            shown["load"] = {**real, "cpu_percent": round(real["cpu_percent"] * full), "memory_percent": round(real["memory_percent"] * full)}
        return {"frame": frame("Computers"), "error": None, "can_connect": True, "waiting": [], "computers": COMPUTERS}
    if path.startswith("/calls/"):
        return {"frame": frame("Calling"), "id": "c_1", "code": "813 542 116", "heading": "Waiting for them to accept",
                "detail": "The question is on their screen now.", "number": "204 118 733", "ringing": True, "finished": False}  # fmt: skip
    if path.endswith("/files"):
        rows = [*ROWS, *now["sent"]]
        return {"frame": frame("Files"), "id": "n_1", "name": "FRONT DESK", "folder": "Spawn%20Files", "path": "Spawn Files", "shared": True, "parent": None,
                "places": [{"name": "C:", "path": "C%3A", "here": False}],
                "rows": [{"name": n, "path": n.replace(" ", "%20"), "folder": f, "detail": d} for n, f, d in rows], "more": False, "error": None}  # fmt: skip
    if path.startswith("/computers/"):
        about = next(c for c in COMPUTERS if c["id"] == path.split("/")[2])
        job = {"id": "j_9", "command": "Get-PrinterDriver | Select-Object Name", "computers": about["name"], "who": "alex", "when": "1 hour ago", "state": DONE}
        return {"frame": frame(about["name"]), "id": about["id"], "name": about["name"], "state": LIVE, "identity_flag": False,
                "vitals": {"cpu": "34%", "memory": "58%", "uptime": "1 day"}, "can_run": True, "can_see": True, "can_move": True, "can_call": False,
                "can_remove": True, "can_rename": True, "asks": None, "old_spawn": None, "agent_ver": "0.6.3", "owner": "", "error": None,
                "shells": [{"value": "", "label": "PowerShell"}], "recent": [job], "facts": [{"name": "System", "value": "Windows 11"}]}  # fmt: skip
    if path.startswith("/activity/"):
        over = now["run"].is_set()
        part = {"id": "n_1", "name": "FRONT DESK", "state": DONE if over else BUSY, "running": not over, "took": "3 seconds" if over else None, "truncated": False}
        return {"frame": frame("Command"), "id": "j_1", "command": COMMAND, "who": "alex", "when": "just now", "can_stop": not over, "parts": [part]}
    if path == "/tickets":
        def row(at, number, about, where, when, state):
            return {"id": f"t_{at}", "number": number, "about": about, "computer": where, "when": when, "state": state}
        return {"frame": frame("Tickets"), "closed": [], "open": [
            row(1, 12, "Nothing prints since this morning. The printer is on.", "FRONT DESK", "2 minutes ago", {"words": "New", "class": "bad"}),
            row(2, 11, "The scanner app asks for an update every time.", "STUDIO PC", "1 hour ago", {"words": "alex answered", "class": "live"})]}  # fmt: skip
    if path.startswith("/tickets/"):
        said = [("FRONT DESK", True, "Nothing prints since this morning. The printer is on.", "5 minutes ago"),
                ("alex", False, "The print service had stopped. I started it again, and your three documents are printing now.", "1 minute ago"),
                ("FRONT DESK", True, "It works again, thank you!", "just now")][: now["ticket"]]  # fmt: skip
        return {"frame": frame("Ticket 12"), "id": "t_1", "number": 12, "computer": "FRONT DESK", "computer_id": "n_1",
                "state": {"words": "alex answered", "class": "live"} if now["ticket"] > 1 else {"words": "New", "class": "bad"},
                "said": [{"who": w, "person": p, "text": t, "when": a} for w, p, t, a in said], "is_open": True, "can_answer": True, "can_take": now["ticket"] == 1}  # fmt: skip
    if path == "/assistant" or path.startswith("/assistant/"):
        return chat()
    raise KeyError(path)


class Service(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, status, body=b"", **heads):
        self.send_response(status)
        for name, value in heads.items():
            self.send_header(name.replace("_", "-"), value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.startswith("/enter"):
            return self.answer(303, Set_Cookie="s=1; Path=/", Location="/")
        if "/screen/live" in self.path:
            return self.live()
        if "/output?" in self.path:
            return self.prints()
        try:
            self.answer(200, json.dumps(page(self.path)).encode(), Content_Type="application/json")
        except KeyError:
            print("not made up:", self.path)
            self.answer(404, json.dumps({"title": "Not there", "message": self.path}).encode(), Content_Type="application/json")

    def do_POST(self):
        left = int(self.headers.get("Content-Length", 0))
        if "/files/send" in self.path:
            # Slowly enough to picture it on its way.
            while left > 0:
                left -= len(self.rfile.read(min(left, 1_200_000)))
                time.sleep(0.05)
            now["sent"] = [("Printer driver.zip", False, "45.7 MB, just now")]
            return self.answer(200, b'{"path": "Spawn Files"}', Content_Type="application/json")
        self.rfile.read(left)
        to = {"/connect": "/calls/c_1", "/computers/n_1/run": "/activity/j_1", "/assistant": "/assistant/a_1"}.get(self.path, self.path.rsplit("/", 1)[0])
        self.answer(303, Location=to)

    def prints(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        if "stdout" in self.path:
            for line in PRINTED:
                self.wfile.write((line + "\n").encode())
                self.wfile.flush()
                time.sleep(0.45)
            now["run"].set()
        else:
            now["run"].wait()

    def live(self):
        key = self.headers["Sec-WebSocket-Key"]
        accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        self.close_connection = True
        self.connection.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())

        def send(kind, data):
            size = len(data)
            length = bytes([size]) if size < 126 else b"\x7e" + struct.pack(">H", size) if size < 65536 else b"\x7f" + struct.pack(">Q", size)
            self.connection.sendall(bytes([0x80 | kind]) + length + data)

        try:
            send(1, json.dumps({"asking": {"seconds": 60}}).encode())
            time.sleep(4)
            send(1, json.dumps({"allowed": {"control": True}}).encode())
            send(1, json.dumps({"monitors": {"count": 1, "shown": 0, "width": 1920, "height": 1280}}).encode())
            for number in range(1, 200):
                send(2, b"\x01" + struct.pack("<I", number) + FILM)
                time.sleep(0.1)
        except OSError:
            pass


def app(wide, high, look="dark"):
    program = Program(APP, SPAWN_LINK_FILE=str(LINK), SPAWN_LOOK=look, SPAWN_FOLDER="Shop")
    user32.SetWindowPos(program.window, None, 0, 0, wide, high, 0x400 | 0x4 | 0x10)
    time.sleep(0.8)
    return program


def save(name, program):
    picture = program.picture()
    picture.save(OUT / f"{name}.png", compress_level=1)
    print(name, picture.size, flush=True)


def drag(window, x, y, held=True):
    user32.PostMessageW(window.window, 0x200, int(held), int(y) << 16 | int(x))


def home():
    with app(1568, 1409) as window:
        save("home-0", window)
        for at, digit in enumerate("813542116", 1):
            window.digits(digit)
            time.sleep(0.25)
            save(f"home-{at}", window)
        window.click(1405, 170)
        time.sleep(1.5)
        save("call", window)


def gauges():
    """The gauges as they fill, for what the video shows in under a second."""
    now["full"] = 0
    with app(1568, 1409) as window:
        window.digits("813542116")
        for at in range(15):
            now["full"] = at / 14
            time.sleep(3.4)
            save(f"gauges-{at:02}", window)


def light():
    with app(1568, 1409, "light") as window:
        window.digits("813542116")
        time.sleep(0.4)
        save("home-light", window)


def run():
    with app(1118, 909) as window:
        window.click(110, 373)
        time.sleep(1.5)
        window.click(520, 749)
        for at, letter in enumerate(COMMAND):
            user32.PostMessageW(window.window, 0x102, ord(letter), 1)
            time.sleep(0.03)
            if at % 6 == 5 or at == len(COMMAND) - 1:
                save(f"run-type-{at // 6 + (at % 6 != 5):02}", window)
        user32.PostMessageW(window.window, 0x100, 0x0D, 1)
        for at in range(20):
            time.sleep(0.3)
            save(f"run-{at:02}", window)


def screen():
    with app(1568, 1009) as window:
        window.click(110, 373)
        time.sleep(1.2)
        window.click(1427, 82)
        time.sleep(1.5)
        save("screen-asking", window)
        time.sleep(4.5)
        window.point(900, 75)
        save("screen-live", window)


def files():
    with app(1318, 909) as window:
        window.click(110, 373)
        time.sleep(1.2)
        window.click(1007, 82)
        time.sleep(1.5)
        save("files-0", window)
        drag(window, 487, 471, held=False)
        user32.PostMessageW(window.window, 0x201, 1, 471 << 16 | 487)
        for at in range(1, 13):
            drag(window, 487 + 560 * at / 12, 471 + 190 * at / 12)
            time.sleep(0.05)
        time.sleep(0.4)
        save("files-over", window)
        user32.PostMessageW(window.window, 0x202, 0, 661 << 16 | 1047)
        for at in range(16):
            time.sleep(0.15)
            save(f"files-go-{at:02}", window)


def ticket():
    with app(1118, 909) as window:
        window.click(110, 136)
        time.sleep(1)
        save("tickets", window)
        window.click(700, 155)
        time.sleep(1)
        for step in (1, 2, 3):
            now["ticket"] = step
            time.sleep(5.3)
            save(f"ticket-{step}", window)


def chat_page():
    with app(1168, 1009) as window:
        window.click(110, 180)
        time.sleep(1.2)
        window.click(408, 123)
        for step in range(5):
            now["chat"] = step
            time.sleep(1.6 if step < 2 else 4.6)
            save(f"chat-{step}", window)


def window():
    for state in ("none", "asked", "asked-screen", "connected"):
        agent = subprocess.Popen([AGENT, state])
        try:
            time.sleep(0.7)
            with Program(TRAY, "--channel", "spawn-pretend", SPAWN_LOOK="dark") as opened:
                save(f"window-{state}", opened)
        finally:
            agent.kill()
    # In the light look, the website's own picture of it.
    Image.open(ROOT / "site/img/window.webp").save(OUT / "client-light.png")


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    shop = OUT / "Shop"
    (shop / "Old").mkdir(parents=True, exist_ok=True)
    for name, size, hours in (("Printer driver.zip", 48_000_000, 1), ("Price list 2027.xlsx", 231_000, 3), ("Poster.pdf", 6_400_000, 20), ("Window sign.png", 2_100_000, 50), ("Welcome guide.pdf", 840_000, 90)):
        if not (shop / name).exists():
            (shop / name).write_bytes(bytes(size))
        os.utime(shop / name, (time.time() - hours * 3600,) * 2)
    os.utime(shop / "Old", (time.time() - 400 * 3600,) * 2)
    os.chdir(OUT)
    service = ThreadingHTTPServer(("127.0.0.1", 0), Service)
    service.handle_error = lambda *_: None
    threading.Thread(target=service.serve_forever, daemon=True).start()
    LINK.write_text(f"http://127.0.0.1:{service.server_port}/enter?k=1")
    FILM = film()
    for name in sys.argv[1:]:
        globals()[name]()
    LINK.unlink()
