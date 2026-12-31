//! Shows the packets of a network, and what is in them.

use crate::field;
use crate::task::Task;
use eframe::egui;
use egui::{Align2, Color32, FontId, Rect, Sense, Ui};
use shell_core::capture::{self, Capture, Entry, Found, State, Store, Way};
use shell_core::files::Local;
use shell_core::link::{Link, lock};
use shell_core::{decode, packets};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A computer whose packets can be watched, and its name.
pub type Place = (String, Arc<Link>);

pub struct Viewer {
    link: Arc<Link>,
    /// Looks for the network cards of the computer.
    look: Option<Task<Found>>,
    cards: Vec<String>,
    card: String,
    /// What is watched at all, in the words of `tcpdump`.
    filter: String,
    capture: Option<Capture>,
    store: Arc<Mutex<Store>>,
    /// Which of them are shown.
    search: String,
    /// Only what these two say to each other.
    pair: Option<(String, String)>,
    /// The numbers of the packets that fit.
    shown: Vec<u64>,
    /// The next one to look at.
    next: u64,
    chosen: Option<u64>,
    /// The path of a file, while the line for it is open.
    path: Option<String>,
    opening: Option<Task<Vec<Entry>>>,
    saving: Option<Task<usize>>,
    error: Option<String>,
    note: Option<String>,
}

impl Viewer {
    pub fn new(link: Arc<Link>) -> Self {
        let mut viewer = Self {
            link,
            look: None,
            cards: Vec::new(),
            card: String::new(),
            filter: String::new(),
            capture: None,
            store: Arc::default(),
            search: String::new(),
            pair: None,
            shown: Vec::new(),
            next: 0,
            chosen: None,
            path: None,
            opening: None,
            saving: None,
            error: None,
            note: None,
        };
        viewer.look();
        viewer
    }

    pub fn title(&self) -> String {
        match &self.capture {
            Some(_) => format!("● Packets of {}", self.name()),
            None => "Watch packets".to_owned(),
        }
    }

    fn name(&self) -> String {
        if self.link.is_local() {
            "this computer".to_owned()
        } else {
            self.link.profile.title()
        }
    }

