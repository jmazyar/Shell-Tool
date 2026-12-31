//! Keeps the settings in the file next to the app, if the user wants that.

use crate::field;
use crate::task::Task;
use eframe::egui;
use egui::Key;
use shell_core::link::{Hosts, lock};
use shell_core::profile::{Profile, Settings};
use shell_core::store::{self, Found, Master};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Changes are written together, such as while a slider moves.
const WAIT: Duration = Duration::from_millis(400);

enum State {
    /// There is no file, and nothing is written.
    None,
    Kept,
    /// The user did not enter the master password.
    Locked,
    /// It can't be read, so it is not written either.
    Damaged(String),
}

pub struct Keeper {
    path: PathBuf,
    state: State,
    master: Option<Master>,
    /// As they are in the file.
    saved: Settings,
    changed: Option<Instant>,
    pub error: Option<String>,
}

impl Keeper {
    pub fn new(path: Option<PathBuf>) -> (Self, Settings) {
        let path = path.unwrap_or_else(store::default_path);
        let (state, settings) = match store::load(&path) {
            Ok(Found::Nothing) => (State::None, Settings::default()),
            Ok(Found::Settings(settings)) => (State::Kept, *settings),
            Ok(Found::Locked) => (State::Locked, Settings::default()),
            Err(error) => (State::Damaged(error.to_string()), Settings::default()),
        };
        let keeper = Self {
            path,
            state,
            master: None,
            saved: settings.clone(),
            changed: None,
            error: None,
        };
        (keeper, settings)
    }

    pub fn is_locked(&self) -> bool {
        matches!(self.state, State::Locked)
    }

    pub fn damage(&self) -> Option<&str> {
        match &self.state {
            State::Damaged(error) => Some(error),
            _ => None,
        }
    }

    pub fn is_kept(&self) -> bool {
        matches!(self.state, State::Kept)
    }

    pub fn is_encrypted(&self) -> bool {
        self.is_kept() && self.master.is_some()
    }

    /// Starts to keep the settings. A file that could not be opened stays as
    /// it is.
    pub fn keep(&mut self) {
        if matches!(self.state, State::None) {
            self.state = State::Kept;
            self.changed = Some(Instant::now());
        }
    }

    /// Writes the settings if they have changed. `now` does not wait.
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        hosts: &Hosts,
        now: bool,
    ) {
        {
            let hosts = lock(hosts);
            if settings.hosts != *hosts {
                settings.hosts.clone_from(&hosts);
            }
        }
        if !self.is_kept() {
            return;
        }
        if *settings != self.saved && self.changed.is_none() {
            self.changed = Some(Instant::now());
        }
        let Some(since) = self.changed else {
            return;
        };
        if since.elapsed() < WAIT && !now {
            ctx.request_repaint_after(WAIT);
            return;
        }
        self.changed = None;
        self.write(settings);
    }

    fn write(&mut self, settings: &Settings) {
        // Not tried again until something changes.
        self.saved.clone_from(settings);
        self.error = store::save(&self.path, settings, self.master.as_ref())
            .err()
            .map(|error| {
                format!(
                    "The settings were not saved in {}: {error}",
                    self.path.display()
                )
            });
    }

    fn remove(&mut self) {
        match std::fs::remove_file(&self.path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                self.error = Some(format!("{} was not deleted: {error}", self.path.display()));
            }
            _ => {
                self.state = State::None;
                self.master = None;
                self.changed = None;
                self.error = None;
            }
        }
    }
}

/// Asks for the master password.
#[derive(Default)]
pub struct Unlock {
    password: String,
    task: Option<Task<(Settings, Master)>>,
    error: Option<String>,
    asked: bool,
}

impl Unlock {
    /// Returns whether it is done. The settings are in `settings` then.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        keeper: &mut Keeper,
        settings: &mut Settings,
        hosts: &Hosts,
    ) -> bool {
        if let Some(result) = self.task.as_ref().and_then(Task::take) {
            self.task = None;
            match result {
                Ok((mut opened, master)) => {
                    // What was made before it was unlocked stays.
                    for profile in settings.profiles.drain(..) {
                        let id = opened.new_id();
                        opened.profiles.push(Profile { id, ..profile });
                    }
                    let mut hosts = lock(hosts);
                    for (address, key) in &opened.hosts {
                        hosts.entry(address.clone()).or_insert_with(|| key.clone());
                    }
                    keeper.saved = opened.clone();
                    keeper.master = Some(master);
                    keeper.state = State::Kept;
                    *settings = opened;
                    return true;
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.asked = false;
                }
            }
        }
        let shown = egui::Modal::new(egui::Id::unique("unlock")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("Master password");
            ui.label("The settings next to the app are encrypted.");
            ui.add_space(4.0);
            let edit = egui::TextEdit::singleline(&mut self.password).password(true);
            let response = ui
                .add_enabled_ui(self.task.is_none(), |ui| {
                    field::show(ui, edit.desired_width(320.0))
                })
                .inner;
            if !self.asked && self.task.is_none() {
                response.request_focus();
                self.asked = true;
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.0);
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                let ready = self.task.is_none() && !self.password.is_empty();
                let open =
                    ui.add_enabled(ready, egui::Button::new("Unlock")).clicked() || ready && enter;
                let without = ui
                    .button("Go on without")
                    .on_hover_text("Nothing is saved then")
                    .clicked();
                if self.task.is_some() {
                    ui.spinner();
                }
                (open, without)
            })
            .inner
        });
        let (open, without) = shown.inner;
        if open {
            let (path, password) = (keeper.path.clone(), std::mem::take(&mut self.password));
            self.error = None;
            match Task::start(move |_| store::unlock(&path, &password)) {
                Ok(task) => self.task = Some(task),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.task.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        without
    }
}

