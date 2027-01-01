//! How the window looks: the dashboard's colours and type (`app.css`), so
//! both ends of a support call look like one product. The one loud element
//! is the display at the top, dark like a switched-on device; everything else
//! is quiet.

use std::{path::PathBuf, sync::Arc};

use eframe::egui::{
    self, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    FontTweak, Frame, IconData, Margin, Response, RichText, Stroke, StrokeKind, Theme, Ui, Vec2,
    epaint::text::VariationCoords,
};

/// The window's size when it opens, in points; it can be made larger.
pub(crate) const SIZE: Vec2 = egui::vec2(420.0, 590.0);
/// The smallest it can be made: everything still fits.
pub(crate) const MIN_SIZE: Vec2 = egui::vec2(380.0, 540.0);
/// The widest a screen's content gets. In a larger window it stays in the
/// middle, so that lines are not too long to read.
const COLUMN: f32 = 620.0;
/// Space at the sides.
pub(crate) const MARGIN: i8 = 28;
/// How round a button's corners are.
const ROUND: u8 = 12;

pub(crate) struct Colours {
    pub ground: Color32,
    pub ink: Color32,
    pub soft: Color32,
    pub rule: Color32,
    pub edge: Color32,
    pub lcd: Color32,
    pub lcd_ink: Color32,
    pub lcd_edge: Color32,
    pub action: Color32,
    pub action_ink: Color32,
    pub live: Color32,
    pub bad: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

static LIGHT: Colours = Colours {
    ground: rgb(0x00f5_f5f5),
    ink: rgb(0x0017_181a),
    soft: rgb(0x0055_585d),
    rule: rgb(0x00df_e0e2),
    edge: rgb(0x00c4_c6ca),
    lcd: rgb(0x0017_181a),
    lcd_ink: rgb(0x00f2_f3f4),
    lcd_edge: rgb(0x004d_5056),
    action: rgb(0x0017_181a),
    action_ink: rgb(0x00ff_ffff),
    live: rgb(0x0013_7a45),
    bad: rgb(0x00b3_261e),
};

static DARK: Colours = Colours {
    ground: rgb(0x000d_0e0f),
    ink: rgb(0x00ee_eff0),
    soft: rgb(0x00a3_a7ad),
    rule: rgb(0x002a_2c2f),
    edge: rgb(0x0045_484d),
    lcd: rgb(0x001b_1d1f),
    lcd_ink: rgb(0x00f2_f3f4),
    lcd_edge: rgb(0x004d_5056),
    action: rgb(0x00f2_f3f4),
    action_ink: rgb(0x0017_181a),
    live: rgb(0x0052_c98a),
    bad: rgb(0x00ff_8f84),
};

/// The colours for the light or dark mode Windows is in.
pub(crate) fn colours(ui: &Ui) -> &'static Colours {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

fn family(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

/// Figures and headings.
fn digits(size: f32) -> FontId {
    FontId::new(size, family("digits"))
}

fn strong(size: f32) -> FontId {
    FontId::new(size, family("strong"))
}

/// Uses the fonts Windows has. `false` if there is none to use.
fn set_fonts(ctx: &Context) -> bool {
    let dir = std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("Fonts");
    let load = |files: &[&str]| {
        files
            .iter()
            .find_map(|file| std::fs::read(dir.join(file)).ok())
            .map(FontData::from_owned)
    };
    let Some(text) = load(&["segoeui.ttf", "tahoma.ttf", "arial.ttf"]) else {
        return false;
    };
    let mut fonts = FontDefinitions::empty();
    fonts.font_data.insert("text".into(), Arc::new(text));
    let mut add = |name: &str, data: Option<FontData>| {
        let mut order = Vec::new();
        if let Some(data) = data {
            fonts.font_data.insert(name.into(), Arc::new(data));
            order.push(name.to_owned());
        }
        // Letters a font lacks come from the text font.
        order.push("text".to_owned());
        fonts.families.insert(family(name), order);
    };
    add(
        "strong",
        load(&["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"]),
    );
    add(
        "digits",
        load(&["SegUIVar.ttf", "seguisb.ttf"]).map(|data| {
            data.tweak(FontTweak {
                coords: VariationCoords::new([(b"wght", 600.0), (b"opsz", 36.0)]),
                ..FontTweak::default()
            })
        }),
    );
    for name in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(name, vec!["text".to_owned()]);
    }
    ctx.set_fonts(fonts);
    true
}

/// Sets fonts, colours and spacing for the whole window. `false` if Windows
/// has no usable font.
pub(crate) fn apply(ctx: &Context) -> bool {
    for (theme, colours) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(12.0, 10.0);
            style.spacing.button_padding = egui::vec2(18.0, 9.0);
            // A scroll bar beside the list, not over its buttons.
            style.spacing.scroll = egui::style::ScrollStyle::solid();
            style.visuals.override_text_color = Some(colours.ink);
            style.visuals.panel_fill = colours.ground;
            style.interaction.selectable_labels = false;
            style.animation_time = 0.0;
        });
    }
    set_fonts(ctx)
}

