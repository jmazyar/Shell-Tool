//! The form for a connection.

use crate::field;
use eframe::egui;
use egui::Ui;
use shell_core::profile::{Kind, Profile};
use shell_core::{local, session};

/// Programs that connect to something, for the kind `Local`.
const PROGRAMS: [(&str, &str); 6] = [
    ("Shell in a container", "docker exec -it NAME sh"),
    ("New container", "docker run --rm -it alpine sh"),
    ("Shell in a Kubernetes pod", "kubectl exec -it POD -- sh"),
    ("Log of a Kubernetes pod", "kubectl logs -f POD"),
    ("PostgreSQL", "psql -h HOST -U USER DATABASE"),
    ("Linux on Windows (WSL)", "wsl"),
];

pub struct Form {
    pub profile: Profile,
    /// It was there before.
    old: bool,
    keep: bool,
    /// While it is typed.
    port: String,
    baud: String,
    ports: Vec<String>,
    shells: Vec<String>,
    keys: Vec<String>,
    first: bool,
}

pub struct Done {
    pub profile: Profile,
    pub keep: bool,
    pub connect: bool,
}

impl Form {
    pub fn new(profile: Profile, old: bool) -> Self {
        Self {
            port: profile.port.to_string(),
            baud: profile.baud.to_string(),
            profile,
            old,
            keep: old,
            ports: session::serial_ports(),
            shells: local::shells(),
            keys: keys(),
            first: true,
        }
    }

