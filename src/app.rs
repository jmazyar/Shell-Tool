use crate::builder::{self, Builder, Kind as Files};
use crate::connect::{Done, Form};
use crate::editor::{Editor, Place};
use crate::files_view::{self, FilesView};
use crate::library::Library;
use crate::sender::Sender;
use crate::settings::{Closed, FileDialog, Keeper, Unlock};
use crate::system_view::SystemView;
use crate::terminal::{State, Terminal};
use crate::update::Update;
use crate::viewer::{self, Viewer};
use crate::{about, chrome, field, theme, update};
use eframe::egui;
use egui::{Color32, Context, Frame, Id, Key, KeyboardShortcut, Modifiers, Panel, RichText, Ui};
use shell_core::ask::{Answer, Asker, Question};
use shell_core::capture::Way;
use shell_core::files::parent;
use shell_core::link::{Hosts, Link, lock};
use shell_core::packets::Packet;
use shell_core::profile::{Kind, Profile, Settings, Theme};
use shell_core::transfer::LIMIT;
use shell_core::{local, ssh_config};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};

// With Shift, because the terminal needs the ones without it.
const BOTH: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);
const NEW: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::N);
const SHELL: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::T);
const CLOSE: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::W);
const DUPLICATE: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::D);
const VIEW: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::E);
const SIDE: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::B);
const COMMANDS: KeyboardShortcut = KeyboardShortcut::new(BOTH, Key::P);
const LARGER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Plus);
const LARGER_TOO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Equals);
const SMALLER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Minus);
const NEXT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::Tab);
const LAST: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Tab);
const ABOUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F1);

#[derive(Clone, Copy, PartialEq)]
enum View {
    Terminal,
    Both,
    Files,
    /// What the computer does, above the terminal.
    System,
}

struct Session {
    link: Arc<Link>,
    terminal: Option<Terminal>,
    /// Made when they are shown first.
    files: Option<FilesView>,
    system: Option<SystemView>,
    view: View,
}

impl Session {
    fn has_terminal(&self) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(|t| t.state() == State::Connected)
    }

    /// Whether the terminal is on the computer of the files.
    fn knows_files(&self) -> bool {
        let kind = self.link.profile.kind;
        self.has_terminal() && (self.link.profile.kind.has_files() || kind == Kind::Local)
    }

    fn title(&self) -> String {
        let profile = &self.link.profile;
        // Shells tell what runs in them.
        let own = self.terminal.as_ref().and_then(Terminal::title);
        match own {
            Some(own) if profile.name.is_empty() && !own.trim().is_empty() => own,
            _ => profile.title(),
        }
    }

    fn set_view(&mut self, view: View) {
        self.view = match view {
            _ if self.terminal.is_none() => View::Files,
            View::System if !self.link.has_shell() => View::Terminal,
            view => view,
        };
        if self.view != View::Files
            && let Some(terminal) = &mut self.terminal
        {
            terminal.wants_focus = true;
        }
    }
}

enum Content {
    Session(Box<Session>),
    Editor(Box<Editor>),
    Builder(Box<Builder>),
    Sender(Box<Sender>),
    Viewer(Box<Viewer>),
}

struct Tab {
    id: u64,
    content: Content,
}

impl Tab {
    fn title(&self) -> String {
        match &self.content {
            Content::Session(session) => session.title(),
            Content::Editor(editor) => editor.title(),
            Content::Builder(builder) => builder.kind.title().to_owned(),
            Content::Sender(sender) => sender.title(),
            Content::Viewer(viewer) => viewer.title(),
        }
    }

    /// What would be lost if it was closed.
    fn holds(&self) -> Option<String> {
        match &self.content {
            Content::Editor(editor) if editor.unsaved() => Some(format!(
                "{} has changes that are not saved.",
                editor.title().trim_start_matches("● ")
            )),
            Content::Session(session) if session.files.as_ref().is_some_and(FilesView::is_busy) => {
                Some(format!(
                    "Files are still being copied in {}.",
                    session.title()
                ))
            }
            _ => None,
        }
    }

    fn session(&self) -> Option<&Session> {
        match &self.content {
            Content::Session(session) => Some(session),
            _ => None,
        }
    }

    fn session_mut(&mut self) -> Option<&mut Session> {
        match &mut self.content {
            Content::Session(session) => Some(session),
            _ => None,
        }
    }
}

/// What the user wants to do, although something would be lost.
#[derive(Clone)]
enum Leave {
    Close(u64),
    Exit,
    Restart(PathBuf),
}

/// What a tab wants, once it is drawn.
enum After {
    Edit(Arc<Link>, String),
    /// For the terminal in the tab with this number.
    Command(u64, String, bool),
    New(String, String),
    /// A file in this folder was saved.
    Reload(Arc<Link>, String),
    Typed(Vec<u8>),
    /// Keep these packets in the settings.
    Packets(Vec<Packet>),
}

/// Connections that were found in the settings of `ssh`.
struct Import {
    found: Vec<(bool, Profile)>,
    error: Option<String>,
}

enum Dialog {
    Connection(Box<Form>),
    Delete(u64),
    Leave(Leave, Vec<String>),
    Unlock(Unlock),
    SettingsFile(FileDialog),
    Import(Import),
    About,
}

struct Asked {
    question: Question,
    values: Vec<String>,
    reply: SyncSender<Option<Answer>>,
    first: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Connections,
    Commands,
}

pub struct App {
    icon: egui::TextureHandle,
    large_icon: egui::TextureHandle,
    settings: Settings,
    keeper: Keeper,
    hosts: Hosts,
    asker: Asker,
    questions: Receiver<Asked>,
    asked: Option<Asked>,
    /// The files of this computer.
    local: Arc<Link>,
    tabs: Vec<Tab>,
    current: usize,
    /// The session that commands are for while a file is shown.
    session: u64,
    next_id: u64,
    dialog: Option<Dialog>,
    side: Side,
    show_side: bool,
    search: String,
    /// The connection that is chosen in the list.
    chosen: Option<u64>,
    library: Library,
    /// Type in all terminals at once.
    broadcast: bool,
    /// From the command line, instead of the one in the settings.
    theme: Option<Theme>,
    shown_theme: Theme,
    title: String,
    update: Update,
    leaving: bool,
}

