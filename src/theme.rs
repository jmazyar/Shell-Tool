//! The color styles of the app. Names, hints, and colors are the same as in
//! Robo-Sim.

use crate::colors::{DARK, LIGHT, Scheme};
use eframe::egui;
use egui::{Color32, CornerRadius, Stroke, Visuals};
use shell_core::profile::Theme;

/// The styles in the order of the menu: name, and what it is good for.
pub const STYLES: [(Theme, &str, &str); 8] = [
    (Theme::System, "System", "Light or dark, as the system is"),
    (Theme::Dark, "Dark", "Grey panels, easy on the eyes"),
    (Theme::Light, "Light", "White panels, for bright rooms"),
    (Theme::BlueDark, "Blue dark", "Deep blue panels"),
    (Theme::BlueLight, "Blue light", "Pale blue panels"),
    (Theme::GreenDark, "Green dark", "Dark green panels"),
    (Theme::WarmLight, "Warm light", "Cream panels, soft like paper"),
    (
        Theme::HighContrast,
        "High contrast",
        "Black panels and white text, the easiest to read",
    ),
];

/// The colors that a style changes in egui's own dark or light look.
struct Palette {
    panel: Color32,
    window: Color32,
    /// Behind text fields.
    extreme: Color32,
    /// Every other row of tables.
    faint: Color32,
    /// Buttons at rest, under the pointer, and pressed.
    inactive: Color32,
    hovered: Color32,
    active: Color32,
    selection: Color32,
    selected_text: Color32,
    link: Color32,
    /// Borders, and lines between parts.
    line: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const BLUE_DARK: Palette = Palette {
    panel: rgb(24, 30, 42),
    window: rgb(28, 35, 48),
    extreme: rgb(12, 16, 24),
    faint: rgb(32, 40, 54),
    inactive: rgb(44, 56, 76),
    hovered: rgb(58, 74, 100),
    active: rgb(70, 90, 124),
    selection: rgb(30, 90, 160),
    selected_text: rgb(220, 235, 255),
    link: rgb(110, 180, 255),
    line: rgb(60, 74, 98),
};

const BLUE_LIGHT: Palette = Palette {
    panel: rgb(232, 239, 248),
    window: rgb(240, 245, 252),
    extreme: rgb(255, 255, 255),
    faint: rgb(222, 231, 244),
    inactive: rgb(210, 222, 240),
    hovered: rgb(192, 208, 232),
    active: rgb(165, 188, 224),
    selection: rgb(150, 195, 245),
    selected_text: rgb(0, 50, 110),
    link: rgb(0, 90, 190),
    line: rgb(170, 186, 210),
};

const GREEN_DARK: Palette = Palette {
    panel: rgb(24, 34, 28),
    window: rgb(28, 40, 32),
    extreme: rgb(12, 20, 15),
    faint: rgb(32, 46, 37),
    inactive: rgb(44, 64, 50),
    hovered: rgb(58, 84, 66),
    active: rgb(70, 100, 80),
    selection: rgb(30, 110, 70),
    selected_text: rgb(220, 255, 230),
    link: rgb(110, 210, 150),
    line: rgb(60, 84, 68),
};

const WARM_LIGHT: Palette = Palette {
    panel: rgb(245, 238, 222),
    window: rgb(250, 244, 230),
    extreme: rgb(255, 252, 244),
    faint: rgb(236, 227, 207),
    inactive: rgb(228, 216, 192),
    hovered: rgb(216, 202, 174),
    active: rgb(196, 178, 146),
    selection: rgb(230, 190, 130),
    selected_text: rgb(80, 40, 0),
    link: rgb(150, 70, 20),
    line: rgb(196, 180, 150),
};

const HIGH_CONTRAST: Palette = Palette {
    panel: rgb(0, 0, 0),
    window: rgb(10, 10, 10),
    extreme: rgb(0, 0, 0),
    faint: rgb(22, 22, 22),
    inactive: rgb(40, 40, 40),
    hovered: rgb(70, 70, 70),
    active: rgb(100, 100, 100),
    selection: rgb(0, 90, 200),
    selected_text: Color32::WHITE,
    link: rgb(120, 200, 255),
    line: rgb(200, 200, 200),
};

/// Changes the style. egui has a dark and a light one, and one of its own
/// takes the place of the one that it is like.
pub fn set(ctx: &egui::Context, theme: Theme) {
    let (mut dark, mut light) = (Visuals::dark(), Visuals::light());
    let shown = match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Dark | Theme::BlueDark | Theme::GreenDark | Theme::HighContrast => {
            egui::ThemePreference::Dark
        }
        Theme::Light | Theme::BlueLight | Theme::WarmLight => egui::ThemePreference::Light,
    };
    match theme {
        Theme::System | Theme::Dark | Theme::Light => {}
        Theme::BlueDark => tint(&mut dark, &BLUE_DARK),
        Theme::BlueLight => tint(&mut light, &BLUE_LIGHT),
        Theme::GreenDark => tint(&mut dark, &GREEN_DARK),
        Theme::WarmLight => tint(&mut light, &WARM_LIGHT),
        Theme::HighContrast => {
            tint(&mut dark, &HIGH_CONTRAST);
            brighten(&mut dark);
        }
    }
    for visuals in [&mut dark, &mut light] {
        make_square(visuals);
    }
    ctx.set_visuals_of(egui::Theme::Dark, dark);
    ctx.set_visuals_of(egui::Theme::Light, light);
    ctx.set_theme(shown);
}

