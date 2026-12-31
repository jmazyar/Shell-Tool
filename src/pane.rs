//! One side of the file manager: a folder, wherever it is.

use crate::field;
use eframe::egui;
use egui::{Align2, Color32, FontId, Key, Rect, Sense, Ui, vec2};
use shell_core::archive::{Format, is_archive};
use shell_core::files::{Entry, Files, join, name_of, parent, sort};
use shell_core::link::{Link, lock};
use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

type Work = Box<dyn FnOnce(&mut dyn Files) -> io::Result<()> + Send>;

enum Job {
    /// Show a folder.
    Go(String),
    /// Change something, and show the folder again.
    Change(Work, String),
}

type Listed = Result<(String, Vec<Entry>), String>;

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Name,
    Size,
    Time,
}

/// What the user wants to do with the files.
pub enum Action {
    /// Copy, but not what is the same already.
    CopyNew,
    /// Mark what is not the same on both sides, or stop that.
    Compare,
    Edit(String),
    /// To the other side.
    Copy,
    Move,
    Pack(Format),
    Unpack,
    Delete,
    /// Type this in the terminal.
    Terminal(String),
}

/// Files that are dragged from one side to the other.
pub struct Dragged {
    pub left: bool,
}

enum Dialog {
    Rename(String, String),
    NewFolder(String),
    NewFile(String),
    Mode(Vec<String>, String),
    Delete,
}

pub struct Pane {
    pub link: Arc<Link>,
    jobs: Sender<Job>,
    results: Arc<Mutex<VecDeque<Listed>>>,
    waiting: usize,
    pub folder: String,
    path: String,
    /// Shared, so that they can be drawn while something changes.
    pub entries: Arc<Vec<Entry>>,
    pub selected: BTreeSet<String>,
    /// Names that are shown in another color.
    pub marked: BTreeSet<String>,
    /// Whether both sides are compared.
    pub compares: bool,
    /// Where a selection with Shift starts, and the row with the keyboard.
    anchor: Option<String>,
    order: (Column, bool),
    filter: String,
    error: Option<String>,
    dialog: Option<Dialog>,
    scroll_to: Option<usize>,
    /// Folders that were shown before, for the way back.
    before: Vec<String>,
}

impl Pane {
    pub fn new(ctx: &egui::Context, link: Arc<Link>, folder: String) -> Self {
        let (jobs, todo) = channel();
        let results = Arc::new(Mutex::new(VecDeque::new()));
        let (own, to, ctx) = (Arc::clone(&link), Arc::clone(&results), ctx.clone());
        std::thread::spawn(move || {
            let mut files: Option<Box<dyn Files>> = None;
            for job in todo {
                let result = work(&own, &mut files, job);
                lock(&to).push_back(result);
                ctx.request_repaint();
            }
        });
        let mut pane = Self {
            link,
            jobs,
            results,
            waiting: 0,
            folder: String::new(),
            path: folder.clone(),
            entries: Arc::default(),
            selected: BTreeSet::new(),
            marked: BTreeSet::new(),
            compares: false,
            anchor: None,
            order: (Column::Name, false),
            filter: String::new(),
            error: None,
            dialog: None,
            scroll_to: None,
            before: Vec::new(),
        };
        pane.go(folder);
        pane
    }

    fn job(&mut self, job: Job) {
        self.waiting += 1;
        let _ = self.jobs.send(job);
    }

    pub fn go(&mut self, folder: String) {
        self.job(Job::Go(folder));
    }

    pub fn reload(&mut self) {
        self.go(self.folder.clone());
    }

    fn change(&mut self, work: impl FnOnce(&mut dyn Files) -> io::Result<()> + Send + 'static) {
        self.job(Job::Change(Box::new(work), self.folder.clone()));
    }

