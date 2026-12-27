"""Draws the thumbnails of the video about the three editions, in the website's
type and with a real picture of the Spawn window (videos/windows.ps1).

    python videos/thumbnail.py

Writes target/videos/three-editions-thumbnail.png (1920 x 1080, for the video)
and -square.png (1200 x 1200, for a post with a picture).
"""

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
<h1>{line1}</h1><div class="digits"><b>813</b><b>542</b><b>116</b></div><h1 class="two">{line2}</h1>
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


def main():
    site = ROOT / "site"
    with sync_playwright() as p:
        browser = p.chromium.launch()
        for end, w, h, css, foot in [
            ("", 1920, 1080, WIDE, "Spawn 0.2: client, controller and server"),
            ("-square", 1200, 1200, SQUARE, "Spawn 0.2: client, controller and server"),
        ]:
            page = browser.new_page(viewport={"width": w, "height": h})
            file = OUT / f"three-editions-thumbnail{end}.html"
            file.write_text(PAGE.format(fonts=(site / "fonts").as_uri(), icon=(site / "icon.svg").as_uri(), w=w, h=h, css=css,
                                        window=(OUT / "window-asked.png").as_uri(), foot=foot,
                                        line1="They read me", line2="I fix<br>their PC."), encoding="utf-8")
            page.goto(file.as_uri())
            page.evaluate("document.fonts.ready.then(() => null)")
            page.screenshot(path=file.with_suffix(".png"))
        browser.close()


if __name__ == "__main__":
    main()
