//! The list of commands beside the terminals.

use crate::field;
use eframe::egui;
use egui::{RichText, Ui};
use shell_core::commands::{Blank, COMMANDS, blanks, fill};
use shell_core::profile::Snippet;

/// A text with values that the user fills in.
pub struct Filling {
    pub index: usize,
    source: String,
    blanks: Vec<Blank>,
}

impl Filling {
    pub fn new(index: usize, text: &str) -> Self {
        Self {
            index,
            source: text.to_owned(),
            blanks: blanks(text),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        for blank in &mut self.blanks {
            ui.horizontal(|ui| {
                ui.label(&blank.name);
                let edit = egui::TextEdit::singleline(&mut blank.value)
                    .desired_width(ui.available_width() - 8.0);
                field::show(ui, edit);
            });
        }
    }

    pub fn is_complete(&self) -> bool {
        self.blanks
            .iter()
            .all(|blank| !blank.value.trim().is_empty())
    }

    pub fn text(&self) -> String {
        fill(&self.source, &self.blanks)
    }
}

#[derive(Default)]
pub struct Library {
    search: String,
    filling: Option<Filling>,
    /// A command of the user that is being written.
    own: Option<Snippet>,
}

#[derive(Default)]
pub struct Wanted {
    /// A command for the terminal, and whether to run it.
    pub command: Option<(String, bool)>,
    /// The commands of the user have changed.
    pub changed: bool,
}

/// One line of the list.
struct Line<'a> {
    index: usize,
    text: &'a str,
    about: &'a str,
    careful: bool,
    own: bool,
}

impl Library {
    /// Shows a group of commands.
    pub fn look_for(&mut self, group: &str) {
        group.clone_into(&mut self.search);
        self.filling = None;
    }

    pub fn show(&mut self, ui: &mut Ui, own: &mut Vec<Snippet>, terminal: bool) -> Wanted {
        let mut wanted = Wanted::default();
        let search = egui::TextEdit::singleline(&mut self.search)
            .hint_text("Search commands")
            .desired_width(f32::INFINITY);
        field::show(ui, search);
        ui.add_space(4.0);
        let words: Vec<_> = self
            .search
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let search = self.search.trim();
        let mut groups = COMMANDS.iter().map(|command| command.group);
        let only = groups.find(|group| group.eq_ignore_ascii_case(search));
        let fits = |group: &str, text: &str, about: &str| {
            // The name of a group means that one, not what has the same words.
            if let Some(only) = only {
                return only == group;
            }
            if words.is_empty() {
                return true;
            }
            let all = format!("{group} {text} {about}").to_lowercase();
            words.iter().all(|word| all.contains(word))
        };
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("commands")
            .show(ui, |ui| {
                let mut removed = None;
                let open = (!words.is_empty()).then_some(true);
                let mine = own
                    .iter()
                    .any(|snippet| fits("my commands", &snippet.text, &snippet.about));
                let header = egui::CollapsingHeader::new("My commands").open(open);
                // Out of the way while something else is looked for.
                let shown = mine || words.is_empty() || self.own.is_some();
                shown.then(|| {
                    header.show(ui, |ui| {
                        for (index, snippet) in own.iter().enumerate() {
                            if fits("my commands", &snippet.text, &snippet.about) {
                                let line = Line {
                                    index: 100_000 + index,
                                    text: &snippet.text,
                                    about: &snippet.about,
                                    careful: false,
                                    own: true,
                                };
                                if self.line(ui, &line, terminal, &mut wanted) {
                                    removed = Some(index);
                                }
                            }
                        }
                        self.write_own(ui, own, &mut wanted);
                    })
                });
                if let Some(index) = removed {
                    own.remove(index);
                    self.filling = None;
                    wanted.changed = true;
                }
                let mut start = 0;
                while start < COMMANDS.len() {
                    let group = COMMANDS[start].group;
                    let end = COMMANDS[start..]
                        .iter()
                        .position(|c| c.group != group)
                        .map_or(COMMANDS.len(), |n| start + n);
                    let shown: Vec<_> = (start..end)
                        .filter(|i| fits(group, COMMANDS[*i].text, COMMANDS[*i].about))
                        .collect();
                    start = end;
                    if shown.is_empty() {
                        continue;
                    }
                    egui::CollapsingHeader::new(group)
                        .open(open)
                        .show(ui, |ui| {
                            for index in shown {
                                let command = &COMMANDS[index];
                                let line = Line {
                                    index,
                                    text: command.text,
                                    about: command.about,
                                    careful: command.careful,
                                    own: false,
                                };
                                self.line(ui, &line, terminal, &mut wanted);
                            }
                        });
                }
            });
        wanted
    }