impl App {
    pub fn new(ctx: &Context, path: Option<PathBuf>, theme: Option<Theme>) -> Self {
        // These keys change the size of the text in terminals instead.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let texture = |name: &str, file: &[u8]| {
            let icon = eframe::icon_data::from_png_bytes(file).expect("the icon is a PNG file");
            let size = [icon.width as usize, icon.height as usize];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            ctx.load_texture(
                name,
                image,
                egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
            )
        };
        let (keeper, settings) = Keeper::new(path);
        let shown = theme.unwrap_or(settings.theme);
        theme::set(ctx, shown);
        let hosts: Hosts = Arc::default();
        lock(&hosts).clone_from(&settings.hosts);
        let (sender, questions) = channel();
        let asker: Asker = {
            let ctx = ctx.clone();
            Arc::new(move |question: Question| {
                let (reply, answer) = sync_channel(1);
                let asked = Asked {
                    values: vec![String::new(); question.fields.len()],
                    question,
                    reply,
                    first: true,
                };
                sender.send(asked).ok()?;
                ctx.request_repaint();
                answer.recv().ok()?
            })
        };
        Self {
            // Drawn for small sizes, at twice the size it is shown in.
            icon: texture("icon", include_bytes!("../assets/app_icon_small.png")),
            large_icon: texture("large icon", include_bytes!("../assets/app_icon.png")),
            dialog: keeper
                .is_locked()
                .then(|| Dialog::Unlock(Unlock::default())),
            local: Link::local(Arc::clone(&asker)),
            settings,
            keeper,
            hosts,
            asker,
            questions,
            asked: None,
            tabs: Vec::new(),
            current: 0,
            session: 0,
            next_id: 1,
            side: Side::Connections,
            show_side: true,
            search: String::new(),
            chosen: None,
            library: Library::default(),
            broadcast: false,
            theme,
            shown_theme: shown,
            title: String::new(),
            update: Update::default(),
            leaving: false,
        }
    }

    /// Opens an address from the command line.
    pub fn open_address(&mut self, address: &str) {
        let saved = self
            .settings
            .profiles
            .iter()
            .find(|profile| profile.name == address);
        if address == "local" {
            self.open_shell(String::new());
        } else if let Some(profile) = saved.cloned().or_else(|| Profile::parse(address)) {
            self.open(profile);
        } else {
            self.keeper.error = Some(format!("{address} is not an address."));
        }
    }

    fn open_shell(&mut self, command: String) {
        let profile = Profile {
            kind: Kind::Local,
            command,
            ..Profile::default()
        };
        self.open_link(self.link(profile, &mut Vec::new()));
    }

    fn open(&mut self, profile: Profile) {
        self.open_link(self.link(profile, &mut Vec::new()));
    }

    /// `seen` has the connections that go through this one, so that two of
    /// them can't go through each other.
    fn link(&self, profile: Profile, seen: &mut Vec<u64>) -> Arc<Link> {
        seen.push(profile.id);
        let jump = profile.jump.filter(|id| !seen.contains(id));
        let jump = jump.and_then(|id| self.settings.profiles.iter().find(|p| p.id == id).cloned());
        let jump = jump.map(|jump| self.link(jump, seen));
        Link::new(
            profile,
            jump,
            Arc::clone(&self.asker),
            Arc::clone(&self.hosts),
        )
    }

    fn open_link(&mut self, link: Arc<Link>) {
        let terminal = link.profile.kind.has_terminal();
        let session = Session {
            terminal: terminal.then(|| Terminal::new(Arc::clone(&link), &self.settings)),
            files: None,
            system: None,
            view: if terminal {
                View::Terminal
            } else {
                View::Files
            },
            link,
        };
        self.add(Content::Session(Box::new(session)));
    }

    fn add(&mut self, content: Content) {
        let id = self.next_id;
        self.next_id += 1;
        let at = if self.tabs.is_empty() {
            0
        } else {
            self.current + 1
        };
        self.tabs.insert(at, Tab { id, content });
        self.select(at);
    }

    fn select(&mut self, index: usize) {
        self.current = index.min(self.tabs.len().saturating_sub(1));
        if let Some(tab) = self.tabs.get_mut(self.current) {
            let id = tab.id;
            if let Some(session) = tab.session_mut() {
                session.set_view(session.view);
                self.session = id;
            }
        }
    }

    fn close(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.tabs.remove(index);
        let next = if index < self.current {
            self.current - 1
        } else {
            self.current
        };
        self.select(next);
        let left = self.tabs.iter().filter(|tab| tab.session().is_some());
        self.broadcast &= left.count() > 1;
    }

    /// Leaves at once if nothing would be lost, and asks otherwise.
    fn leave(&mut self, ctx: &Context, leave: Leave) {
        let holds: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| !matches!(leave, Leave::Close(id) if id != tab.id))
            .filter_map(Tab::holds)
            .collect();
        if holds.is_empty() {
            self.leave_now(ctx, leave);
        } else {
            self.dialog = Some(Dialog::Leave(leave, holds));
        }
    }

    fn leave_now(&mut self, ctx: &Context, leave: Leave) {
        match leave {
            Leave::Close(id) => return self.close(id),
            Leave::Restart(app) => {
                if let Err(error) = update::restart(&app) {
                    self.keeper.error = Some(format!("The new version was not started: {error}"));
                    return;
                }
            }
            Leave::Exit => {}
        }
        self.leaving = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The session that a command is for: the one that is shown, or the last
    /// one that was.
    fn target(&mut self) -> Option<&mut Session> {
        let current = self
            .tabs
            .get(self.current)
            .filter(|tab| tab.session().is_some());
        let id = current.map_or(self.session, |tab| tab.id);
        self.tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .and_then(Tab::session_mut)
    }

    /// Types a command in the terminal of a tab, and shows it.
    fn command(&mut self, id: u64, text: &str, run: bool) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.select(index);
        if let Some(session) = self.tabs[index].session_mut() {
            if session.view == View::Files {
                session.view = View::Both;
            }
            if let Some(terminal) = &mut session.terminal {
                terminal.type_command(text, run);
            }
        }
    }

    fn edit(&mut self, link: Arc<Link>, path: String) {
        let open = self.tabs.iter().position(
            |tab| matches!(&tab.content, Content::Editor(editor) if editor.is(&link, &path)),
        );
        match open {
            Some(index) => self.select(index),
            None => self.add(Content::Editor(Box::new(Editor::open(link, path)))),
        }
    }

    /// The computers whose packets can be watched.
    fn watched(&self) -> Vec<viewer::Place> {
        let mut places = Vec::new();
        if Way::of(&self.local).is_some() {
            places.push(("This computer".to_owned(), Arc::clone(&self.local)));
        }
        for link in self.tabs.iter().filter_map(Tab::session).map(|s| &s.link) {
            if Way::of(link).is_some() && !link.is_local() {
                places.push((link.profile.title(), Arc::clone(link)));
            }
        }
        places
    }

    /// The folders that are shown somewhere, for a file to be saved in.
    fn places(&self) -> Vec<Place> {
        let mut places: Vec<Place> = Vec::new();
        let mut add = |link: &Arc<Link>, folder: &str, title: String| {
            let there = places
                .iter()
                .any(|place| place.title == title && Arc::ptr_eq(&place.link, link));
            if !there {
                places.push(Place {
                    title,
                    link: Arc::clone(link),
                    folder: folder.to_owned(),
                });
            }
        };
        let current = self.tabs.get(self.current).map(|tab| tab.id);
        let mut sessions: Vec<_> = self
            .tabs
            .iter()
            .filter_map(|tab| Some((tab.id, tab.session()?)))
            .collect();
        // The one that was used last is the most likely.
        sessions.sort_by_key(|(id, _)| *id != self.session && Some(*id) != current);
        for (_, session) in sessions {
            let name = session.link.profile.title();
            match &session.files {
                Some(files) => {
                    for pane in [&files.right, &files.left] {
                        if pane.is_ready() {
                            let name = if pane.link.is_local() {
                                "This computer"
                            } else {
                                &name
                            };
                            add(&pane.link, &pane.folder, format!("{name}: {}", pane.folder));
                        }
                    }
                }
                None if session.link.is_local() => {}
                None => {
                    let folder = &session.link.profile.folder;
                    let folder = if folder.is_empty() { "." } else { folder };
                    let title = if folder == "." {
                        format!("{name}: home folder")
                    } else {
                        format!("{name}: {folder}")
                    };
                    add(&session.link, folder, title);
                }
            }
        }
        if let Some(home) = std::env::home_dir() {
            let home = shell_core::files::Local::text(&home);
            add(&self.local, &home, format!("This computer: {home}"));
        }
        places
    }

    fn change_font(&mut self, by: f32) {
        self.settings.font_size = (self.settings.font_size + by).clamp(8.0, 32.0);
    }

    fn turn_view(&mut self) {
        if let Some(session) = self.tabs.get_mut(self.current).and_then(Tab::session_mut) {
            let next = match session.view {
                View::Terminal => View::Both,
                View::Both => View::Files,
                View::Files => View::System,
                View::System => View::Terminal,
            };
            session.set_view(next);
        }
    }

    fn duplicate(&mut self, id: u64) {
        let link = self
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .and_then(Tab::session)
            .map(|s| Arc::clone(&s.link));
        // The same link, so that it is one connection.
        if let Some(link) = link {
            self.open_link(link);
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let pressed = |shortcut: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(shortcut));
        let current = self.tabs.get(self.current).map(|tab| tab.id);
        if pressed(&NEW) {
            self.dialog = Some(Dialog::Connection(Box::new(Form::new(
                Profile::default(),
                false,
            ))));
        }
        if pressed(&SHELL) {
            self.open_shell(String::new());
        }
        if pressed(&CLOSE)
            && let Some(id) = current
        {
            self.leave(ctx, Leave::Close(id));
        }
        if pressed(&DUPLICATE)
            && let Some(id) = current
        {
            self.duplicate(id);
        }
        if pressed(&VIEW) {
            self.turn_view();
        }
        if pressed(&SIDE) {
            self.show_side = !self.show_side;
        }
        if pressed(&COMMANDS) {
            self.side = Side::Commands;
            self.show_side = true;
        }
        if pressed(&LARGER) || pressed(&LARGER_TOO) {
            self.change_font(1.0);
        }
        if pressed(&SMALLER) {
            self.change_font(-1.0);
        }
        // The one with Shift first: the other one would take it as well.
        let count = self.tabs.len();
        if pressed(&LAST) && count > 0 {
            self.select((self.current + count - 1) % count);
        } else if pressed(&NEXT) && count > 0 {
            self.select((self.current + 1) % count);
        }
        // Programs in a terminal use this key, too.
        let session = self.tabs.get(self.current).and_then(Tab::session);
        if session.is_none_or(|session| session.view == View::Files) && pressed(&ABOUT) {
            self.dialog = Some(Dialog::About);
        }
    }

    fn menus(&mut self, ui: &mut Ui) {
        ui.spacing_mut().interact_size.y = chrome::HEIGHT;
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.add_space(if chrome::OWN_BUTTONS {
                8.0
            } else {
                chrome::MAC_BUTTONS
            });
            let icon = egui::Image::new(&self.icon).fit_to_exact_size(egui::vec2(18.0, 18.0));
            ui.add(icon);
            ui.add_space(2.0);
            let current = self.tabs.get(self.current).map(|tab| tab.id);
            let is_session = self
                .tabs
                .get(self.current)
                .is_some_and(|tab| tab.session().is_some());
            ui.menu_button("File", |ui| {
                if item(ui, true, "New connection…", Some(&NEW)) {
                    self.dialog = Some(Dialog::Connection(Box::new(Form::new(
                        Profile::default(),
                        false,
                    ))));
                }
                if item(ui, true, "Local shell", Some(&SHELL)) {
                    self.open_shell(String::new());
                }
                ui.menu_button("Other shells", |ui| self.shells(ui));
                ui.separator();
                if item(ui, is_session, "Duplicate the tab", Some(&DUPLICATE))
                    && let Some(id) = current
                {
                    self.duplicate(id);
                }
                if item(ui, current.is_some(), "Close the tab", Some(&CLOSE))
                    && let Some(id) = current
                {
                    self.leave(&ctx, Leave::Close(id));
                }
                ui.separator();
                if item(ui, true, "Take over from ~/.ssh/config…", None) {
                    self.dialog = Some(Dialog::Import(Import::read()));
                }
                if item(ui, true, "Settings file…", None) {
                    self.dialog = Some(Dialog::SettingsFile(FileDialog::default()));
                }
                ui.separator();
                if item(ui, true, "Exit", None) {
                    self.leave(&ctx, Leave::Exit);
                }
            });
            ui.menu_button("View", |ui| {
                ui.menu_button("Style", |ui| self.style_menu(ui));
                ui.separator();
                if item(ui, true, "Larger text", Some(&LARGER)) {
                    self.change_font(1.0);
                }
                if item(ui, true, "Smaller text", Some(&SMALLER)) {
                    self.change_font(-1.0);
                }
                ui.separator();
                if item(ui, is_session, "Terminal, files, system", Some(&VIEW)) {
                    self.turn_view();
                }
                ui.checkbox(&mut self.settings.hidden_files, "Hidden files");
                let keys = ctx.format_shortcut(&SIDE);
                ui.checkbox(&mut self.show_side, "Side panel")
                    .on_hover_text(keys);
            });
            ui.menu_button("Tools", |ui| {
                for kind in Files::ALL {
                    if item(ui, true, &format!("{}…", kind.title()), None) {
                        self.add(Content::Builder(Box::new(Builder::new(kind))));
                    }
                }
                if item(ui, true, "Send packets…", None) {
                    self.add(Content::Sender(Box::new(Sender::new())));
                }
                if item(ui, true, "Watch packets…", None) {
                    let shown = self.tabs.get(self.current).and_then(Tab::session);
                    let link = shown.map_or(&self.local, |session| &session.link);
                    let link = if Way::of(link).is_some() && !link.is_local() {
                        Arc::clone(link)
                    } else {
                        Arc::clone(&self.local)
                    };
                    self.add(Content::Viewer(Box::new(Viewer::new(link))));
                }
                if item(ui, true, "Empty file", None) {
                    self.add(Content::Editor(Box::new(Editor::new(
                        "new.txt",
                        String::new(),
                    ))));
                }
                ui.separator();
                if item(ui, true, "Commands", Some(&COMMANDS)) {
                    self.side = Side::Commands;
                    self.show_side = true;
                }
                let several = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.session().is_some_and(Session::has_terminal))
                    .count()
                    > 1;
                ui.add_enabled(
                    several || self.broadcast,
                    egui::Checkbox::new(&mut self.broadcast, "Type in all terminals at once"),
                );
            });
            ui.menu_button("Help", |ui| {
                if item(ui, true, "About and updates", Some(&ABOUT)) {
                    self.dialog = Some(Dialog::About);
                }
            });
            chrome::bar(ui, &self.title);
        });
    }

    fn style_menu(&mut self, ui: &mut Ui) {
        let shown = self.theme.unwrap_or(self.settings.theme);
        for (theme, name, hint) in theme::STYLES {
            if ui.radio(shown == theme, name).on_hover_text(hint).clicked() {
                self.settings.theme = theme;
                self.theme = None;
            }
        }
        ui.separator();
        ui.checkbox(
            &mut self.settings.light_terminal,
            "Light terminals in light styles",
        );
    }

    fn shells(&mut self, ui: &mut Ui) {
        for shell in local::shells() {
            if item(ui, true, &shell, None) {
                self.open_shell(shell);
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        let (mut select, mut close, mut copy, mut turn) = (None, None, None, None);
        let session = self.tabs.get(self.current).and_then(Tab::session);
        let session = session.filter(|session| session.terminal.is_some());
        let shown = session.map(|session| session.view);
        let has_system = session.is_some_and(|session| session.link.has_shell());
        ui.horizontal(|ui| {
            let layout = egui::Layout::right_to_left(egui::Align::Center);
            ui.with_layout(layout, |ui| {
                if let Some(shown) = shown {
                    for (view, text) in [
                        (View::System, "System"),
                        (View::Files, "Files"),
                        (View::Both, "Both"),
                        (View::Terminal, "Terminal"),
                    ] {
                        if view == View::System && !has_system {
                            continue;
                        }
                        if ui.selectable_label(shown == view, text).clicked() {
                            turn = Some(view);
                        }
                    }
                    ui.separator();
                }
                ui.menu_button("+", |ui| {
                    if item(ui, true, "New connection…", Some(&NEW)) {
                        self.dialog = Some(Dialog::Connection(Box::new(Form::new(
                            Profile::default(),
                            false,
                        ))));
                    }
                    ui.separator();
                    self.shells(ui);
                });
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    egui::ScrollArea::horizontal()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            for (index, tab) in self.tabs.iter().enumerate() {
                                let chosen = index == self.current;
                                let (response, closed) = tab_button(ui, tab, chosen);
                                if chosen
                                    && ui.data(|d| d.get_temp::<u64>(Id::unique("seen tab")))
                                        != Some(tab.id)
                                {
                                    response.scroll_to_me(None);
                                    ui.data_mut(|d| d.insert_temp(Id::unique("seen tab"), tab.id));
                                }
                                if closed || response.middle_clicked() {
                                    close = Some(tab.id);
                                } else if response.clicked() {
                                    select = Some(index);
                                }
                                response.context_menu(|ui| {
                                    if tab.session().is_some() && ui.button("Duplicate").clicked() {
                                        copy = Some(tab.id);
                                    }
                                    if ui.button("Close").clicked() {
                                        close = Some(tab.id);
                                    }
                                });
                            }
                        });
                });
            });
        });
        if let Some(view) = turn
            && let Some(session) = self.tabs.get_mut(self.current).and_then(Tab::session_mut)
        {
            session.set_view(view);
        }
        if let Some(index) = select {
            self.select(index);
        }
        if let Some(id) = close {
            self.leave(ui.ctx(), Leave::Close(id));
        }
        if let Some(id) = copy {
            self.duplicate(id);
        }
    }

    fn side(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.side, Side::Connections, "Connections");
            ui.selectable_value(&mut self.side, Side::Commands, "Commands");
        });
        ui.add_space(4.0);
        match self.side {
            Side::Connections => self.connections(ui),
            Side::Commands => {
                let terminal = self.target().is_some_and(|session| session.has_terminal());
                let wanted = self.library.show(ui, &mut self.settings.snippets, terminal);
                if wanted.changed {
                    self.keep();
                }
                if let Some((text, run)) = wanted.command {
                    let current = self
                        .tabs
                        .get(self.current)
                        .filter(|tab| tab.session().is_some());
                    let id = current.map_or(self.session, |tab| tab.id);
                    self.command(id, &text, run);
                }
            }
        }
    }

    /// Something was made that should be there the next time.
    fn keep(&mut self) {
        self.keeper.keep();
        if self.keeper.is_locked() {
            self.dialog = Some(Dialog::Unlock(Unlock::default()));
        } else if let Some(damage) = self.keeper.damage() {
            self.keeper.error = Some(format!("This is not saved. {damage}"));
        }
    }

    fn connections(&mut self, ui: &mut Ui) {
        let edit = egui::TextEdit::singleline(&mut self.search).desired_width(f32::INFINITY);
        let response = field::show(ui, edit.hint_text("Search, or user@host"));
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if ui.button("New connection").clicked() {
                self.dialog = Some(Dialog::Connection(Box::new(Form::new(
                    Profile::default(),
                    false,
                ))));
            }
            if ui.button("Local shell").clicked() {
                self.open_shell(String::new());
            }
        });
        ui.add_space(4.0);
        let search = self.search.trim().to_lowercase();
        let fits = |profile: &&Profile| {
            let text = format!(
                "{} {} {} {}",
                profile.title(),
                profile.group,
                profile.host,
                profile.user
            );
            text.to_lowercase().contains(&search)
        };
        let mut shown: Vec<_> = self
            .settings
            .profiles
            .iter()
            .filter(fits)
            .cloned()
            .collect();
        shown.sort_by_key(|profile| (profile.group.to_lowercase(), profile.title().to_lowercase()));
        let mut open = None;
        let mut typed = Profile::parse(&self.search).filter(|_| !search.is_empty());
        // A name without a user could be a part of what is searched.
        if let Some(profile) = typed.take_if(|profile| {
            shown.is_empty() || !profile.user.is_empty() || search.contains("://")
        }) {
            let text = format!(
                "Connect to {} with {}",
                profile.title(),
                profile.kind.name()
            );
            let wide = egui::vec2(ui.available_width(), 0.0);
            if ui
                .add(egui::Button::new(text).truncate().min_size(wide))
                .clicked()
                || enter
            {
                open = Some(profile);
            }
        } else if enter && let [only] = &shown[..] {
            open = Some(only.clone());
        }
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.settings.profiles.is_empty() {
                    ui.add_space(8.0);
                    ui.weak("Connections that you keep are listed here.");
                }
                let mut rest = &shown[..];
                while let Some(first) = rest.first() {
                    let end = rest
                        .iter()
                        .position(|profile| profile.group != first.group)
                        .unwrap_or(rest.len());
                    let (group, after) = rest.split_at(end);
                    rest = after;
                    let mut rows = |ui: &mut Ui| {
                        for profile in group {
                            self.connection(ui, profile, &mut open);
                        }
                    };
                    if first.group.is_empty() {
                        rows(ui);
                    } else {
                        egui::CollapsingHeader::new(&first.group)
                            .default_open(true)
                            .show(ui, rows);
                    }
                }
            });
        if let Some(profile) = open {
            self.search.clear();
            self.open(profile);
        }
    }

    fn connection(&mut self, ui: &mut Ui, profile: &Profile, open: &mut Option<Profile>) {
        let chosen = self.chosen == Some(profile.id);
        let mut job = egui::text::LayoutJob::default();
        let visuals = ui.visuals();
        let strong = if chosen {
            visuals.selection.stroke.color
        } else {
            visuals.text_color()
        };
        let weak = if chosen {
            strong
        } else {
            visuals.weak_text_color()
        };
        let text = |size, color| egui::TextFormat::simple(egui::FontId::proportional(size), color);
        job.append(&profile.title(), 0.0, text(13.5, strong));
        let mut about = profile.kind.name().to_owned();
        if !profile.name.is_empty() {
            let unnamed = Profile {
                name: String::new(),
                ..profile.clone()
            };
            about = format!("{about}  {}", unnamed.title());
        }
        job.append(&format!("\n{about}"), 0.0, text(11.0, weak));
        job.wrap = egui::text::TextWrapping::truncate_at_width(ui.available_width() - 14.0);
        job.wrap.max_rows = 2;
        let button =
            egui::Button::selectable(chosen, job).min_size(egui::vec2(ui.available_width(), 0.0));
        let response = ui.add(button).on_hover_text("Double-click to connect");
        if response.clicked() {
            self.chosen = Some(profile.id);
        }
        if response.double_clicked() {
            *open = Some(profile.clone());
        }
        let mut actions = |ui: &mut Ui| {
            if ui.button("Connect").clicked() {
                *open = Some(profile.clone());
            }
            if ui.button("Edit").clicked() {
                self.dialog = Some(Dialog::Connection(Box::new(Form::new(
                    profile.clone(),
                    true,
                ))));
            }
            if ui
                .button("Copy")
                .on_hover_text("Make a new connection that starts like this one")
                .clicked()
            {
                let name = if profile.name.is_empty() {
                    String::new()
                } else {
                    format!("{} 2", profile.name)
                };
                let copy = Profile {
                    id: 0,
                    name,
                    ..profile.clone()
                };
                self.dialog = Some(Dialog::Connection(Box::new(Form::new(copy, false))));
            }
            if ui.button("Delete").clicked() {
                self.dialog = Some(Dialog::Delete(profile.id));
            }
        };
        response.context_menu(&mut actions);
        if chosen {
            ui.horizontal(actions);
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.1).max(20.0));
            ui.add(egui::Image::new(&self.large_icon).fit_to_exact_size(egui::vec2(72.0, 72.0)));
            ui.add_space(8.0);
            ui.heading("Shell Tool");
            ui.weak("Terminals, servers, and their files");
            ui.add_space(20.0);
            let wide = egui::vec2(260.0, 32.0);
            if ui
                .add(egui::Button::new("New connection").min_size(wide))
                .clicked()
            {
                self.dialog = Some(Dialog::Connection(Box::new(Form::new(
                    Profile::default(),
                    false,
                ))));
            }
            if ui
                .add(egui::Button::new("Local shell").min_size(wide))
                .clicked()
            {
                self.open_shell(String::new());
            }
            ui.add_space(18.0);
            ui.weak("Linux commands for");
            let small = egui::vec2(148.0, 26.0);
            for row in TOPICS.chunks(3) {
                center(ui, small.x * 3.0, |ui| {
                    for (text, group) in row {
                        if ui.add(egui::Button::new(*text).min_size(small)).clicked() {
                            self.library.look_for(group);
                            self.side = Side::Commands;
                            self.show_side = true;
                        }
                    }
                });
            }
            ui.add_space(12.0);
            ui.weak("Put together, with a form");
            for row in Files::ALL.chunks(3) {
                center(ui, small.x * row.len() as f32, |ui| {
                    for kind in row {
                        if ui
                            .add(egui::Button::new(kind.title()).min_size(small))
                            .clicked()
                        {
                            self.add(Content::Builder(Box::new(Builder::new(*kind))));
                        }
                    }
                });
            }
            ui.add_space(16.0);
            let text = if self.keeper.is_kept() {
                "Your settings are kept in the file next to the app."
            } else {
                "Nothing is written to this computer until you save a connection."
            };
            ui.weak(text);
        });
    }

    fn content(&mut self, ui: &mut Ui, keys: bool) {
        let places = self.places();
        let watched = self.watched();
        let settings = &self.settings;
        let editor_terminal = self.editor_terminal();
        let last = self.session;
        let is_last = |tab: &&Tab| tab.id == last;
        let last_terminal = self
            .tabs
            .iter()
            .find(is_last)
            .and_then(Tab::session)
            .is_some_and(Session::has_terminal);
        let Some(tab) = self.tabs.get_mut(self.current) else {
            return self.welcome(ui);
        };
        let id = tab.id;
        // Widgets of one tab are not those of the next one.
        let mut after = Vec::new();
        ui.push_id(id, |ui| match &mut tab.content {
            Content::Session(session) => {
                let mut wanted = None;
                let connected = session.has_terminal();
                if session.view == View::System {
                    let panel = Panel::top(ui.unique_id().with("system")).resizable(true);
                    let most = ui.available_height() * 0.62;
                    let system = session.system.get_or_insert_with(SystemView::new);
                    let text = panel
                        .frame(Frame::NONE)
                        .default_size(most)
                        .size_range(140.0..=2000.0)
                        .show(ui, |ui| {
                            fill(ui);
                            system.show(ui, &session.link, connected)
                        });
                    if let Some(text) = text.inner {
                        after.push(After::Command(id, text, false));
                    }
                }
                if matches!(session.view, View::Both | View::Files) {
                    let on_terminal = ui.memory(|m| m.focused().is_some());
                    let files_keys = keys && (session.view == View::Files || !on_terminal);
                    let knows = session.knows_files();
                    let files = session.files.get_or_insert_with(|| {
                        FilesView::new(ui.ctx(), &self.local, &session.link)
                    });
                    let mut show =
                        |ui: &mut Ui| wanted = files.show(ui, settings, files_keys, knows);
                    if session.view == View::Both {
                        let half = ui.available_height() * 0.5;
                        let panel = Panel::top(ui.unique_id().with("files")).resizable(true);
                        panel
                            .frame(Frame::NONE)
                            .default_size(half)
                            .size_range(120.0..=2000.0)
                            .show(ui, |ui| {
                                fill(ui);
                                show(ui);
                            });
                    } else {
                        show(ui);
                    }
                }
                let mut typed = Vec::new();
                let mut output = None;
                if session.view != View::Files
                    && let Some(terminal) = &mut session.terminal
                {
                    let shown = terminal.show(ui, settings, keys);
                    typed = shown.typed;
                    output = shown.output;
                }
                match wanted {
                    Some(files_view::Wanted::Edit(link, path)) => {
                        after.push(After::Edit(link, path))
                    }
                    Some(files_view::Wanted::Terminal(text)) => {
                        after.push(After::Command(id, text, false))
                    }
                    None => {}
                }
                if let Some(text) = output {
                    after.push(After::New("terminal.txt".to_owned(), text));
                }
                if !typed.is_empty() {
                    after.push(After::Typed(typed));
                }
            }
            Content::Editor(editor) => {
                let wanted = editor.show(
                    ui,
                    settings.font_size,
                    keys,
                    &places,
                    editor_terminal.is_some(),
                );
                let saved = editor.link().cloned().filter(|_| wanted.saved);
                let folder = parent(&editor.path);
                if let Some(link) = saved {
                    after.push(After::Reload(link, folder));
                }
                if let (Some((text, run)), Some(id)) = (wanted.command, editor_terminal) {
                    after.push(After::Command(id, text, run));
                }
            }
            Content::Builder(builder) => match builder.show(ui, last_terminal) {
                Some(builder::Wanted::Open(name, text)) => after.push(After::New(name, text)),
                Some(builder::Wanted::Command(text)) => {
                    after.push(After::Command(last, text, false))
                }
                None => {}
            },
            Content::Sender(sender) => {
                let keep = sender.show(ui, &settings.packets);
                after.extend(keep.map(After::Packets));
            }
            Content::Viewer(viewer) => viewer.show(ui, &watched),
        });
        for one in after {
            match one {
                After::Edit(link, path) => self.edit(link, path),
                After::Command(id, text, run) => self.command(id, &text, run),
                After::New(name, text) => {
                    self.add(Content::Editor(Box::new(Editor::new(&name, text))))
                }
                After::Reload(link, folder) => self.reload(&link, &folder),
                After::Typed(data) if self.broadcast => {
                    for tab in self.tabs.iter().filter(|tab| tab.id != id) {
                        if let Some(terminal) =
                            tab.session().and_then(|session| session.terminal.as_ref())
                        {
                            terminal.send(data.clone());
                        }
                    }
                }
                After::Typed(_) => {}
                After::Packets(packets) => {
                    self.settings.packets = packets;
                    self.keep();
                }
            }
        }
    }

    /// A terminal on the computer of the file that is shown.
    fn editor_terminal(&self) -> Option<u64> {
        let Content::Editor(editor) = &self.tabs.get(self.current)?.content else {
            return None;
        };
        let link = editor.link()?;
        let same = |tab: &&Tab| {
            tab.session().is_some_and(|session| {
                let own = &session.link;
                let is_local =
                    link.is_local() && own.is_local() && own.profile.kind == Kind::Local;
                session.has_terminal() && (is_local || Arc::ptr_eq(&session.link, link))
            })
        };
        let last = self
            .tabs
            .iter()
            .filter(same)
            .find(|tab| tab.id == self.session);
        last.or_else(|| self.tabs.iter().find(same))
            .map(|tab| tab.id)
    }

    /// Reads a folder again wherever it is shown.
    fn reload(&mut self, link: &Arc<Link>, folder: &str) {
        for tab in &mut self.tabs {
            let Some(files) = tab.session_mut().and_then(|session| session.files.as_mut()) else {
                continue;
            };
            for pane in [&mut files.left, &mut files.right] {
                let same = Arc::ptr_eq(&pane.link, link) || pane.link.is_local() && link.is_local();
                if same && pane.is_ready() && pane.folder == folder {
                    pane.reload();
                }
            }
        }
    }

    fn set_title(&mut self, ctx: &Context) {
        let title = self
            .tabs
            .get(self.current)
            .map(Tab::title)
            .unwrap_or_default();
        if title != self.title {
            let full = if title.is_empty() {
                "Shell Tool".to_owned()
            } else {
                format!("{title} - Shell Tool")
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(full));
            self.title = title;
        }
        LIMIT.store(self.settings.speed_limit, Ordering::Relaxed);
        let theme = self.theme.unwrap_or(self.settings.theme);
        if self.shown_theme != theme {
            self.shown_theme = theme;
            theme::set(ctx, theme);
        }
    }

    fn notices(&mut self, ui: &mut Ui) {
        if self.broadcast {
            ui.horizontal(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "⚠ What you type goes to all open terminals.",
                );
                if ui.small_button("Stop").clicked() {
                    self.broadcast = false;
                }
            });
        }
        let close = self.keeper.error.as_ref().is_some_and(|error| {
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, error);
                ui.small_button("Close").clicked()
            })
            .inner
        });
        if close {
            self.keeper.error = None;
        }
    }

    /// Shows what a connection asks, one after the other.
    fn ask(&mut self, ctx: &Context) {
        if self.asked.is_none() {
            self.asked = self.questions.try_recv().ok();
        }
        let Some(asked) = &mut self.asked else {
            return;
        };
        let shown = egui::Modal::new(Id::unique("question")).show(ctx, |ui| {
            ui.set_width(420.0);
            let question = &asked.question;
            if question.warning {
                let title = RichText::new(format!("⚠ {}", question.title)).heading();
                ui.colored_label(ui.visuals().error_fg_color, title);
            } else {
                ui.heading(&question.title);
            }
            if !question.text.is_empty() {
                ui.label(&question.text);
            }
            ui.add_space(4.0);
            let mut enter = false;
            let last = question.fields.len().saturating_sub(1);
            for (index, (one, value)) in question.fields.iter().zip(&mut asked.values).enumerate() {
                ui.label(&one.label);
                let edit = egui::TextEdit::singleline(value).password(one.secret);
                let response = field::show(ui, edit.desired_width(400.0));
                if asked.first && index == 0 {
                    response.request_focus();
                }
                enter |= index == last
                    && response.lost_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter));
            }
            asked.first = false;
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let mut choice = enter.then_some(0);
                for (index, text) in question.choices.iter().enumerate() {
                    if ui.button(text).clicked() {
                        choice = Some(index);
                    }
                }
                (choice, ui.button("Cancel").clicked())
            })
            .inner
        });
        let (choice, cancel) = shown.inner;
        // A click beside it is not an answer.
        let cancel = cancel || shown.should_close() && ctx.input(|i| i.key_pressed(Key::Escape));
        if (choice.is_some() || cancel)
            && let Some(asked) = self.asked.take()
        {
            let values = asked.values;
            let _ = asked
                .reply
                .send(choice.map(|choice| Answer { values, choice }));
            // The terminal takes the keyboard again.
            if let Some(session) = self.tabs.get_mut(self.current).and_then(Tab::session_mut) {
                session.set_view(session.view);
            }
            ctx.request_repaint();
        }
    }

    fn dialogs(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let stay = match &mut dialog {
            Dialog::Connection(form) => {
                let done = form.show(ctx, &self.settings.profiles, self.keeper.is_encrypted());
                let stay = done.is_none();
                if let Some(Some(done)) = done {
                    self.connection_done(done);
                }
                stay
            }
            Dialog::Delete(id) => {
                let profile = self
                    .settings
                    .profiles
                    .iter()
                    .find(|profile| profile.id == *id);
                let title = profile.map(Profile::title).unwrap_or_default();
                let text = format!("{title} is taken out of your connections.");
                let answer = confirm(ctx, "Delete the connection?", &[text], "Delete");
                if answer == Some(true) {
                    self.settings.profiles.retain(|profile| profile.id != *id);
                    for profile in &mut self.settings.profiles {
                        profile.jump.take_if(|jump| *jump == *id);
                    }
                }
                answer.is_none()
            }
            Dialog::Leave(leave, holds) => {
                let text = if matches!(leave, Leave::Close(_)) {
                    "Close"
                } else {
                    "Exit"
                };
                let answer = confirm(
                    ctx,
                    "Something is not finished",
                    holds,
                    &format!("{text} anyway"),
                );
                if answer == Some(true) {
                    self.leave_now(ctx, leave.clone());
                }
                answer.is_none()
            }
            Dialog::Unlock(unlock) => {
                !unlock.show(ctx, &mut self.keeper, &mut self.settings, &self.hosts)
            }
            Dialog::SettingsFile(file) => {
                match file.show(ctx, &mut self.keeper, &mut self.settings) {
                    None => true,
                    Some(Closed::Done) => false,
                    Some(Closed::Unlock) => {
                        self.dialog = Some(Dialog::Unlock(Unlock::default()));
                        false
                    }
                }
            }
            Dialog::Import(import) => {
                let done = import.show(ctx);
                if done == Some(true) {
                    self.take_over(import);
                }
                done.is_none()
            }
            Dialog::About => {
                let (close, restart) = about::show(ctx, &mut self.update);
                if let Some(app) = restart {
                    self.leave(ctx, Leave::Restart(app));
                    return;
                }
                !close
            }
        };
        // Another one may have been opened by this one.
        if stay && self.dialog.is_none() {
            self.dialog = Some(dialog);
        } else if self.dialog.is_none()
            && let Some(session) = self.tabs.get_mut(self.current).and_then(Tab::session_mut)
        {
            session.set_view(session.view);
        }
    }

    fn connection_done(&mut self, done: Done) {
        let mut profile = done.profile;
        if done.keep {
            if profile.id == 0 {
                profile.id = self.settings.new_id();
            }
            let id = profile.id;
            match self.settings.profiles.iter_mut().find(|own| own.id == id) {
                Some(own) => own.clone_from(&profile),
                None => self.settings.profiles.push(profile.clone()),
            }
            self.chosen = Some(id);
            self.keep();
        }
        if done.connect {
            self.open(profile);
        }
    }

    fn take_over(&mut self, import: &Import) {
        let first = self.settings.new_id();
        let id = |index: usize| first + index as u64;
        for (index, (chosen, profile)) in import.found.iter().enumerate() {
            if *chosen {
                let mut profile = profile.clone();
                profile.id = id(index);
                // It has the number in the list, from 1.
                let jump = profile.jump.map(|number| number as usize - 1);
                profile.jump = jump
                    .filter(|jump| import.found.get(*jump).is_some_and(|(chosen, _)| *chosen))
                    .map(id);
                self.settings.profiles.push(profile);
            }
        }
        self.keep();
    }
}

