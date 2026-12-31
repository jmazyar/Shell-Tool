//! Shows what the computer of a terminal is doing. It only reads. Whatever
//! changes something is typed in the terminal, where the user presses Enter.

use crate::field;
use crate::pane::file_size;
use crate::task::Task;
use eframe::egui;
use egui::{Align2, Color32, FontId, RichText, Sense, Ui, vec2};
use shell_core::files::quoted;
use shell_core::link::Link;
use shell_core::system::{self, Container, Line, Overview, Port, Processes, Service};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Overview,
    Processes,
    Services,
    Logs,
    Ports,
    Containers,
}

impl Page {
    const ALL: [(Self, &str); 6] = [
        (Self::Overview, "Overview"),
        (Self::Processes, "Processes"),
        (Self::Services, "Services"),
        (Self::Logs, "Logs"),
        (Self::Ports, "Ports"),
        (Self::Containers, "Containers"),
    ];

    /// How long until it is read again, so that it costs the server little.
    fn wait(self) -> Duration {
        Duration::from_secs(match self {
            Self::Overview | Self::Processes => 2,
            Self::Logs | Self::Containers => 5,
            Self::Services | Self::Ports => 10,
        })
    }
}

enum Report {
    Overview(Box<Overview>),
    Processes(Processes),
    Services(Vec<Service>),
    Logs(Vec<Line>, Option<Vec<String>>),
    Ports(Vec<Port>),
    Containers(String, Vec<Container>),
}

/// What the lines are drawn from: the last two minutes.
const HISTORY: usize = 60;

pub struct SystemView {
    page: Page,
    task: Option<Task<Report>>,
    /// When the page was read, or should be at once.
    read: Option<Instant>,
    pause: bool,
    error: Option<String>,
    search: String,
    chosen: Option<String>,
    overview: Option<Box<Overview>>,
    /// Processors and memory, from 0 to 1.
    history: Vec<(f32, f32)>,
    /// Bytes in a second that come and go.
    network: (f64, f64),
    since: Instant,
    processes: Option<Arc<Processes>>,
    by_memory: bool,
    services: Vec<Service>,
    logs: Vec<Line>,
    log_files: Option<Vec<String>>,
    log: system::Wanted,
    ports: Vec<Port>,
    containers: (String, Vec<Container>),
}

/// One cell of a table.
struct Cell {
    text: String,
    color: Option<Color32>,
}

fn cell(text: impl Into<String>) -> Cell {
    Cell {
        text: text.into(),
        color: None,
    }
}

fn colored(text: impl Into<String>, color: Color32) -> Cell {
    Cell {
        text: text.into(),
        color: Some(color),
    }
}

impl SystemView {
    pub fn new() -> Self {
        Self {
            page: Page::Overview,
            task: None,
            read: None,
            pause: false,
            error: None,
            search: String::new(),
            chosen: None,
            overview: None,
            history: Vec::new(),
            network: (0.0, 0.0),
            since: Instant::now(),
            processes: None,
            by_memory: false,
            services: Vec::new(),
            logs: Vec::new(),
            log_files: None,
            log: system::Wanted::default(),
            ports: Vec::new(),
            containers: Default::default(),
        }
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.again();
        self.error = None;
        self.search.clear();
        self.chosen = None;
    }

    /// Reads the page at once. What is still on its way is not waited for.
    fn again(&mut self) {
        self.read = None;
        self.task = None;
    }

