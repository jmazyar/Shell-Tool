//! Forms that put together commands, and files for Docker Compose, Kubernetes,
//! Terraform, Ansible, and more.

use crate::field;
use crate::library::Filling;
use eframe::egui;
use egui::Ui;
use shell_core::ansible::{self, Playbook};
use shell_core::commands::RECIPES;
use shell_core::compose::{PRESETS, Stack};
use shell_core::kubernetes::{App, KINDS, SERVICES};
use shell_core::linux::{DAYS, EVERY, Linux, PACK, THEN, TYPES, Task};
use shell_core::terraform::{PROVIDERS, Project, STATES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Linux,
    Compose,
    Kubernetes,
    Terraform,
    Ansible,
    Other,
}

impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Linux,
        Self::Compose,
        Self::Kubernetes,
        Self::Terraform,
        Self::Ansible,
        Self::Other,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Linux => "Linux command",
            Self::Compose => "Docker Compose",
            Self::Kubernetes => "Kubernetes",
            Self::Terraform => "Terraform",
            Self::Ansible => "Ansible",
            Self::Other => "More files",
        }
    }
}

pub enum Wanted {
    /// Open a file with this name and text in the editor.
    Open(String, String),
    /// Type a command in the terminal.
    Command(String),
}

pub struct Builder {
    pub kind: Kind,
    linux: Linux,
    stack: Stack,
    app: App,
    project: Project,
    playbook: Playbook,
    filling: Filling,
}

impl Builder {
    pub fn new(kind: Kind) -> Self {
        let first = RECIPES
            .iter()
            .position(|recipe| recipe.file.is_some())
            .unwrap_or(0);
        Self {
            kind,
            linux: Linux::default(),
            stack: Stack::default(),
            app: App::default(),
            project: Project::default(),
            playbook: Playbook::default(),
            filling: Filling::new(first, RECIPES[first].text),
        }
    }

