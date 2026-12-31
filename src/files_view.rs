//! The file manager: two sides, and what is copied between them.

use crate::pane::{Action, Dragged, Pane, file_size};
use eframe::egui;
use egui::{Id, Sense, Ui};
use shell_core::files::{Entry, Local, name_of, parent};
use shell_core::link::Link;
use shell_core::profile::{Kind, Settings};
use shell_core::transfer::{How, Request, Transfer, archive_name, is_same};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

pub struct FilesView {
    pub left: Pane,
    pub right: Pane,
    /// Which side the keyboard is for.
    left_active: bool,
    transfers: Vec<Transfer>,
    /// Those that wait for others to end.
    queue: VecDeque<Request>,
    /// Mark files that are not the same on the other side.
    compare: bool,
    /// A transfer that would replace files.
    replace: Option<(Request, Vec<String>)>,
}

pub enum Wanted {
    Edit(Arc<Link>, String),
    Terminal(String),
}

impl FilesView {
    pub fn new(ctx: &egui::Context, local: &Arc<Link>, link: &Arc<Link>) -> Self {
        let folder = link.profile.folder.clone();
        let other = if link.is_local() { local } else { link };
        Self {
            left: Pane::new(ctx, Arc::clone(local), String::new()),
            right: Pane::new(ctx, Arc::clone(other), folder),
            left_active: false,
            transfers: Vec::new(),
            queue: VecDeque::new(),
            compare: false,
            replace: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        !self.queue.is_empty() || self.running() > 0
    }

    fn running(&self) -> usize {
        self.transfers
            .iter()
            .filter(|transfer| transfer.result().is_none())
            .count()
    }

    /// Starts what waits. Many FTP servers allow only a few connections from
    /// one address, and showing the folder takes one of them.
    fn next(&mut self, ctx: &egui::Context) {
        let ftp = matches!(self.right.link.profile.kind, Kind::Ftp | Kind::Ftps);
        let most = if ftp { 1 } else { 3 };
        while self.running() < most
            && let Some(request) = self.queue.pop_front()
        {
            let ctx = ctx.clone();
            self.transfers
                .push(Transfer::start(request, move || ctx.request_repaint()));
        }
    }

    /// The names of files that are missing or not the same on the other side.
    fn differing(&self, left: bool) -> BTreeSet<String> {
        let (own, other) = if left {
            (&self.left, &self.right)
        } else {
            (&self.right, &self.left)
        };
        let others: HashMap<_, _> = other.entries.iter().map(|e| (&e.name, e)).collect();
        let differs = |entry: &&Entry| {
            // The older one is marked as well, so both ways count.
            let same = |there: &Entry| {
                entry.folder == there.folder
                    && (entry.folder || is_same(entry, there, true) || is_same(there, entry, true))
            };
            !others.get(&entry.name).is_some_and(|there| same(there))
        };
        own.entries
            .iter()
            .filter(differs)
            .map(|entry| entry.name.clone())
            .collect()
    }

    /// `keys` is whether the keyboard is for the file manager.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        settings: &Settings,
        keys: bool,
        terminal: bool,
    ) -> Option<Wanted> {
        self.next(ui.ctx());
        if self.compare && self.left.is_ready() && self.right.is_ready() {
            (self.left.marked, self.right.marked) = (self.differing(true), self.differing(false));
        }
        self.left.compares = self.compare;
        self.right.compares = self.compare;
        if !self.transfers.is_empty() {
            egui::Panel::bottom(ui.unique_id().with("transfers"))
                .show(ui, |ui| self.show_transfers(ui));
        }
        let mut wanted = None;
        let all = ui.available_rect_before_wrap();
        let middle = all.center().x;
        let sides = [
            (true, all.with_max_x(middle - 3.0)),
            (false, all.with_min_x(middle + 3.0)),
        ];
        ui.painter().vline(
            middle,
            all.y_range(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        for (left, rect) in sides {
            // Any click in it makes it the active one.
            let pressed = ui.input(|i| {
                i.pointer
                    .any_pressed()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            });
            if pressed.is_some_and(|at| rect.contains(at)) && ui.rect_contains_pointer(rect) {
                self.left_active = left;
            }
            let pane = if left {
                &mut self.left
            } else {
                &mut self.right
            };
            let active = keys && self.left_active == left;
            let builder = egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(4.0, 3.0)))
                .id_salt(left);
            // Only a terminal of the same computer knows these paths.
            let terminal = terminal && !left;
            let action = ui
                .scope_builder(builder, |ui| {
                    pane.show(ui, active, left, settings.hidden_files, terminal)
                })
                .inner;
            if self.left_active == left && keys {
                let line = ui.visuals().selection.bg_fill;
                ui.painter().hline(
                    rect.x_range(),
                    rect.min.y + 0.5,
                    egui::Stroke::new(2.0, line),
                );
            }
            let drop = ui.interact(
                rect,
                Id::unique(("drop", left, ui.unique_id())),
                Sense::hover(),
            );
            if let Some(from) = drop.dnd_hover_payload::<Dragged>()
                && from.left != left
            {
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    ui.visuals().selection.stroke,
                    egui::StrokeKind::Inside,
                );
            }
            if let Some(from) = drop.dnd_release_payload::<Dragged>()
                && from.left != left
            {
                self.start(ui.ctx(), from.left, How::Copy);
            }
            // From the desktop or another program.
            let dropped = ui.input(|i| i.raw.dropped_files.clone());
            // Some systems do not tell where. Then it is for the other computer.
            let over = ui
                .input(|i| i.pointer.latest_pos())
                .map_or(!left, |at| rect.contains(at));
            if !dropped.is_empty() && over {
                self.upload(ui.ctx(), left, &dropped);
            }
            match action {
                None => {}
                Some(Action::Edit(path)) => {
                    let pane = if left { &self.left } else { &self.right };
                    wanted = Some(Wanted::Edit(Arc::clone(&pane.link), path));
                }
                Some(Action::Terminal(text)) => wanted = Some(Wanted::Terminal(text)),
                Some(Action::Copy) => self.start(ui.ctx(), left, How::Copy),
                Some(Action::CopyNew) => self.copy_new(ui.ctx(), left),
                Some(Action::Compare) => {
                    self.compare = !self.compare;
                    self.left.marked.clear();
                    self.right.marked.clear();
                }
                Some(Action::Move) => self.start(ui.ctx(), left, How::Move),
                Some(Action::Pack(format)) => self.start(ui.ctx(), left, How::Pack(format)),
                Some(Action::Unpack) => self.start(ui.ctx(), left, How::Unpack),
                Some(Action::Delete) => self.start(ui.ctx(), left, How::Delete),
            }
        }
        self.ask_to_replace(ui.ctx());
        wanted
    }

    /// Copies what is selected, except for what is the same already. Without a
    /// question, because replacing what is older is what it is for.
    fn copy_new(&mut self, ctx: &egui::Context, left: bool) {
        let (from, to) = if left {
            (&self.left, &self.right)
        } else {
            (&self.right, &self.left)
        };
        let items = from.chosen();
        if items.is_empty() || !to.is_ready() {
            return;
        }
        let request = Request {
            from: Arc::clone(&from.link),
            to: Arc::clone(&to.link),
            from_folder: from.folder.clone(),
            to_folder: to.folder.clone(),
            items,
            how: How::Copy,
            only_new: true,
        };
        self.begin(ctx, request, Vec::new());
    }

    /// Does something with what is selected on one side.
    fn start(&mut self, ctx: &egui::Context, left: bool, how: How) {
        let (from, other) = if left {
            (&self.left, &self.right)
        } else {
            (&self.right, &self.left)
        };
        let to = if matches!(how, How::Unpack | How::Delete) {
            from
        } else {
            other
        };
        let items = from.chosen();
        if items.is_empty() || !to.is_ready() {
            return;
        }
        let request = Request {
            from: Arc::clone(&from.link),
            to: Arc::clone(&to.link),
            from_folder: from.folder.clone(),
            to_folder: to.folder.clone(),
            items,
            how,
            only_new: false,
        };
        let names: Vec<_> = match how {
            How::Copy | How::Move => request.items.iter().map(|item| item.name.clone()).collect(),
            How::Pack(format) => vec![archive_name(&request.items, &request.from_folder, format)],
            How::Unpack | How::Delete => Vec::new(),
        };
        let there = names
            .into_iter()
            .filter(|name| to.entries.iter().any(|entry| entry.name == *name))
            .collect();
        self.begin(ctx, request, there);
    }

    fn begin(&mut self, ctx: &egui::Context, request: Request, there: Vec<String>) {
        if there.is_empty() {
            self.queue.push_back(request);
            self.next(ctx);
        } else {
            self.replace = Some((request, there));
        }
    }

    fn upload(&mut self, ctx: &egui::Context, left: bool, dropped: &[egui::DroppedFileHandle]) {
        let pane = if left { &self.left } else { &self.right };
        if !pane.is_ready() {
            return;
        }
        // Those that are dropped together are from one folder.
        let mut folder = None;
        let mut items: Vec<Entry> = Vec::new();
        for file in dropped {
            let path = Local::text(file.path());
            let own = parent(&path);
            if *folder.get_or_insert_with(|| own.clone()) != own {
                continue;
            }
            let mut files = Local;
            if let Ok(mut entry) = shell_core::files::Files::look(&mut files, &path) {
                name_of(&path).clone_into(&mut entry.name);
                items.push(entry);
            }
        }
        let (Some(from_folder), false) = (folder, items.is_empty()) else {
            return;
        };
        let names = items.iter().map(|item| item.name.clone());
        let there = names
            .filter(|name| pane.entries.iter().any(|entry| entry.name == *name))
            .collect();
        let request = Request {
            from: Arc::clone(&self.left.link),
            to: Arc::clone(&pane.link),
            to_folder: pane.folder.clone(),
            from_folder,
            items,
            how: How::Copy,
            only_new: false,
        };
        self.begin(ctx, request, there);
    }

    fn ask_to_replace(&mut self, ctx: &egui::Context) {
        let Some((_, there)) = &self.replace else {
            return;
        };
        let shown = egui::Modal::new(Id::unique("replace")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Replace?");
            ui.label(match &there[..] {
                [one] => format!("{one} is there already."),
                all => format!("{} of these are there already.", all.len()),
            });
            ui.weak("In folders, files of the same name are replaced, and others stay.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let replace = ui.button("Replace").clicked();
                let skip = there.len() > 1
                    || self
                        .replace
                        .as_ref()
                        .is_some_and(|(r, _)| r.items.len() > 1);
                let skip = skip && ui.button("Leave those out").clicked();
                let copy = self
                    .replace
                    .as_ref()
                    .is_some_and(|(r, _)| r.how == How::Copy);
                let hint = "Files with the same size that are not older stay as they are";
                let new = copy
                    && ui
                        .button("Only what is new or changed")
                        .on_hover_text(hint)
                        .clicked();
                (replace || new, skip, ui.button("Cancel").clicked(), new)
            })
            .inner
        });
        let (replace, skip, cancel, new) = shown.inner;
        if (replace || skip)
            && let Some((mut request, there)) = self.replace.take()
        {
            request.only_new = new;
            if skip {
                request.items.retain(|item| !there.contains(&item.name));
            }
            if !request.items.is_empty() {
                self.begin(ctx, request, Vec::new());
            }
        } else if cancel || shown.should_close() {
            self.replace = None;
        }
    }

    fn show_transfers(&mut self, ui: &mut Ui) {
        let mut reload = false;
        if !self.queue.is_empty() {
            ui.horizontal(|ui| {
                ui.weak(format!("{} more wait", self.queue.len()));
                if ui.small_button("Do not start them").clicked() {
                    self.queue.clear();
                }
            });
        }
        self.transfers.retain_mut(|transfer| {
            ui.horizontal(|ui| {
                let result = transfer.result();
                let button = if result.is_some() { "Close" } else { "Stop" };
                let layout = egui::Layout::right_to_left(egui::Align::Center);
                ui.with_layout(layout, |ui| {
                    let clicked = ui.small_button(button).clicked();
                    // Both sides are read again when it ends.
                    let seen = ui.unique_id().with(("seen", &transfer.title));
                    match &result {
                        Some(Ok(text)) => {
                            ui.weak(text);
                        }
                        Some(Err(error)) => {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                        None => {
                            let (done, all) = transfer.progress();
                            if all > 0 {
                                let part = done as f32 / all as f32;
                                ui.add(
                                    egui::ProgressBar::new(part)
                                        .desired_width(150.0)
                                        .show_percentage(),
                                );
                                ui.weak(format!("{} of {}", file_size(done), file_size(all)));
                            } else if done > 0 {
                                ui.weak(file_size(done));
                            }
                            ui.spinner();
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(100));
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let now = transfer.now();
                        let text = if result.is_some() || now.is_empty() {
                            transfer.title.clone()
                        } else {
                            format!("{}: {now}", transfer.title)
                        };
                        ui.add(egui::Label::new(text).truncate());
                    });
                    let was_seen = ui.data(|d| d.get_temp::<bool>(seen)).unwrap_or(false);
                    if result.is_some() != was_seen {
                        ui.data_mut(|d| d.insert_temp(seen, result.is_some()));
                        reload |= result.is_some();
                    }
                    if clicked {
                        transfer.stop();
                        ui.data_mut(|d| d.remove::<bool>(seen));
                    }
                    // What went well does not need to be read.
                    !(clicked && result.is_some())
                })
                .inner
            })
            .inner
        });
        if reload {
            self.left.reload();
            self.right.reload();
        }
    }
}