    fn start(&mut self, link: &Arc<Link>) {
        let (page, link) = (self.page, Arc::clone(link));
        let before = self.processes.clone();
        let (log, no_files) = (self.log.clone(), self.log_files.is_none());
        let task = Task::start(move |_| {
            Ok(match page {
                Page::Overview => Report::Overview(Box::new(system::overview(&link)?)),
                Page::Processes => Report::Processes(system::processes(&link, before.as_deref())?),
                Page::Services => Report::Services(system::services(&link)?),
                Page::Logs => {
                    let files = no_files.then(|| system::log_files(&link).unwrap_or_default());
                    Report::Logs(system::logs(&link, &log)?, files)
                }
                Page::Ports => Report::Ports(system::ports(&link)?),
                Page::Containers => {
                    let (tool, list) = system::containers(&link)?;
                    Report::Containers(tool, list)
                }
            })
        });
        match task {
            Ok(task) => self.task = Some(task),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn take(&mut self) {
        let Some(result) = self.task.as_ref().and_then(Task::take) else {
            return;
        };
        self.task = None;
        self.read = Some(Instant::now());
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        self.error = None;
        match report {
            Report::Overview(now) => {
                if let Some(before) = &self.overview {
                    let memory = 1.0 - now.free_memory as f32 / now.memory.max(1) as f32;
                    self.history.push((now.work.since(before.work), memory));
                    if self.history.len() > HISTORY {
                        self.history.remove(0);
                    }
                    let all = |o: &Overview| {
                        o.network.values().fold((0, 0), |sum: (u64, u64), card| {
                            (sum.0 + card.0, sum.1 + card.1)
                        })
                    };
                    let (new, old) = (all(&now), all(before));
                    let seconds = self.since.elapsed().as_secs_f64().max(0.1);
                    self.network = (
                        new.0.saturating_sub(old.0) as f64 / seconds,
                        new.1.saturating_sub(old.1) as f64 / seconds,
                    );
                }
                self.since = Instant::now();
                self.overview = Some(now);
            }
            Report::Processes(now) => self.processes = Some(Arc::new(now)),
            Report::Services(now) => self.services = now,
            Report::Logs(now, files) => {
                self.logs = now;
                if files.is_some() {
                    self.log_files = files;
                }
            }
            Report::Ports(now) => self.ports = now,
            Report::Containers(tool, now) => self.containers = (tool, now),
        }
    }

    /// Returns a command to type in the terminal.
    pub fn show(&mut self, ui: &mut Ui, link: &Arc<Link>, connected: bool) -> Option<String> {
        self.take();
        if connected && self.task.is_none() {
            let wait = self.page.wait();
            match self.read {
                None => self.start(link),
                Some(read) if !self.pause && read.elapsed() >= wait => self.start(link),
                Some(read) if !self.pause => {
                    ui.ctx()
                        .request_repaint_after(wait.saturating_sub(read.elapsed()));
                }
                Some(_) => {}
            }
        }
        if self.task.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        let mut command = None;
        let frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 5));
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                for (page, title) in Page::ALL {
                    if ui.selectable_label(self.page == page, title).clicked() && self.page != page
                    {
                        self.go(page);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut self.pause, "Pause")
                        .on_hover_text("Do not read it again by itself");
                    if ui.button("⟲").on_hover_text("Read again").clicked() {
                        self.again();
                    }
                    if self.task.is_some() && self.read.is_none() {
                        ui.add(egui::Spinner::new().size(13.0));
                    }
                });
            });
            ui.separator();
            if !connected {
                ui.weak("The terminal is not connected.");
                return;
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().warn_fg_color, error);
            }
            match self.page {
                Page::Overview => self.show_overview(ui, &mut command),
                Page::Processes => self.show_processes(ui, &mut command),
                Page::Services => self.show_services(ui, &mut command),
                Page::Logs => self.show_logs(ui, &mut command),
                Page::Ports => self.show_ports(ui, &mut command),
                Page::Containers => self.show_containers(ui, &mut command),
            }
        });
        command
    }

    fn show_overview(&mut self, ui: &mut Ui, command: &mut Option<String>) {
        let Some(now) = &self.overview else {
            return;
        };
        let mut to = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(&now.name);
                ui.label(&now.system);
                ui.weak(format!("Linux {}", now.kernel));
                ui.weak(format!("Runs for {}", span(now.uptime)));
            });
            let warn = ui.visuals().warn_fg_color;
            if !now.failed.is_empty() {
                let text = format!("⚠ {} failed: {}", if now.failed.len() == 1 { "A service" } else { "Services" }, now.failed.join(", "));
                if ui.add(egui::Label::new(RichText::new(text).color(warn)).sense(Sense::click())).clicked() {
                    to = Some(Page::Services);
                }
            }
            if now.restart {
                ui.colored_label(warn, "⚠ Updates wait for a restart of the computer.");
            }
            ui.add_space(6.0);
            let (load, memory) = self.history.last().copied().unwrap_or((0.0, 1.0 - now.free_memory as f32 / now.memory.max(1) as f32));
            let width = ((ui.available_width() - 12.0) / 2.0).max(120.0);
            ui.horizontal(|ui| {
                let text = format!("{:.0} %  of {} processors", load * 100.0, now.processors);
                let points: Vec<_> = self.history.iter().map(|(load, _)| *load).collect();
                if graph(ui, width, "Processor", &text, &points) {
                    to = Some(Page::Processes);
                }
                let used = now.memory.saturating_sub(now.free_memory);
                let text = format!("{:.0} %  {} of {}", memory * 100.0, file_size(used), file_size(now.memory));
                let points: Vec<_> = self.history.iter().map(|(_, memory)| *memory).collect();
                if graph(ui, width, "Memory", &text, &points) {
                    self.by_memory = true;
                    to = Some(Page::Processes);
                }
            });
            ui.add_space(6.0);
            egui::Grid::new("values").num_columns(2).spacing([18.0, 5.0]).show(ui, |ui| {
                ui.label("Load");
                ui.label(&now.load).on_hover_text("How many programs run or wait, in the last 1, 5, and 15 minutes. More than there are processors is much.");
                ui.end_row();
                ui.label("Network");
                ui.label(format!("{}/s in,  {}/s out", file_size(self.network.0 as u64), file_size(self.network.1 as u64)));
                ui.end_row();
                if now.swap > 0 {
                    ui.label("Swap");
                    ui.label(format!("{} of {}", file_size(now.swap.saturating_sub(now.free_swap)), file_size(now.swap)));
                    ui.end_row();
                }
                if !now.users.is_empty() {
                    ui.label("Signed in");
                    let names: Vec<_> = now.users.iter().filter_map(|line| line.split_whitespace().next()).collect();
                    ui.label(names.join(", ")).on_hover_text(now.users.join("\n"));
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            for disk in &now.disks {
                ui.horizontal(|ui| {
                    let bar = egui::ProgressBar::new(disk.used).desired_width(150.0).show_percentage();
                    // Services begin to fail when a disk is full.
                    ui.add(if disk.used >= 0.9 { bar.fill(Color32::from_rgb(0xC9, 0x4F, 0x4F)) } else { bar });
                    ui.label(&disk.place).on_hover_text(&disk.device);
                    ui.weak(format!("{} free of {}", file_size(disk.free), file_size(disk.all)));
                    if ui.small_button("What takes the space?").clicked() {
                        *command = Some(format!("sudo du -xh --max-depth=2 {} 2>/dev/null | sort -h | tail -n 25", quoted(&disk.place)));
                    }
                });
            }
        });
        if let Some(page) = to {
            self.go(page);
        }
    }

    fn search(&mut self, ui: &mut Ui) {
        let edit = egui::TextEdit::singleline(&mut self.search)
            .hint_text("Search")
            .desired_width(180.0);
        field::show(ui, edit);
    }

    fn fits(&self, texts: &[&str]) -> bool {
        let search = self.search.trim().to_lowercase();
        search.is_empty()
            || texts
                .iter()
                .any(|text| text.to_lowercase().contains(&search))
    }

    fn show_processes(&mut self, ui: &mut Ui, command: &mut Option<String>) {
        let Some(now) = self.processes.clone() else {
            return;
        };
        let chosen = now
            .all
            .iter()
            .find(|process| Some(process.pid.to_string()) == self.chosen);
        ui.horizontal(|ui| {
            self.search(ui);
            ui.selectable_value(&mut self.by_memory, false, "By processor");
            ui.selectable_value(&mut self.by_memory, true, "By memory");
            ui.separator();
            ui.add_enabled_ui(chosen.is_some(), |ui| {
                let pid = chosen.map_or(0, |process| process.pid);
                for (text, hint, line) in [
                    ("End", "Asks it to end", format!("kill {pid}")),
                    (
                        "End at once",
                        "It can't save anything",
                        format!("kill -9 {pid}"),
                    ),
                    (
                        "Open files",
                        "Shows what it has open",
                        format!("lsof -p {pid}"),
                    ),
                ] {
                    if ui.button(text).on_hover_text(hint).clicked() {
                        // Those of others need more rights, which the user can add.
                        *command = Some(line);
                    }
                }
            });
        });
        let mut rows: Vec<_> = now
            .all
            .iter()
            .filter(|p| self.fits(&[&p.command, &p.user, &p.pid.to_string()]))
            .collect();
        if self.by_memory {
            rows.sort_by(|a, b| b.memory.cmp(&a.memory));
        } else {
            rows.sort_by(|a, b| b.load.total_cmp(&a.load).then(b.memory.cmp(&a.memory)));
        }
        let warn = ui.visuals().warn_fg_color;
        let columns = [
            ("PID", 66.0),
            ("User", 90.0),
            ("Processor", 74.0),
            ("Memory", 76.0),
            ("Command", 0.0),
        ];
        let key = |index: usize| rows[index].pid.to_string();
        table(ui, &columns, rows.len(), &mut self.chosen, key, |index| {
            let process = rows[index];
            let command = match process.state {
                'Z' => colored(format!("{}  (has ended)", process.command), warn),
                'D' => colored(format!("{}  (waits for a disk)", process.command), warn),
                _ => cell(&process.command),
            };
            let load = format!("{:.1} %", process.load * 100.0);
            vec![
                cell(process.pid.to_string()),
                cell(&process.user),
                if process.load > 0.5 {
                    colored(load, warn)
                } else {
                    cell(load)
                },
                cell(file_size(process.memory)),
                command,
            ]
        });
    }

    fn show_services(&mut self, ui: &mut Ui, command: &mut Option<String>) {
        let mut log = false;
        ui.horizontal(|ui| {
            self.search(ui);
            ui.separator();
            let chosen = self
                .services
                .iter()
                .find(|service| Some(&service.name) == self.chosen.as_ref());
            ui.add_enabled_ui(chosen.is_some(), |ui| {
                let name = chosen
                    .map(|service| quoted(&service.name))
                    .unwrap_or_default();
                log = ui.button("Log").clicked();
                if ui.button("Status").clicked() {
                    *command = Some(format!("systemctl status {name}"));
                }
                for (text, what) in [("Start", "start"), ("Restart", "restart"), ("Stop", "stop")] {
                    if ui.button(text).clicked() {
                        *command = Some(format!("sudo systemctl {what} {name}"));
                    }
                }
            });
        });
        if log && let Some(name) = self.chosen.clone() {
            self.log = system::Wanted {
                service: name,
                ..Default::default()
            };
            self.logs.clear();
            self.go(Page::Logs);
            return;
        }
        let rows: Vec<_> = self
            .services
            .iter()
            .filter(|s| self.fits(&[&s.name, &s.about, &s.active]))
            .collect();
        let (error, weak) = (ui.visuals().error_fg_color, ui.visuals().weak_text_color());
        let columns = [("Service", 230.0), ("State", 130.0), ("What it is", 0.0)];
        let mut chosen = self.chosen.clone();
        table(
            ui,
            &columns,
            rows.len(),
            &mut chosen,
            |index| rows[index].name.clone(),
            |index| {
                let service = rows[index];
                let state = format!("{} ({})", service.active, service.state);
                let state = match service.active.as_str() {
                    "failed" => colored(state, error),
                    "active" => colored(state, Color32::from_rgb(0x3F, 0xA8, 0x5B)),
                    _ => colored(state, weak),
                };
                vec![cell(&service.name), state, cell(&service.about)]
            },
        );
        self.chosen = chosen;
    }

    fn show_logs(&mut self, ui: &mut Ui, command: &mut Option<String>) {
        let before = self.log.clone();
        ui.horizontal_wrapped(|ui| {
            self.search(ui);
            let from = match (&self.log.service[..], &self.log.file[..], self.log.kernel) {
                ("", "", false) => "Everything".to_owned(),
                ("", "", true) => "Kernel".to_owned(),
                ("", file, _) => file.to_owned(),
                (service, ..) => service.to_owned(),
            };
            egui::ComboBox::from_id_salt("log")
                .width(190.0)
                .selected_text(from)
                .show_ui(ui, |ui| {
                    let mut from = |ui: &mut Ui, text: &str, file: &str, kernel: bool| {
                        let chosen = self.log.service.is_empty()
                            && self.log.file == file
                            && self.log.kernel == kernel;
                        if ui.selectable_label(chosen, text).clicked() {
                            self.log = system::Wanted {
                                file: file.to_owned(),
                                kernel,
                                level: self.log.level,
                                ..Default::default()
                            };
                        }
                    };
                    from(ui, "Everything", "", false);
                    from(ui, "Kernel", "", true);
                    for file in self.log_files.iter().flatten() {
                        from(ui, file, file, false);
                    }
                });
            for (level, text) in [(7, "All"), (4, "Warnings"), (3, "Errors")] {
                ui.selectable_value(&mut self.log.level, level, text);
            }
            egui::ComboBox::from_id_salt("count")
                .width(84.0)
                .selected_text(format!("Last {}", self.log.count))
                .show_ui(ui, |ui| {
                    for count in [100, 300, 1000, 3000] {
                        ui.selectable_value(&mut self.log.count, count, format!("Last {count}"));
                    }
                });
            if ui.button("Follow in the terminal").clicked() {
                *command = Some(self.log.follow());
            }
            if ui.button("Copy").clicked() {
                let lines: Vec<_> = self
                    .logs
                    .iter()
                    .map(|line| format!("{} {} {}", clock(line.time), line.from, line.text))
                    .collect();
                ui.ctx().copy_text(lines.join("\n"));
            }
        });
        if self.log != before {
            self.logs.clear();
            self.again();
        }
        let level = self.log.level;
        let rows: Vec<_> = self
            .logs
            .iter()
            .filter(|line| line.level <= level && self.fits(&[&line.text, &line.from]))
            .collect();
        let (error, warn, weak) = (
            ui.visuals().error_fg_color,
            ui.visuals().warn_fg_color,
            ui.visuals().weak_text_color(),
        );
        if rows.is_empty() && self.read.is_some() && self.error.is_none() {
            ui.weak("There are no such lines.");
        }
        // The newest is at the end, which stays in view.
        let area = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .id_salt("log lines");
        let height = 17.0;
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, height, rows.len(), |ui, range| {
            for line in &rows[range] {
                let color = match line.level {
                    0..=3 => error,
                    4 => warn,
                    7 => weak,
                    _ => ui.visuals().text_color(),
                };
                let mut job = egui::text::LayoutJob::default();
                let mut add = |text: &str, color| {
                    job.append(
                        text,
                        0.0,
                        egui::TextFormat::simple(FontId::monospace(12.0), color),
                    );
                };
                if line.time.is_some() {
                    add(&format!("{}  ", clock(line.time)), weak);
                    add(&format!("{}  ", line.from), ui.visuals().hyperlink_color);
                }
                add(&line.text.replace('\n', " ⏎ "), color);
                let label = egui::Label::new(job)
                    .truncate()
                    .show_tooltip_when_elided(false)
                    .halign(egui::Align::LEFT);
                let label = ui.add_sized(
                    vec2(ui.available_width(), height),
                    label.sense(Sense::click()),
                );
                let label = label.on_hover_text(&line.text);
                label.context_menu(|ui| {
                    if ui.button("Copy the line").clicked() {
                        ui.ctx().copy_text(line.text.clone());
                    }
                });
            }
        });
    }

    fn show_ports(&mut self, ui: &mut Ui, command: &mut Option<String>) {
        ui.horizontal(|ui| {
            self.search(ui);
            if self.ports.iter().any(|port| port.pid.is_none()) {
                ui.weak("Programs of other users have no name here.");
                if ui.button("Show all as root").clicked() {
                    *command = Some("sudo ss -tulpn".to_owned());
                }
            }
        });
        let rows: Vec<_> = self
            .ports
            .iter()
            .filter(|p| self.fits(&[&p.number.to_string(), &p.program, &p.address]))
            .collect();
        let weak = ui.visuals().weak_text_color();
        let columns = [
            ("Port", 70.0),
            ("Kind", 56.0),
            ("Reached from", 150.0),
            ("Address", 170.0),
            ("Program", 0.0),
        ];
        let key = |index: usize| {
            format!(
                "{} {} {}",
                rows[index].number, rows[index].kind, rows[index].address
            )
        };
        let mut chosen = self.chosen.clone();
        table(ui, &columns, rows.len(), &mut chosen, key, |index| {
            let port = rows[index];
            let reach = if port.is_inside() {
                colored("Only this computer", weak)
            } else {
                cell("The network, too")
            };
            let program = match port.pid {
                Some(pid) => format!("{}  ({pid})", port.program),
                None => port.program.clone(),
            };
            vec![
                cell(port.number.to_string()),
                cell(&port.kind),
                reach,
                cell(&port.address),
                cell(program),
            ]
        });
        self.chosen = chosen;
    }

    fn show_containers(&mut self, ui: &mut Ui, command: &mut Option<String>) {
        let (tool, all) = &self.containers;
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search")
                .desired_width(180.0);
            field::show(ui, edit);
            ui.separator();
            let chosen = all
                .iter()
                .find(|container| Some(&container.name) == self.chosen.as_ref());
            ui.add_enabled_ui(chosen.is_some(), |ui| {
                let name = chosen
                    .map(|container| quoted(&container.name))
                    .unwrap_or_default();
                for (text, line) in [
                    ("Log", format!("{tool} logs -f --tail 100 {name}")),
                    ("Shell", format!("{tool} exec -it {name} sh")),
                    ("Details", format!("{tool} inspect {name} | less")),
                    ("Start", format!("{tool} start {name}")),
                    ("Restart", format!("{tool} restart {name}")),
                    ("Stop", format!("{tool} stop {name}")),
                ] {
                    if ui.button(text).clicked() {
                        *command = Some(line);
                    }
                }
            });
        });
        let rows: Vec<_> = all
            .iter()
            .filter(|c| self.fits(&[&c.name, &c.image, &c.ports]))
            .collect();
        if rows.is_empty() && self.read.is_some() && self.error.is_none() {
            ui.weak("There are no containers.");
        }
        let weak = ui.visuals().weak_text_color();
        let columns = [
            ("Container", 190.0),
            ("State", 170.0),
            ("Image", 210.0),
            ("Ports", 0.0),
        ];
        let mut chosen = self.chosen.clone();
        table(
            ui,
            &columns,
            rows.len(),
            &mut chosen,
            |index| rows[index].name.clone(),
            |index| {
                let container = rows[index];
                let color = if container.running {
                    Color32::from_rgb(0x3F, 0xA8, 0x5B)
                } else {
                    weak
                };
                vec![
                    cell(&container.name),
                    colored(&container.state, color),
                    cell(&container.image),
                    cell(&container.ports),
                ]
            },
        );
        self.chosen = chosen;
    }
}

