"""Records Claude Code using Spawn in a real terminal, for videos/claude.yaml.

    python videos/terminal.py record    # runs Claude once against the demo
    python videos/terminal.py clips     # draws that recording as video clips

`record` needs a running demo (docs/development.md) and pywinpty. Claude gets
the demo's address and its limited key, so it can reach no other computer.
`clips` needs Playwright, ffmpeg and xterm.js:
    npm install --prefix target/videos/xterm --ignore-scripts @xterm/xterm
Waiting is sped up to fit the narration, and the picture says so.
"""

import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG = ROOT / "target" / "demo" / "config"
OUT = ROOT / "target" / "videos"
CAST = OUT / "claude-cast.json"
DESK = OUT / "desk"  # an empty folder to open Claude in
COLS, ROWS = 98, 24
PROMPTS = [
    ("claude-connect", "Can you connect to Spawn?", 11.0),
    ("claude-check", "Is the print service running on Grace's laptop?", 9.5),
]
# After a new recording, copy the command from it.
CLAUDE_RAN = (
    'Get-Service Spooler | Select-Object Name,DisplayName,@{n="Status";e={"$($_.Status)"}},'
    '@{n="StartType";e={"$($_.StartType)"}} | ConvertTo-Json'
)
DEMO_NAMES = {"GRACE'S LAPTOP", "FRONT DESK", "STUDIO PC", "BUILD 01"}


def environment():
    conf = {}
    for line in (CONFIG / "Spawn" / "claude.conf").read_text(encoding="utf-8").splitlines():
        if "=" in line and not line.startswith("#"):
            key, value = line.split("=", 1)
            conf[key.strip()] = value.strip()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "SPAWN_", "ANTHROPIC_"))}
    env |= {
        "APPDATA": str(CONFIG),
        # Even if a shell put APPDATA back, these point at the demo, whose
        # fingerprint no other control service has.
        "SPAWN_URL": conf["url"],
        "SPAWN_FINGERPRINT": conf["fingerprint"],
        "PATH": f"{ROOT / 'target' / 'debug'}{os.pathsep}{env['PATH']}",
        "IS_DEMO": "1",  # no account details in the welcome box
        "TERM": "xterm-256color",
        "COLORTERM": "truecolor",
    }
    return env


def check_demo(env):
    out = subprocess.run(
        [str(ROOT / "target" / "debug" / "spawn.exe"), "--json", "ls"],
        env=env | {"CLAUDECODE": "1"}, capture_output=True, text=True, encoding="utf-8", check=True,
    ).stdout
    if not all(json.dumps(name)[1:-1] in out for name in DEMO_NAMES):
        sys.exit("this is not the demo; nothing recorded")


def repeat():
    """Runs what Claude ran in the recording again, with its key, so a new
    demo's activity shows it."""
    env = environment()
    check_demo(env)
    subprocess.run(
        [str(ROOT / "target" / "debug" / "spawn.exe"), "--json", "exec", "grace-s-laptop", CLAUDE_RAN],
        env=env | {"CLAUDECODE": "1"}, stdout=subprocess.DEVNULL, check=True)


def record():
    import shutil

    import winpty

    env = environment()
    check_demo(env)
    DESK.mkdir(parents=True, exist_ok=True)
    claude = shutil.which("claude")
    pty = winpty.PtyProcess.spawn(
        [claude, "--strict-mcp-config"], cwd=str(DESK), env=env, dimensions=(ROWS, COLS))
    start, events, last = time.monotonic(), [], [time.monotonic()]

    def read():
        while True:
            try:
                data = pty.read(65536)
            except EOFError:
                return
            if data:
                last[0] = time.monotonic()
                events.append([last[0] - start, data])

    threading.Thread(target=read, daemon=True).start()

    def quiet(seconds, limit):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            if time.monotonic() - last[0] > seconds:
                return
            time.sleep(0.1)
        print("still busy after", limit, "s")

    while sum(len(d) for _, d in events) < 500 and time.monotonic() - start < 40:
        time.sleep(0.1)  # until its window is drawn
    quiet(3, 40)
    if "trust" in "".join(d for _, d in events).lower():
        pty.write("\r")  # the empty folder made above
        time.sleep(1)
        quiet(3, 40)
    marks = []
    for _, prompt, _ in PROMPTS:
        marks.append(time.monotonic() - start)
        for char in prompt:
            pty.write(char)
            time.sleep(0.055)
        time.sleep(0.5)
        marks.append(time.monotonic() - start)
        pty.write("\r")
        time.sleep(4)
        quiet(6, 150)
    marks.append(time.monotonic() - start)
    CAST.write_text(json.dumps({"marks": marks, "events": events}), encoding="utf-8")
    pty.terminate(force=True)
    print("recorded", [round(m, 1) for m in marks], len(events), "events")