impl Import {
    fn read() -> Self {
        let path = std::env::home_dir()
            .unwrap_or_default()
            .join(".ssh")
            .join("config");
        let read = std::fs::read_to_string(&path);
        let found = read
            .as_ref()
            .map(|text| ssh_config::read(text))
            .unwrap_or_default();
        Self {
            error: match read {
                Err(error) => Some(format!("{}: {error}", path.display())),
                Ok(_) if found.is_empty() => {
                    Some(format!("There are no servers in {}.", path.display()))
                }
                Ok(_) => None,
            },
            found: found.into_iter().map(|profile| (true, profile)).collect(),
        }
    }

    fn show(&mut self, ctx: &Context) -> Option<bool> {
        let shown = egui::Modal::new(Id::unique("import")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Take over from ~/.ssh/config");
            if let Some(error) = &self.error {
                ui.label(error);
            } else {
                ui.label("These are added to your connections, and kept in the settings file. The file of ssh is not changed.");
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for (chosen, profile) in &mut self.found {
                    let address = format!("{}@{}:{}", profile.user, profile.host, profile.port);
                    ui.checkbox(chosen, format!("{}  {}", profile.title(), address.trim_start_matches('@')));
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let any = self.found.iter().any(|(chosen, _)| *chosen);
                let add = ui.add_enabled(any, egui::Button::new("Add")).clicked();
                (add, ui.button("Cancel").clicked())
            })
            .inner
        });
        let (add, cancel) = shown.inner;
        (add || cancel || shown.should_close()).then_some(add)
    }
}