    fn take_results(&mut self) {
        loop {
            let Some(result) = lock(&self.results).pop_front() else {
                return;
            };
            self.waiting = self.waiting.saturating_sub(1);
            match result {
                Ok((folder, entries)) => {
                    if folder != self.folder {
                        let from = std::mem::replace(&mut self.folder, folder);
                        self.selected.clear();
                        self.filter.clear();
                        self.scroll_to = Some(0);
                        // Going up, the folder that one comes from is marked.
                        if parent(&from) == self.folder && !from.is_empty() {
                            let name = name_of(&from).to_owned();
                            self.selected.insert(name.clone());
                            self.anchor = Some(name);
                        }
                        if !from.is_empty() && self.before.last() != Some(&self.folder) {
                            self.before.push(from);
                        } else {
                            self.before.pop();
                        }
                    }
                    self.path.clone_from(&self.folder);
                    self.entries = Arc::new(entries);
                    self.sort();
                    let names: BTreeSet<_> = self.entries.iter().map(|e| &e.name).collect();
                    self.selected.retain(|name| names.contains(name));
                    self.error = None;
                    if let Some(name) = &self.anchor {
                        let mut rows = shown(&self.entries, &self.filter, true);
                        self.scroll_to = rows.position(|entry| entry.name == *name);
                    }
                }
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn sort(&mut self) {
        let entries = Arc::make_mut(&mut self.entries);
        sort(entries);
        match self.order.0 {
            Column::Name => {}
            Column::Size => entries.sort_by_key(|entry| (!entry.folder, entry.size)),
            Column::Time => entries.sort_by_key(|entry| (!entry.folder, entry.modified)),
        }
        if self.order.1 {
            // Folders stay first.
            let folders = entries.partition_point(|entry| entry.folder);
            entries[..folders].reverse();
            entries[folders..].reverse();
        }
    }

    pub fn chosen(&self) -> Vec<Entry> {
        let chosen = self
            .entries
            .iter()
            .filter(|entry| self.selected.contains(&entry.name));
        chosen.cloned().collect()
    }

    /// Whether it shows a folder.
    pub fn is_ready(&self) -> bool {
        !self.folder.is_empty()
    }

    fn open(&mut self, entry: &Entry) -> Option<Action> {
        let path = join(&self.folder, &entry.name);
        if entry.folder {
            self.go(path);
            None
        } else {
            Some(Action::Edit(path))
        }
    }

    /// `active` is whether the keyboard is for this side.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        active: bool,
        left: bool,
        hidden: bool,
        terminal: bool,
    ) -> Option<Action> {
        self.take_results();
        let mut action = None;
        self.bar(ui);
        if let Some(error) = self.error.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if ui.small_button("Try again").clicked() {
                    let folder = if self.is_ready() {
                        self.folder.clone()
                    } else {
                        self.path.clone()
                    };
                    self.go(folder);
                }
            });
        }
        let entries = Arc::clone(&self.entries);
        let rows: Vec<_> = shown(&entries, &self.filter, hidden).collect();
        let status = 24.0;
        let table = ui.available_rect_before_wrap();
        let table = table.with_max_y((table.max.y - status).max(table.min.y));
        ui.scope_builder(egui::UiBuilder::new().max_rect(table), |ui| {
            action = self.table(ui, &rows, left, terminal);
        });
        ui.advance_cursor_after_rect(table);
        action = action.or(self.status(ui, &rows, terminal));
        if active && self.dialog.is_none() {
            action = action.or(self.keys(ui, &rows));
        }
        action.or(self.dialogs(ui.ctx()))
    }

    fn bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let before = self.before.last().cloned();
            let back = ui.add_enabled(before.is_some(), sign("←"));
            if let (true, Some(folder)) = (back.on_hover_text("Back").clicked(), before) {
                self.go(folder);
            }
            if ui.add(sign("↑")).on_hover_text("Up (Backspace)").clicked() {
                self.go(parent(&self.folder));
            }
            if ui.add(sign("~")).on_hover_text("Home").clicked() {
                self.go(String::new());
            }
            if ui.button("⟲").on_hover_text("Read again").clicked() {
                self.reload();
            }
            let width = (ui.available_width() - 104.0).max(60.0);
            let edit = egui::TextEdit::singleline(&mut self.path).desired_width(width);
            let response = field::show(ui, edit);
            if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.go(self.path.trim().to_owned());
            }
            let filter = egui::TextEdit::singleline(&mut self.filter)
                .hint_text("Filter")
                .desired_width(ui.available_width() - 8.0);
            field::show(ui, filter);
        });
    }

    /// The line below the files. The buttons are for those who do not know the
    /// keys, and do not try the right mouse button.
    fn status(&mut self, ui: &mut Ui, rows: &[&Entry], terminal: bool) -> Option<Action> {
        let mut action = None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let entries = Arc::clone(&self.entries);
            let chosen: Vec<_> = entries
                .iter()
                .filter(|entry| self.selected.contains(&entry.name))
                .collect();
            ui.menu_button("Actions", |ui| match chosen.first() {
                Some(entry) => self.entry_menu(ui, entry, terminal, &mut action),
                None => self.folder_menu(ui, terminal, &mut action),
            });
            let copy = egui::Button::new("Copy to the other side");
            let hint = "F5. Files can be dragged there, too, also from other programs.";
            if ui
                .add_enabled(!chosen.is_empty(), copy)
                .on_hover_text(hint)
                .clicked()
            {
                action = Some(Action::Copy);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if self.waiting > 0 {
                    ui.add(egui::Spinner::new().size(12.0));
                }
                let text = if chosen.is_empty() {
                    format!("{} items", rows.len())
                } else {
                    let files = chosen.iter().filter(|entry| !entry.folder);
                    let size = files.map(|entry| entry.size).reduce(|a, b| a + b);
                    let size = size
                        .map(|size| format!(", {}", file_size(size)))
                        .unwrap_or_default();
                    format!("{} of {} selected{size}", chosen.len(), rows.len())
                };
                ui.add(egui::Label::new(egui::RichText::new(text).weak()).truncate());
            });
        });
        action
    }

    fn table(
        &mut self,
        ui: &mut Ui,
        rows: &[&Entry],
        left: bool,
        terminal: bool,
    ) -> Option<Action> {
        const HEIGHT: f32 = 21.0;
        let all = ui.available_width();
        let has_mode = rows.iter().any(|entry| entry.mode.is_some());
        let (size_width, time_width) = (74.0, 122.0);
        let mode_width = if has_mode && all > 470.0 { 78.0 } else { 0.0 };
        let time_width = if all > 360.0 { time_width } else { 0.0 };
        let name_width = (all - size_width - time_width - mode_width - 14.0).max(80.0);
        // The names of the columns.
        let (head, _) = ui.allocate_exact_size(vec2(all, HEIGHT), Sense::hover());
        let mut x = head.min.x;
        let columns = [
            (Column::Name, "Name", name_width),
            (Column::Size, "Size", size_width),
            (Column::Time, "Changed", time_width),
        ];
        for (column, title, width) in columns {
            if width == 0.0 {
                continue;
            }
            let rect = Rect::from_min_size(egui::pos2(x, head.min.y), vec2(width, HEIGHT));
            let response = ui.interact(rect, ui.unique_id().with(title), Sense::click());
            let color = if response.hovered() {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            };
            let place = rect.left_center() + vec2(6.0, 0.0);
            let font = FontId::proportional(12.5);
            let text = ui
                .painter()
                .text(place, Align2::LEFT_CENTER, title, font, color);
            if self.order.0 == column {
                // The only font with arrows.
                let arrow = if self.order.1 { "▼" } else { "▲" };
                let at = text.right_center() + vec2(5.0, 0.0);
                ui.painter().text(
                    at,
                    Align2::LEFT_CENTER,
                    arrow,
                    FontId::monospace(9.0),
                    color,
                );
            }
            if response.clicked() {
                self.order = (column, self.order.0 == column && !self.order.1);
                self.sort();
            }
            x += width;
        }
        if mode_width > 0.0 {
            let place = egui::pos2(x + 6.0, head.center().y);
            ui.painter().text(
                place,
                Align2::LEFT_CENTER,
                "Rights",
                FontId::proportional(12.5),
                ui.visuals().text_color(),
            );
        }
        ui.painter().hline(
            head.x_range(),
            head.max.y,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );

        let mut action = None;
        let below = ui.available_rect_before_wrap();
        // A click beside the files selects none of them.
        let empty = ui.interact(below, ui.unique_id().with("empty"), Sense::click());
        if empty.clicked() {
            self.selected.clear();
        }
        empty.context_menu(|ui| self.folder_menu(ui, terminal, &mut action));
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("files");
        if let Some(row) = self.scroll_to.take() {
            let middle = (row as f32 + 0.5) * HEIGHT - below.height() / 2.0;
            area = area.vertical_scroll_offset(middle.max(0.0));
        }
        area.show_rows(ui, HEIGHT, rows.len(), |ui, range| {
            for index in range {
                let entry = rows[index];
                let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), HEIGHT),
                    Sense::click_and_drag(),
                );
                let selected = self.selected.contains(&entry.name);
                let fill = if selected {
                    ui.visuals().selection.bg_fill
                } else if response.hovered() {
                    ui.visuals().widgets.hovered.weak_bg_fill
                } else if index % 2 == 1 {
                    ui.visuals().faint_bg_color
                } else {
                    Color32::TRANSPARENT
                };
                ui.painter().rect_filled(rect, 0.0, fill);
                let text = if selected {
                    ui.visuals().selection.stroke.color
                } else {
                    ui.visuals().text_color()
                };
                let weak = if selected {
                    text
                } else {
                    ui.visuals().weak_text_color()
                };
                let font = FontId::proportional(13.0);
                let y = rect.center().y;
                icon(ui.painter(), egui::pos2(rect.min.x + 13.0, y), entry, weak);
                let names = Rect::from_min_max(
                    rect.min,
                    egui::pos2(rect.min.x + name_width - 4.0, rect.max.y),
                );
                let own = ui.painter().with_clip_rect(names.intersect(ui.clip_rect()));
                let marked = !selected && self.marked.contains(&entry.name);
                let color = if marked {
                    ui.visuals().warn_fg_color
                } else {
                    text
                };
                own.text(
                    egui::pos2(rect.min.x + 26.0, y),
                    Align2::LEFT_CENTER,
                    &entry.name,
                    font.clone(),
                    color,
                );
                let mut x = rect.min.x + name_width;
                if !entry.folder {
                    let at = egui::pos2(x + size_width - 12.0, y);
                    ui.painter().text(
                        at,
                        Align2::RIGHT_CENTER,
                        file_size(entry.size),
                        font.clone(),
                        weak,
                    );
                }
                x += size_width;
                if time_width > 0.0
                    && let Some(time) = entry.modified
                {
                    ui.painter().text(
                        egui::pos2(x + 6.0, y),
                        Align2::LEFT_CENTER,
                        time_text(time),
                        font.clone(),
                        weak,
                    );
                }
                x += time_width;
                if mode_width > 0.0
                    && let Some(mode) = entry.mode
                {
                    let font = FontId::monospace(11.5);
                    ui.painter().text(
                        egui::pos2(x + 6.0, y),
                        Align2::LEFT_CENTER,
                        mode_text(mode),
                        font,
                        weak,
                    );
                }

                if response.clicked() {
                    self.click(ui, rows, index);
                }
                if response.double_clicked() {
                    action = self.open(entry);
                }
                if response.secondary_clicked() && !selected {
                    self.selected = BTreeSet::from([entry.name.clone()]);
                    self.anchor = Some(entry.name.clone());
                }
                if response.drag_started() && !selected {
                    self.selected = BTreeSet::from([entry.name.clone()]);
                }
                response.dnd_set_drag_payload(Dragged { left });
                response.context_menu(|ui| self.entry_menu(ui, entry, terminal, &mut action));
                if response.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
            }
        });
        action
    }

    fn click(&mut self, ui: &Ui, rows: &[&Entry], index: usize) {
        let name = rows[index].name.clone();
        let modifiers = ui.input(|i| i.modifiers);
        if modifiers.shift {
            let start = self
                .anchor
                .as_ref()
                .and_then(|a| rows.iter().position(|e| e.name == *a));
            let start = start.unwrap_or(index);
            let range = start.min(index)..=start.max(index);
            self.selected = rows[range].iter().map(|entry| entry.name.clone()).collect();
        } else if modifiers.command {
            if !self.selected.remove(&name) {
                self.selected.insert(name.clone());
            }
            self.anchor = Some(name);
        } else {
            self.selected = BTreeSet::from([name.clone()]);
            self.anchor = Some(name);
        }
    }

    fn entry_menu(
        &mut self,
        ui: &mut Ui,
        entry: &Entry,
        terminal: bool,
        action: &mut Option<Action>,
    ) {
        let item = |ui: &mut Ui, text: &str, keys: &str| {
            ui.add(egui::Button::new(text).shortcut_text(keys))
                .clicked()
        };
        let one = self.selected.len() == 1;
        if one && item(ui, if entry.folder { "Open" } else { "Edit" }, "Enter") {
            *action = self.open(entry);
        }
        if item(ui, "Copy to the other side", "F5") {
            *action = Some(Action::Copy);
        }
        if item(ui, "Copy only what is new or changed", "") {
            *action = Some(Action::CopyNew);
        }
        if item(ui, "Move to the other side", "F6") {
            *action = Some(Action::Move);
        }
        ui.menu_button("Compress to the other side", |ui| {
            for format in [Format::TarGz, Format::Zip] {
                if ui.button(format!("As {}", format.ending())).clicked() {
                    *action = Some(Action::Pack(format));
                }
            }
        });
        let archives = self
            .chosen()
            .iter()
            .all(|entry| !entry.folder && is_archive(&entry.name));
        if archives && item(ui, "Unpack here", "") {
            *action = Some(Action::Unpack);
        }
        ui.separator();
        if one && item(ui, "Rename…", "F2") {
            self.dialog = Some(Dialog::Rename(entry.name.clone(), entry.name.clone()));
        }
        if let Some(mode) = entry.mode
            && item(ui, "Rights…", "")
        {
            let names = self.selected.iter().cloned().collect();
            self.dialog = Some(Dialog::Mode(names, format!("{mode:03o}")));
        }
        if item(ui, "Delete…", "Del") {
            self.dialog = Some(Dialog::Delete);
        }
        if item(ui, "Copy the path", "") {
            let paths: Vec<_> = self
                .selected
                .iter()
                .map(|name| join(&self.folder, name))
                .collect();
            ui.ctx().copy_text(paths.join("\n"));
        }
        ui.separator();
        self.folder_menu(ui, terminal, action);
    }

    fn folder_menu(&mut self, ui: &mut Ui, terminal: bool, action: &mut Option<Action>) {
        if ui
            .add(egui::Button::new("New folder…").shortcut_text("F7"))
            .clicked()
        {
            self.dialog = Some(Dialog::NewFolder(String::new()));
        }
        if ui.button("New file…").clicked() {
            self.dialog = Some(Dialog::NewFile(String::new()));
        }
        let mut on = self.compares;
        if ui
            .checkbox(&mut on, "Mark what differs on both sides")
            .clicked()
        {
            *action = Some(Action::Compare);
        }
        if terminal && ui.button("Go here in the terminal").clicked() {
            let folder = shell_core::files::quoted(&self.folder);
            *action = Some(Action::Terminal(format!("cd {folder}")));
        }
    }

    fn keys(&mut self, ui: &Ui, rows: &[&Entry]) -> Option<Action> {
        if ui.ctx().text_edit_focused() || egui::Popup::is_any_open(ui.ctx()) {
            return None;
        }
        let pressed = |key: Key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        let current = self
            .anchor
            .as_ref()
            .and_then(|a| rows.iter().position(|e| e.name == *a));
        let steps = [
            (Key::ArrowDown, 1),
            (Key::ArrowUp, -1),
            (Key::PageDown, 15),
            (Key::PageUp, -15),
            (Key::Home, -(rows.len() as isize)),
            (Key::End, rows.len() as isize),
        ];
        for (key, step) in steps {
            let shift = ui.input(|i| i.modifiers.shift && i.key_pressed(key));
            if (shift || pressed(key)) && !rows.is_empty() {
                let next = match current {
                    Some(current) => current.saturating_add_signed(step).min(rows.len() - 1),
                    None => 0,
                };
                if !shift {
                    self.selected.clear();
                }
                self.selected.insert(rows[next].name.clone());
                self.anchor = Some(rows[next].name.clone());
                self.scroll_to = Some(next);
            }
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::A)) {
            self.selected = rows.iter().map(|entry| entry.name.clone()).collect();
        }
        if pressed(Key::Backspace) {
            self.go(parent(&self.folder));
        }
        if pressed(Key::F7) {
            self.dialog = Some(Dialog::NewFolder(String::new()));
        }
        if self.selected.is_empty() {
            return None;
        }
        if pressed(Key::Enter)
            && let Some(current) = current
        {
            return self.open(rows[current]);
        }
        if pressed(Key::F2)
            && let Some(current) = current
        {
            let name = rows[current].name.clone();
            self.dialog = Some(Dialog::Rename(name.clone(), name));
        }
        if pressed(Key::Delete) {
            self.dialog = Some(Dialog::Delete);
        }
        if pressed(Key::F5) {
            return Some(Action::Copy);
        }
        pressed(Key::F6).then_some(Action::Move)
    }

    fn dialogs(&mut self, ctx: &egui::Context) -> Option<Action> {
        let mut dialog = self.dialog.take()?;
        let mut action = None;
        let shown = egui::Modal::new(egui::Id::unique("file dialog")).show(ctx, |ui| {
            ui.set_width(360.0);
            let (title, button) = match &dialog {
                Dialog::Rename(..) => ("Rename", "Rename"),
                Dialog::NewFolder(_) => ("New folder", "Create"),
                Dialog::NewFile(_) => ("New file", "Create"),
                Dialog::Mode(..) => ("Rights", "Change"),
                Dialog::Delete => ("Delete?", "Delete"),
            };
            ui.heading(title);
            ui.add_space(6.0);
            let mut fine = true;
            let mut enter = false;
            match &mut dialog {
                Dialog::Rename(_, name) | Dialog::NewFolder(name) | Dialog::NewFile(name) => {
                    let response = field::show(
                        ui,
                        egui::TextEdit::singleline(name).desired_width(f32::INFINITY),
                    );
                    enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) && !enter {
                        response.request_focus();
                    }
                    fine = shell_core::files::is_name(name);
                }
                Dialog::Mode(_, text) => {
                    fine = mode_editor(ui, text);
                }
                Dialog::Delete => {
                    let chosen = self.chosen();
                    match &chosen[..] {
                        [one] if one.folder && !one.link => {
                            ui.label(format!("The folder {} and everything in it.", one.name))
                        }
                        [one] => ui.label(&one.name),
                        all => ui.label(format!(
                            "{} items, with everything in the folders.",
                            all.len()
                        )),
                    };
                    ui.label("This can't be undone.");
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let done =
                    ui.add_enabled(fine, egui::Button::new(button)).clicked() || enter && fine;
                (done, ui.button("Cancel").clicked())
            })
            .inner
        });
        let (done, cancel) = shown.inner;
        if done {
            let folder = self.folder.clone();
            match dialog {
                Dialog::Rename(old, new) => {
                    if old != new {
                        self.anchor = Some(new.clone());
                        self.selected = BTreeSet::from([new.clone()]);
                        self.change(move |files| {
                            files.rename(&join(&folder, &old), &join(&folder, &new))
                        });
                    }
                }
                Dialog::NewFolder(name) => {
                    self.anchor = Some(name.clone());
                    self.selected = BTreeSet::from([name.clone()]);
                    self.change(move |files| files.make_folder(&join(&folder, &name)));
                }
                Dialog::NewFile(name) => {
                    self.anchor = Some(name.clone());
                    self.change(move |files| {
                        let path = join(&folder, &name);
                        if files.look(&path).is_ok() {
                            return Err(shell_core::files::exists());
                        }
                        files.write(&path, 0, &mut &[][..])
                    });
                }
                Dialog::Mode(names, text) => {
                    if let Ok(mode) = u32::from_str_radix(&text, 8) {
                        self.change(move |files| {
                            names
                                .iter()
                                .try_for_each(|name| files.set_mode(&join(&folder, name), mode))
                        });
                    }
                }
                Dialog::Delete => action = Some(Action::Delete),
            }
        } else if !cancel && !shown.should_close() {
            self.dialog = Some(dialog);
        }
        action
    }
}

