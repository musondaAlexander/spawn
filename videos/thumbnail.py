"""Draws a video's thumbnails, in the website's type and with a real picture of
the Spawn window (videos/windows.ps1).

    python videos/thumbnail.py three-editions|tickets-and-updates

Writes target/videos/NAME-thumbnail.png (1920 x 1080, for the video) and
-square.png (1200 x 1200, for a post with a picture).
"""

import sys

from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target" / "videos"
PAGE = """<!doctype html><meta charset="utf-8"><style>
@font-face {{ font-family: Title; src: url("{fonts}/barlow-semi-condensed-600.woff2"); }}
* {{ box-sizing: border-box; margin: 0; }}
body {{ width: {w}px; height: {h}px; overflow: hidden; position: relative; background: #142019; color: #f3f7ec;
  font-family: Title; line-height: 1; }}
h1 {{ position: absolute; font-weight: 600; letter-spacing: -.02em; }}
.digits {{ display: flex; position: absolute; }}
.digits b {{ background: #d3ec9f; color: #142019; font-weight: 600; font-variant-numeric: tabular-nums; }}
.window {{ position: absolute; border-radius: 20px; box-shadow: 0 0 0 5px #d3ec9f, 0 50px 120px #000c; }}
.foot {{ position: absolute; display: flex; align-items: center; color: #d3ec9f; }}
{css}
</style><body>
{words}
<img class="window" src="{window}"><div class="foot"><img src="{icon}"><span>{foot}</span></div>"""
WIDE = """
h1 { left: 84px; top: 70px; font-size: 150px; }
.digits { left: 84px; top: 248px; gap: 18px; } .digits b { font-size: 204px; padding: 14px 20px 26px; border-radius: 22px; }
h1.two { top: 548px; font-size: 200px; line-height: .96; }
.window { width: 640px; height: 740px; object-fit: cover; object-position: top; right: 66px; top: 170px; transform: rotate(4deg); }
.foot { left: 84px; bottom: 50px; gap: 20px; font-size: 46px; } .foot img { width: 58px; }
"""
SQUARE = """
h1 { left: 62px; top: 56px; font-size: 124px; }
.digits { left: 62px; top: 206px; gap: 16px; } .digits b { font-size: 202px; padding: 12px 20px 24px; border-radius: 22px; }
h1.two { top: 500px; font-size: 158px; line-height: .96; }
.window { width: 540px; height: 625px; object-fit: cover; object-position: top; right: 38px; top: 526px; transform: rotate(4deg); }
.foot { left: 62px; bottom: 60px; gap: 18px; font-size: 40px; width: 500px; line-height: 1.15; } .foot img { width: 58px; }
"""
# Two messages of a ticket, as large as the picture allows.
TALK = """
.talk {{ position: absolute; font-weight: 600; letter-spacing: -.02em; line-height: .98; }}
.ask {{ background: #f3f7ec; color: #142019; border-radius: 44px 44px 44px 0; }}
.answer {{ background: #d3ec9f; color: #142019; border-radius: 44px 44px 0 44px; }}
.window {{ transform: rotate(4deg); object-fit: cover; object-position: top; }}
{css}"""
TALK_WIDE = TALK.format(css="""
.ask { left: 84px; top: 70px; font-size: 226px; padding: 26px 60px 50px; }
.answer { left: 420px; top: 624px; font-size: 250px; padding: 18px 64px 48px; z-index: 1; }
.window { width: 610px; height: 858px; right: 60px; top: 96px; }
.foot { left: 84px; bottom: 50px; gap: 20px; font-size: 50px; } .foot img { width: 62px; }
""")
TALK_SQUARE = TALK.format(css="""
.ask { left: 56px; top: 56px; font-size: 200px; padding: 22px 50px 44px; }
.answer { left: 56px; top: 552px; font-size: 200px; padding: 14px 50px 38px; z-index: 1; }
.window { width: 460px; height: 647px; right: 44px; top: 510px; }
.foot { left: 56px; bottom: 60px; gap: 18px; font-size: 42px; width: 520px; line-height: 1.15; } .foot img { width: 62px; }
""")
VIDEOS = {
    "three-editions": {
        "css": (WIDE, SQUARE), "window": "asked", "foot": "Spawn 0.2: client, controller and server",
        "words": '<h1>They read me</h1><div class="digits"><b>813</b><b>542</b><b>116</b></div>'
                 '<h1 class="two">I fix<br>their PC.</h1>',
    },
    "tickets-and-updates": {
        "css": (TALK_WIDE, TALK_SQUARE), "window": "answered-pressed", "foot": "New in Spawn: tickets, updates, new dashboard",
        "words": '<div class="talk ask">Nothing<br>prints!</div><div class="talk answer">Fixed.</div>',
    },
}


def main():
    if len(sys.argv) != 2 or sys.argv[1] not in VIDEOS:
        sys.exit(__doc__)
    name = sys.argv[1]
    video = VIDEOS[name]
    site = ROOT / "site"
    with sync_playwright() as p:
        browser = p.chromium.launch()
        for end, w, h, css in [("", 1920, 1080, video["css"][0]), ("-square", 1200, 1200, video["css"][1])]:
            page = browser.new_page(viewport={"width": w, "height": h})
            file = OUT / f"{name}-thumbnail{end}.html"
            file.write_text(PAGE.format(fonts=(site / "fonts").as_uri(), icon=(site / "icon.svg").as_uri(), w=w, h=h, css=css,
                                        window=(OUT / f"window-{video['window']}.png").as_uri(), foot=video["foot"],
                                        words=video["words"]), encoding="utf-8")
            page.goto(file.as_uri())
            page.evaluate("document.fonts.ready.then(() => null)")
            page.screenshot(path=file.with_suffix(".png"))
        browser.close()


if __name__ == "__main__":
    main()
