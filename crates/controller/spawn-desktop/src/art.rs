//! Drawings in colour: the light behind the glass, and a computer with what
//! its screen shows. Made as SVG when they are first needed; the toolkit
//! keeps the finished pictures.

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::prefs::Shade;

/// The size of a computer's drawing, in the window's own measures.
pub const WIDTH: f32 = 200.;
pub const HEIGHT: f32 = 130.;

/// A screen's colours, from its top left corner to its bottom right one, and
/// the light in it. None is green: that means connected, and nothing else.
const WALLS: [[&str; 4]; 6] = [
    ["#0f2a52", "#2f6fc4", "#9fd0ff", "#1a3f7d"],
    ["#2b1b46", "#7a4fa8", "#ffc3a8", "#3d2a6b"],
    ["#10323f", "#2c7f9b", "#bfeaf2", "#17495c"],
    ["#4a1f2a", "#c2604f", "#ffd9a0", "#6d2c3a"],
    ["#1c2547", "#4f63c9", "#d3c8ff", "#2a3670"],
    ["#33261a", "#a8743d", "#ffe3b0", "#54402b"],
];

/// The picture of a computer: `kind` is how the service says to draw it. Its
/// wallpaper stays the same, so that people know it again.
pub fn computer(kind: &str, id: &str, system: &str, live: bool) -> String {
    let kind = match kind {
        "portable" | "box" | "window" | "board" => kind,
        _ => "screen",
    };
    if !live {
        return format!("art/{kind}/off");
    }
    let mut hash = DefaultHasher::new();
    id.hash(&mut hash);
    let wall = hash.finish() % WALLS.len() as u64;
    let bar = if system.starts_with("Windows") {
        "windows"
    } else {
        "linux"
    };
    format!("art/{kind}/{bar}/{wall}")
}

/// The light behind everything.
pub const fn behind(dark: bool) -> &'static str {
    if dark { "art/night" } else { "art/day" }
}

/// How much wider than high the picture of this app's window is.
pub const WINDOW: f32 = 320. / 200.;

/// This app's own window in a look, small, for choosing one.
pub const fn window(shade: Shade) -> &'static str {
    match shade {
        Shade::System => "art/look/both",
        Shade::Light => "art/look/light",
        Shade::Dark => "art/look/dark",
    }
}

/// The drawing with this name.
pub fn draw(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.strip_prefix("art/")?.split('/').collect();
    match parts.as_slice() {
        ["night"] => Some(light(
            [
                ("#3f74c8", ".55", "12%", "4%", "62%"),
                ("#7d5bb8", ".34", "96%", "18%", "52%"),
                ("#c4725c", ".24", "82%", "104%", "50%"),
                ("#2c6f96", ".36", "22%", "104%", "54%"),
            ],
            "#0c0f15",
        )),
        ["day"] => Some(light(
            [
                ("#8fbcf5", ".75", "10%", "2%", "62%"),
                ("#cdb6f0", ".60", "97%", "14%", "52%"),
                ("#ffc9ad", ".62", "84%", "104%", "52%"),
                ("#a5dcec", ".60", "20%", "104%", "54%"),
            ],
            "#e6ebf3",
        )),
        ["look", "light"] => Some(looks(&small(false))),
        ["look", "dark"] => Some(looks(&small(true))),
        ["look", "both"] => Some(looks(&format!(
            r#"<clipPath id="half"><path d="M190 0H320V200H130Z"/></clipPath>{}
            <g clip-path="url(#half)">{}</g>"#,
            small(false),
            small(true)
        ))),
        [kind, "off"] => machine(
            kind,
            r##"<rect x="16" y="16" width="408" height="236" rx="9" fill="#0a0c10"/>"##,
            "#5b6069",
        ),
        [kind, bar, wall] => {
            let wall = WALLS.get(wall.parse::<usize>().ok()?)?;
            machine(kind, &screen(wall, bar), "#52c98a")
        }
        _ => None,
    }
}

fn looks(inside: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200" viewBox="0 0 320 200">{inside}</svg>"#
    )
}