PAGE = """<!doctype html><meta charset=utf-8><link rel=stylesheet href="css/xterm.css">
<style>body{margin:0;background:#19211d;width:1920px;height:1080px;overflow:hidden;position:relative}
#t{position:absolute;left:28px;top:30px}
#fast{position:absolute;right:28px;top:18px;font:26px "Segoe UI",sans-serif;color:#c5d6a8;background:#19211d;padding:2px 10px}</style>
<div id=t></div><div id=fast hidden>Sped up</div><script src="lib/xterm.js"></script>
<script>const term=new Terminal({cols:%d,rows:%d,fontSize:32,fontFamily:'"Cascadia Mono",Consolas,monospace',
allowProposedApi:true,theme:{background:'#19211d'},scrollback:0});term.open(document.getElementById('t'));
window.put=d=>new Promise(r=>term.write(d,()=>requestAnimationFrame(()=>requestAnimationFrame(r))));</script>"""


def clips():
    from playwright.sync_api import sync_playwright

    cast = json.loads(CAST.read_text(encoding="utf-8"))
    marks, events, fps = cast["marks"], cast["events"], 15
    base = OUT / "xterm" / "node_modules" / "@xterm" / "xterm"
    page_file = base / "page.html"
    page_file.write_text(PAGE % (COLS, ROWS), encoding="utf-8")
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page(viewport={"width": 1920, "height": 1080})
        page.goto(page_file.as_uri())
        done = 0
        drawn = next(t for t, d in events if len(d) > 500)  # Claude's window appears

        def put_until(t):
            nonlocal done
            data = ""
            while done < len(events) and events[done][0] <= t:
                data += events[done][1]
                done += 1
            if data:
                page.evaluate("d => put(d)", data)
            return bool(data)

        for i, (name, _, length) in enumerate(PROMPTS):
            typed, sent, end = marks[2 * i], marks[2 * i + 1], marks[2 * i + 2]
            finish = max([t for t, _ in events if t < end], default=end)
            typing, hold = sent - typed, 3.0  # typing as it was; the answer stays to be read
            typed = max(typed, drawn + 0.01)
            speed = max(1.0, (finish - sent) / max(1.0, length - typing - hold))
            put_until(typed)
            folder = OUT / "frames" / name
            folder.mkdir(parents=True, exist_ok=True)
            total, shot = round((typing + (finish - sent) / speed + hold) * fps), None
            for frame in range(total):
                t = frame / fps
                real = typed + t / typing * (sent - typed) if t < typing else min(finish + 0.01, sent + (t - typing) * speed)
                fast = speed > 1.2 and sent < real < finish
                page.evaluate("f => { document.getElementById('fast').hidden = !f }", fast)
                changed = put_until(real)
                if changed or shot is None or fast != was_fast:
                    shot = page.screenshot(type="jpeg", quality=92)
                was_fast = fast
                (folder / f"{frame:05}.jpg").write_bytes(shot)
            subprocess.run(
                ["ffmpeg", "-y", "-loglevel", "error", "-framerate", str(fps), "-i", str(folder / "%05d.jpg"),
                 "-frames:v", str(total), "-c:v", "libx264", "-crf", "16", "-pix_fmt", "yuv420p",
                 str(OUT / f"{name}.mp4")], check=True)
            print(name, f"{total / fps:.1f} s, waiting at {speed:.1f}x")
        browser.close()


if __name__ == "__main__":
    {"record": record, "clips": clips}[sys.argv[1]]()