/// The dialog about the settings file.
#[derive(Default)]
pub struct FileDialog {
    passwords: [String; 2],
    task: Option<Task<Master>>,
    sure: bool,
}

/// What it was closed with.
pub enum Closed {
    Done,
    Unlock,
}

impl FileDialog {
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        keeper: &mut Keeper,
        settings: &mut Settings,
    ) -> Option<Closed> {
        if let Some(result) = self.task.as_ref().and_then(Task::take) {
            self.task = None;
            match result {
                Ok(master) => {
                    keeper.master = Some(master);
                    keeper.state = State::Kept;
                    keeper.write(settings);
                }
                Err(error) => keeper.error = Some(error.to_string()),
            }
        }
        let mut closed = None;
        let shown = egui::Modal::new(egui::Id::unique("settings file")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Settings file");
            ui.label(egui::RichText::new(keeper.path.display().to_string()).monospace().size(12.0));
            ui.add_space(4.0);
            match &keeper.state {
                State::None => {
                    ui.label("There is no file yet, and nothing is written to this computer. A file keeps your connections, commands, and trusted servers.");
                    ui.add_space(4.0);
                    if ui.button("Keep settings in this file").clicked() {
                        keeper.keep();
                    }
                }
                State::Locked => {
                    ui.label("The file is encrypted, and was not unlocked.");
                    if ui.button("Unlock…").clicked() {
                        closed = Some(Closed::Unlock);
                    }
                }
                State::Damaged(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    ui.label("It is left as it is. Nothing is saved until it is deleted.");
                }
                State::Kept if keeper.master.is_some() => {
                    ui.label("The whole file is encrypted, with the passwords of your connections in it.");
                }
                State::Kept => {
                    ui.label("The file can be read by everyone who has it. Because of that, passwords are left out.");
                }
            }
            if keeper.is_kept() || matches!(keeper.state, State::None) {
                self.password(ui, keeper, settings);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("Lines that terminals keep");
                ui.add(egui::DragValue::new(&mut settings.scrollback).range(100..=200_000).speed(100));
            });
            ui.horizontal(|ui| {
                ui.label("Most speed of a transfer");
                let limit = egui::DragValue::new(&mut settings.speed_limit).range(0..=10_000_000).speed(50).suffix(" KB/s");
                ui.add(limit).on_hover_text("0 is no limit");
            });
            ui.checkbox(&mut settings.private_shells, "Local shells do not write a history");
            if let Some(error) = &keeper.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Close").clicked() {
                    closed = Some(Closed::Done);
                }
                if !matches!(keeper.state, State::None) {
                    let text = if self.sure { "Really delete it" } else { "Delete the file" };
                    if ui.button(text).clicked() {
                        if self.sure {
                            keeper.remove();
                        }
                        self.sure = !self.sure;
                    }
                }
            });
        });
        if self.task.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        if shown.should_close() {
            closed = Some(Closed::Done);
        }
        closed
    }

    fn password(&mut self, ui: &mut egui::Ui, keeper: &mut Keeper, settings: &Settings) {
        ui.add_space(8.0);
        ui.separator();
        ui.strong(if keeper.master.is_some() {
            "Change the master password"
        } else {
            "Encrypt it with a master password"
        });
        ui.weak("It can't be recovered when you forget it.");
        for (text, hint) in self
            .passwords
            .iter_mut()
            .zip(["Master password", "The same again"])
        {
            let edit = egui::TextEdit::singleline(text)
                .password(true)
                .desired_width(300.0);
            field::show(ui, edit.hint_text(hint));
        }
        let [first, second] = &self.passwords;
        let same = first == second;
        if !same && !second.is_empty() {
            ui.weak("They are not the same yet.");
        }
        let ready = same && !first.is_empty() && self.task.is_none();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new("Encrypt"))
                .clicked()
            {
                let [password, _] = std::mem::take(&mut self.passwords);
                match Task::start(move |_| Master::new(&password)) {
                    Ok(task) => self.task = Some(task),
                    Err(error) => keeper.error = Some(error.to_string()),
                }
            }
            if self.task.is_some() {
                ui.spinner();
            }
            let hint = "The passwords of your connections are taken out of the file";
            if keeper.master.is_some()
                && ui.button("No longer encrypt").on_hover_text(hint).clicked()
            {
                keeper.master = None;
                keeper.write(settings);
            }
        });
        ui.separator();
    }
}
