#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod app;
mod builder;
mod chrome;
mod colors;
mod connect;
mod editor;
mod field;
mod files_view;
mod library;
mod pane;
mod sender;
mod settings;
mod system_view;
mod task;
mod terminal;
mod theme;
mod update;
mod viewer;

use eframe::egui;
use shell_core::profile::Theme;
use std::path::PathBuf;

/// What the app is started with.
#[derive(Default)]
struct Options {
    theme: Option<Theme>,
    /// A settings file that is not next to the app.
    settings: Option<PathBuf>,
    /// Addresses such as `user@host`, or `local`.
    open: Vec<String>,
}

fn options() -> Options {
    let mut options = Options::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--light") => options.theme = Some(Theme::Light),
            Some("--dark") => options.theme = Some(Theme::Dark),
            Some("--settings") => options.settings = args.next().map(PathBuf::from),
            Some(text) => options.open.push(text.to_owned()),
            None => {}
        }
    }
    options
}

/// Graphics drivers on Linux keep what they compiled in the home folder.
#[cfg(target_os = "linux")]
fn no_driver_files() {
    for (name, value) in shell_core::local::DRIVER_FILES {
        if std::env::var_os(name).is_none() {
            // SAFETY: no other thread runs yet.
            unsafe { std::env::set_var(name, value) };
        }
    }
}

fn main() -> eframe::Result {
    #[cfg(target_os = "linux")]
    no_driver_files();
    update::clean_up();
    let options = options();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/app_icon.png"))
        .expect("the icon is a PNG file");
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Shell Tool")
        .with_app_id("shell-tool")
        .with_icon(icon)
        .with_inner_size([1240.0, 780.0])
        .with_min_inner_size([640.0, 400.0])
        .with_drag_and_drop(true);
    viewport = if chrome::OWN_BUTTONS {
        viewport.with_decorations(false)
    } else {
        viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
    };
    let native = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Shell Tool",
        native,
        Box::new(move |cc| {
            let mut app = app::App::new(&cc.egui_ctx, options.settings, options.theme);
            for address in &options.open {
                app.open_address(address);
            }
            Ok(Box::new(app))
        }),
    )
}