    /// `terminal` is whether there is one to type in.
    pub fn show(&mut self, ui: &mut Ui, terminal: bool) -> Option<Wanted> {
        egui::Panel::top(ui.unique_id().with("kinds")).show(ui, |ui| {
            ui.horizontal(|ui| {
                for kind in Kind::ALL {
                    ui.selectable_value(&mut self.kind, kind, kind.title());
                }
            });
        });
        let half = ui.available_width() * 0.5;
        egui::Panel::left(ui.unique_id().with("form"))
            .default_size(half)
            .size_range(300.0..=900.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| match self.kind {
                        Kind::Linux => self.linux(ui),
                        Kind::Compose => self.compose(ui),
                        Kind::Kubernetes => self.kubernetes(ui),
                        Kind::Terraform => self.terraform(ui),
                        Kind::Ansible => self.ansible(ui),
                        Kind::Other => self.other(ui),
                    });
            });
        let margin = egui::Margin::symmetric(8, 4);
        let frame = egui::Frame::NONE.inner_margin(margin);
        let (name, text, problems) = match self.kind {
            Kind::Linux => return frame.show(ui, |ui| self.command(ui, terminal)).inner,
            Kind::Compose => ("compose.yaml", self.stack.write(), self.stack.problems()),
            Kind::Kubernetes => ("app.yaml", self.app.write(), self.app.problems()),
            Kind::Terraform => ("main.tf", self.project.write(), self.project.problems()),
            Kind::Ansible => (
                "playbook.yml",
                self.playbook.write(),
                self.playbook.problems(),
            ),
            Kind::Other => {
                let file = RECIPES[self.filling.index].file.unwrap_or("file");
                (
                    file.rsplit('/').next().unwrap_or(file),
                    self.filling.text() + "\n",
                    Vec::new(),
                )
            }
        };
        frame
            .show(ui, |ui| preview(ui, name, &text, &problems))
            .inner
    }

    fn linux(&mut self, ui: &mut Ui) {
        let linux = &mut self.linux;
        ui.horizontal_wrapped(|ui| {
            for task in Task::ALL {
                ui.selectable_value(&mut linux.task, task, task.title())
                    .on_hover_text(task.program());
            }
        });
        ui.add_space(6.0);
        grid(ui, linux.task.title(), |ui| match linux.task {
            Task::Find => {
                line(ui, "In the folder", &mut linux.folder, "this one");
                line(ui, "Name", &mut linux.name, "*.log");
                choice(ui, "What", &mut linux.types, TYPES);
                line(ui, "Larger than", &mut linux.larger, "MB");
                line(ui, "Changed in the last", &mut linux.changed, "days");
                line(ui, "Older than", &mut linux.older, "days");
                choice(ui, "Then", &mut linux.then, THEN);
            }
            Task::Search => {
                line(ui, "Text", &mut linux.text, "");
                line(ui, "In the folder", &mut linux.folder, "this one");
                line(ui, "Only in files", &mut linux.name, "*.conf");
                lines(
                    ui,
                    "Not in folders",
                    &mut linux.skip,
                    "node_modules, one in each line",
                );
                check(ui, &mut linux.any_case, "Capital letters do not matter");
                check(ui, &mut linux.whole_words, "Only whole words");
                check(ui, &mut linux.only_names, "Only the names of the files");
                check(
                    ui,
                    &mut linux.plain_text,
                    "Take the text as it is, not as a pattern",
                );
            }
            Task::Pack => {
                choice(ui, "What to do", &mut linux.pack, PACK);
                line(ui, "Archive", &mut linux.archive, "backup.tar.gz");
                if linux.pack == PACK[0] {
                    lines(
                        ui,
                        "Pack these",
                        &mut linux.items,
                        "files and folders, one in each line",
                    );
                    lines(
                        ui,
                        "Leave out",
                        &mut linux.skip,
                        "node_modules, one in each line",
                    );
                } else if linux.pack == PACK[1] {
                    line(ui, "Into the folder", &mut linux.to, "this one");
                }
            }
            Task::Copy => {
                line(ui, "From", &mut linux.from, "/srv/data");
                line(ui, "To", &mut linux.to, "user@host:/backup");
                line(ui, "SSH port", &mut linux.port, "22");
                lines(ui, "Leave out", &mut linux.skip, "*.tmp, one in each line");
                check(
                    ui,
                    &mut linux.contents,
                    "What is in the folder, not the folder itself",
                );
                check(
                    ui,
                    &mut linux.equal,
                    "Delete in the target what is not in the source",
                );
                check(
                    ui,
                    &mut linux.compress,
                    "Compress on the way, for slow networks",
                );
                check(ui, &mut linux.try_first, "Only show what it would do");
            }
            Task::Rights => {
                line(ui, "File or folder", &mut linux.path, "script.sh");
                for (index, who) in ["Owner", "Group", "Others"].into_iter().enumerate() {
                    ui.label(who);
                    ui.horizontal(|ui| {
                        for (offset, what) in ["read", "write", "run"].into_iter().enumerate() {
                            ui.checkbox(&mut linux.rights[index * 3 + offset], what);
                        }
                    });
                    ui.end_row();
                }
                ui.label("As a number");
                ui.monospace(linux.mode());
                ui.end_row();
                line(ui, "New owner", &mut linux.owner, "user:group, or empty");
                check(ui, &mut linux.inside, "For everything in the folder, too");
            }
            Task::Plan => {
                line(ui, "Command", &mut linux.command, "/home/me/backup.sh");
                choice(ui, "Every", &mut linux.every, EVERY);
                match EVERY.iter().position(|every| *every == linux.every) {
                    Some(0) => line(ui, "Minutes", &mut linux.minutes, "15"),
                    Some(3) => choice(ui, "On", &mut linux.day, DAYS),
                    Some(4) => line(ui, "On day", &mut linux.date, "1"),
                    _ => {}
                }
                if [EVERY[2], EVERY[3], EVERY[4]].contains(&linux.every.as_str()) {
                    line(ui, "At", &mut linux.time, "03:00");
                }
                line(ui, "Write output to", &mut linux.log, "/home/me/backup.log");
                if let Ok(text) = linux.cron_line() {
                    ui.label("Line for cron");
                    ui.add(egui::Label::new(egui::RichText::new(text).monospace()).wrap());
                    ui.end_row();
                }
            }
        });
        ui.add_space(4.0);
        ui.checkbox(&mut linux.root, "As root, with sudo");
    }

    /// The command that the form gives.
    fn command(&self, ui: &mut Ui, terminal: bool) -> Option<Wanted> {
        let command = self.linux.write();
        let mut wanted = None;
        ui.horizontal(|ui| {
            let on = command.is_ok();
            let put = ui.add_enabled(on && terminal, egui::Button::new("Type in the terminal"));
            let put = put.on_disabled_hover_text(if on {
                "Needs an open terminal"
            } else {
                "Something is missing"
            });
            let copy = ui.add_enabled(on, egui::Button::new("Copy")).clicked();
            if let Ok(command) = &command {
                if put.clicked() {
                    wanted = Some(Wanted::Command(command.clone()));
                }
                if copy {
                    ui.ctx().copy_text(command.clone());
                }
            }
        });
        ui.add_space(6.0);
        match &command {
            Ok(command) => {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(egui::RichText::new(command).monospace()).wrap());
                });
                let color = if self.linux.is_careful() {
                    ui.visuals().warn_fg_color
                } else {
                    ui.visuals().text_color()
                };
                ui.colored_label(color, self.linux.about());
            }
            Err(missing) => {
                ui.weak(*missing);
            }
        }
        wanted
    }

    fn compose(&mut self, ui: &mut Ui) {
        grid(ui, "stack", |ui| {
            line(
                ui,
                "Project name",
                &mut self.stack.name,
                "the name of the folder",
            );
        });
        ui.add_space(4.0);
        ui.label("Add a service");
        ui.horizontal_wrapped(|ui| {
            for (title, _) in PRESETS {
                if ui.small_button(*title).clicked() {
                    self.stack.add(title);
                }
            }
        });
        let variables = self.stack.variables();
        if !variables.is_empty() {
            ui.add_space(6.0);
            ui.label("Passwords are read from a file named .env beside it. It needs a line for each of these:");
            let text: Vec<_> = variables.iter().map(|name| format!("{name}=")).collect();
            ui.horizontal(|ui| {
                ui.monospace(text.join("  "));
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(text.join("\n"));
                }
            });
        }
        let mut remove = None;
        for (index, service) in self.stack.services.iter_mut().enumerate() {
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong(&service.name);
                if ui.small_button("Remove").clicked() {
                    remove = Some(index);
                }
            });
            grid(ui, index, |ui| {
                line(ui, "Name", &mut service.name, "");
                line(ui, "Image", &mut service.image, "nginx:alpine");
                lines(ui, "Ports", &mut service.ports, "8080:80");
                lines(
                    ui,
                    "Volumes",
                    &mut service.volumes,
                    "data:/data or ./folder:/data",
                );
                lines(ui, "Variables", &mut service.environment, "NAME=value");
                line(ui, "Command", &mut service.command, "that of the image");
                line(
                    ui,
                    "Health check",
                    &mut service.health,
                    "a command that works when the service does",
                );
                lines(
                    ui,
                    "Starts after",
                    &mut service.needs,
                    "the name of another service",
                );
                line(ui, "Most memory", &mut service.memory, "512M");
            });
        }
        if let Some(index) = remove {
            self.stack.services.remove(index);
        }
    }

    fn kubernetes(&mut self, ui: &mut Ui) {
        let app = &mut self.app;
        grid(ui, "kubernetes", |ui| {
            choice(ui, "Kind", &mut app.kind, KINDS);
            line(ui, "Name", &mut app.name, "");
            line(ui, "Namespace", &mut app.namespace, "default");
            if !app.namespace.trim().is_empty() {
                check(ui, &mut app.make_namespace, "Create the namespace");
            }
            line(ui, "Image", &mut app.image, "nginx:alpine");
            line(ui, "Command", &mut app.command, "that of the image");
            match app.kind.as_str() {
                "Deployment" | "StatefulSet" => {
                    line(ui, "Pods", &mut app.replicas, "1");
                    line(
                        ui,
                        "Most pods",
                        &mut app.most_replicas,
                        "empty: no automatic scaling",
                    );
                }
                "CronJob" => line(ui, "Schedule", &mut app.schedule, "0 3 * * *"),
                _ => {}
            }
            lines(
                ui,
                "Settings",
                &mut app.settings,
                "NAME=value, in a ConfigMap",
            );
            lines(ui, "Secrets", &mut app.secrets, "NAME=value, in a Secret");
            line(
                ui,
                "Processor",
                &mut app.cpu,
                "100m is a tenth of a processor",
            );
            line(ui, "Memory", &mut app.memory, "128Mi");
            line(ui, "Most memory", &mut app.most_memory, "256Mi");
            line(ui, "Disk", &mut app.disk, "empty: no disk. 10Gi");
            if !app.disk.trim().is_empty() {
                line(ui, "Disk folder", &mut app.disk_folder, "/data");
            }
            if app.stays() {
                line(ui, "Port", &mut app.port, "80");
                choice(ui, "Service", &mut app.service, SERVICES);
                line(
                    ui,
                    "Health page",
                    &mut app.probe,
                    "empty: no checks. /healthz",
                );
                line(
                    ui,
                    "Domain",
                    &mut app.domain,
                    "empty: no Ingress. app.example.com",
                );
                if !app.domain.trim().is_empty() {
                    line(ui, "Ingress class", &mut app.ingress_class, "nginx");
                    check(ui, &mut app.tls, "With a certificate, from a secret");
                }
            }
        });
        if !app.secrets.trim().is_empty() {
            ui.add_space(6.0);
            ui.weak("A Secret in a file can be read by everyone who has the file. Do not put it in Git.");
        }
    }

    fn terraform(&mut self, ui: &mut Ui) {
        let project = &mut self.project;
        let before = project.provider.clone();
        grid(ui, "terraform", |ui| {
            choice(ui, "Provider", &mut project.provider, PROVIDERS);
            if project.provider != before {
                project.suggest();
            }
            line(ui, "Name", &mut project.name, "web");
            if project.is_docker() {
                line(ui, "Image", &mut project.image, "nginx:alpine");
            } else {
                line(ui, "Region", &mut project.region, "");
                line(ui, "Size", &mut project.size, "");
                if project.provider == "Hetzner Cloud" {
                    line(ui, "Image", &mut project.image, "ubuntu-24.04");
                }
                line(ui, "Public key", &mut project.key, "~/.ssh/id_ed25519.pub");
                line(ui, "SSH allowed from", &mut project.admin, "203.0.113.7/32");
            }
            line(ui, "Open ports", &mut project.ports, "80, 443");
            choice(ui, "State", &mut project.state, STATES);
            if project.state == STATES[1] {
                line(ui, "Bucket", &mut project.bucket, "");
            }
        });
        ui.add_space(6.0);
        ui.weak("The state can have passwords in it. Do not put it in Git.");
    }

    fn ansible(&mut self, ui: &mut Ui) {
        let playbook = &mut self.playbook;
        grid(ui, "ansible", |ui| {
            line(ui, "Name", &mut playbook.name, "Set up the servers");
            line(ui, "Hosts", &mut playbook.hosts, "all, or a group");
            check(ui, &mut playbook.root, "As root");
            check(ui, &mut playbook.update, "Bring all packages up to date");
            lines(ui, "Packages", &mut playbook.packages, "one in each line");
            choice(
                ui,
                "With them",
                &mut playbook.packages_state,
                ansible::STATES,
            );
            lines(ui, "Users", &mut playbook.users, "name=public key for SSH");
            lines(ui, "Folders", &mut playbook.folders, "/opt/app");
            lines(
                ui,
                "Repositories",
                &mut playbook.repositories,
                "https://example.com/app.git=/opt/app",
            );
            lines(
                ui,
                "Files",
                &mut playbook.files,
                "files/app.conf=/etc/app.conf",
            );
            lines(ui, "Commands", &mut playbook.commands, "one in each line");
            lines(ui, "Services", &mut playbook.services, "one in each line");
            line(ui, "Open ports", &mut playbook.ports, "80, 443, 53/udp");
        });
        ui.add_space(6.0);
        ui.weak(
            "Files that end with .j2 are templates. When a file changes, the services are \
             restarted. Commands run each time. Repositories need the \
             package git. Open ports turn on the firewall of Debian and \
             Ubuntu, and SSH stays open.",
        );
        ui.add_space(4.0);
        ui.weak(
            "The addresses of the servers are in an inventory. There is one in \"More files\". \
             Users with a key and ports need the full package \"ansible\", not only \
             \"ansible-core\".",
        );
    }

    fn other(&mut self, ui: &mut Ui) {
        for (index, recipe) in RECIPES.iter().enumerate() {
            let Some(file) = recipe.file else {
                continue;
            };
            let open = self.filling.index == index;
            let title = format!("{}: {}", recipe.kind.title(), recipe.title);
            if ui
                .selectable_label(open, title)
                .on_hover_text(file)
                .clicked()
                && !open
            {
                self.filling = Filling::new(index, recipe.text);
            }
            ui.weak(recipe.about);
            if self.filling.index == index {
                self.filling.show(ui);
            }
            ui.add_space(4.0);
        }
    }
}