/// Lays `content` out in the middle, at most [`COLUMN`] wide.
fn column(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    let room = ui.available_rect_before_wrap();
    let width = room.width().min(COLUMN);
    let left = room.left() + (room.width() - width) / 2.0;
    let place = egui::Rect::from_min_size(
        egui::pos2(left, room.top()),
        egui::vec2(width, room.height()),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(place), content);
}

/// The display across the top of the window.
pub(crate) fn display(ui: &mut Ui, height: f32, content: impl FnOnce(&mut Ui)) {
    let colours = colours(ui);
    Frame::new()
        .fill(colours.lcd)
        .inner_margin(Margin {
            left: MARGIN,
            right: MARGIN,
            top: 24,
            bottom: 22,
        })
        .show(ui, |ui| {
            ui.set_min_size(egui::vec2(ui.available_width(), height));
            ui.visuals_mut().override_text_color = Some(colours.lcd_ink);
            ui.spacing_mut().item_spacing.y = 6.0;
            column(ui, content);
        });
}

/// Everything under the display.
pub(crate) fn body(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .inner_margin(Margin {
            left: MARGIN,
            right: MARGIN,
            top: 22,
            bottom: 20,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 9.0;
            column(ui, content);
        });
}

pub(crate) fn number(ui: &mut Ui, digits_shown: &str) {
    ui.label(RichText::new(digits_shown).font(digits(46.0)));
}

/// A name or a few words on the display, where a number would be.
pub(crate) fn name(ui: &mut Ui, words: &str) {
    ui.add(egui::Label::new(RichText::new(words).size(30.0)).truncate());
}

/// A server's number: twenty digits, so smaller than a code.
pub(crate) fn long_number(ui: &mut Ui, digits_shown: &str) {
    ui.label(RichText::new(digits_shown).font(digits(25.0)));
}

/// The field on the display where a server's number is typed. `tidy` puts
/// what is typed in its form; the caret stays at the end if it was there.
pub(crate) fn number_field(
    ui: &mut Ui,
    label: &Response,
    typed: &mut String,
    tidy: impl Fn(&str) -> String,
) -> Response {
    let colours = colours(ui);
    let width = ui.available_width();
    let visuals = ui.visuals_mut();
    visuals.extreme_bg_color = colours.lcd;
    visuals.selection.stroke = Stroke::new(2.0, colours.lcd_ink);
    visuals.text_cursor.stroke = Stroke::new(2.0, colours.lcd_ink);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colours.lcd_edge);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, colours.lcd_edge);
    let field = ui
        .add(
            egui::TextEdit::singleline(typed)
                .font(digits(25.0))
                .text_color(colours.lcd_ink)
                .margin(Margin::symmetric(8, 8))
                .desired_width(width)
                .char_limit(29),
        )
        .labelled_by(label.id);
    if field.changed() {
        let before = typed.chars().count();
        *typed = tidy(typed);
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field.id) {
            let at_end = state
                .cursor
                .char_range()
                .is_none_or(|range| range.primary.index.0 >= before);
            if at_end {
                let end = egui::text::CCursor::new(typed.chars().count());
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), field.id);
            }
        }
    }
    field
}

pub(crate) fn heading(ui: &mut Ui, words: &str) {
    ui.label(RichText::new(words).font(digits(22.0)));
}

pub(crate) fn title(ui: &mut Ui, words: &str) -> Response {
    ui.label(RichText::new(words).font(strong(15.0)))
}

