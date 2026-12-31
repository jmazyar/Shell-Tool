//! The About page.

use crate::update::Update;
use eframe::egui;
use egui::{Color32, Ui};
use std::path::PathBuf;

const HEART: Color32 = Color32::from_rgb(0xE2, 0x4A, 0x5A);

/// What it is built with: the name, a color, and the page.
const BADGES: [(&str, Color32, &str); 6] = [
    (
        "Rust",
        Color32::from_rgb(0xCE, 0x42, 0x2B),
        "https://www.rust-lang.org/",
    ),
    (
        "egui",
        Color32::from_rgb(0x4B, 0x6E, 0xAF),
        "https://www.egui.rs/",
    ),
    (
        "russh",
        Color32::from_rgb(0x2E, 0x7D, 0x6B),
        "https://github.com/Eugeny/russh",
    ),
    (
        "Alacritty",
        Color32::from_rgb(0xB8, 0x5C, 0x00),
        "https://github.com/alacritty/alacritty",
    ),
    (
        "SuppaFTP",
        Color32::from_rgb(0x7A, 0x4F, 0xB5),
        "https://github.com/veeso/suppaftp",
    ),
    (
        "rustls",
        Color32::from_rgb(0x3A, 0x6B, 0x35),
        "https://github.com/rustls/rustls",
    ),
];

const LINKS: [(&str, &str); 3] = [
    ("Source code", env!("CARGO_PKG_REPOSITORY")),
    ("Sponsor", "https://github.com/sponsors/jmazyar"),
    ("PayPal", "https://paypal.me/JMazyar"),
];

/// Returns whether it was closed, and the new app to start after an update.
pub fn show(ctx: &egui::Context, update: &mut Update) -> (bool, Option<PathBuf>) {
    let shown = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.horizontal(|ui| {
            ui.heading("Shell Tool");
            // Set by the workflow that builds the releases.
            ui.weak(match option_env!("SHELL_TOOL_BUILD_DATE") {
                Some(date) => format!("Built on {date}"),
                None => "Development build".to_owned(),
            });
        });
        ui.add_space(4.0);
        ui.label("A light and portable tool for terminals, servers, and their files.");
        ui.add_space(8.0);
        for row in BADGES.chunks(3) {
            ui.horizontal(|ui| {
                for &(name, color, page) in row {
                    badge(ui, "built with", name, color, page);
                }
            });
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label("Built with");
            ui.colored_label(HEART, "❤");
            ui.label("by Javad Mazyar");
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (name, page) in LINKS {
                if ui.button(name).on_hover_text(page).clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(page));
                }
            }
        });
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(4.0);
        let restart = update.show(ui);
        ui.add_space(8.0);
        let close = ui.add_enabled(!update.installing(), egui::Button::new("Close"));
        (close.clicked(), restart)
    });
    let close = shown.inner.0 || shown.should_close();
    (close && !update.installing(), shown.inner.1)
}

/// A small label in two colors, which opens a page in the browser.
fn badge(ui: &mut Ui, left: &str, right: &str, color: Color32, page: &str) {
    const SPACE: f32 = 6.0;
    let white = Color32::WHITE;
    let lay_out = |ui: &Ui, text: &str| {
        let font = egui::FontId::proportional(11.5);
        ui.painter().layout_no_wrap(text.to_owned(), font, white)
    };
    let (first, second) = (lay_out(ui, left), lay_out(ui, right));
    let middle = first.size().x + 2.0 * SPACE;
    let size = egui::vec2(middle + second.size().x + 2.0 * SPACE, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, color);
    let mut dark = rect;
    dark.max.x = rect.min.x + middle;
    let corners = egui::CornerRadius {
        nw: 4,
        sw: 4,
        ne: 0,
        se: 0,
    };
    painter.rect_filled(dark, corners, Color32::from_gray(0x50));
    for (x, text) in [(dark.min.x, first), (dark.max.x, second)] {
        let y = rect.center().y - text.size().y / 2.0;
        painter.galley(egui::pos2(x + SPACE, y), text, white);
    }
    if response.has_focus() {
        let stroke = ui.visuals().selection.stroke;
        painter.rect_stroke(rect, 4.0, stroke, egui::StrokeKind::Outside);
    }
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(page);
    if response.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(page));
    }
}