/// The window with its menu, the field for a code and two computers.
fn small(dark: bool) -> String {
    let (name, ground, cool, warm, pane, strong, ink) = if dark {
        ("d", "#0c0f15", "#3f74c8", "#c4725c", ".1", ".16", "#f3f5f8")
    } else {
        ("l", "#e6ebf3", "#8fbcf5", "#ffc9ad", ".5", ".8", "#14171c")
    };
    let words = (0..4).fold(String::new(), |all, at| {
        let (y, strength) = (42 + at * 17, if at == 0 { ".85" } else { ".4" });
        all + &format!(
            r#"<rect x="16" y="{y}" width="46" height="5" rx="2.5" fill="{ink}" fill-opacity="{strength}"/>"#
        )
    });
    let computers = [98, 204].map(|x| {
        let (screen, line) = (x + 30, x + 12);
        format!(
            r##"<rect x="{x}" y="90" width="96" height="92" rx="9" fill="#fff" fill-opacity="{strong}"/>
            <rect x="{screen}" y="104" width="36" height="24" rx="3" fill="{cool}"/>
            <rect x="{line}" y="144" width="52" height="5" rx="2.5" fill="{ink}" fill-opacity=".8"/>
            <rect x="{line}" y="157" width="34" height="5" rx="2.5" fill="{ink}" fill-opacity=".4"/>"##
        )
    })
    .concat();
    format!(
        r##"<defs><radialGradient id="c{name}" cx="10%" cy="0%" r="70%">
          <stop offset="0" stop-color="{cool}" stop-opacity=".7"/>
          <stop offset="1" stop-color="{cool}" stop-opacity="0"/></radialGradient>
        <radialGradient id="w{name}" cx="90%" cy="104%" r="60%">
          <stop offset="0" stop-color="{warm}" stop-opacity=".5"/>
          <stop offset="1" stop-color="{warm}" stop-opacity="0"/></radialGradient></defs>
        <rect width="320" height="200" fill="{ground}"/>
        <rect width="320" height="200" fill="url(#c{name})"/>
        <rect width="320" height="200" fill="url(#w{name})"/>
        <rect width="80" height="200" fill="#fff" fill-opacity="{pane}"/>
        <rect x="16" y="15" width="13" height="13" rx="3.5" fill="{ink}"/>{words}
        <rect x="98" y="26" width="150" height="22" rx="11" fill="#fff" fill-opacity="{strong}"/>
        <rect x="256" y="26" width="44" height="22" rx="11" fill="{ink}"/>
        <rect x="98" y="68" width="62" height="6" rx="3" fill="{ink}" fill-opacity=".8"/>{computers}"##
    )
}

fn light(glows: [(&str, &str, &str, &str, &str); 4], ground: &str) -> String {
    let (mut kinds, mut shapes) = (String::new(), String::new());
    for (at, (colour, strength, x, y, size)) in glows.into_iter().enumerate() {
        kinds += &format!(
            r#"<radialGradient id="g{at}" cx="{x}" cy="{y}" r="{size}">
            <stop offset="0" stop-color="{colour}" stop-opacity="{strength}"/>
            <stop offset="1" stop-color="{colour}" stop-opacity="0"/></radialGradient>"#
        );
        shapes += &format!(r#"<rect width="800" height="500" fill="url(#g{at})"/>"#);
    }
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="500" viewBox="0 0 800 500">
        <defs>{kinds}</defs><rect width="800" height="500" fill="{ground}"/>{shapes}</svg>"#
    )
}