pub(crate) fn text(ui: &mut Ui, words: &str) {
    ui.label(RichText::new(words).size(15.0));
}

pub(crate) fn small(ui: &mut Ui, words: &str) -> Response {
    let colour = colours(ui).soft;
    ui.label(RichText::new(words).size(13.5).color(colour))
}

/// One message in a conversation; `theirs` came from the other side.
pub(crate) fn said(ui: &mut Ui, words: &str, theirs: bool) {
    let colours = colours(ui);
    let (fill, ink) = if theirs {
        (colours.lcd, colours.lcd_ink)
    } else {
        (Color32::TRANSPARENT, colours.ink)
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, if theirs { fill } else { colours.rule }))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(words).size(15.0).color(ink));
        });
}

/// Where a message is written.
pub(crate) fn message_field(ui: &mut Ui, label: &Response, typed: &mut String, enabled: bool) {
    let colours = colours(ui);
    let width = ui.available_width();
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        visuals.extreme_bg_color = colours.ground;
        visuals.selection.stroke = Stroke::new(2.0, colours.live);
        visuals.text_cursor.stroke = Stroke::new(2.0, colours.ink);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colours.edge);
        ui.add_enabled(
            enabled,
            egui::TextEdit::multiline(typed)
                .font(FontId::proportional(15.0))
                .margin(Margin::symmetric(10, 8))
                .desired_width(width)
                .desired_rows(3)
                .char_limit(spawn_proto::MAX_MESSAGE),
        )
        .labelled_by(label.id);
    });
}

/// What a button is for decides how it looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The one thing to do here.
    Main,
    /// Something else that can be done.
    Plain,
    /// On the display.
    OnDisplay,
    /// Takes something away.
    Danger,
    /// Gives it back.
    Restore,
    /// Rarely wanted.
    Quiet,
}

/// A button; `width` 0 fits its words.
pub(crate) fn button(ui: &mut Ui, kind: Kind, words: &str, width: f32, enabled: bool) -> Response {
    let colours = colours(ui);
    let (fill, ink, line) = match kind {
        Kind::Main => (colours.action, colours.action_ink, colours.action),
        Kind::Plain | Kind::Restore => (Color32::TRANSPARENT, colours.ink, colours.edge),
        Kind::OnDisplay => (Color32::TRANSPARENT, colours.lcd_ink, colours.lcd_edge),
        Kind::Danger => (Color32::TRANSPARENT, colours.bad, colours.bad),
        Kind::Quiet => (Color32::TRANSPARENT, colours.soft, Color32::TRANSPARENT),
    };
    let quiet = kind == Kind::Quiet;
    let mut label = RichText::new(words)
        .font(if quiet {
            FontId::proportional(14.0)
        } else {
            strong(15.0)
        })
        .color(ink);
    if quiet {
        label = label.underline();
    }
    let height = match kind {
        Kind::Main | Kind::Plain => 42.0,
        Kind::OnDisplay | Kind::Danger | Kind::Restore => 34.0,
        Kind::Quiet => 28.0,
    };
    let button = Button::new(label)
        .fill(fill)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(CornerRadius::same(ROUND))
        .min_size(egui::vec2(width, height));
    // A button of a set width has its words in the middle; in a row they
    // are already, and the button grows to fit them.
    let response = if width > 0.0 && !ui.layout().main_dir().is_horizontal() {
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| ui.add_enabled(enabled, button),
        )
        .inner
    } else {
        ui.add_enabled(enabled, button)
    };
    if response.has_focus() {
        let ring = if kind == Kind::OnDisplay {
            colours.lcd_ink
        } else {
            colours.ink
        };
        ui.painter().rect_stroke(
            response.rect.expand(3.0),
            CornerRadius::same(ROUND + 3),
            Stroke::new(2.0, ring),
            StrokeKind::Middle,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A quiet button that lines its words up with the text around it.
pub(crate) fn link(ui: &mut Ui, words: &str) -> Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = 0.0;
        button(ui, Kind::Quiet, words, 0.0, true)
    })
    .inner
}