    fn look(&mut self) {
        self.cards.clear();
        self.card.clear();
        self.error = None;
        if Way::of(&self.link) == Some(Way::Tcpdump) {
            let link = Arc::clone(&self.link);
            match Task::start(move |_| capture::look(&link)) {
                Ok(task) => self.look = Some(task),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    /// Takes what was done in the background.
    fn take(&mut self) {
        if let Some(result) = self.look.as_ref().and_then(Task::take) {
            self.look = None;
            match result {
                Ok(found) => {
                    self.card = found.cards.first().cloned().unwrap_or_default();
                    self.cards = found.cards;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(result) = self.opening.as_ref().and_then(Task::take) {
            self.opening = None;
            match result {
                Ok(entries) => {
                    self.clear();
                    lock(&self.store).add(entries);
                    self.path = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(result) = self.saving.as_ref().and_then(Task::take) {
            self.saving = None;
            match result {
                Ok(count) => {
                    self.note = Some(format!("{count} packets were saved."));
                    self.path = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let ended = |capture: &Capture| capture.state() == State::Ended;
        if self.capture.as_ref().is_some_and(ended) {
            self.error = self.capture.take().and_then(|capture| capture.message());
        }
    }

    fn clear(&mut self) {
        lock(&self.store).clear();
        self.shown.clear();
        self.chosen = None;
    }

    /// Looks through the packets that are new.
    fn sift(&mut self) {
        let store = lock(&self.store);
        let gone = self.shown.partition_point(|number| *number < store.first);
        self.shown.drain(..gone);
        let search = self.search.to_lowercase();
        let words: Vec<_> = search.split_whitespace().collect();
        let end = store.first + store.entries.len() as u64;
        for number in self.next.max(store.first)..end {
            let fits = store
                .get(number)
                .is_some_and(|entry| fits(entry, &words, self.pair.as_ref()));
            if fits {
                self.shown.push(number);
            }
        }
        self.next = end;
    }

    fn sift_again(&mut self) {
        self.shown.clear();
        self.next = 0;
    }

    pub fn show(&mut self, ui: &mut Ui, places: &[Place]) {
        self.take();
        egui::Panel::top(ui.unique_id().with("watch")).show(ui, |ui| {
            ui.add_space(4.0);
            self.source(ui, places);
            ui.add_space(2.0);
            self.view(ui);
            self.file(ui);
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if let Some(note) = &self.note {
                ui.weak(note);
            }
            ui.add_space(4.0);
        });
        self.sift();
        self.details(ui);
        self.table(ui);
        if self.look.is_some() || self.opening.is_some() || self.saving.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Where to watch, and what.
    fn source(&mut self, ui: &mut Ui, places: &[Place]) {
        ui.horizontal_wrapped(|ui| {
            let before = Arc::clone(&self.link);
            ui.add_enabled_ui(self.capture.is_none(), |ui| {
                egui::ComboBox::from_id_salt("computer")
                    .width(170.0)
                    .selected_text(self.name())
                    .show_ui(ui, |ui| {
                        for (name, link) in places {
                            let chosen = Arc::ptr_eq(link, &self.link);
                            if ui.selectable_label(chosen, name).clicked() {
                                self.link = Arc::clone(link);
                            }
                        }
                    });
                if !Arc::ptr_eq(&before, &self.link) {
                    self.look();
                }
                if Way::of(&self.link) == Some(Way::Tcpdump) {
                    egui::ComboBox::from_id_salt("card")
                        .width(110.0)
                        .selected_text(card_text(&self.card).to_owned())
                        .show_ui(ui, |ui| {
                            for card in &self.cards {
                                ui.selectable_value(&mut self.card, card.clone(), card_text(card));
                            }
                        });
                    let edit = egui::TextEdit::singleline(&mut self.filter).desired_width(230.0);
                    let edit = field::show(ui, edit.hint_text("Everything, or such as: port 443"));
                    edit.on_hover_text(
                        "Only these packets are read, in the words of tcpdump:\n\
                         host 10.0.0.5\nport 53 or port 443\nicmp\nnot port 22\n\
                         net 192.168.1.0/24 and tcp",
                    );
                }
            });
            self.button(ui);
        });
    }

    fn button(&mut self, ui: &mut Ui) {
        let Some(capture) = &self.capture else {
            let pktmon = Way::of(&self.link) == Some(Way::Pktmon);
            let ready = pktmon || !self.card.is_empty();
            let start = ui.add_enabled(ready, egui::Button::new("Start"));
            let start = start.on_hover_text(if pktmon {
                "Windows asks for administrator rights. The packets are shown after you stop."
            } else {
                "This needs the rights of root, so you may be asked for the password of sudo."
            });
            if self.look.is_some() {
                ui.spinner();
            }
            if start.clicked() {
                (self.error, self.note) = (None, None);
                let ctx = ui.ctx().clone();
                self.capture = Some(Capture::start(
                    Arc::clone(&self.link),
                    self.card.clone(),
                    self.filter.clone(),
                    Arc::clone(&self.store),
                    move || ctx.request_repaint(),
                ));
            }
            return;
        };
        let state = capture.state();
        let stop = egui::Button::new("Stop");
        if ui.add_enabled(state != State::Ending, stop).clicked() {
            capture.stop();
        }
        let pktmon = Way::of(&self.link) == Some(Way::Pktmon);
        match state {
            State::Running if pktmon => {
                ui.weak("Windows is recording. Choose Stop to see the packets.");
            }
            State::Running => {
                ui.weak("Watching");
            }
            State::Starting => {
                ui.spinner();
                ui.weak("Waits for the rights");
            }
            State::Ending | State::Ended => {
                ui.spinner();
                ui.weak("Reads the rest");
            }
        }
    }

    /// Which of the packets are shown.
    fn view(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.search).desired_width(230.0);
            let edit = field::show(ui, edit.hint_text("Show only, such as: dns -10.0.0.5"));
            let changed = edit.changed();
            edit.on_hover_text(
                "All words must be in the line of a packet. A minus leaves out those with a word.",
            );
            if changed {
                self.sift_again();
            }
            if let Some((one, other)) = &self.pair {
                let text = format!("× Only {one} and {other}");
                if ui.button(text).on_hover_text("Show all again").clicked() {
                    self.pair = None;
                    self.sift_again();
                }
            }
            let all = lock(&self.store).entries.len();
            ui.weak(if self.shown.len() == all {
                format!("{all} packets")
            } else {
                format!("{} of {all} packets", self.shown.len())
            });
            if ui.add_enabled(all > 0, egui::Button::new("Clear")).clicked() {
                self.clear();
            }
            let mut file = self.path.is_some();
            if ui.toggle_value(&mut file, "File…").clicked() {
                self.path = file.then(|| {
                    let path = Local::home().join("packets.pcapng");
                    path.to_string_lossy().into_owned()
                });
            }
        });
    }

    fn file(&mut self, ui: &mut Ui) {
        let Some(path) = &mut self.path else {
            return;
        };
        let (mut open, mut save) = (false, false);
        let busy = self.opening.is_some() || self.saving.is_some();
        ui.horizontal(|ui| {
            ui.label("On this computer");
            field::show(ui, egui::TextEdit::singleline(path).desired_width(340.0));
            let ready = !busy && !path.trim().is_empty();
            let can_open = ready && self.capture.is_none();
            open = ui
                .add_enabled(can_open, egui::Button::new("Open"))
                .on_hover_text("A .pcap or .pcapng file, also from Wireshark")
                .clicked();
            save = ui
                .add_enabled(
                    ready && !self.shown.is_empty(),
                    egui::Button::new("Save what is shown"),
                )
                .on_hover_text("Wireshark can open it, too")
                .clicked();
            if busy {
                ui.spinner();
            }
        });
        let path = PathBuf::from(path.trim());
        if open || save {
            (self.error, self.note) = (None, None);
        }
        if open {
            match Task::start(move |_| capture::open(&path)) {
                Ok(task) => self.opening = Some(task),
                Err(error) => self.error = Some(error.to_string()),
            }
        } else if save {
            let (store, shown) = (Arc::clone(&self.store), self.shown.clone());
            let task = Task::start(move |_| {
                // Fails if there is a file already.
                let mut file = fs::File::create_new(&path)?;
                let bytes = {
                    let store = lock(&store);
                    let entries = shown.iter().filter_map(|number| store.get(*number));
                    capture::write(entries.map(|entry| &entry.packet))
                };
                file.write_all(&bytes)?;
                Ok(shown.len())
            });
            match task {
                Ok(task) => self.saving = Some(task),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    /// All that is known about the chosen packet.
    fn details(&mut self, ui: &mut Ui) {
        let store = lock(&self.store);
        let Some(entry) = self.chosen.and_then(|number| store.get(number)) else {
            return;
        };
        let packet = &entry.packet;
        let mut pair = None;
        egui::Panel::bottom(ui.unique_id().with("details"))
            .resizable(true)
            .default_size(230.0)
            .size_range(100.0..=900.0)
            .show(ui, |ui| {
                let dump = packets::dump(&packet.data);
                ui.horizontal(|ui| {
                    ui.strong(entry.seen.protocol);
                    let mut size = format!("{} bytes", packet.size);
                    if packet.size as usize > packet.data.len() {
                        size += &format!(", {} of them are here", packet.data.len());
                    }
                    ui.weak(size);
                    let hint = "Show only what these two say to each other";
                    let button = ui.button("Only this conversation");
                    if button.on_hover_text(hint).clicked() {
                        pair = Some((entry.seen.from.clone(), entry.seen.to.clone()));
                    }
                    if ui.button("Copy the data").clicked() {
                        ui.ctx().copy_text(dump.clone());
                    }
                });
                ui.columns(2, |sides| {
                    let area = |name: &str| {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .id_salt(name.to_owned())
                    };
                    area("layers").show(&mut sides[0], |ui| {
                        let info = egui::Label::new(entry.seen.info.as_str());
                        ui.add(info.wrap().selectable(true));
                        let seen = decode::read(packet.kind, &packet.data);
                        for (index, layer) in seen.layers.iter().enumerate() {
                            egui::CollapsingHeader::new(&layer.title)
                                .id_salt(index)
                                .default_open(true)
                                .show(ui, |ui| layer_grid(ui, index, layer));
                        }
                    });
                    area("data").show(&mut sides[1], |ui| {
                        let mut text = dump.as_str();
                        let edit = egui::TextEdit::multiline(&mut text)
                            .code_editor()
                            .desired_width(f32::INFINITY);
                        ui.add(edit.frame(egui::Frame::NONE));
                    });
                });
            });
        drop(store);
        if pair.is_some() {
            self.pair = pair;
            self.sift_again();
        }
    }

    fn table(&mut self, ui: &mut Ui) {
        const HEIGHT: f32 = 20.0;
        /// Where the columns begin.
        const AT: [f32; 6] = [8.0, 130.0, 310.0, 490.0, 565.0, 630.0];
        let row = |ui: &Ui, rect: Rect, texts: [&str; 6], colors: [Color32; 6]| {
            for (index, (text, color)) in texts.into_iter().zip(colors).enumerate() {
                let end = AT.get(index + 1).map_or(rect.max.x, |x| rect.min.x + x - 8.0);
                let column = rect.with_min_x(rect.min.x + AT[index]).with_max_x(end);
                let painter = ui.painter().with_clip_rect(column.intersect(ui.clip_rect()));
                let font = FontId::monospace(12.5);
                painter.text(column.left_center(), Align2::LEFT_CENTER, text, font, color);
            }
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        let size = |ui: &Ui| egui::vec2(ui.available_width(), HEIGHT);
        if self.shown.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.weak(if lock(&self.store).entries.is_empty() {
                    "Choose Start to see the packets of a network card, or open a file. \
                     Only watch networks that you are allowed to."
                } else {
                    "No packet fits."
                });
            });
            return;
        }
        let (rect, _) = ui.allocate_exact_size(size(ui), Sense::hover());
        let weak = ui.visuals().weak_text_color();
        let names = ["Time", "From", "To", "Kind", "Size", "About"];
        row(ui, rect, names, [weak; 6]);

        let store = lock(&self.store);
        let zone = jiff::tz::TimeZone::system();
        let area = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .id_salt("packets");
        let mut chosen = self.chosen;
        area.show_rows(ui, HEIGHT, self.shown.len(), |ui, range| {
            for number in &self.shown[range] {
                let (rect, response) = ui.allocate_exact_size(size(ui), Sense::click());
                let Some(entry) = store.get(*number) else {
                    continue;
                };
                let visuals = ui.visuals();
                let selected = self.chosen == Some(*number);
                if selected || response.hovered() {
                    let fill = if selected {
                        visuals.selection.bg_fill
                    } else {
                        visuals.widgets.hovered.weak_bg_fill
                    };
                    ui.painter().rect_filled(rect, 0.0, fill);
                }
                let mut colors = [visuals.text_color(); 6];
                if selected {
                    colors = [visuals.selection.stroke.color; 6];
                } else {
                    colors[0] = weak;
                    colors[3] = color(entry.seen.protocol).unwrap_or(colors[3]);
                }
                let time = jiff::Timestamp::from_nanosecond(entry.packet.time.into());
                let time = time.map(|time| time.to_zoned_datetime(zone.clone()));
                let time = time.map(|time| time.strftime("%H:%M:%S%.6f").to_string());
                let bytes = entry.packet.size.to_string();
                let seen = &entry.seen;
                let texts = [
                    time.as_deref().unwrap_or_default(),
                    seen.from.as_str(),
                    seen.to.as_str(),
                    seen.protocol,
                    bytes.as_str(),
                    seen.info.as_str(),
                ];
                row(ui, rect, texts, colors);
                if response.clicked() {
                    chosen = (!selected).then_some(*number);
                }
            }
        });
        drop(store);
        self.chosen = chosen;
    }
}

fn card_text(card: &str) -> &str {
    if card == "any" { "all cards" } else { card }
}

fn layer_grid(ui: &mut Ui, index: usize, layer: &decode::Layer) {
    let grid = egui::Grid::new(("layer", index)).num_columns(2);
    grid.spacing([12.0, 3.0]).show(ui, |ui| {
        for (name, value) in &layer.fields {
            ui.weak(*name);
            ui.add(egui::Label::new(value.as_str()).selectable(true));
            ui.end_row();
        }
    });
}

fn color(protocol: &str) -> Option<Color32> {
    Some(match protocol {
        "DNS" | "mDNS" | "LLMNR" => Color32::from_rgb(0x3E, 0x8E, 0xD8),
        "TLS" | "QUIC" | "SSH" | "WireGuard" => Color32::from_rgb(0x3F, 0xA8, 0x5B),
        "HTTP" | "SSDP" => Color32::from_rgb(0xC9, 0x7A, 0x1E),
        "ARP" | "DHCP" | "ICMP" | "ICMPv6" => Color32::from_rgb(0xA8, 0x6B, 0xC9),
        _ => return None,
    })
}

/// `words` are in small letters. Those with a minus must not be there.
fn fits(entry: &Entry, words: &[&str], pair: Option<&(String, String)>) -> bool {
    let seen = &entry.seen;
    if let Some((one, other)) = pair {
        let there = *one == seen.from && *other == seen.to;
        let back = *one == seen.to && *other == seen.from;
        if !there && !back {
            return false;
        }
    }
    if words.is_empty() {
        return true;
    }
    let line = format!("{} {} {} {}", seen.from, seen.to, seen.protocol, seen.info);
    let line = line.to_lowercase();
    words.iter().all(|word| match word.strip_prefix('-') {
        // Not finished yet.
        Some("") => true,
        Some(word) => !line.contains(word),
        None => line.contains(word),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shell_core::capture::Packet;

    #[test]
    fn finds_packets() {
        let entry = Entry {
            packet: Packet {
                time: 0,
                kind: 1,
                size: 0,
                data: Vec::new(),
            },
            seen: decode::Seen {
                from: "10.0.0.2:5000".to_owned(),
                to: "10.0.0.1:53".to_owned(),
                protocol: "DNS",
                info: "Asks for A Example.com".to_owned(),
                layers: Vec::new(),
            },
        };
        assert!(fits(&entry, &[], None));
        assert!(fits(&entry, &["dns", "example"], None));
        assert!(!fits(&entry, &["dns", "-example"], None));
        assert!(fits(&entry, &["dns", "-"], None));
        let pair = |one: &str, other: &str| (one.to_owned(), other.to_owned());
        let back = pair("10.0.0.1:53", "10.0.0.2:5000");
        assert!(fits(&entry, &[], Some(&back)));
        assert!(!fits(&entry, &[], Some(&pair("10.0.0.1:53", "10.0.0.3:1"))));
    }
}