/// A table of which only the rows that can be seen are made. A column without
/// a width gets the rest. `chosen` is the key of the marked row.
fn table(
    ui: &mut Ui,
    columns: &[(&str, f32)],
    count: usize,
    chosen: &mut Option<String>,
    key: impl Fn(usize) -> String,
    cells: impl Fn(usize) -> Vec<Cell>,
) {
    const HEIGHT: f32 = 20.0;
    let font = FontId::proportional(13.0);
    let fixed: f32 = columns.iter().map(|(_, width)| width).sum();
    let rest = (ui.available_width() - fixed - 12.0).max(80.0);
    let width = |index: usize| {
        if columns[index].1 == 0.0 {
            rest
        } else {
            columns[index].1
        }
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    let (head, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT + 2.0), Sense::hover());
    let mut x = head.min.x + 6.0;
    for (index, (title, _)) in columns.iter().enumerate() {
        let at = egui::pos2(x, head.center().y);
        ui.painter().text(
            at,
            Align2::LEFT_CENTER,
            title,
            font.clone(),
            ui.visuals().strong_text_color(),
        );
        x += width(index);
    }
    ui.painter().hline(
        head.x_range(),
        head.max.y,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    let area = egui::ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt(columns[0].0);
    area.show_rows(ui, HEIGHT, count, |ui, range| {
        for index in range {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click());
            let key = key(index);
            let selected = chosen.as_ref() == Some(&key);
            let visuals = ui.visuals();
            let fill = if selected {
                visuals.selection.bg_fill
            } else if response.hovered() {
                visuals.widgets.hovered.weak_bg_fill
            } else if index % 2 == 1 {
                visuals.faint_bg_color
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(rect, 0.0, fill);
            let mut x = rect.min.x + 6.0;
            let mut last = String::new();
            for (column, cell) in cells(index).into_iter().enumerate() {
                let visuals = ui.visuals();
                let color = if selected {
                    visuals.selection.stroke.color
                } else {
                    cell.color.unwrap_or(visuals.text_color())
                };
                let mut job = egui::text::LayoutJob::simple_singleline(
                    cell.text.clone(),
                    font.clone(),
                    color,
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(width(column) - 8.0);
                let text = ui.fonts_mut(|fonts| fonts.layout_job(job));
                if text.elided {
                    last = cell.text;
                }
                let at = egui::pos2(x, rect.center().y - text.size().y / 2.0);
                ui.painter().galley(at, text, color);
                x += width(column);
            }
            if response.clicked() {
                *chosen = (!selected).then_some(key);
            }
            if !last.is_empty() {
                response.on_hover_text(last);
            }
        }
    });
}

/// The last two minutes as a line. Returns whether it was clicked.
fn graph(ui: &mut Ui, width: f32, title: &str, text: &str, points: &[f32]) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 74.0), Sense::click());
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    let fill = if response.hovered() {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        visuals.faint_bg_color
    };
    painter.rect_filled(rect, 3.0, fill);
    let color = Color32::from_rgb(0x24, 0x78, 0xD4);
    let room = egui::Rect::from_min_max(rect.min + vec2(0.0, 24.0), rect.max - vec2(0.0, 2.0));
    let step = room.width() / (HISTORY - 1) as f32;
    let first = room.max.x - step * points.len().saturating_sub(1) as f32;
    let at = |(index, part): (usize, &f32)| {
        egui::pos2(
            first + index as f32 * step,
            room.max.y - part.clamp(0.0, 1.0) * room.height(),
        )
    };
    let line: Vec<_> = points.iter().enumerate().map(at).collect();
    for pair in line.windows(2) {
        let below = |point: egui::Pos2| egui::pos2(point.x, room.max.y);
        let area = vec![pair[0], pair[1], below(pair[1]), below(pair[0])];
        painter.add(egui::Shape::convex_polygon(
            area,
            color.gamma_multiply(0.25),
            egui::Stroke::NONE,
        ));
    }
    painter.line(line, egui::Stroke::new(1.5, color));
    let place = rect.min + vec2(8.0, 5.0);
    let title = painter.text(
        place,
        Align2::LEFT_TOP,
        title,
        FontId::proportional(13.0),
        visuals.strong_text_color(),
    );
    painter.text(
        title.right_top() + vec2(10.0, 0.0),
        Align2::LEFT_TOP,
        text,
        FontId::proportional(13.0),
        visuals.text_color(),
    );
    response.on_hover_text("Shows the processes").clicked()
}

fn span(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        (1, _) => format!("1 day {hours} h"),
        _ => format!("{days} days {hours} h"),
    }
}

/// In the time zone of this computer.
fn clock(seconds: Option<i64>) -> String {
    let time = seconds.and_then(|seconds| jiff::Timestamp::from_second(seconds).ok());
    let time = time.map(|time| time.to_zoned_datetime(jiff::tz::TimeZone::system()));
    time.map(|time| time.strftime("%b %d %H:%M:%S").to_string())
        .unwrap_or_default()
}