    /// `encrypted` is whether the settings file can keep passwords. Returns
    /// none while it is open.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        others: &[Profile],
        encrypted: bool,
    ) -> Option<Option<Done>> {
        let shown = egui::Modal::new(egui::Id::unique("connection")).show(ctx, |ui| {
            ui.set_width(500.0);
            ui.heading(if self.old { "Edit the connection" } else { "New connection" });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for kind in Kind::ALL {
                    let before = self.profile.kind;
                    let label = ui.selectable_label(before == kind, kind.name()).on_hover_text(kind.about());
                    if label.clicked() && before != kind {
                        if self.profile.port == before.port() {
                            self.port = kind.port().to_string();
                        }
                        if !before.has_host() || !kind.has_host() {
                            self.profile.host.clear();
                        }
                        self.profile.kind = kind;
                    }
                }
            });
            ui.weak(self.profile.kind.about());
            ui.add_space(6.0);
            egui::Grid::new("connection form").num_columns(2).spacing([10.0, 7.0]).min_col_width(110.0).show(ui, |ui| self.fields(ui, others));
            self.profile.port = self.port.trim().parse().unwrap_or(0);
            self.profile.baud = self.baud.trim().parse().unwrap_or(0);
            ui.add_space(6.0);
            if !self.old {
                ui.checkbox(&mut self.keep, "Keep it in the settings file next to the app");
            }
            let secret = !self.profile.password.is_empty() || !self.profile.passphrase.is_empty();
            if self.keep && secret && !encrypted {
                let text = "Passwords are only kept with a master password. Set one in File, Settings file.";
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            if matches!(self.profile.kind, Kind::Ftp | Kind::Telnet) {
                let text = "Everything is sent without encryption, the password too.";
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            if self.profile.kind == Kind::Ftps {
                ui.weak("With port 990, TLS starts at once. With others, it starts with a command, as most servers want it.");
            }
            let problem = self.profile.problem();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let fine = problem.is_none();
                let connect = ui.add_enabled(fine, egui::Button::new("Connect")).clicked();
                let save = (self.old || self.keep) && ui.add_enabled(fine, egui::Button::new("Only save")).clicked();
                let cancel = ui.button("Cancel").clicked();
                if let Some(problem) = problem {
                    ui.weak(problem);
                }
                (connect, save, cancel)
            })
            .inner
        });
        let (connect, save, cancel) = shown.inner;
        if connect || save {
            let mut profile = self.profile.clone();
            for text in [
                &mut profile.host,
                &mut profile.user,
                &mut profile.name,
                &mut profile.group,
            ] {
                *text = text.trim().to_owned();
            }
            return Some(Some(Done {
                profile,
                keep: self.keep,
                connect,
            }));
        }
        (cancel || shown.should_close()).then_some(None)
    }

    fn fields(&mut self, ui: &mut Ui, others: &[Profile]) {
        const WIDTH: f32 = 360.0;
        let profile = &mut self.profile;
        let kind = profile.kind;
        let line = |ui: &mut Ui, label: &str, text: &mut String, hint: &str| {
            ui.label(label);
            let edit = egui::TextEdit::singleline(text)
                .desired_width(WIDTH)
                .hint_text(hint.to_owned());
            let response = field::show(ui, edit);
            ui.end_row();
            response
        };
        if kind.has_host() {
            ui.label("Host");
            ui.horizontal(|ui| {
                let edit =
                    egui::TextEdit::singleline(&mut profile.host).desired_width(WIDTH - 104.0);
                let host = field::show(ui, edit.hint_text("server.example.com"));
                if self.first {
                    host.request_focus();
                }
                ui.label("Port");
                field::show(
                    ui,
                    egui::TextEdit::singleline(&mut self.port).desired_width(56.0),
                );
            });
            ui.end_row();
        }
        self.first = false;
        if kind.has_user() {
            line(ui, "User", &mut profile.user, "asked for when empty");
            ui.label("Password");
            let edit = egui::TextEdit::singleline(&mut profile.password).password(true);
            field::show(
                ui,
                edit.desired_width(WIDTH).hint_text("asked for when needed"),
            );
            ui.end_row();
        }
        if kind.is_ssh() {
            ui.label("Key file");
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut profile.key).desired_width(WIDTH - 82.0);
                field::show(ui, edit.hint_text("~/.ssh/id_ed25519"));
                ui.add_enabled_ui(!self.keys.is_empty(), |ui| {
                    ui.menu_button("Choose", |ui| {
                        for key in &self.keys {
                            if ui.button(key).clicked() {
                                profile.key.clone_from(key);
                            }
                        }
                    });
                });
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut profile.agent, "Use the keys of the SSH agent too");
            ui.end_row();
            ui.label("Go through");
            let title = |id: Option<u64>| {
                let jump = others.iter().find(|other| Some(other.id) == id);
                jump.map_or("Nothing, directly".to_owned(), Profile::title)
            };
            egui::ComboBox::from_id_salt("jump")
                .width(WIDTH)
                .selected_text(title(profile.jump))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut profile.jump, None, title(None));
                    for other in others
                        .iter()
                        .filter(|other| other.kind.is_ssh() && other.id != profile.id)
                    {
                        ui.selectable_value(&mut profile.jump, Some(other.id), other.title());
                    }
                });
            ui.end_row();
            ui.label("Forwarded ports");
            let edit = egui::TextEdit::multiline(&mut profile.forwards)
                .desired_rows(1)
                .desired_width(WIDTH);
            let hint = "8080:localhost:80 or socks 1080, one in each line";
            field::show(ui, edit.hint_text(hint)).on_hover_text(
                "8080:localhost:80 makes port 80 of the server reachable on port 8080 of this computer. \
                 socks 1080 is a proxy that goes through the server.",
            );
            ui.end_row();
        }
        match kind {
            Kind::Serial => {
                ui.label("Port");
                ui.horizontal(|ui| {
                    let edit =
                        egui::TextEdit::singleline(&mut profile.host).desired_width(WIDTH - 82.0);
                    field::show(
                        ui,
                        edit.hint_text(if cfg!(windows) {
                            "COM3"
                        } else {
                            "/dev/ttyUSB0"
                        }),
                    );
                    ui.add_enabled_ui(!self.ports.is_empty(), |ui| {
                        ui.menu_button("Choose", |ui| {
                            for port in &self.ports {
                                if ui.button(port).clicked() {
                                    profile.host.clone_from(port);
                                }
                            }
                        });
                    });
                });
                ui.end_row();
                line(ui, "Speed", &mut self.baud, "115200");
            }
            Kind::Local => {
                ui.label("Program");
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut profile.command)
                        .desired_width(WIDTH - 82.0);
                    field::show(ui, edit.hint_text("your shell"));
                    ui.menu_button("Choose", |ui| {
                        for shell in &self.shells {
                            if ui.button(shell).clicked() {
                                profile.command.clone_from(shell);
                            }
                        }
                        ui.separator();
                        for (about, program) in PROGRAMS {
                            if ui.button(about).on_hover_text(program).clicked() {
                                program.clone_into(&mut profile.command);
                            }
                        }
                    });
                });
                ui.end_row();
            }
            _ => {}
        }
        if kind.has_files() || kind == Kind::Local {
            line(ui, "Start folder", &mut profile.folder, "the home folder");
        }
        if kind.has_terminal() && kind != Kind::Local {
            line(
                ui,
                "First command",
                &mut profile.command,
                "typed after connecting",
            );
        }
        if self.old || self.keep {
            line(ui, "Name", &mut profile.name, "the address");
            line(ui, "Group", &mut profile.group, "such as Work");
        }
    }
}

/// The private keys in `~/.ssh`: those with a public key beside them.
fn keys() -> Vec<String> {
    let folder = std::env::home_dir().map(|home| home.join(".ssh"));
    let Some(list) = folder.and_then(|folder| std::fs::read_dir(folder).ok()) else {
        return Vec::new();
    };
    let mut keys: Vec<_> = list
        .flatten()
        .filter_map(|file| {
            file.file_name()
                .to_str()?
                .strip_suffix(".pub")
                .map(str::to_owned)
        })
        .map(|name| format!("~/.ssh/{name}"))
        .collect();
    keys.sort();
    keys
}
