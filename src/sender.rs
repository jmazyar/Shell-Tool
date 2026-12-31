//! Sends packets by hand, and shows what comes back.

use crate::field;
use eframe::egui;
use egui::{Align2, Color32, FontId, Sense, Ui};
use shell_core::link::lock;
use shell_core::packets::{
    EXAMPLES, FASTEST, Log, Packet, State, Talk, Way, What, dump, wake, write_hex, write_text,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Sender {
    packet: Packet,
    port: String,
    own_port: String,
    /// In milliseconds.
    every: String,
    /// Send the data back to everyone who sends something.
    answers: bool,
    talk: Option<Talk>,
    log: Arc<Mutex<Log>>,
    /// The number of the entry that is shown below.
    chosen: Option<u64>,
    as_text: bool,
    /// Asks for the card of a computer to wake.
    wakes: bool,
    /// The address of a network card.
    card: String,
}

impl Sender {
    pub fn new() -> Self {
        let mut sender = Self {
            packet: Packet::default(),
            port: String::new(),
            own_port: String::new(),
            every: "1000".to_owned(),
            answers: false,
            talk: None,
            log: Arc::default(),
            chosen: None,
            as_text: true,
            wakes: false,
            card: String::new(),
        };
        sender.take(Packet {
            host: "localhost".to_owned(),
            port: 8080,
            data: "Hello".to_owned(),
            ..Packet::default()
        });
        sender
    }

    pub fn title(&self) -> String {
        match &self.talk {
            Some(_) if self.packet.way.listens() => format!("Port {}", self.port),
            Some(_) => format!("{}:{}", self.packet.host, self.port),
            None => "Packets".to_owned(),
        }
    }

    fn take(&mut self, packet: Packet) {
        let number = |port: u16| {
            if port == 0 {
                String::new()
            } else {
                port.to_string()
            }
        };
        (self.port, self.own_port) = (number(packet.port), number(packet.own_port));
        self.packet = packet;
        self.talk = None;
    }

    /// What is wrong with the address, if something is.
    fn read_ports(&mut self) -> Option<&'static str> {
        let port = self.port.trim().parse().unwrap_or(0);
        let own = self.own_port.trim();
        let own_port = if own.is_empty() { Ok(0) } else { own.parse::<u16>() };
        self.packet.port = port;
        self.packet.own_port = own_port.clone().unwrap_or(0);
        if !self.packet.way.listens() && self.packet.host.trim().is_empty() {
            Some("Enter a host.")
        } else if port == 0 {
            Some("Enter a port from 1 to 65535.")
        } else if self.packet.way == Way::Udp && own_port.is_err() {
            Some("The own port is a number up to 65535, or empty.")
        } else {
            None
        }
    }

    fn open(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        let log = Arc::clone(&self.log);
        let talk = Talk::start(&self.packet, log, move || ctx.request_repaint());
        self.talk = Some(talk);
    }

    /// Returns the packets to keep, if they have changed.
    pub fn show(&mut self, ui: &mut Ui, saved: &[Packet]) -> Option<Vec<Packet>> {
        if self
            .talk
            .as_ref()
            .is_some_and(|talk| talk.state() == State::Ended)
        {
            self.talk = None;
        }
        let mut keep = None;
        egui::Panel::top(ui.unique_id().with("packet")).show(ui, |ui| {
            ui.add_space(4.0);
            keep = self.lists(ui, saved);
            let wrong = self.address(ui);
            ui.add_space(4.0);
            self.data(ui, wrong);
            ui.add_space(4.0);
        });
        self.entries(ui);
        keep
    }

    fn lists(&mut self, ui: &mut Ui, saved: &[Packet]) -> Option<Vec<Packet>> {
        let mut keep = None;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.talk.is_none(), |ui| {
                for way in Way::ALL {
                    ui.selectable_value(&mut self.packet.way, way, way.title());
                }
            });
            ui.separator();
            ui.menu_button("Examples", |ui| {
                for (name, way, host, port, hex, data) in EXAMPLES {
                    if ui.button(name).clicked() {
                        self.take(Packet {
                            way,
                            host: host.to_owned(),
                            port,
                            hex,
                            data: data.to_owned(),
                            ..Packet::default()
                        });
                    }
                }
                if ui.button("Wake a computer…").clicked() {
                    self.wakes = true;
                }
            });
            ui.add_enabled_ui(!saved.is_empty(), |ui| {
                ui.menu_button("Saved", |ui| {
                    for (index, packet) in saved.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.button(&packet.name).clicked() {
                                self.take(packet.clone());
                            }
                            if ui.small_button("Remove").clicked() {
                                let mut all = saved.to_vec();
                                all.remove(index);
                                keep = Some(all);
                            }
                        });
                    }
                });
            });
            let edit = egui::TextEdit::singleline(&mut self.packet.name).desired_width(120.0);
            field::show(ui, edit.hint_text("Name"));
            let name = self.packet.name.trim();
            let there = saved.iter().position(|packet| packet.name == name);
            let text = if there.is_some() { "Replace" } else { "Save" };
            let save = ui.add_enabled(!name.is_empty(), egui::Button::new(text));
            if save.on_hover_text("In the settings file").clicked() {
                let packet = Packet {
                    name: name.to_owned(),
                    ..self.packet.clone()
                };
                let mut all = saved.to_vec();
                match there {
                    Some(index) => all[index] = packet,
                    None => all.push(packet),
                }
                keep = Some(all);
            }
        });
        if self.wakes {
            self.wake(ui);
        }
        keep
    }

    fn wake(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label("Network card of the computer");
            let edit = egui::TextEdit::singleline(&mut self.card).desired_width(150.0);
            field::show(ui, edit.hint_text("00:11:22:33:44:55"));
            let data = wake(&self.card);
            let button = egui::Button::new("Prepare the packet");
            let ready = ui.add_enabled(data.is_some(), button).clicked();
            if ready && let Some(data) = data {
                self.take(Packet {
                    way: Way::Udp,
                    host: "255.255.255.255".to_owned(),
                    port: 9,
                    hex: true,
                    data: write_hex(&data),
                    ..Packet::default()
                });
                self.wakes = false;
            }
            if ui.button("Cancel").clicked() {
                self.wakes = false;
            }
        });
    }

    /// Returns what is wrong with it.
    fn address(&mut self, ui: &mut Ui) -> Option<&'static str> {
        let wrong = self.read_ports();
        let listens = self.packet.way.listens();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.talk.is_none(), |ui| {
                if listens {
                    ui.label("Port");
                } else {
                    ui.label("Host");
                    let host = egui::TextEdit::singleline(&mut self.packet.host);
                    field::show(ui, host.desired_width(220.0));
                    ui.label("Port");
                }
                let port = egui::TextEdit::singleline(&mut self.port);
                field::show(ui, port.desired_width(52.0));
                if self.packet.way == Way::Udp {
                    ui.label("Own port");
                    let own = egui::TextEdit::singleline(&mut self.own_port);
                    field::show(ui, own.desired_width(52.0).hint_text("any"));
                }
                if listens {
                    ui.checkbox(&mut self.packet.open, "Also for others in the network")
                        .on_hover_text("Otherwise only programs of this computer can connect");
                }
            });
            match &self.talk {
                None => {
                    let text = if listens { "Listen" } else { "Connect" };
                    // UDP has no connection. It begins with the first packet.
                    if self.packet.way != Way::Udp
                        && ui
                            .add_enabled(wrong.is_none(), egui::Button::new(text))
                            .clicked()
                    {
                        self.open(ui.ctx());
                    }
                }
                Some(talk) => {
                    let opening = talk.state() == State::Opening;
                    if ui.button("Stop").clicked() {
                        self.talk = None;
                    }
                    if opening {
                        ui.spinner();
                    }
                }
            }
            if let Some(wrong) = wrong {
                ui.weak(wrong);
            }
        });
        wrong
    }

    fn data(&mut self, ui: &mut Ui, wrong: Option<&'static str>) {
        let bytes = self.packet.bytes();
        ui.horizontal(|ui| {
            for (hex, title) in [(false, "Text"), (true, "Hexadecimal")] {
                let other = self.packet.hex != hex;
                if ui.selectable_label(!other, title).clicked() && other {
                    // The same data, written in the other way.
                    if let Ok(bytes) = &bytes {
                        self.packet.data = if hex {
                            write_hex(bytes)
                        } else {
                            write_text(bytes)
                        };
                    }
                    self.packet.hex = hex;
                }
            }
            match &bytes {
                Ok(bytes) => ui.weak(format!("{} bytes", bytes.len())),
                Err(error) => ui.colored_label(ui.visuals().warn_fg_color, error),
            };
        });
        let hint = if self.packet.hex {
            "48 65 6c 6c 6f"
        } else {
            r"Text. \r\n is the end of a line for many servers, and \x00 a byte."
        };
        egui::ScrollArea::vertical()
            .max_height(170.0)
            .id_salt("data")
            .show(ui, |ui| {
                let edit = egui::TextEdit::multiline(&mut self.packet.data)
                    .code_editor()
                    .desired_rows(4)
                    .desired_width(f32::INFINITY);
                field::show(ui, edit.hint_text(hint));
            });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let listens = self.packet.way.listens();
            let ready = wrong.is_none() && bytes.is_ok() && (!listens || self.talk.is_some());
            let send = ui.add_enabled(ready, egui::Button::new("Send"));
            let send = send.on_disabled_hover_text(if listens && self.talk.is_none() {
                "Listen first"
            } else {
                "Something above is missing"
            });
            let repeats = self.talk.as_ref().is_some_and(Talk::repeats);
            let every = self.every.trim().parse::<u64>().map(Duration::from_millis);
            let text = if repeats {
                "Stop sending"
            } else {
                "Send again and again"
            };
            let again = ui.add_enabled(
                repeats || ready && every.is_ok(),
                egui::Button::new(text),
            );
            ui.label("every");
            let edit = egui::TextEdit::singleline(&mut self.every).desired_width(52.0);
            field::show(ui, edit);
            ui.label("ms").on_hover_text(format!(
                "At least {}. A change counts from the next start.",
                FASTEST.as_millis()
            ));
            if listens {
                ui.checkbox(&mut self.answers, "Answer everyone with this");
            }
            if let Ok(bytes) = &bytes {
                if send.clicked() {
                    if self.talk.is_none() {
                        self.open(ui.ctx());
                    }
                    if let Some(talk) = &self.talk {
                        talk.send(bytes.clone());
                    }
                }
                if again.clicked() && !repeats {
                    if self.talk.is_none() {
                        self.open(ui.ctx());
                    }
                    if let (Some(talk), Ok(every)) = (&self.talk, every) {
                        talk.repeat(bytes.clone(), every);
                    }
                }
            }
            if let Some(talk) = &self.talk {
                if again.clicked() && repeats {
                    talk.rest();
                }
                let answers = listens && self.answers;
                talk.answer_with(bytes.ok().filter(|_| answers));
            }
        });
    }

    fn entries(&mut self, ui: &mut Ui) {
        let log = Arc::clone(&self.log);
        let mut log = lock(&log);
        let frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 4));
        egui::Panel::top(ui.unique_id().with("counts"))
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let count = |(packets, bytes): (u64, u64)| {
                        format!("{packets} ({})", crate::pane::file_size(bytes))
                    };
                    ui.label(format!("Sent {}", count(log.sent)));
                    ui.label(format!("Received {}", count(log.received)));
                    if ui.button("Clear").clicked() {
                        log.clear();
                        self.chosen = None;
                    }
                    if ui.button("Copy all").clicked() {
                        let lines = log.entries.iter().map(|entry| {
                            let data = write_text(&entry.data);
                            format!("{} {:?} {} {data}", entry.time, entry.what, entry.text)
                        });
                        ui.ctx().copy_text(lines.collect::<Vec<_>>().join("\n"));
                    }
                });
            });
        let chosen = self
            .chosen
            .and_then(|number| number.checked_sub(log.first))
            .and_then(|index| log.entries.get(index as usize))
            .filter(|entry| !entry.data.is_empty());
        if let Some(entry) = chosen {
            egui::Panel::bottom(ui.unique_id().with("details"))
                .resizable(true)
                .default_size(180.0)
                .size_range(80.0..=700.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.as_text, true, "Text");
                        ui.selectable_value(&mut self.as_text, false, "Hexadecimal");
                        ui.weak(format!("{}, {} bytes", entry.text, entry.size));
                        if entry.size > entry.data.len() {
                            ui.weak("Only the start is kept.");
                        }
                    });
                    let text = if self.as_text {
                        String::from_utf8_lossy(&entry.data).into_owned()
                    } else {
                        dump(&entry.data)
                    };
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .id_salt("details")
                        .show(ui, |ui| {
                            let mut shown = text.as_str();
                            let edit = egui::TextEdit::multiline(&mut shown)
                                .code_editor()
                                .desired_width(f32::INFINITY);
                            ui.add(edit.frame(egui::Frame::NONE));
                        });
                });
        }
        if log.entries.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.weak("What is sent and received is shown here.");
            });
            return;
        }
        const HEIGHT: f32 = 20.0;
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .id_salt("entries");
        area.show_rows(ui, HEIGHT, log.entries.len(), |ui, range| {
            for index in range {
                let entry = &log.entries[index];
                let number = log.first + index as u64;
                let size = egui::vec2(ui.available_width(), HEIGHT);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let visuals = ui.visuals();
                let selected = self.chosen == Some(number);
                if selected || response.hovered() {
                    let fill = if selected {
                        visuals.selection.bg_fill
                    } else {
                        visuals.widgets.hovered.weak_bg_fill
                    };
                    ui.painter().rect_filled(rect, 0.0, fill);
                }
                let (sign, color) = match entry.what {
                    What::Sent => ("→", visuals.hyperlink_color),
                    What::Received => ("←", Color32::from_rgb(0x3F, 0xA8, 0x5B)),
                    What::Note => (" ", visuals.weak_text_color()),
                    What::Error => ("!", visuals.error_fg_color),
                };
                let plain = if selected {
                    visuals.selection.stroke.color
                } else if entry.data.is_empty() {
                    color
                } else {
                    visuals.text_color()
                };
                // Only the start can be seen in one line.
                let start = &entry.data[..entry.data.len().min(300)];
                let text = match entry.what {
                    What::Sent | What::Received => {
                        format!("{}  {} B  {}", entry.text, entry.size, write_text(start))
                    }
                    What::Note | What::Error => entry.text.clone(),
                };
                let clip = rect.intersect(ui.clip_rect());
                let painter = ui.painter().with_clip_rect(clip);
                let font = FontId::monospace(12.5);
                let columns = [
                    (8.0, entry.time.as_str(), visuals.weak_text_color()),
                    (110.0, sign, color),
                    (130.0, text.as_str(), plain),
                ];
                for (x, text, color) in columns {
                    let at = rect.left_center() + egui::vec2(x, 0.0);
                    painter.text(at, Align2::LEFT_CENTER, text, font.clone(), color);
                }
                if response.clicked() {
                    self.chosen = (!selected).then_some(number);
                }
            }
        });
    }
}
