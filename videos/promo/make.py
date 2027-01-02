"""The promo video for posts: every feature in 44 seconds, 1080 x 1350.

    python videos/promo/takes.py home gauges light run screen files ticket chat_page window
    python videos/promo/music.py
    python videos/promo/make.py look 1.5 3.2 9    # some moments on one sheet
    python videos/promo/make.py film [OUTPUT]     # the video

film.html says what is seen when; this takes its frames with Microsoft Edge
(several at a time) and joins them with the sound. Needs Playwright and ffmpeg.
"""

import functools
import io
import re
import subprocess
import sys
import threading
from concurrent.futures import ProcessPoolExecutor
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from PIL import Image
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / "target" / "promo"
RATE, LENGTH, HANDS = 60, 44, 5


def page_text():
    """film.html with the made-up desktop of the website's pictures in it."""
    desk = (ROOT / "site/_desk.html").read_text("utf-8")
    style = re.search(r"<style>(.*?)</style>", desk, re.S)[1].replace("body {", ".desk {")
    inside = desk.split("</style>", 1)[1].replace("</html>", "")
    job = '<div class="job"><svg viewBox="0 0 30 36"><path d="M3 1h17l7 7v27H3z" fill="#fff" stroke="#b9c2d0"/><path d="M8 15h14M8 20h14M8 25h9" stroke="#7d5bb8" stroke-width="2"/></svg><div><strong>Test page</strong><small>1 page</small></div><span>Waiting</span></div>'
    inside = inside.replace('<div class="acts">', job + '<div class="acts">')
    style += ".queue { top: 196px !important; height: 492px !important; } .wall { height: 854px; } .hand { z-index: 5; }"
    typed = " ".join(sorted(file.stem for file in WORK.glob("run-type-*.png")))
    text = (ROOT / "videos/promo/film.html").read_text("utf-8")
    return text.replace("<!--DESK-->", f'<style>{style}</style><div class="desk">{inside}</div>').replace("/*TYPED*/", typed)


class Files(SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/film":
            return super().do_GET()
        body = page_text().encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def frames(moments):
    """JPEG pictures of these moments."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Files, directory=str(ROOT)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with sync_playwright() as p:
        edge = p.chromium.launch(channel="msedge", args=["--force-color-profile=srgb"])
        page = edge.new_page(viewport={"width": 1080, "height": 1350})
        page.on("pageerror", lambda error: print("page:", error))
        page.goto(f"http://127.0.0.1:{server.server_port}/film")
        page.wait_for_function("window.isReady || document.title.startsWith('broken')", timeout=60_000)
        if page.title().startswith("broken"):
            raise SystemExit(page.title())
        for t in moments:
            page.evaluate(f"seek({t})")
            yield page.screenshot(type="jpeg", quality=96)
        edge.close()


def stretch(number, count):
    """One part of the film, as a file without loss worth seeing."""
    total = RATE * LENGTH
    first, last = total * number // count, total * (number + 1) // count
    out = WORK / f"part-{number}.mkv"
    film = subprocess.Popen(
        ["ffmpeg", "-v", "error", "-y", "-f", "image2pipe", "-c:v", "mjpeg", "-framerate", str(RATE), "-i", "-", "-c:v", "libx264", "-preset", "veryfast", "-crf", "8", "-pix_fmt", "yuv444p", out],
        stdin=subprocess.PIPE,
    )  # fmt: skip
    for picture in frames(n / RATE for n in range(first, last)):
        film.stdin.write(picture)
    film.stdin.close()
    if film.wait():
        raise SystemExit(f"part {number} failed")
    print("part", number, flush=True)
    return out


def look(moments):
    pictures = [Image.open(io.BytesIO(picture)).resize((432, 540)) for picture in frames(moments)]
    wide = min(6, len(pictures))
    sheet = Image.new("RGB", (wide * 438, -(-len(pictures) // wide) * 546), "white")
    for n, picture in enumerate(pictures):
        sheet.paste(picture, (n % wide * 438, n // wide * 546))
    sheet.save(WORK / "look.png")


def join(parts, out):
    (WORK / "parts.txt").write_text("".join(f"file '{part.as_posix()}'\n" for part in parts))
    out.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", WORK / "parts.txt", "-i", WORK / "music.wav",
         "-vf", "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p", "-c:v", "libx264", "-preset", "slow", "-crf", "17", "-maxrate", "20M", "-bufsize", "30M",
         "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-c:a", "aac", "-b:a", "256k", "-shortest", "-movflags", "+faststart", out],
        check=True,
    )  # fmt: skip
    print(out)


if __name__ == "__main__":
    if sys.argv[1] == "look":
        look([float(t) for t in sys.argv[2:]])
    else:
        with ProcessPoolExecutor(HANDS) as pool:
            # More parts than hands, as some moments take longer to draw.
            parts = list(pool.map(stretch, range(HANDS * 2), [HANDS * 2] * HANDS * 2))
        join(parts, Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/videos/spawn-promo.mp4")
