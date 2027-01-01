//! The dashboard's colours (`spawn-orch-web/assets/app.css`), light and dark.

use gpui::{Rgba, WindowAppearance, rgb};

pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";

pub struct Look {
    pub ground: Rgba,
    pub paper: Rgba,
    pub sunk: Rgba,
    pub ink: Rgba,
    pub soft: Rgba,
    pub rule: Rgba,
    pub edge: Rgba,
    pub lcd: Rgba,
    pub lcd_edge: Rgba,
    pub action: Rgba,
    pub action_ink: Rgba,
    /// Connected, and nothing else.
    pub live: Rgba,
    pub bad: Rgba,
}

impl Look {
    pub fn of(appearance: WindowAppearance) -> Self {
        // To try the other one without changing Windows' settings.
        let appearance = match std::env::var("SPAWN_LOOK").as_deref() {
            Ok("light") => WindowAppearance::Light,
            Ok("dark") => WindowAppearance::Dark,
            _ => appearance,
        };
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                ground: rgb(0x0d0e0f),
                paper: rgb(0x161719),
                sunk: rgb(0x232528),
                ink: rgb(0xeeeff0),
                soft: rgb(0xa3a7ad),
                rule: rgb(0x2a2c2f),
                edge: rgb(0x45484d),
                lcd: rgb(0x1b1d1f),
                lcd_edge: rgb(0x2a2c2f),
                action: rgb(0xf2f3f4),
                action_ink: rgb(0x17181a),
                live: rgb(0x52c98a),
                bad: rgb(0xff8f84),
            },
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                ground: rgb(0xf5f5f5),
                paper: rgb(0xffffff),
                sunk: rgb(0xededee),
                ink: rgb(0x17181a),
                soft: rgb(0x55585d),
                rule: rgb(0xdfe0e2),
                edge: rgb(0xc4c6ca),
                lcd: rgb(0x17181a),
                lcd_edge: rgb(0x17181a),
                action: rgb(0x17181a),
                action_ink: rgb(0xffffff),
                live: rgb(0x137a45),
                bad: rgb(0xb3261e),
            },
        }
    }
}