/// What the first page offers, and the group of commands for it.
const TOPICS: [(&str, &str); 12] = [
    ("Finding a problem", "What is wrong?"),
    ("Files and folders", "Files and folders"),
    ("Text and search", "Text and search"),
    ("Full disks", "Disks"),
    ("Services and logs", "Services and logs"),
    ("Network and ports", "Network"),
    ("Permissions", "Permissions"),
    ("Updates and packages", "Packages"),
    ("A new server", "New server"),
    ("Docker containers", "Docker"),
    ("Compose services", "Docker Compose"),
    ("Kubernetes pods", "Kubernetes"),
];

/// Takes all the space of a panel. Its size is that of its contents, so with
/// less than that it would get smaller each time it is shown.
fn fill(ui: &mut Ui) {
    ui.expand_to_include_rect(ui.max_rect());
}

/// A row in the middle. `width` is without the space between.
fn center(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let width = width + 2.0 * ui.spacing().item_spacing.x;
    ui.allocate_ui(egui::vec2(width, 26.0), |ui| ui.horizontal(add));
}

/// Returns the answer, or none while it is open.
fn confirm(ctx: &Context, title: &str, texts: &[String], yes: &str) -> Option<bool> {
    let shown = egui::Modal::new(Id::unique("confirm")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading(title);
        for text in texts {
            ui.label(text);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| (ui.button(yes).clicked(), ui.button("Cancel").clicked()))
            .inner
    });
    let (yes, cancel) = shown.inner;
    (yes || cancel || shown.should_close()).then_some(yes)
}