/// What of a folder can be seen.
fn shown<'a>(
    entries: &'a [Entry],
    filter: &str,
    hidden: bool,
) -> impl Iterator<Item = &'a Entry> + use<'a> {
    let filter = filter.to_lowercase();
    entries.iter().filter(move |entry| {
        (hidden || !entry.name.starts_with('.'))
            && (filter.is_empty() || entry.name.to_lowercase().contains(&filter))
    })
}

fn work(link: &Link, files: &mut Option<Box<dyn Files>>, job: Job) -> Listed {
    let mut run = |job: &mut dyn FnMut(&mut dyn Files) -> io::Result<()>| -> io::Result<()> {
        if files.is_none() {
            *files = Some(link.files()?);
        }
        let result = job(files.as_mut().expect("it was opened").as_mut());
        // The next one connects again.
        if let Err(error) = &result
            && matches!(
                error.kind(),
                io::ErrorKind::NotConnected
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
            )
        {
            *files = None;
        }
        result
    };
    let failed = |error: io::Error| error.to_string();
    let folder = match job {
        Job::Go(folder) => folder,
        Job::Change(work, folder) => {
            let mut work = Some(work);
            run(&mut |files| work.take().map_or(Ok(()), |work| work(files))).map_err(failed)?;
            folder
        }
    };
    let mut listed = (String::new(), Vec::new());
    let mut list = |files: &mut dyn Files| {
        let full = files.full(&folder)?;
        listed = (full.clone(), files.list(&full)?);
        Ok(())
    };
    // Once more, if the connection was lost since the last time.
    if let Err(error) = run(&mut list) {
        if error.kind() != io::ErrorKind::NotConnected {
            return Err(failed(error));
        }
        run(&mut list).map_err(failed)?;
    }
    Ok(listed)
}