fn grid(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, add: impl FnOnce(&mut Ui)) {
    let grid = egui::Grid::new(("form", id))
        .num_columns(2)
        .spacing([10.0, 6.0]);
    grid.min_col_width(96.0).show(ui, add);
}

fn line(ui: &mut Ui, label: &str, text: &mut String, hint: &str) {
    ui.label(label);
    let width = ui.available_width().max(150.0) - 10.0;
    field::show(
        ui,
        egui::TextEdit::singleline(text)
            .hint_text(hint.to_owned())
            .desired_width(width),
    );
    ui.end_row();
}

fn lines(ui: &mut Ui, label: &str, text: &mut String, hint: &str) {
    ui.label(label);
    let width = ui.available_width().max(150.0) - 10.0;
    let rows = text.lines().count().max(1);
    let edit = egui::TextEdit::multiline(text)
        .desired_rows(rows)
        .desired_width(width);
    field::show(ui, edit.hint_text(hint.to_owned()));
    ui.end_row();
}

fn choice(ui: &mut Ui, label: &str, value: &mut String, all: &[&str]) {
    ui.label(label);
    egui::ComboBox::from_id_salt(label.to_owned())
        .width(200.0)
        .selected_text(value.as_str())
        .show_ui(ui, |ui| {
            for one in all {
                ui.selectable_value(value, (*one).to_owned(), *one);
            }
        });
    ui.end_row();
}

fn check(ui: &mut Ui, on: &mut bool, label: &str) {
    ui.label("");
    ui.checkbox(on, label);
    ui.end_row();
}

/// The file as it would be, and buttons for it. Returns it to be opened.
fn preview(
    ui: &mut Ui,
    name: &str,
    text: &str,
    problems: &[impl std::fmt::Display],
) -> Option<Wanted> {
    let mut open = None;
    ui.horizontal(|ui| {
        ui.strong(name);
        let button = egui::Button::new("Open in the editor");
        if ui
            .add(button)
            .on_hover_text("To change it, and to save it on this computer or a server")
            .clicked()
        {
            open = Some(Wanted::Open(name.to_owned(), text.to_owned()));
        }
        if ui.button("Copy").clicked() {
            ui.ctx().copy_text(text.to_owned());
        }
    });
    for problem in problems {
        ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {problem}"));
    }
    ui.separator();
    egui::ScrollArea::both()
        .auto_shrink(false)
        .id_salt("preview")
        .show(ui, |ui| {
            let mut shown = text;
            let edit = egui::TextEdit::multiline(&mut shown)
                .code_editor()
                .desired_width(f32::INFINITY);
            ui.add(edit.frame(egui::Frame::NONE));
        });
    open
}
