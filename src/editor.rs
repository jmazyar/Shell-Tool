//! Edits a text file, wherever it is, without a copy on the disk. For files of
//! known kinds it suggests what could come next, and shows mistakes.

use crate::field;
use crate::library::Filling;
use crate::task::Task;
use eframe::egui;
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{Color32, FontId, Key, Modifiers, TextFormat, Ui};
use shell_core::assist::{self, FileKind, Problem};
use shell_core::commands::RECIPES;
use shell_core::encoding::Encoding;
use shell_core::files::{Entry, join, name_of, write_safely};
use shell_core::link::Link;
use shell_core::root;
use shell_core::transfer::read_file;
use std::io;
use std::sync::Arc;

const MOST: u64 = 2 * 1024 * 1024;

/// A folder that a new file can be saved in.
#[derive(Clone)]
pub struct Place {
    pub title: String,
    pub link: Arc<Link>,
    pub folder: String,
}

#[derive(Default)]
struct SaveAs {
    place: usize,
    name: String,
    /// The user wants to replace what is there.
    replace: bool,
    error: Option<String>,
    /// Finds out what is at a path of a computer already.
    look: Option<(Arc<Link>, String, Task<Option<Entry>>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tried {
    Open,
    Save,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Insert,
    Commands,
}

pub struct Editor {
    link: Option<Arc<Link>>,
    pub path: String,
    /// What is known about the file since it was read or saved.
    entry: Option<Entry>,
    text: String,
    saved: String,
    windows_breaks: bool,
    encoding: Encoding,
    /// That of the file, which can be another one until it is saved.
    saved_encoding: Encoding,
    pub kind: FileKind,
    problems: Vec<Problem>,
    checked: Option<(FileKind, String)>,
    /// The colors of the text, and what they depend on.
    colored: Option<((FileKind, u32, bool, Color32), LayoutJob)>,
    loading: Option<Task<(Entry, Vec<u8>)>>,
    saving: Option<(Task<Entry>, String, Encoding)>,
    error: Option<String>,
    /// What the user had no right for.
    denied: Option<Tried>,
    /// Read and write with `sudo`.
    root: bool,
    save_as: Option<SaveAs>,
    /// The file was changed by someone else.
    conflict: bool,
    side: Side,
    show_side: bool,
    search: String,
    filling: Option<Filling>,
    /// In bytes.
    cursor: usize,
    wanted_cursor: Option<usize>,
    popup: bool,
    chosen: usize,
    find: Option<(String, String)>,
    focus: bool,
}

#[derive(Default)]
pub struct Wanted {
    /// A command for the terminal, and whether to run it.
    pub command: Option<(String, bool)>,
    /// A file was saved, and folders that show it are out of date.
    pub saved: bool,
}

impl Editor {
    fn empty() -> Self {
        Self {
            link: None,
            path: String::new(),
            entry: None,
            text: String::new(),
            saved: String::new(),
            windows_breaks: false,
            encoding: Encoding::Utf8,
            saved_encoding: Encoding::Utf8,
            kind: FileKind::Text,
            problems: Vec::new(),
            checked: None,
            colored: None,
            loading: None,
            saving: None,
            error: None,
            denied: None,
            root: false,
            save_as: None,
            conflict: false,
            side: Side::Insert,
            show_side: true,
            search: String::new(),
            filling: None,
            cursor: 0,
            wanted_cursor: None,
            popup: false,
            chosen: 0,
            find: None,
            focus: true,
        }
    }

    /// A text that is not saved yet, with a name for it.
    pub fn new(name: &str, text: String) -> Self {
        Self {
            path: name.to_owned(),
            kind: FileKind::of(name, &text),
            text,
            ..Self::empty()
        }
    }

    pub fn open(link: Arc<Link>, path: String) -> Self {
        let mut editor = Self {
            link: Some(link),
            path,
            ..Self::empty()
        };
        editor.load();
        editor
    }

    fn load(&mut self) {
        let (Some(link), path) = (self.link.clone(), self.path.clone()) else {
            return;
        };
        self.error = None;
        self.denied = None;
        self.conflict = false;
        let as_root = self.root;
        let task = Task::start(move |_| {
            if as_root {
                root::read(&link, &path, MOST)
            } else {
                read_file(link.files()?.as_mut(), &path, MOST)
            }
        });
        match task {
            Ok(task) => self.loading = Some(task),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub fn title(&self) -> String {
        let mark = if self.unsaved() { "● " } else { "" };
        format!("{mark}{}", name_of(&self.path))
    }

    pub fn unsaved(&self) -> bool {
        self.text != self.saved || self.encoding != self.saved_encoding
    }

    pub fn is(&self, link: &Arc<Link>, path: &str) -> bool {
        self.path == path && self.link.as_ref().is_some_and(|own| Arc::ptr_eq(own, link))
    }

    pub fn link(&self) -> Option<&Arc<Link>> {
        self.link.as_ref()
    }

    fn take_loaded(&mut self) {
        let Some(result) = self.loading.as_ref().and_then(Task::take) else {
            return;
        };
        self.loading = None;
        let read = result.and_then(|(entry, bytes)| {
            let read = Encoding::read(&bytes).ok_or_else(|| {
                io::Error::other(
                    "This is not a text, but something like a program, a picture, or an archive. \
                     It can't be edited here.",
                )
            })?;
            Ok((entry, read))
        });
        match read {
            Ok((entry, (text, encoding))) => {
                self.encoding = encoding;
                self.saved_encoding = encoding;
                // Only when all of them are like this, they can be written again.
                let breaks = text.matches('\n').count();
                self.windows_breaks = breaks > 0 && text.matches("\r\n").count() == breaks;
                self.text = if self.windows_breaks {
                    text.replace("\r\n", "\n")
                } else {
                    text
                };
                self.saved.clone_from(&self.text);
                self.kind = FileKind::of(&self.path, &self.text);
                self.entry = Some(entry);
            }
            Err(error) => self.fail(&error, Tried::Open),
        }
    }

    fn fail(&mut self, error: &io::Error, tried: Tried) {
        let text = error.to_string();
        let denied = error.kind() == io::ErrorKind::PermissionDenied
            || text.to_lowercase().contains("permission denied");
        let has_sudo = self.link.as_ref().is_some_and(|link| link.has_shell());
        self.denied = (denied && !self.root && has_sudo).then_some(tried);
        self.error = Some(text);
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        let text = if self.windows_breaks {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        };
        self.encoding.write(&text).map_err(|letter| {
            format!(
                "A file in {} can't have the letter {letter}. Choose \"Save as UTF-8\" at the \
                 bottom, or remove it.",
                self.encoding.title()
            )
        })
    }

    pub fn save(&mut self, over: bool) {
        if self.saving.is_some() || self.loading.is_some() {
            return;
        }
        let Some(link) = self.link.clone() else {
            self.save_as = Some(SaveAs {
                name: self.path.clone(),
                ..SaveAs::default()
            });
            return;
        };
        self.error = None;
        self.denied = None;
        self.conflict = false;
        let bytes = match self.bytes() {
            Ok(bytes) => bytes,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let (path, before) = (self.path.clone(), self.entry.clone());
        let as_root = self.root;
        let task = Task::start(move |_| {
            if as_root {
                return root::write(&link, &path, &bytes, before.as_ref().filter(|_| !over));
            }
            let mut files = link.files()?;
            // Such as a link in `/etc`: the file that it leads to is changed.
            let mut mode = None;
            if let Some(before) = &before {
                let now = files.look(&path)?;
                if !over && (now.size, now.modified) != (before.size, before.modified) {
                    return Err(io::ErrorKind::ResourceBusy.into());
                }
                mode = now.mode;
            }
            write_file(files.as_mut(), &path, mode, &bytes)?;
            files.look(&path)
        });
        match task {
            Ok(task) => self.saving = Some((task, self.text.clone(), self.encoding)),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn take_saved(&mut self) -> bool {
        let Some(result) = self.saving.as_ref().and_then(|(task, ..)| task.take()) else {
            return false;
        };
        let (_, text, encoding) = self.saving.take().expect("it was there");
        match result {
            Ok(entry) => {
                self.entry = Some(entry);
                self.saved = text;
                self.saved_encoding = encoding;
                return true;
            }
            Err(error) if error.kind() == io::ErrorKind::ResourceBusy => self.conflict = true,
            Err(error) => self.fail(&error, Tried::Save),
        }
        false
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        size: f32,
        keys: bool,
        places: &[Place],
        terminal: bool,
    ) -> Wanted {
        self.take_loaded();
        // The text may be another one now.
        self.cursor = self.text.floor_char_boundary(self.cursor);
        let mut wanted = Wanted {
            saved: self.take_saved(),
            ..Wanted::default()
        };
        if self.loading.is_some() || self.saving.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        if self
            .checked
            .as_ref()
            .is_none_or(|(kind, text)| *kind != self.kind || *text != self.text)
        {
            self.problems = assist::check(self.kind, &self.text);
            self.checked = Some((self.kind, self.text.clone()));
        }
        if keys {
            let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
            if pressed(Modifiers::COMMAND, Key::S) {
                self.save(false);
            }
            if pressed(Modifiers::COMMAND, Key::F) {
                self.find.get_or_insert_default();
            }
        }
        egui::Panel::top(ui.unique_id().with("bar")).show(ui, |ui| self.bar(ui));
        if self.find.is_some() {
            egui::Panel::top(ui.unique_id().with("find")).show(ui, |ui| self.find_bar(ui));
        }
        egui::Panel::bottom(ui.unique_id().with("status")).show(ui, |ui| self.status(ui));
        if self.show_side && self.kind != FileKind::Text {
            egui::Panel::right(ui.unique_id().with("side"))
                .default_size(300.0)
                .size_range(200.0..=520.0)
                .show(ui, |ui| {
                    self.side(ui, terminal, &mut wanted);
                });
        }
        if self.loading.is_some() {
            ui.centered_and_justified(|ui| ui.spinner());
        } else if self.entry.is_some() || self.link.is_none() || self.unsaved() {
            self.edit(ui, size, keys);
        }
        self.dialogs(ui.ctx(), places);
        wanted
    }

    fn bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let ready = self.saving.is_none() && self.loading.is_none();
            let save = egui::Button::new("Save");
            if ui
                .add_enabled(ready && (self.unsaved() || self.link.is_none()), save)
                .on_hover_text("Ctrl+S")
                .clicked()
            {
                self.save(false);
            }
            if self.link.is_some()
                && ui
                    .add_enabled(ready && !self.unsaved(), egui::Button::new("Read again"))
                    .clicked()
            {
                self.load();
            }
            if ui.button("Copy all").clicked() {
                ui.ctx().copy_text(self.text.clone());
            }
            egui::ComboBox::from_id_salt("kind")
                .selected_text(self.kind.title())
                .show_ui(ui, |ui| {
                    for kind in FileKind::ALL {
                        ui.selectable_value(&mut self.kind, kind, kind.title());
                    }
                });
            if self.kind != FileKind::Text {
                ui.toggle_value(&mut self.show_side, "Help");
            }
            if self.saving.is_some() {
                ui.spinner();
            }
            let place = match &self.link {
                Some(link) if !link.is_local() => {
                    format!("{} — {}", link.profile.title(), self.path)
                }
                Some(_) => self.path.clone(),
                None => "Not saved yet".to_owned(),
            };
            let place = if self.root {
                format!("As root: {place}")
            } else {
                place
            };
            ui.add(egui::Label::new(egui::RichText::new(place).weak()).truncate());
        });
        let mut as_root = None;
        if let Some(error) = &self.error {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if let Some(tried) = self.denied {
                    let text = match tried {
                        Tried::Open => "Open as root",
                        Tried::Save => "Save as root",
                    };
                    as_root = ui
                        .button(text)
                        .on_hover_text("With sudo, for this file until its tab is closed")
                        .clicked()
                        .then_some(tried);
                }
            });
        }
        if let Some(tried) = as_root {
            self.root = true;
            match tried {
                Tried::Open => self.load(),
                Tried::Save => self.save(false),
            }
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        for problem in self.problems.iter().take(4) {
            let line = problem
                .line
                .map(|line| format!("Line {line}: "))
                .unwrap_or_default();
            let text = egui::RichText::new(format!("⚠ {line}{}", problem.text))
                .color(ui.visuals().warn_fg_color);
            let label = egui::Label::new(text)
                .sense(egui::Sense::click())
                .truncate();
            if ui
                .add(label)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
                && let Some(line) = problem.line
            {
                let start = self
                    .text
                    .split_inclusive('\n')
                    .take(line - 1)
                    .map(str::len)
                    .sum();
                self.wanted_cursor = Some(start);
            }
        }
        ui.horizontal(|ui| {
            let before = &self.text[..self.cursor.min(self.text.len())];
            let line = before.matches('\n').count() + 1;
            let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
            ui.weak(format!("Line {line}, column {column}"));
            if self.problems.is_empty() && !matches!(self.kind, FileKind::Text | FileKind::Shell) {
                ui.weak("No mistakes found");
            }
            if self.kind != FileKind::Text {
                ui.weak("Ctrl+Space suggests what fits here");
            }
            if self.encoding != Encoding::Utf8 {
                ui.weak(self.encoding.title());
                if ui
                    .small_button("Save as UTF-8")
                    .on_hover_text("Most programs expect it today, but some old ones do not")
                    .clicked()
                {
                    self.encoding = Encoding::Utf8;
                    self.save(false);
                }
            }
        });
    }

    fn side(&mut self, ui: &mut Ui, terminal: bool, wanted: &mut Wanted) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.side, Side::Insert, "Insert");
            ui.selectable_value(&mut self.side, Side::Commands, "Commands");
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.side {
            Side::Insert => self.recipes(ui),
            Side::Commands => {
                let list = assist::commands(self.kind, &self.path);
                if list.is_empty() || self.link.is_none() {
                    ui.weak("Save the file first. Then commands for it are shown here.");
                    return;
                }
                if !terminal {
                    ui.weak("There is no terminal on the computer of this file, so these can only be copied.");
                }
                for command in list {
                    ui.add_space(4.0);
                    ui.label(command.about);
                    ui.add(egui::Label::new(egui::RichText::new(&command.text).monospace().size(11.5).weak()).wrap());
                    ui.horizontal(|ui| {
                        let on = terminal && !self.unsaved();
                        let hint = "Save the file first";
                        if !command.careful && ui.add_enabled(on, egui::Button::new("Run").small()).on_disabled_hover_text(hint).clicked() {
                            wanted.command = Some((command.text.clone(), true));
                        }
                        if ui.add_enabled(on, egui::Button::new("Type in the terminal").small()).on_disabled_hover_text(hint).clicked() {
                            wanted.command = Some((command.text.clone(), false));
                        }
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(command.text.clone());
                        }
                    });
                }
            }
        });
    }

    fn recipes(&mut self, ui: &mut Ui) {
        field::show(
            ui,
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search")
                .desired_width(f32::INFINITY),
        );
        let search = self.search.to_lowercase();
        let mut insert = None;
        let mut any = false;
        for (index, recipe) in RECIPES.iter().enumerate() {
            let fits = recipe.title.to_lowercase().contains(&search)
                || recipe.about.to_lowercase().contains(&search);
            if recipe.kind != self.kind || !fits {
                continue;
            }
            any = true;
            ui.add_space(4.0);
            let open = self
                .filling
                .as_ref()
                .is_some_and(|filling| filling.index == index);
            if ui
                .selectable_label(open, recipe.title)
                .on_hover_text(recipe.text)
                .clicked()
            {
                self.filling = (!open).then(|| Filling::new(index, recipe.text));
            }
            ui.weak(recipe.about);
            if open && let Some(filling) = &mut self.filling {
                filling.show(ui);
                if ui.button("Insert at the cursor").clicked() {
                    insert = Some(filling.text());
                }
            }
        }
        if !any {
            ui.weak("Nothing found.");
        }
        if let Some(part) = insert {
            let cursor = self.cursor.min(self.text.len());
            let (text, cursor) = assist::insert(&self.text, cursor, &part);
            self.text = text;
            self.wanted_cursor = Some(cursor);
            self.filling = None;
        }
    }

    fn find_bar(&mut self, ui: &mut Ui) {
        let Some((find, replace)) = &mut self.find else {
            return;
        };
        let (mut next, mut all, mut close) = (false, false, false);
        ui.horizontal(|ui| {
            ui.label("Find");
            let response = field::show(ui, egui::TextEdit::singleline(find).desired_width(180.0));
            if find.is_empty() && ui.memory(|m| m.focused().is_none()) {
                response.request_focus();
            }
            next = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            next |= ui.button("Next").clicked();
            ui.label("Replace with");
            field::show(ui, egui::TextEdit::singleline(replace).desired_width(180.0));
            all = ui.button("Replace all").clicked();
            close = ui.button("Close").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        });
        if find.is_empty() {
            next = false;
            all = false;
        }
        if next {
            let from = self.cursor.min(self.text.len());
            let found = self.text[from..].find(find.as_str()).map(|at| from + at);
            if let Some(at) = found.or_else(|| self.text.find(find.as_str())) {
                self.wanted_cursor = Some(at + find.len());
            }
        }
        if all {
            self.text = self.text.replace(find.as_str(), replace);
            self.cursor = self.text.floor_char_boundary(self.cursor);
        }
        if close {
            self.find = None;
            self.focus = true;
        }
    }

    fn edit(&mut self, ui: &mut Ui, size: f32, keys: bool) {
        let id = ui.unique_id().with("text");
        let font = FontId::monospace(size);
        let focused = keys && ui.memory(|m| m.has_focus(id));
        let cursor = self.cursor.min(self.text.len());
        let (range, words) = if focused {
            assist::suggest(self.kind, &self.text, cursor)
        } else {
            (0..0, Vec::new())
        };
        let mut insert = None;
        if focused {
            let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
            if pressed(Modifiers::CTRL, Key::Space) {
                self.popup = true;
                self.chosen = 0;
            }
            if self.popup && !words.is_empty() {
                let last = words.len() - 1;
                self.chosen = self.chosen.min(last);
                if pressed(Modifiers::NONE, Key::ArrowDown) {
                    self.chosen = if self.chosen == last {
                        0
                    } else {
                        self.chosen + 1
                    };
                }
                if pressed(Modifiers::NONE, Key::ArrowUp) {
                    self.chosen = self.chosen.checked_sub(1).unwrap_or(last);
                }
                if pressed(Modifiers::NONE, Key::Tab) || pressed(Modifiers::NONE, Key::Enter) {
                    insert = Some(words[self.chosen].text);
                }
                if pressed(Modifiers::NONE, Key::Escape) {
                    self.popup = false;
                }
            }
            if insert.is_none() && self.kind != FileKind::Text && pressed(Modifiers::NONE, Key::Tab)
            {
                // Spaces, which most of these files need.
                ui.input_mut(|i| {
                    i.events
                        .push(egui::Event::Text(self.kind.indent().to_owned()))
                });
            }
        }
        // The dark or light colors of code.
        let dark = ui.visuals().dark_mode;
        let kind = self.kind;
        let text_color = ui.visuals().text_color();
        let colored = &mut self.colored;
        let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, _wrap: f32| {
            let text = buffer.as_str();
            let now = (kind, size.to_bits(), dark, text_color);
            let known = colored
                .as_ref()
                .filter(|(before, job)| *before == now && job.text == text);
            let job = match known {
                Some((_, job)) => job.clone(),
                None => {
                    let job = highlight(text, kind, &font, dark, text_color);
                    *colored = Some((now, job.clone()));
                    job
                }
            };
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let length = self.text.len();
        let problems: Vec<_> = self
            .problems
            .iter()
            .filter_map(|problem| problem.line)
            .collect();
        let output = egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let lines = self.text.matches('\n').count() + 1;
                let digits = lines.to_string().len().max(3) as f32;
                let gutter = digits * size * 0.62 + 14.0;
                let (numbers, _) =
                    ui.allocate_exact_size(egui::vec2(gutter, 1.0), egui::Sense::hover());
                let edit = egui::TextEdit::multiline(&mut self.text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::symmetric(6, 4))
                    .desired_width(ui.available_width())
                    .min_size(ui.available_size())
                    .lock_focus(true)
                    .layouter(&mut layouter);
                let output = field::show_all(ui, edit);
                // The numbers of the lines that can be seen.
                let clip = ui.clip_rect();
                let small = FontId::monospace(size * 0.85);
                for (index, row) in output.galley.rows.iter().enumerate() {
                    let y = output.galley_pos.y + row.pos.y + row.size.y / 2.0;
                    if y < clip.min.y - 20.0 || y > clip.max.y + 20.0 {
                        continue;
                    }
                    let wrong = problems.contains(&(index + 1));
                    let color = if wrong {
                        ui.visuals().warn_fg_color
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    let at = egui::pos2(numbers.max.x - 6.0, y);
                    ui.painter().text(
                        at,
                        egui::Align2::RIGHT_CENTER,
                        index + 1,
                        small.clone(),
                        color,
                    );
                }
                output
            })
            .inner
        });
        let mut output = output.inner;
        let response = &output.response.response;
        if self.focus && keys {
            response.request_focus();
            self.focus = false;
        }
        let to_byte = |text: &str, index: usize| {
            text.char_indices()
                .nth(index)
                .map_or(text.len(), |(at, _)| at)
        };
        if response.secondary_clicked() {
            // The menu would be behind the suggestions.
            self.popup = false;
        }
        if let Some(range) = output.state.cursor.char_range() {
            self.cursor = to_byte(&self.text, range.primary.index.into());
        }
        let typed = self.text.len() == length + 1 && response.changed();
        if typed {
            let c = self.text[..self.cursor].chars().next_back();
            if c == Some('\n') && kind != FileKind::Text {
                self.indent();
            }
            // Suggestions come by themselves while a word is typed.
            self.popup = c.is_some_and(|c| c.is_alphanumeric());
            self.chosen = 0;
        } else if response.changed() || response.clicked() {
            self.popup &= response.changed();
        }
        if let Some(word) = insert {
            let range = range.start.min(self.text.len())..range.end.min(self.text.len());
            let start = range.start;
            // A key gets a space for its value.
            let space = if word.ends_with(':') || word.ends_with('=') && kind == FileKind::Terraform
            {
                " "
            } else {
                ""
            };
            self.text.replace_range(range, &format!("{word}{space}"));
            let inside = assist::cursor_in(word);
            let end = if inside == word.len() {
                inside + space.len()
            } else {
                inside
            };
            self.wanted_cursor = Some(start + end);
            self.popup = false;
        }
        if let Some(cursor) = self.wanted_cursor.take() {
            let cursor = cursor.min(self.text.len());
            self.cursor = cursor;
            let index = self.text[..cursor].chars().count();
            output
                .state
                .cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(index))));
            output.state.clone().store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
            let place = output.galley.pos_from_cursor(CCursor::new(index));
            ui.scroll_to_rect(
                place.translate(output.galley_pos.to_vec2()),
                Some(egui::Align::Center),
            );
            ui.ctx().request_repaint();
        } else if self.popup && focused && !words.is_empty() && insert.is_none() {
            let index = self.text[..self.cursor.min(self.text.len())]
                .chars()
                .count();
            let place = output.galley.pos_from_cursor(CCursor::new(index));
            let at = output.galley_pos + place.left_bottom().to_vec2() + egui::vec2(0.0, 3.0);
            self.suggestions(ui, at, &words);
        }
    }

    /// A new line starts where the one before did, and further in after what
    /// opens something.
    fn indent(&mut self) {
        let before = &self.text[..self.cursor - 1];
        let line = before.rsplit('\n').next().unwrap_or_default();
        let mut indent: String = line
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .collect();
        let end = line.trim_end();
        if end.ends_with(['{', '[', '(']) || self.kind.is_yaml() && end.ends_with(':') {
            // The key of a list is further in, because of its dash.
            if self.kind.is_yaml() && line.trim_start().starts_with("- ") {
                indent.push_str("  ");
            }
            indent.push_str(self.kind.indent());
        } else if self.kind.is_yaml() && line.trim_start().starts_with("- ") && end.contains(": ") {
            indent.push_str("  ");
        }
        if !indent.is_empty() {
            self.text.insert_str(self.cursor, &indent);
            self.wanted_cursor = Some(self.cursor + indent.len());
        }
    }

    fn suggestions(&mut self, ui: &Ui, at: egui::Pos2, words: &[&assist::Word]) {
        let area = egui::Area::new(egui::Id::unique("suggestions"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .constrain(true);
        area.show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(210.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (index, word) in words.iter().enumerate() {
                            let chosen = index == self.chosen;
                            let color = if chosen {
                                ui.visuals().selection.stroke.color
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            let mut job = LayoutJob::default();
                            let own = if chosen {
                                color
                            } else {
                                ui.visuals().text_color()
                            };
                            job.append(
                                word.text,
                                0.0,
                                TextFormat::simple(FontId::monospace(12.5), own),
                            );
                            job.append(
                                word.about,
                                14.0,
                                TextFormat::simple(FontId::proportional(12.0), color),
                            );
                            let label = ui.selectable_label(chosen, job);
                            if chosen
                                && ui.input(|i| {
                                    i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowUp)
                                })
                            {
                                label.scroll_to_me(None);
                            }
                        }
                    });
                ui.weak(egui::RichText::new("Tab takes it over, Esc closes").size(10.5));
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context, places: &[Place]) {
        if self.conflict {
            let shown = egui::Modal::new(egui::Id::unique("changed file")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading("The file has changed");
                ui.label("Something else changed this file since it was opened.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let over = ui.button("Save anyway").clicked();
                    let read = ui
                        .button("Read it again")
                        .on_hover_text("Your changes are lost")
                        .clicked();
                    (over, read, ui.button("Cancel").clicked())
                })
                .inner
            });
            let (over, read, cancel) = shown.inner;
            if over {
                self.save(true);
            } else if read {
                self.load();
            } else if cancel || shown.should_close() {
                self.conflict = false;
            }
        }
        let Some(mut save_as) = self.save_as.take() else {
            return;
        };
        if let Some((link, path, task)) = save_as.look.take() {
            match task.take() {
                None => save_as.look = Some((link, path, task)),
                Some(Err(error)) => save_as.error = Some(error.to_string()),
                Some(Ok(Some(_))) if !save_as.replace => {
                    save_as.error = Some("There is a file with this name already.".to_owned());
                    save_as.replace = true;
                }
                Some(Ok(entry)) => {
                    self.link = Some(link);
                    self.path = path;
                    self.entry = entry;
                    self.save(true);
                    return;
                }
            }
        }
        let shown = egui::Modal::new(egui::Id::unique("save as")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Save");
            if places.is_empty() {
                ui.label("Open the files of a computer first: the file is saved in a folder that is shown there.");
                return (false, ui.button("OK").clicked());
            }
            save_as.place = save_as.place.min(places.len() - 1);
            egui::Grid::new("save").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("Folder");
                let place = save_as.place;
                egui::ComboBox::from_id_salt("place").width(340.0).selected_text(&places[save_as.place].title).show_ui(ui, |ui| {
                    for (index, place) in places.iter().enumerate() {
                        ui.selectable_value(&mut save_as.place, index, &place.title);
                    }
                });
                ui.end_row();
                ui.label("Name");
                let response = field::show(ui, egui::TextEdit::singleline(&mut save_as.name).desired_width(340.0));
                if response.changed() || save_as.place != place {
                    save_as.error = None;
                    save_as.replace = false;
                    save_as.look = None;
                }
                ui.end_row();
            });
            if let Some(error) = &save_as.error {
                ui.colored_label(ui.visuals().warn_fg_color, error);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if save_as.look.is_some() {
                    ui.spinner();
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                }
                let fine = shell_core::files::is_name(&save_as.name) && save_as.look.is_none();
                let text = if save_as.replace { "Replace" } else { "Save" };
                (ui.add_enabled(fine, egui::Button::new(text)).clicked(), ui.button("Cancel").clicked())
            })
            .inner
        });
        let (save, cancel) = shown.inner;
        if save {
            let place = &places[save_as.place];
            let path = join(&place.folder, &save_as.name);
            // What is shown in the pane may be old, so the computer is asked.
            // Not here, because it may have to connect first.
            let (link, to) = (Arc::clone(&place.link), path.clone());
            match Task::start(move |_| Ok(link.files()?.look(&to).ok())) {
                Ok(task) => save_as.look = Some((Arc::clone(&place.link), path, task)),
                Err(error) => save_as.error = Some(error.to_string()),
            }
        }
        if !cancel && !shown.should_close() {
            self.save_as = Some(save_as);
        }
    }
}