/// What a screen that is on shows: a wallpaper of folded light, and the bar
/// its system has.
fn screen([deep, mid, lit, edge]: &[&str; 4], bar: &str) -> String {
    let icons = |x: u32, y: u32, (right, down): (u32, u32), colours: &[&str]| {
        colours.iter().zip(0..).fold(String::new(), |all, (c, at)| {
            let (x, y) = (x + right * at, y + down * at);
            all + &format!(r#"<rect x="{x}" y="{y}" width="11" height="11" rx="3" fill="{c}"/>"#)
        })
    };
    let own = if bar == "windows" {
        let row = icons(
            165,
            233,
            (20, 0),
            &[
                "#7cc0ff", "#ffffff", "#ffd479", "#9db4ff", "#ff9d86", "#e6e9ee",
            ],
        );
        format!(
            r##"<rect x="16" y="226" width="408" height="26" fill="#0b0f16" fill-opacity=".52"/>{row}
            <rect x="388" y="236" width="24" height="5" rx="2.5" fill="#fff" fill-opacity=".75"/>"##
        )
    } else {
        let row = icons(
            22,
            44,
            (0, 21),
            &["#ff9d6e", "#ffffff", "#9db4ff", "#ffd479", "#e6e9ee"],
        );
        format!(
            r##"<rect x="16" y="16" width="408" height="18" fill="#0b0f16" fill-opacity=".6"/>
            <rect x="16" y="34" width="24" height="218" fill="#0b0f16" fill-opacity=".42"/>{row}
            <rect x="204" y="23" width="32" height="5" rx="2.5" fill="#fff" fill-opacity=".8"/>"##
        )
    };
    format!(
        r##"<defs>
        <linearGradient id="w" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{deep}"/>
          <stop offset=".55" stop-color="{mid}"/><stop offset="1" stop-color="{edge}"/></linearGradient>
        <linearGradient id="f" x1="0" y1="1" x2="1" y2="0"><stop offset="0" stop-color="{lit}" stop-opacity="0"/>
          <stop offset=".6" stop-color="{lit}" stop-opacity=".75"/><stop offset="1" stop-color="#fff" stop-opacity=".9"/></linearGradient>
        <linearGradient id="h" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{mid}"/>
          <stop offset="1" stop-color="{deep}" stop-opacity=".2"/></linearGradient>
        <clipPath id="c"><rect x="16" y="16" width="408" height="236" rx="9"/></clipPath></defs>
        <g clip-path="url(#c)"><rect x="16" y="16" width="408" height="236" fill="url(#w)"/>
        <path d="M60 270C150 236 190 120 300 92S420 40 452 -10V270Z" fill="url(#f)" opacity=".5"/>
        <path d="M130 270C230 240 240 160 330 138S430 96 460 60V270Z" fill="url(#h)" opacity=".85"/>
        <path d="M215 270C290 246 306 204 364 190S436 164 460 140V270Z" fill="url(#f)" opacity=".42"/>
        {own}</g>"##
    )
}

/// One kind of computer, standing on the ground. `screen` is what it shows,
/// drawn from (16, 16) to (424, 252); `lamp` is the colour of its light.
fn machine(kind: &str, screen: &str, lamp: &str) -> Option<String> {
    let shown = |x: f32, y: f32, scale: f32| {
        format!(
            r##"<g transform="translate({x} {y}) scale({scale}) translate(-16 -16)">{screen}
            <path d="M25 16H196L92 252H25A9 9 0 0 1 16 243V25A9 9 0 0 1 25 16Z" fill="url(#r)"/></g>"##
        )
    };
    let body = match kind {
        "portable" => format!(
            r##"<rect x="52" y="14" width="296" height="208" rx="13" fill="url(#e)"/>
            <rect x="54" y="16" width="292" height="206" rx="11" fill="#0d0f13"/>{}
            <path d="M178 24H222V27A5 5 0 0 1 217 32H183A5 5 0 0 1 178 27Z" fill="#0d0f13"/>
            <path d="M18 216H382V222Q382 234 368 234H32Q18 234 18 222Z" fill="url(#m)"/>
            <path d="M18 216H382V219H18Z" fill="#fff" fill-opacity=".55"/>
            <path d="M164 216H236V218A5 5 0 0 1 231 223H169A5 5 0 0 1 164 218Z" fill="#5d636d"/>"##,
            shown(62., 24., 0.676_5),
        ),
        "screen" => format!(
            r##"<path d="M172 190H228L234 226H166Z" fill="url(#n)"/>
            <rect x="130" y="224" width="140" height="9" rx="4.500" fill="url(#m)"/>
            <rect x="44" y="6" width="312" height="196" rx="13" fill="url(#m)"/>
            <rect x="46" y="8" width="308" height="192" rx="11" fill="#0d0f13"/>{}
            <rect x="193" y="194" width="14" height="2.500" rx="1.250" fill="{lamp}"/>"##,
            shown(54., 15., 0.715_6),
        ),
        "box" => {
            let slots = (0..9).fold(String::new(), |all, at| {
                let x = 118 + at * 13;
                all + &format!(
                    r##"<rect x="{x}" y="152" width="6" height="18" rx="3" fill="#1b1e23"/>
                    <rect x="{x}" y="202" width="6" height="18" rx="3" fill="#1b1e23"/>"##
                )
            });
            format!(
                r##"<g transform="translate(200 236) scale(1.28) translate(-200 -236)"><rect x="84" y="136" width="232" height="49" rx="11" fill="url(#k)"/>
                <rect x="84" y="186" width="232" height="49" rx="11" fill="url(#k)"/>
                <path d="M95 137H305" stroke="#fff" stroke-width="1.500"/>
                <path d="M95 187H305" stroke="#fff" stroke-width="1.500"/>{slots}
                <circle cx="292" cy="161" r="4" fill="{lamp}"/><circle cx="292" cy="211" r="4" fill="{lamp}"/>
                <circle cx="276" cy="161" r="3" fill="#30343b"/><circle cx="276" cy="211" r="3" fill="#30343b"/></g>"##
            )
        }
        "window" => format!(
            r##"<rect x="96" y="20" width="252" height="164" rx="12" fill="#fff" fill-opacity=".13" stroke="#fff" stroke-opacity=".3" stroke-width="1.500"/>
            <rect x="50" y="48" width="270" height="182" rx="12" fill="#14171d" stroke="#fff" stroke-opacity=".42" stroke-width="1.500"/>
            <circle cx="66" cy="61" r="4" fill="{lamp}"/><circle cx="79" cy="61" r="4" fill="#fff" fill-opacity=".35"/>
            <circle cx="92" cy="61" r="4" fill="#fff" fill-opacity=".35"/>{}"##,
            shown(57., 74., 0.627_4),
        ),
        "board" => {
            let pins = (0..14).fold(String::new(), |all, at| {
                let x = 112 + at * 13;
                all + &format!(
                    r##"<rect x="{x}" y="98" width="7" height="12" rx="2" fill="#e2bd6b"/>"##
                )
            });
            format!(
                r##"<rect x="92" y="88" width="216" height="146" rx="12" fill="url(#b)" stroke="#8fa6d6" stroke-opacity=".5"/>{pins}
                <path d="M148 166H112V206M236 150H284V126M236 178H270V214M176 196V222M200 196V222" fill="none" stroke="#9db4ea" stroke-opacity=".55" stroke-width="2.500"/>
                <rect x="148" y="130" width="88" height="66" rx="6" fill="#14171d" stroke="#3b4150"/>
                <rect x="160" y="142" width="30" height="4" rx="2" fill="#8a91a0"/><circle cx="290" cy="218" r="4.500" fill="{lamp}"/>
                <rect x="84" y="192" width="30" height="26" rx="3" fill="url(#m)"/>"##
            )
        }
        _ => return None,
    };
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="260" viewBox="0 0 400 260">
        <defs><linearGradient id="m" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#d4d8de"/>
          <stop offset="1" stop-color="#858b95"/></linearGradient>
        <linearGradient id="e" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#a5abb5"/>
          <stop offset="1" stop-color="#555b65"/></linearGradient>
        <linearGradient id="n" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5b6069"/>
          <stop offset="1" stop-color="#a9afb9"/></linearGradient>
        <linearGradient id="k" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#aab0ba"/>
          <stop offset=".12" stop-color="#eceef2"/><stop offset=".85" stop-color="#dfe2e7"/>
          <stop offset="1" stop-color="#a0a6b0"/></linearGradient>
        <linearGradient id="b" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#35518f"/>
          <stop offset="1" stop-color="#1d2f5a"/></linearGradient>
        <linearGradient id="r" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".2"/>
          <stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>
        <radialGradient id="s"><stop offset="0" stop-color="#000" stop-opacity=".55"/>
          <stop offset="1" stop-color="#000" stop-opacity="0"/></radialGradient></defs>
        <ellipse cx="200" cy="238" rx="180" ry="13" fill="url(#s)"/>{body}</svg>"##
    ))
}

#[cfg(test)]
mod tests {
    use super::{WALLS, behind, computer, draw, window};
    use crate::prefs::Shade;

    #[test]
    fn every_computer_has_a_drawing_and_keeps_it() {
        for (at, kind) in ["portable", "screen", "box", "window", "board", "new kind"]
            .into_iter()
            .cycle()
            .take(60)
            .enumerate()
        {
            let id = format!("n_{at}");
            for (system, live) in [("Windows 11, Mary", true), ("Ubuntu", true), ("", false)] {
                let name = computer(kind, &id, system, live);
                assert!(draw(&name).unwrap().ends_with("</svg>"), "{name}");
                assert_eq!(name, computer(kind, &id, system, live));
            }
        }
        for shade in [Shade::System, Shade::Light, Shade::Dark] {
            assert!(draw(window(shade)).unwrap().ends_with("</svg>"));
        }
        assert!(draw(behind(true)).is_some() && draw(behind(false)).is_some());
        for wrong in ["computers", "art/", "art/screen/windows/x", "art/desk/off"] {
            assert_eq!(draw(wrong), None, "{wrong}");
        }
        assert_eq!(draw(&format!("art/screen/windows/{}", WALLS.len())), None);
    }
}
