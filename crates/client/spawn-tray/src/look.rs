//! How the window looks: the desktop app's glass (`spawn-desktop`, `look.rs`
//! and `art.rs`), so both ends of a support call look like one product. Panes
//! lie over a soft field of light; green means connected, and nothing else.

use std::{path::PathBuf, sync::Arc};

use eframe::egui::{
    self, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, IconData, Margin, Response, RichText, Stroke, StrokeKind, Theme, Ui, Vec2,
};

use winit::platform::windows::WindowExtWindows as _;

/// The window's size when it opens, in points; it can be made larger.
pub(crate) const SIZE: Vec2 = egui::vec2(420.0, 620.0);
/// The smallest it can be made: everything still fits.
pub(crate) const MIN_SIZE: Vec2 = egui::vec2(380.0, 570.0);
/// The widest a screen's content gets. In a larger window it stays in the
/// middle, so that lines are not too long to read.
const COLUMN: f32 = 620.0;
/// Space at the sides.
pub(crate) const MARGIN: i8 = 28;
/// Space around a pane.
const AROUND: i8 = 14;

pub(crate) struct Colours {
    /// Under the light.
    ground: [f32; 3],
    light: [Glow; 4],
    pub ink: Color32,
    pub soft: Color32,
    pub rule: Color32,
    pub edge: Color32,
    /// A pane, and the line of light around it.
    pub glass: Color32,
    pub shine: Color32,
    /// What is typed in, and what somebody else wrote.
    pub sunk: Color32,
    pub action: Color32,
    pub action_ink: Color32,
    pub live: Color32,
    pub bad: Color32,
}

/// A light behind the glass: its colour, how strong it is, where it stands
/// and how far it reaches, as parts of the window.
struct Glow {
    colour: [f32; 3],
    strength: f32,
    at: [f32; 2],
    reach: f32,
}

const fn glow(colour: [f32; 3], strength: f32, at: [f32; 2], reach: f32) -> Glow {
    Glow {
        colour,
        strength,
        at,
        reach,
    }
}

const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// White that lets through what is behind it.
const fn white(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

/// Black that does.
const fn black(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(0, 0, 0, alpha)
}

static LIGHT: Colours = Colours {
    ground: [230.0, 235.0, 243.0],
    light: [
        glow([143.0, 188.0, 245.0], 0.75, [0.10, 0.02], 0.62),
        glow([205.0, 182.0, 240.0], 0.60, [0.97, 0.14], 0.52),
        glow([255.0, 201.0, 173.0], 0.62, [0.84, 1.04], 0.52),
        glow([165.0, 220.0, 236.0], 0.60, [0.20, 1.04], 0.54),
    ],
    ink: rgb(0x0014_171c),
    soft: rgb(0x0047_4d58),
    rule: black(33),
    edge: black(82),
    glass: white(140),
    shine: white(200),
    sunk: black(18),
    action: rgb(0x0017_181a),
    action_ink: rgb(0x00ff_ffff),
    live: rgb(0x000b_6b39),
    bad: rgb(0x00a5_1d16),
};

static DARK: Colours = Colours {
    ground: [12.0, 15.0, 21.0],
    light: [
        glow([63.0, 116.0, 200.0], 0.55, [0.12, 0.04], 0.62),
        glow([125.0, 91.0, 184.0], 0.34, [0.96, 0.18], 0.52),
        glow([196.0, 114.0, 92.0], 0.24, [0.82, 1.04], 0.50),
        glow([44.0, 111.0, 150.0], 0.36, [0.22, 1.04], 0.54),
    ],
    ink: rgb(0x00f3_f5f8),
    soft: rgb(0x00b4_bac4),
    rule: white(31),
    edge: white(61),
    glass: white(24),
    shine: white(40),
    sunk: white(28),
    action: rgb(0x00f2_f3f4),
    action_ink: rgb(0x0017_181a),
    live: rgb(0x005f_d699),
    bad: rgb(0x00ff_9d92),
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

/// The app's typeface. Letters it lacks come from the font Windows has.
fn set_fonts(ctx: &Context) {
    let dir = std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("Fonts");
    let system = ["segoeui.ttf", "tahoma.ttf", "arial.ttf"]
        .iter()
        .find_map(|file| std::fs::read(dir.join(file)).ok());
    let own: [(&str, FontFamily, &'static [u8]); 3] = [
        (
            "regular",
            FontFamily::Proportional,
            include_bytes!("../assets/Geist-Regular.ttf"),
        ),
        (
            "digits",
            family("digits"),
            include_bytes!("../assets/Geist-Medium.ttf"),
        ),
        (
            "strong",
            family("strong"),
            include_bytes!("../assets/Geist-SemiBold.ttf"),
        ),
    ];
    let mut fonts = FontDefinitions::empty();
    for (name, used_as, data) in own {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(data)));
        let mut order = vec![name.to_owned()];
        if system.is_some() {
            order.push("system".to_owned());
        }
        fonts.families.insert(used_as, order);
    }
    if let Some(data) = system {
        fonts
            .font_data
            .insert("system".into(), Arc::new(FontData::from_owned(data)));
    }
    let text = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(FontFamily::Monospace, text);
    ctx.set_fonts(fonts);
}

/// Sets fonts, colours and spacing for the whole window.
pub(crate) fn apply(ctx: &Context) {
    for (theme, colours) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(12.0, 10.0);
            style.spacing.button_padding = egui::vec2(18.0, 9.0);
            // A scroll bar beside the list, not over its buttons.
            style.spacing.scroll = egui::style::ScrollStyle::solid();
            style.visuals.override_text_color = Some(colours.ink);
            style.visuals.panel_fill = colours.under();
            // Beside a list, where the scroll bar runs.
            style.visuals.extreme_bg_color = colours.sunk;
            style.interaction.selectable_labels = false;
            style.animation_time = 0.0;
        });
    }
    // To try the other one without changing Windows' settings.
    match std::env::var("SPAWN_LOOK").as_deref() {
        Ok("light") => ctx.set_theme(Theme::Light),
        Ok("dark") => ctx.set_theme(Theme::Dark),
        _ => {}
    }
    set_fonts(ctx);
}