/// Writes the file beside the old one first. Where the folder is not writable,
/// but the file is, it is written directly.
fn write_file(
    files: &mut dyn shell_core::files::Files,
    path: &str,
    mode: Option<u32>,
    bytes: &[u8],
) -> io::Result<()> {
    let size = bytes.len() as u64;
    // A link must stay one, so what it leads to is written.
    let folder = shell_core::files::parent(path);
    let list = files.list(&folder).unwrap_or_default();
    let is_link = list
        .iter()
        .any(|entry| entry.link && entry.name == name_of(path));
    if is_link {
        return files.write(path, size, &mut &bytes[..]);
    }
    match write_safely(files, path, size, mode, &mut &bytes[..]) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            files.write(path, size, &mut &bytes[..])
        }
        result => result,
    }
}

/// Colors for comments, texts, keys, and numbers.
fn highlight(text: &str, kind: FileKind, font: &FontId, dark: bool, plain: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let format = |color| TextFormat::simple(font.clone(), color);
    // Large files are shown at once, without colors.
    if kind == FileKind::Text || text.len() > 300_000 {
        job.append(text, 0.0, format(plain));
        return job;
    }
    let pick = |dark_color: u32, light_color: u32| {
        let hex = if dark { dark_color } else { light_color };
        Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    };
    let comment = pick(0x7f8794, 0x7a828e);
    let string = pick(0x9bd17f, 0x2f7d1f);
    let key = pick(0x74b6f5, 0x1b62b3);
    let number = pick(0xe0b060, 0x9a5b00);
    for line in text.split_inclusive('\n') {
        let bare = line.trim_start();
        let start = line.len() - bare.len();
        // The name at the start of the line: a key or an instruction.
        let name = bare.trim_start_matches("- ");
        let name_start = start + bare.len() - name.len();
        let name_end = match kind {
            _ if kind.is_yaml() => name
                .find(": ")
                .or_else(|| name.trim_end().strip_suffix(':').map(str::len))
                .map(|at| at + 1),
            FileKind::Systemd => name.find('='),
            FileKind::Json => None,
            _ => name.find(|c: char| c.is_whitespace() || matches!(c, '{' | '=' | ';' | '(')),
        };
        let name_end = name_end.map_or(name_start, |at| name_start + at);
        if bare.starts_with('#') && kind.comment().is_some() {
            job.append(line, 0.0, format(comment));
            continue;
        }
        job.append(&line[..name_start], 0.0, format(plain));
        job.append(&line[name_start..name_end], 0.0, format(key));
        let mut rest = &line[name_end..];
        while let Some(c) = rest.chars().next() {
            let before_space = line[..line.len() - rest.len()].ends_with(char::is_whitespace);
            let (length, color) = match c {
                '#' if before_space && kind.comment().is_some() => (rest.len(), comment),
                '"' | '\'' => {
                    let mut escaped = false;
                    let end = rest[1..].char_indices().find(|(_, own)| {
                        let is_end = *own == c && !escaped;
                        escaped = *own == '\\' && !escaped;
                        is_end
                    });
                    let length = end.map_or(rest.len(), |(at, _)| at + 2);
                    let is_key =
                        kind == FileKind::Json && rest[length..].trim_start().starts_with(':');
                    (length, if is_key { key } else { string })
                }
                c if c.is_ascii_digit() => {
                    let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '.');
                    (end.unwrap_or(rest.len()), number)
                }
                c if c.is_alphanumeric() || c == '_' => {
                    let end =
                        rest.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'));
                    let length = end.unwrap_or(rest.len());
                    let word = matches!(&rest[..length], "true" | "false" | "null");
                    (length, if word { number } else { plain })
                }
                c => (c.len_utf8(), plain),
            };
            job.append(&rest[..length], 0.0, format(color));
            rest = &rest[length..];
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_keep_the_text() {
        let text = "# c\nkey: \"a # b\" # c\n  - x: 12 'ü' \"open\n\n{\"a\": \"\\\"\"}";
        for kind in FileKind::ALL {
            let job = highlight(text, kind, &FontId::monospace(12.0), true, Color32::WHITE);
            assert_eq!(job.text, text);
        }
    }

    #[test]
    fn indents_new_lines() {
        let after = |kind, text: &str| {
            let mut editor = Editor::new("x", format!("{text}\n"));
            editor.kind = kind;
            editor.cursor = editor.text.len();
            editor.indent();
            editor.text[text.len() + 1..].to_owned()
        };
        assert_eq!(after(FileKind::Compose, "services:"), "  ");
        assert_eq!(after(FileKind::Compose, "  image: x"), "  ");
        assert_eq!(after(FileKind::Kubernetes, "  - name: x"), "    ");
        assert_eq!(after(FileKind::Kubernetes, "  - env:"), "      ");
        assert_eq!(after(FileKind::Terraform, "a {"), "  ");
    }
}
