"""Checks, rehearses or renders one of Spawn's videos against a fresh demo.

    python videos/make.py check|rehearse|render NAME   (e.g. how-it-works)

Needs the `vidpipe` program. Each run starts the demo dashboard (see
docs/development.md), because its sign-in link works once and a recording
changes its computers. The videos in WITH_SERVER have a demo of their own,
with a server and a controller. Title cards are drawn here, in the website's colours
and type (needs Playwright). Everything it makes goes to target/videos/.
"""

import html
import http.server
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from urllib.parse import urlsplit

import yaml

import terminal

ROOT = Path(__file__).resolve().parent.parent
DEMO = ROOT / "target" / "demo"
OUT = ROOT / "target" / "videos"
def vidpipe_python():
    tools = subprocess.run(["uv", "tool", "dir"], capture_output=True, text=True, check=True).stdout.strip()
    return str(Path(tools) / "vidpipe" / ("Scripts/python.exe" if os.name == "nt" else "bin/python"))


class SignIn(http.server.BaseHTTPRequestHandler):
    """Sends the recorder to the demo's newest sign-in link: each works for a
    minute, and the voice takes longer than that to make. /server-link leads to
    the server's dashboard, in the demo of the three editions."""

    def do_GET(self):
        self.send_response(302)
        self.send_header("Location", (DEMO / ("server-link" if self.path == "/server-link" else "link")).read_text())
        self.end_headers()

    def log_message(self, *args):
        pass


TITLE_FONT = "barlow-semi-condensed-600.woff2"
START = ["cargo", "test", "-p", "spawn-orchestrator", "--test", "dashboard", "demo", "--", "--ignored"]
# These use the demo with a server and a controller, and moving cards.
WITH_SERVER = {"three-editions", "tickets-and-updates"}


def start_demo(name):
    link = DEMO / "link"
    if link.exists():  # running already (for the Claude video): use it, leave it running
        return None, link.read_text(), (DEMO / "code").read_text()
    demo = subprocess.Popen(["server_edition" if name in WITH_SERVER and part == "dashboard" else part for part in START], cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    while not link.exists() or not link.read_text():
        if demo.poll() is not None:
            sys.exit("the demo did not start; run it by hand to see why")
        time.sleep(0.3)
    return demo, link.read_text(), (DEMO / "code").read_text()


CARD = """<!doctype html><meta charset="utf-8"><style>
@font-face {{ font-family: Title; src: url("{fonts}/{font}"); font-weight: 600; }}
body {{ margin: 0; width: 1920px; height: 1080px; box-sizing: border-box; padding: 0 150px 90px;
  display: flex; flex-direction: column; justify-content: center; background: #c4d6ad; color: #1c2a20; }}
img {{ width: 120px; margin-bottom: 44px; }}
h1 {{ margin: 0; font: 600 112px/1.08 Title, sans-serif; max-width: 1500px; text-wrap: balance; }}
p {{ margin: 32px 0 0; font: 600 46px/1.3 Title, sans-serif; }}
</style><body><img src="{icon}"><h1>{heading}</h1><p>{sub}</p>"""


# Cards that move in and then stand still, some with a picture of the Spawn
# window (videos/windows.ps1) beside the words. `t` runs from 0 to 1.
MOVING = """<!doctype html><meta charset="utf-8"><style>
@font-face {{ font-family: Title; src: url("{fonts}/{font}"); font-weight: 600; }}
body {{ margin: 0; width: 1920px; height: 1080px; box-sizing: border-box; padding: 0 130px 80px; overflow: hidden;
  display: flex; align-items: center; justify-content: space-between; gap: 90px; background: #c4d6ad; color: #1c2a20; }}
.words {{ flex: 1; opacity: var(--t); transform: translateY(calc((1 - var(--t)) * 36px)); }}
.words img {{ width: 104px; margin-bottom: 40px; display: block; }}
h1 {{ margin: 0; font: 600 112px/1.06 Title, sans-serif; text-wrap: balance; }}
p {{ margin: 30px 0 0; font: 600 46px/1.3 Title, sans-serif; }}
.window {{ height: 860px; border-radius: 18px; box-shadow: 0 30px 70px #1c2a2066; margin-top: 40px;
  transform: translateX(calc((1 - var(--t)) * 900px)); }}
</style><body><div class="words"><img src="{icon}"><h1>{heading}</h1><p>{sub}</p></div>{window}"""
FRAMES = 18


def moving_card(page, scene, stem, site):
    picture = ""
    if "window" in scene:
        file = OUT / f"window-{scene['window']}.png"
        if not file.exists():
            sys.exit("run videos/windows.ps1 first: it photographs the Spawn window")
        picture = f'<img class="window" src="{file.as_uri()}">'
    stem.with_suffix(".html").write_text(
        MOVING.format(fonts=(site / "fonts").as_uri(), font=TITLE_FONT, icon=(site / "icon.svg").as_uri(), window=picture,
                      heading=html.escape(scene["heading"]).replace("\n", "<br>"), sub=html.escape(scene.get("subheading", ""))),
        encoding="utf-8")
    page.goto(stem.with_suffix(".html").as_uri())
    page.evaluate("document.fonts.ready.then(() => null)")
    for frame in range(FRAMES + 1):
        page.evaluate("t => document.body.style.setProperty('--t', t)", 1 - (1 - frame / FRAMES) ** 3)
        page.screenshot(path=f"{stem}-{frame:02}.png")
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-framerate", "30", "-i", f"{stem}-%02d.png",
         "-vf", "tpad=stop_mode=clone:stop_duration=0.4", "-c:v", "libx264", "-crf", "12", "-pix_fmt", "yuv420p",
         str(stem.with_suffix(".mp4"))], check=True)
    for frame in range(FRAMES + 1):
        Path(f"{stem}-{frame:02}.png").unlink()