/// A box to tick, with its words.
pub(crate) fn choice(ui: &mut Ui, chosen: &mut bool, words: &str) {
    let colours = colours(ui);
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        for state in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            state.bg_fill = colours.ground;
            state.bg_stroke = Stroke::new(1.5, colours.ink);
            state.fg_stroke = Stroke::new(2.0, colours.ink);
        }
        ui.spacing_mut().icon_width = 20.0;
        ui.spacing_mut().icon_spacing = 10.0;
        ui.checkbox(chosen, RichText::new(words).size(15.0))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
    });
}

/// How far something is, on the display.
pub(crate) fn bar(ui: &mut Ui, done: u64, whole: u64) {
    let colours = colours(ui);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    #[allow(clippy::cast_precision_loss, reason = "a bar is not that exact")]
    let part = (done as f32 / whole.max(1) as f32).min(1.0);
    let radius = CornerRadius::same(4);
    let mut filled = rect;
    filled.set_width(rect.width() * part);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, colours.lcd_ink.gamma_multiply(0.2));
    painter.rect_filled(filled, radius, colours.lcd_ink);
}

/// A thin line between parts.
pub(crate) fn rule(ui: &mut Ui) {
    let colour = colours(ui).rule;
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, colour);
}

/// The program's icon (`assets/icon.svg` of the dashboard): a display with
/// three figures on it. `lit` is how it looks while someone is connected.
pub(crate) fn icon(size: u32, lit: bool) -> IconData {
    let (case, screen, marks): ([u8; 3], [u8; 3], [u8; 3]) = if lit {
        ([0x17, 0x18, 0x1a], [0x52, 0xc9, 0x8a], [0x0b, 0x2a, 0x17])
    } else {
        ([0x17, 0x18, 0x1a], [0xf2, 0xf3, 0xf4], [0x17, 0x18, 0x1a])
    };
    // Coordinates are those of the 32-unit drawing; four samples a pixel
    // give smooth edges.
    let inside = |x: f32, y: f32, left: f32, top: f32, right: f32, bottom: f32, radius: f32| {
        let dx = (left + radius - x).max(x - (right - radius)).max(0.0);
        let dy = (top + radius - y).max(y - (bottom - radius)).max(0.0);
        dx * dx + dy * dy <= radius * radius
    };
    let colour_at = |x: f32, y: f32| {
        if !inside(x, y, 0.0, 0.0, 32.0, 32.0, 7.0) {
            None
        } else if [8.0, 14.0, 20.0]
            .iter()
            .any(|left| inside(x, y, *left, 12.0, left + 4.0, 20.0, 0.01))
        {
            Some(marks)
        } else if inside(x, y, 4.0, 8.0, 28.0, 24.0, 2.0) {
            Some(screen)
        } else {
            Some(case)
        }
    };
    #[allow(clippy::cast_precision_loss, reason = "icon sizes are far below 2^23")]
    let unit = |pixel: u32, part: f32| (pixel as f32 + part) * 32.0 / size as f32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0_u32; 3];
            let mut covered = 0_u32;
            for (px, py) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                if let Some(colour) = colour_at(unit(x, px), unit(y, py)) {
                    covered += 1;
                    for (total, part) in sum.iter_mut().zip(colour) {
                        *total += u32::from(part);
                    }
                }
            }
            for total in sum {
                rgba.push(u8::try_from(total / covered.max(1)).unwrap_or(u8::MAX));
            }
            rgba.push(u8::try_from(covered * 255 / 4).unwrap_or(u8::MAX));
        }
    }
    IconData {
        rgba,
        width: size,
        height: size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_a_display_on_a_dark_case() {
        for lit in [false, true] {
            let icon = icon(32, lit);
            assert_eq!(icon.rgba.len(), 32 * 32 * 4);
            let at = |x: usize, y: usize| {
                let start = (y * 32 + x) * 4;
                <[u8; 4]>::try_from(&icon.rgba[start..start + 4]).unwrap()
            };
            assert_eq!(at(0, 0)[3], 0, "round corners");
            assert_eq!(at(2, 16), [0x17, 0x18, 0x1a, 255], "the case");
            assert_ne!(at(6, 16), at(2, 16), "the display");
            assert_ne!(at(10, 16), at(6, 16), "a figure on it");
        }
        assert_ne!(icon(16, true).rgba, icon(16, false).rgba);
    }
}