fn item(ui: &mut Ui, enabled: bool, text: &str, keys: Option<&KeyboardShortcut>) -> bool {
    let mut button = egui::Button::new(text);
    if let Some(keys) = keys {
        button = button.shortcut_text(ui.ctx().format_shortcut(keys));
    }
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Returns the tab, and whether its cross was clicked.
fn tab_button(ui: &mut Ui, tab: &Tab, chosen: bool) -> (egui::Response, bool) {
    const HEIGHT: f32 = 26.0;
    let visuals = ui.visuals().clone();
    let color = if chosen {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        tab.title(),
        egui::FontId::proportional(13.0),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(170.0);
    let text = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let state = tab
        .session()
        .and_then(|session| session.terminal.as_ref())
        .map(Terminal::state);
    let dot = if state.is_some() { 14.0 } else { 0.0 };
    let size = egui::vec2(10.0 + dot + text.size().x + 28.0, HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let at = egui::Rect::from_center_size(
        egui::pos2(rect.max.x - 13.0, rect.center().y),
        egui::vec2(16.0, 16.0),
    );
    let cross = ui.interact(
        at,
        ui.unique_id().with(("close", tab.id)),
        egui::Sense::click(),
    );
    let painter = ui.painter();
    if chosen {
        painter.rect_filled(rect, 3.0, visuals.widgets.inactive.weak_bg_fill);
        painter.hline(
            rect.x_range(),
            rect.max.y - 1.0,
            egui::Stroke::new(2.0, visuals.selection.bg_fill),
        );
    } else if response.hovered() || cross.hovered() {
        painter.rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
    }
    if let Some(state) = state {
        let color = match state {
            State::Connected => Color32::from_rgb(0x3F, 0xA8, 0x5B),
            State::Ended => Color32::from_rgb(0xC9, 0x4F, 0x4F),
            State::Waiting | State::Connecting => Color32::from_rgb(0xD3, 0x9B, 0x2E),
        };
        painter.circle_filled(egui::pos2(rect.min.x + 14.0, rect.center().y), 3.5, color);
    }
    let y = rect.center().y - text.size().y / 2.0;
    painter.galley(egui::pos2(rect.min.x + 10.0 + dot, y), text, color);
    if cross.hovered() {
        painter.rect_filled(at, 2.0, visuals.widgets.active.weak_bg_fill);
    }
    let stroke = egui::Stroke::new(
        1.2,
        if cross.hovered() {
            visuals.strong_text_color()
        } else {
            visuals.weak_text_color()
        },
    );
    let (c, d) = (at.center(), 3.5);
    painter.line_segment([c - egui::vec2(d, d), c + egui::vec2(d, d)], stroke);
    painter.line_segment([c + egui::vec2(-d, d), c + egui::vec2(d, -d)], stroke);
    let title = tab.title();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, chosen, &title));
    let clicked = cross.clicked();
    (response, clicked)
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.leaving {
            if self.update.installing() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if self.tabs.iter().any(|tab| tab.holds().is_some()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.leave(&ctx, Leave::Exit);
            }
        }
        let popup = egui::Popup::is_any_open(&ctx);
        let free = self.dialog.is_none() && self.asked.is_none();
        if free && !popup {
            self.shortcuts(&ctx);
        }
        self.set_title(&ctx);
        let fill = ui.visuals().panel_fill;
        Panel::top("menus")
            .frame(Frame::NONE.fill(fill))
            .show(ui, |ui| self.menus(ui));
        if self.show_side {
            Panel::left("side")
                .default_size(250.0)
                .size_range(180.0..=480.0)
                .show(ui, |ui| self.side(ui));
        }
        if !self.tabs.is_empty() {
            Panel::top("tabs").show(ui, |ui| self.tab_bar(ui));
        }
        if self.broadcast || self.keeper.error.is_some() {
            Panel::bottom("notices").show(ui, |ui| self.notices(ui));
        }
        // Keys belong to a dialog or a text field before the terminal.
        let free = self.dialog.is_none() && self.asked.is_none();
        let editor = matches!(self.tabs.get(self.current), Some(tab) if matches!(tab.content, Content::Editor(_)));
        let keys = free && !popup && (editor || !ctx.text_edit_focused());
        egui::CentralPanel::no_frame()
            .frame(Frame::NONE.fill(fill))
            .show(ui, |ui| self.content(ui, keys));
        self.dialogs(&ctx);
        self.ask(&ctx);
        self.keeper
            .update(&ctx, &mut self.settings, &self.hosts, false);
        chrome::edges(&ctx);
    }

    fn on_exit(&mut self) {
        self.keeper
            .update(&Context::default(), &mut self.settings, &self.hosts, true);
    }
}