def cards(name, board):
    """Replaces each title scene with a still of Spawn's own title card."""
    from playwright.sync_api import sync_playwright

    site = ROOT / "site"
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page(viewport={"width": 1920, "height": 1080})
        for i, scene in enumerate(board["scenes"]):
            if scene["type"] != "title":
                continue
            stem = OUT / f"{name}-card-{i}"
            if name in WITH_SERVER:
                moving_card(page, scene, stem, site)
                board["scenes"][i] = {"type": "clip", "file": f"{stem.name}.mp4", "narration": scene["narration"]}
                continue
            stem.with_suffix(".html").write_text(
                CARD.format(fonts=(site / "fonts").as_uri(), font=TITLE_FONT, icon=(site / "icon.svg").as_uri(),
                            heading=html.escape(scene["heading"]), sub=html.escape(scene.get("subheading", ""))),
                encoding="utf-8")
            page.goto(stem.with_suffix(".html").as_uri())
            page.evaluate("document.fonts.ready.then(() => null)")
            page.screenshot(path=stem.with_suffix(".png"))
            subprocess.run(
                ["ffmpeg", "-y", "-loglevel", "error", "-loop", "1", "-i", str(stem.with_suffix(".png")),
                 "-t", "1", "-r", "30", "-c:v", "libx264", "-crf", "12", "-pix_fmt", "yuv420p",
                 str(stem.with_suffix(".mp4"))], check=True)
            board["scenes"][i] = {"type": "clip", "file": f"{stem.name}.mp4", "narration": scene["narration"]}
        browser.close()


def main():
    action, name = sys.argv[1:]
    if action not in ("check", "rehearse", "render"):
        sys.exit(__doc__)
    text = (ROOT / "videos" / f"{name}.yaml").read_text(encoding="utf-8")
    OUT.mkdir(parents=True, exist_ok=True)
    demo, link, code = None, "http://127.0.0.1:1/", "000000000"
    if action != "check" and "login: " in text:
        demo, link, code = start_demo(name)
    try:
        if demo and name == "claude":
            terminal.repeat()
        parts = urlsplit(link)
        text = text.replace("{{CODE}}", code)
        server = "http://127.0.0.1:1"
        if name in WITH_SERVER and action != "check":
            text = text.replace("{{NUMBER}}", (DEMO / "number").read_text())
            to = urlsplit((DEMO / "server-link").read_text())
            server = f"{to.scheme}://{to.netloc}"
        board = yaml.safe_load(text.replace("{{SERVER}}", server))
        board["project"] = ROOT.as_posix()
        if "login: " in text:
            board["app"] = {"url": f"{parts.scheme}://{parts.netloc}"}
            door = http.server.ThreadingHTTPServer(("127.0.0.1", 0), SignIn)
            threading.Thread(target=door.serve_forever, daemon=True).start()
            sign_in = f"http://127.0.0.1:{door.server_port}/"
            board["logins"] = {"support": {"url": sign_in, "steps": [{"do": "wait", "seconds": 0.2}]}}
            if "login: server" in text:
                board["logins"]["server"] = {"url": sign_in + "server-link", "steps": [{"do": "wait", "seconds": 0.2}]}
        cards(name, board)
        file = OUT / f"{name}.storyboard.yaml"
        file.write_text(yaml.safe_dump(board, sort_keys=False, allow_unicode=True), encoding="utf-8")
        return subprocess.run([vidpipe_python(), "-B", str(ROOT / "videos" / "voice.py"), action, str(file), "--json"], cwd=OUT, check=False).returncode
    finally:
        if demo:
            (DEMO / "link").unlink(missing_ok=True)
            demo.wait(timeout=60)


if __name__ == "__main__":
    os.environ.setdefault("PYTHONUTF8", "1")
    sys.exit(main())