/// Less round than egui's own, most of all for the menus.
fn make_square(visuals: &mut Visuals) {
    visuals.menu_corner_radius = CornerRadius::same(4);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(2);
    }
}

fn tint(visuals: &mut Visuals, palette: &Palette) {
    visuals.panel_fill = palette.panel;
    visuals.window_fill = palette.window;
    visuals.extreme_bg_color = palette.extreme;
    visuals.faint_bg_color = palette.faint;
    visuals.hyperlink_color = palette.link;
    visuals.selection.bg_fill = palette.selection;
    visuals.selection.stroke.color = palette.selected_text;
    visuals.window_stroke.color = palette.line;
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = palette.window;
    widgets.noninteractive.weak_bg_fill = palette.window;
    widgets.noninteractive.bg_stroke.color = palette.line;
    widgets.inactive.bg_fill = palette.inactive;
    widgets.inactive.weak_bg_fill = palette.inactive;
    widgets.hovered.bg_fill = palette.hovered;
    widgets.hovered.weak_bg_fill = palette.hovered;
    widgets.active.bg_fill = palette.active;
    widgets.active.weak_bg_fill = palette.active;
    widgets.open.bg_fill = palette.window;
    widgets.open.weak_bg_fill = palette.inactive;
}

/// White text, and a border around every button.
fn brighten(visuals: &mut Visuals) {
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.fg_stroke.color = Color32::from_gray(235);
    widgets.inactive.fg_stroke.color = Color32::WHITE;
    widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_gray(170));
    widgets.hovered.fg_stroke.color = Color32::WHITE;
    widgets.hovered.bg_stroke = Stroke::new(1.5, Color32::WHITE);
    widgets.active.fg_stroke.color = Color32::WHITE;
    widgets.open.fg_stroke.color = Color32::WHITE;
}

/// The colors of terminals, on the background of the style. They are dark in
/// light styles, too, unless `light` is set.
pub fn terminal(visuals: &Visuals, light: bool) -> Scheme {
    let (base, plain) = match (visuals.dark_mode, light) {
        (true, _) => (&DARK, Visuals::dark()),
        (false, true) => (&LIGHT, Visuals::light()),
        (false, false) => return DARK.clone(),
    };
    let mut scheme = base.clone();
    // The usual styles keep the background that was made for the terminal.
    if visuals.extreme_bg_color != plain.extreme_bg_color {
        scheme.background = visuals.extreme_bg_color;
    }
    scheme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_all_styles_and_goes_back() {
        let ctx = egui::Context::default();
        let panel = |theme| ctx.style_of(theme).visuals.panel_fill;
        for (theme, ..) in STYLES {
            set(&ctx, theme);
        }
        assert_eq!(panel(egui::Theme::Dark), HIGH_CONTRAST.panel);
        set(&ctx, Theme::WarmLight);
        assert_eq!(panel(egui::Theme::Light), WARM_LIGHT.panel);
        set(&ctx, Theme::Dark);
        assert_eq!(panel(egui::Theme::Dark), Visuals::dark().panel_fill);
        assert_eq!(panel(egui::Theme::Light), Visuals::light().panel_fill);
    }

    #[test]
    fn terminals_follow_the_style() {
        let mut visuals = Visuals::dark();
        assert_eq!(terminal(&visuals, false).background, DARK.background);
        tint(&mut visuals, &BLUE_DARK);
        assert_eq!(terminal(&visuals, false).background, BLUE_DARK.extreme);
        let mut visuals = Visuals::light();
        tint(&mut visuals, &WARM_LIGHT);
        assert_eq!(terminal(&visuals, false).background, DARK.background);
        assert_eq!(terminal(&visuals, true).background, WARM_LIGHT.extreme);
    }
}
