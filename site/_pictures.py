"""Takes the website's pictures of the dashboard, light and dark:

    python site/_pictures.py computers   # the demo of --test dashboard
    python site/_pictures.py server      # the demo of --test server_edition
    python site/_pictures.py card        # the picture shown with a link

The first two need their demo running (docs/development.md) and only read from
it. `screen` comes with `computers`: what it shows on the other computer is the
made-up desktop of the videos (videos/stage.html) and not a real connection.
Needs Playwright and Microsoft Edge.
"""

import base64
import io
import re
import sys
from pathlib import Path

from PIL import Image
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).parent.parent
DEMO = ROOT / "target" / "demo"
OUT = ROOT / "site" / "img"
CODE = "813 542 116"  # what `pretend_agent` shows in the Spawn window


def save(name, png, width=2000):
    picture = Image.open(io.BytesIO(png)).convert("RGB")
    if picture.width > width:
        picture = picture.resize((width, round(picture.height * width / picture.width)), Image.LANCZOS)
    picture.save(OUT / f"{name}.webp", quality=88, method=6)
    print(name, picture.size)


def both(page, name):
    for scheme, end in (("light", ""), ("dark", "-dark")):
        page.emulate_media(color_scheme=scheme, reduced_motion="reduce")
        page.wait_for_timeout(300)
        save(name + end, page.screenshot())


def dashboard(browser, link):
    """Signed in, with the style sheet as it is now: the demo has the one it
    was built with."""
    page = browser.new_page(viewport={"width": 1280, "height": 800}, device_scale_factor=2)
    style = ROOT / "crates/server/spawn-orch-web/assets/app.css"
    page.route("**/assets/app.css", lambda route: route.fulfill(path=style, content_type="text/css"))
    page.goto((DEMO / link).read_text())
    page.wait_for_selector(".tile.live")
    return page


def computers(browser):
    page = dashboard(browser, "link")
    # The computer that waits has the name of the one the demo runs on. The
    # list refreshes itself, so this is repeated.
    page.evaluate("""() => setInterval(() => {
        for (const name of document.querySelectorAll("#live-computers .rows strong")) name.textContent = "RECEPTION-PC";
    }, 20)""")
    page.fill("#code", CODE)
    both(page, "computers")

    stage = browser.new_page(viewport={"width": 1600, "height": 900}, device_scale_factor=2)
    stage.goto((ROOT / "videos" / "stage.html").as_uri())
    stage.click("#go")
    stage.fill("#note", "Printing works again.")
    stage.evaluate("""() => {
        const bar = document.createElement("div");
        bar.style = "position:absolute;left:50%;top:0;transform:translateX(-50%);display:flex;align-items:center;gap:16px;padding:6px 6px 6px 16px;background:#52c98a;color:#0b1f14;font:600 17px 'Segoe UI'";
        bar.innerHTML = "alex sees and controls this screen <span style='background:#f0f0f0;color:#000;border:1px solid #888;padding:3px 20px;font-weight:400'>Stop</span>";
        document.body.append(bar);
        document.activeElement.blur();
    }""")
    picture = base64.b64encode(stage.screenshot()).decode()
    page.click("a.tile:has-text('FRONT DESK')")
    page.goto(page.url.split("?")[0] + "/screen")
    page.evaluate("""async (data) => {
        const image = new Image();
        const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
        const bitmap = await createImageBitmap(new Blob([bytes], {type: "image/png"}));
        const old = document.getElementById("canvas");
        const canvas = old.cloneNode();
        canvas.hidden = false; canvas.width = bitmap.width; canvas.height = bitmap.height;
        canvas.getContext("2d").drawImage(bitmap, 0, 0);
        // A copy of the page's parts, which its script no longer changes.
        const stage = document.querySelector(".stage"); const copy = stage.cloneNode(true);
        copy.querySelector("canvas").replaceWith(canvas);
        copy.querySelector("#curtain").remove();
        const state = copy.querySelector("#screen-state"); state.textContent = "Live"; state.className = "state live";
        for (const id of ["hands", "large", "end", "screen-help"]) copy.querySelector("#" + id).hidden = false;
        copy.querySelector("#control").checked = true;
        stage.replaceWith(copy);
    }""", picture)
    page.set_viewport_size({"width": 1280, "height": 812})
    both(page, "screen")


def server(browser):
    page = dashboard(browser, "server-link")
    both(page, "team")
    page.click(".side a:has-text('Tickets')")
    page.click("main a:has-text('Nothing prints')")
    page.set_viewport_size({"width": 1280, "height": 720})
    both(page, "ticket")


def card(browser):
    page = browser.new_page(viewport={"width": 1200, "height": 630})
    css = re.sub(r"url\(fonts/", f"url({(ROOT / 'site/fonts').as_uri()}/", (ROOT / "site/site.css").read_text("utf-8"))
    file = ROOT / "target" / "card.html"
    file.write_text(f"""<!doctype html><meta charset="utf-8"><style>{css}
      body {{ width: 1200px; height: 630px; overflow: hidden; }}
      .hero {{ padding: 56px 64px; height: 630px; }} .hero h1 {{ font-size: 76px; padding-top: 30px; }}
      .brand {{ font-size: 32px; }} .brand img {{ width: 42px; }}
      .hero .shot {{ position: absolute; }} .a {{ left: 64px; top: 356px; width: 880px; }} .b {{ right: 64px; top: 210px; width: 300px; }}
    </style><div class="hero"><div class="brand"><img src="{(ROOT / 'site/icon.svg').as_uri()}">Spawn</div>
    <h1><span>They read you a code.</span><span>You fix their computer.</span></h1>
    <div class="shot a"><img src="{(OUT / 'computers.webp').as_uri()}"></div><div class="shot b"><img src="{(OUT / 'window.webp').as_uri()}"></div></div>""", "utf-8")
    page.emulate_media(color_scheme="light")
    page.goto(file.as_uri())
    page.wait_for_timeout(400)
    page.screenshot(path=OUT / "card.png")


with sync_playwright() as p:
    edge = p.chromium.launch(channel="msedge")
    {"computers": computers, "server": server, "card": card}[sys.argv[1]](edge)
    edge.close()