    /// Returns whether the command should be removed.
    fn line(&mut self, ui: &mut Ui, line: &Line<'_>, terminal: bool, wanted: &mut Wanted) -> bool {
        let open = self
            .filling
            .as_ref()
            .is_some_and(|filling| filling.index == line.index);
        let mut job = egui::text::LayoutJob::default();
        let color = if open {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().text_color()
        };
        let format = |font, color| egui::TextFormat::simple(font, color);
        if !line.about.is_empty() {
            job.append(
                line.about,
                0.0,
                format(egui::FontId::proportional(13.0), color),
            );
            job.append("\n", 0.0, format(egui::FontId::proportional(5.0), color));
        }
        let weak = if open {
            color
        } else {
            ui.visuals().weak_text_color()
        };
        // The names of what is filled in are enough here.
        let short: Vec<_> = blanks(line.text)
            .into_iter()
            .map(|blank| Blank {
                value: format!("‹{}›", blank.name),
                ..blank
            })
            .collect();
        job.append(
            &fill(line.text, &short),
            0.0,
            format(egui::FontId::monospace(11.5), weak),
        );
        job.wrap.max_width = ui.available_width() - 12.0;
        if ui.selectable_label(open, job).clicked() {
            self.filling = (!open).then(|| Filling::new(line.index, line.text));
        }
        let mut remove = false;
        if open && let Some(filling) = &mut self.filling {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                filling.show(ui);
                if line.careful {
                    let text = RichText::new("⚠ Look at it before you press Enter").size(11.5);
                    ui.colored_label(ui.visuals().warn_fg_color, text);
                }
                ui.horizontal_wrapped(|ui| {
                    let on = terminal && filling.is_complete();
                    let hint = "Needs an open terminal and all values";
                    let run = egui::Button::new("Run");
                    if !line.careful
                        && ui
                            .add_enabled(on, run)
                            .on_disabled_hover_text(hint)
                            .clicked()
                    {
                        wanted.command = Some((filling.text(), true));
                    }
                    let put = egui::Button::new("Type in the terminal");
                    if ui
                        .add_enabled(on, put)
                        .on_disabled_hover_text(hint)
                        .clicked()
                    {
                        wanted.command = Some((filling.text(), false));
                    }
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(filling.text());
                    }
                    remove = line.own && ui.button("Remove").clicked();
                });
            });
        }
        remove
    }

    fn write_own(&mut self, ui: &mut Ui, own: &mut Vec<Snippet>, wanted: &mut Wanted) {
        let Some(mut snippet) = self.own.take() else {
            if ui.small_button("+ Add a command").clicked() {
                self.own = Some(Snippet::default());
            }
            return;
        };
        let text = egui::TextEdit::multiline(&mut snippet.text)
            .desired_rows(2)
            .desired_width(f32::INFINITY);
        field::show(
            ui,
            text.code_editor()
                .hint_text("Command, with {{name}} for what is asked"),
        );
        let about = egui::TextEdit::singleline(&mut snippet.about).desired_width(f32::INFINITY);
        field::show(ui, about.hint_text("What it does"));
        let (add, cancel) = ui
            .horizontal(|ui| {
                let full = !snippet.text.trim().is_empty();
                let add = ui.add_enabled(full, egui::Button::new("Add")).clicked();
                (add, ui.button("Cancel").clicked())
            })
            .inner;
        if add {
            own.push(snippet);
            wanted.changed = true;
        } else if !cancel {
            self.own = Some(snippet);
        }
    }
}