impl Colours {
    /// The colour at a place in the window, given in parts of it.
    fn at(&self, x: f32, y: f32) -> Color32 {
        let mut colour = self.ground;
        for glow in &self.light {
            let far = (x - glow.at[0]).hypot(y - glow.at[1]) / glow.reach;
            let near = (1.0 - far).max(0.0);
            // Soft at its middle and at its end, so that no edge shows.
            let strength = glow.strength * near * near * (3.0 - 2.0 * near);
            for (part, lit) in colour.iter_mut().zip(glow.colour) {
                *part += (lit - *part) * strength;
            }
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "between two colours, so from 0 to 255"
        )]
        let [r, g, b] = colour.map(|part| part.round() as u8);
        Color32::from_rgb(r, g, b)
    }

    /// Where no light falls.
    fn under(&self) -> Color32 {
        self.at(0.5, 0.5)
    }
}

/// Shows `content` over the whole window, on the light behind the glass.
pub(crate) fn window<T>(
    ui: &mut Ui,
    frame: &eframe::Frame,
    content: impl FnOnce(&mut Ui) -> T,
) -> T {
    /// Fine enough that the steps between do not show.
    const STEPS: u16 = 24;
    let colours = colours(ui);
    if let Some(window) = frame.winit_window() {
        // Windows 11 draws the title bar in the colour the light starts with.
        let colour = |colour: Color32| {
            let [r, g, b, _] = colour.to_array();
            winit::platform::windows::Color::from_rgb(r, g, b)
        };
        window.set_title_background_color(Some(colour(colours.at(0.4, 0.0))));
        window.set_title_text_color(colour(colours.ink));
    }
    let area = ui.ctx().viewport_rect();
    ui.painter()
        .add(shaded(area, STEPS, |x, y| colours.at(x, y)));
    egui::Frame::new()
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.spacing_mut().item_spacing.y = 0.0;
            content(ui)
        })
        .inner
}

/// An area whose colour changes from place to place, given in parts of it.
fn shaded(area: egui::Rect, steps: u16, colour: impl Fn(f32, f32) -> Color32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    for row in 0..=steps {
        for column in 0..=steps {
            let (x, y) = (
                f32::from(column) / f32::from(steps),
                f32::from(row) / f32::from(steps),
            );
            mesh.colored_vertex(area.min + area.size() * egui::vec2(x, y), colour(x, y));
        }
    }
    let (steps, wide) = (u32::from(steps), u32::from(steps) + 1);
    for row in 0..steps {
        for column in 0..steps {
            let first = row * wide + column;
            mesh.add_triangle(first, first + 1, first + wide);
            mesh.add_triangle(first + 1, first + wide, first + wide + 1);
        }
    }
    mesh
}