fn icon(painter: &egui::Painter, center: egui::Pos2, entry: &Entry, weak: Color32) {
    if entry.folder {
        let color = Color32::from_rgb(0xff, 0x9f, 0x1c);
        let body = Rect::from_center_size(center + vec2(0.0, 1.0), vec2(14.0, 9.0));
        let tab = Rect::from_min_size(body.min - vec2(0.0, 2.0), vec2(6.0, 4.0));
        painter.rect_filled(tab, 1.0, color);
        painter.rect_filled(body, 1.5, color);
    } else {
        let page = Rect::from_center_size(center, vec2(9.0, 12.0));
        let stroke = egui::Stroke::new(1.0, weak);
        painter.rect_stroke(page, 1.0, stroke, egui::StrokeKind::Inside);
        for y in [-2.0, 0.5, 3.0] {
            painter.hline(page.min.x + 2.0..=page.max.x - 2.0, center.y + y, stroke);
        }
    }
    if entry.link {
        painter.text(
            center + vec2(6.0, 4.0),
            Align2::CENTER_CENTER,
            "→",
            FontId::monospace(10.0),
            weak,
        );
    }
}

/// Boxes for the rights, and the number for them. Returns whether it is one.
fn mode_editor(ui: &mut Ui, text: &mut String) -> bool {
    let number = u32::from_str_radix(text, 8)
        .ok()
        .filter(|mode| *mode <= 0o7777);
    let mut mode = number.unwrap_or(0);
    egui::Grid::new("rights").show(ui, |ui| {
        for title in ["", "Read", "Write", "Run"] {
            ui.weak(title);
        }
        ui.end_row();
        for (who, shift) in [("Owner", 6), ("Group", 3), ("Others", 0)] {
            ui.label(who);
            for bit in [4, 2, 1] {
                let mut on = mode & bit << shift != 0;
                if ui.checkbox(&mut on, "").changed() {
                    mode ^= bit << shift;
                    *text = format!("{mode:03o}");
                }
            }
            ui.end_row();
        }
    });
    ui.horizontal(|ui| {
        ui.label("Number");
        field::show(ui, egui::TextEdit::singleline(text).desired_width(60.0));
    });
    number.is_some()
}

pub fn file_size(bytes: u64) -> String {
    let units = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1023.95 && unit < units.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", units[unit])
}

/// Arrows are only in the font for code.
fn sign(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).monospace())
}

fn time_text(seconds: i64) -> String {
    let time = jiff::Timestamp::from_second(seconds).ok();
    let time = time.map(|time| time.to_zoned_datetime(jiff::tz::TimeZone::system()));
    time.map(|time| time.strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn mode_text(mode: u32) -> String {
    let letters = "rwxrwxrwx".chars().enumerate();
    letters
        .map(|(index, c)| if mode & 0o400 >> index == 0 { '-' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_values() {
        assert_eq!(file_size(1023), "1023 B");
        assert_eq!(file_size(1536), "1.5 KB");
        assert_eq!(file_size(1_048_575), "1.0 MB");
        assert_eq!(mode_text(0o754), "rwxr-xr--");
        assert_eq!(time_text(1_700_000_000).len(), 16);
    }
}