/// This computer, drawn as the desktop app draws one; `on` while it can be
/// reached. Nothing if there is no room for it.
pub(crate) fn computer(ui: &mut Ui, height: f32, on: bool) {
    /// A picture on the screen: its light, and where that fades to.
    const LIT: [[f32; 3]; 2] = [[92.0, 160.0, 246.0], [34.0, 42.0, 104.0]];
    const CASE: Color32 = rgb(0x0014_171c);
    const STAND: Color32 = rgb(0x008d_949f);
    if height < 90.0 {
        return;
    }
    let height = height.min(170.0);
    let (room, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let edge = Stroke::new(1.0, colours(ui).edge);
    let tall = height * 0.8;
    let case = egui::Rect::from_min_size(
        egui::pos2(room.center().x - tall * 0.8, room.top()),
        egui::vec2(tall * 1.6, tall),
    );
    let painter = ui.painter();
    let foot = egui::Rect::from_center_size(
        egui::pos2(room.center().x, room.bottom() - 3.0),
        egui::vec2(tall * 0.6, 6.0),
    );
    let neck = egui::Rect::from_min_max(
        egui::pos2(room.center().x - tall * 0.1, case.bottom()),
        egui::pos2(room.center().x + tall * 0.1, foot.top()),
    );
    painter.rect_filled(neck, 0.0, STAND);
    painter.rect_filled(foot, CornerRadius::same(3), STAND);
    painter.rect(case, CornerRadius::same(9), CASE, edge, StrokeKind::Outside);
    let screen = case.shrink(6.0);
    if !on {
        painter.rect_filled(screen, CornerRadius::same(3), black(120));
        return;
    }
    painter.add(shaded(screen, 12, |x, y| {
        let far = (x - 0.28).hypot(y - 0.9).min(1.0);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "between two colours, so from 0 to 255"
        )]
        let [r, g, b] =
            [0, 1, 2].map(|part| (LIT[0][part] + (LIT[1][part] - LIT[0][part]) * far) as u8);
        Color32::from_rgb(r, g, b)
    }));
    let mut bar = screen;
    bar.set_top(screen.bottom() - 11.0);
    painter.rect_filled(bar, 0.0, black(110));
    for place in [-15.0, -5.0, 5.0, 15.0] {
        let mark = egui::Rect::from_center_size(
            bar.center() + egui::vec2(place, 0.0),
            egui::Vec2::splat(5.0),
        );
        painter.rect_filled(mark, 1.0, white(200));
    }
}

/// Somebody with access, on a pane of their own.
pub(crate) fn card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    pane(colours(ui), 16)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
}

/// Who it is about, with a green light while they are connected.
pub(crate) fn person(ui: &mut Ui, words: &str, connected: bool) {
    let live = colours(ui).live;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if connected {
            let (light, _) = ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
            ui.painter().circle_filled(light.center(), 4.0, live);
        }
        ui.add(egui::Label::new(RichText::new(words).font(strong(15.0))).truncate());
    });
}

/// A pane of glass: `round` is how round its corners are.
fn pane(colours: &Colours, round: u8) -> Frame {
    Frame::new()
        .fill(colours.glass)
        .stroke(Stroke::new(1.0, colours.shine))
        .corner_radius(CornerRadius::same(round))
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

/// The pane at the top of the window.
pub(crate) fn display(ui: &mut Ui, height: f32, content: impl FnOnce(&mut Ui)) {
    let colours = colours(ui);
    pane(colours, 20)
        .outer_margin(Margin {
            left: AROUND,
            right: AROUND,
            top: AROUND,
            bottom: 0,
        })
        .inner_margin(Margin {
            left: MARGIN - AROUND,
            right: MARGIN - AROUND,
            top: 18,
            bottom: 18,
        })
        .show(ui, |ui| {
            ui.set_min_size(egui::vec2(ui.available_width(), height));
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
    visuals.extreme_bg_color = colours.sunk;
    visuals.selection.stroke = Stroke::new(2.0, colours.ink);
    visuals.text_cursor.stroke = Stroke::new(2.0, colours.ink);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colours.edge);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, colours.edge);
    let field = ui
        .add(
            egui::TextEdit::singleline(typed)
                .font(digits(25.0))
                .text_color(colours.ink)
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
    let fill = if theirs { colours.glass } else { colours.sunk };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(
            1.0,
            if theirs { colours.shine } else { colours.rule },
        ))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(words).size(15.0));
        });
}

/// Where a message is written.
pub(crate) fn message_field(ui: &mut Ui, label: &Response, typed: &mut String, enabled: bool) {
    let colours = colours(ui);
    let width = ui.available_width();
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        visuals.extreme_bg_color = colours.sunk;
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
        Kind::Plain | Kind::Restore | Kind::OnDisplay => (colours.glass, colours.ink, colours.edge),
        Kind::Danger => (colours.glass, colours.bad, colours.bad),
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
    // The corners are half as large as the button: its ends are round.
    let (height, round) = match kind {
        Kind::Main | Kind::Plain => (42.0, 21),
        Kind::OnDisplay | Kind::Danger | Kind::Restore => (34.0, 17),
        Kind::Quiet => (28.0, 14),
    };
    let button = Button::new(label)
        .fill(fill)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(CornerRadius::same(round))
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
        ui.painter().rect_stroke(
            response.rect.expand(3.0),
            CornerRadius::same(round + 3),
            Stroke::new(2.0, colours.ink),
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
            state.bg_fill = colours.glass;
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
    painter.rect_filled(rect, radius, colours.ink.gamma_multiply(0.2));
    painter.rect_filled(filled, radius, colours.ink);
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
