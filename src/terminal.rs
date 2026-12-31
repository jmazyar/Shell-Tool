//! Draws a terminal, and turns keys and the mouse into what programs expect.

use crate::colors::{DARK, LIGHT, Scheme, rgb};
use crate::field;
use eframe::egui;
use egui::{
    Color32, Event, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, Ui, vec2,
};
use shell_core::link::{Link, lock};
use shell_core::profile::Settings;
use shell_core::screen::alacritty_terminal::grid::Dimensions;
use shell_core::screen::alacritty_terminal::index::{Point, Side};
use shell_core::screen::alacritty_terminal::selection::SelectionType;
use shell_core::screen::alacritty_terminal::term::TermMode;
use shell_core::screen::alacritty_terminal::term::cell::Flags;
use shell_core::screen::alacritty_terminal::vte::ansi::CursorShape;
use shell_core::screen::{Screen, pasted};
use shell_core::session::{self, Input, Output};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Waiting,
    Connecting,
    Connected,
    Ended,
}

pub struct Terminal {
    link: Arc<Link>,
    screen: Arc<Mutex<Screen>>,
    state: Arc<Mutex<State>>,
    input: Option<UnboundedSender<Input>>,
    /// The text to look for, while the field for it is open.
    find: Option<String>,
    not_found: bool,
    /// Text of several lines that a program would run at once.
    paste: Option<String>,
    /// What was pasted, on its way out.
    pasted: Vec<u8>,
    /// A button that a program was told about.
    held: Option<(u8, Point)>,
    wheel: f32,
    /// Takes the keyboard when it is shown next.
    pub wants_focus: bool,
}

/// What the terminal wants from the rest of the app.
#[derive(Default)]
pub struct Wanted {
    /// Bytes that were typed here, for other terminals.
    pub typed: Vec<u8>,
    /// Show all of the output in the editor.
    pub output: Option<String>,
}

impl Terminal {
    pub fn new(link: Arc<Link>, settings: &Settings) -> Self {
        Self {
            link,
            screen: Arc::new(Mutex::new(Screen::new((80, 24), settings.scrollback))),
            state: Arc::new(Mutex::new(State::Waiting)),
            input: None,
            find: None,
            not_found: false,
            paste: None,
            pasted: Vec::new(),
            held: None,
            wheel: 0.0,
            wants_focus: true,
        }
    }

    pub fn state(&self) -> State {
        *lock(&self.state)
    }

    pub fn title(&self) -> Option<String> {
        lock(&self.screen).title()
    }

    /// Connects, or connects again.
    fn start(&mut self, ctx: &egui::Context, private: bool) {
        *lock(&self.state) = State::Connecting;
        let size = lock(&self.screen).size();
        let title = self.link.profile.title();
        if !self.link.is_local() || self.link.profile.kind != shell_core::profile::Kind::Local {
            lock(&self.screen).note(&format!("Connecting to {title}…"), 90);
        }
        // Weak, because closing the tab must end the session.
        let (screen, state) = (Arc::downgrade(&self.screen), Arc::downgrade(&self.state));
        let ctx = ctx.clone();
        let sink = Arc::new(move |output: Output<'_>| {
            let (Some(screen), Some(state)) = (screen.upgrade(), state.upgrade()) else {
                return;
            };
            let mut screen = lock(&screen);
            match output {
                Output::Connected(notes) => {
                    *lock(&state) = State::Connected;
                    for note in notes {
                        screen.note(note, 90);
                    }
                }
                Output::Data(data) => screen.write(data),
                Output::Ended(error) => {
                    *lock(&state) = State::Ended;
                    screen.ended();
                    match error {
                        Some(error) => screen.note(&error, 31),
                        None => screen.note("The session has ended.", 90),
                    }
                    screen.note("Press Enter to start it again.", 90);
                }
            }
            ctx.request_repaint();
        });
        let input = session::start(Arc::clone(&self.link), size, private, sink);
        lock(&self.screen).connect(Some(input.clone()));
        self.input = Some(input);
    }

    pub fn send(&self, data: Vec<u8>) {
        if self.state() == State::Connected
            && !data.is_empty()
            && let Some(input) = &self.input
        {
            let _ = input.send(Input::Data(data));
        }
    }

    /// Types a command. Without `run`, the user presses Enter.
    pub fn type_command(&mut self, text: &str, run: bool) {
        let mode = lock(&self.screen).mode();
        let mut data = pasted(text.trim_end(), mode.contains(TermMode::BRACKETED_PASTE));
        if run {
            data.push(b'\r');
        }
        lock(&self.screen).scroll_to_end();
        self.send(data);
        self.wants_focus = true;
    }

    fn paste(&mut self, text: String) {
        let bracketed = lock(&self.screen)
            .mode()
            .contains(TermMode::BRACKETED_PASTE);
        if !bracketed && text.trim_end().contains('\n') && self.paste.is_none() {
            // Every line would run at once.
            self.paste = Some(text);
        } else {
            self.pasted.extend(pasted(&text, bracketed));
        }
    }

    /// `keys` is whether the keyboard is not for something else, such as a
    /// dialog.
    pub fn show(&mut self, ui: &mut Ui, settings: &Settings, keys: bool) -> Wanted {
        let mut wanted = Wanted::default();
        if self.find.is_some() {
            egui::Panel::top(ui.unique_id().with("find")).show(ui, |ui| self.find_bar(ui));
        }
        let scheme = if settings.light_terminal && !ui.visuals().dark_mode {
            &LIGHT
        } else {
            &DARK
        };
        let font = FontId::monospace(settings.font_size);
        let pixel = 1.0 / ui.ctx().pixels_per_point();
        let (width, height) = ui
            .ctx()
            .fonts_mut(|fonts| (fonts.glyph_width(&font, 'M'), fonts.row_height(&font)));
        let cell = vec2(width, (height / pixel).round() * pixel);

        let all = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(all, Sense::click_and_drag());
        ui.painter().rect_filled(all, 0.0, scheme.background);
        let area = all.shrink2(vec2(6.0, 4.0));
        let columns = ((area.width() - 10.0) / cell.x).floor().clamp(2.0, 1000.0) as u16;
        let rows = (area.height() / cell.y).floor().clamp(1.0, 1000.0) as u16;
        {
            let mut screen = lock(&self.screen);
            screen.set_colors([
                rgb(scheme.foreground),
                rgb(scheme.background),
                rgb(scheme.cursor),
            ]);
            if screen.resize((columns, rows))
                && let Some(input) = &self.input
            {
                let _ = input.send(Input::Resize(columns, rows));
            }
            if let Some(text) = screen.take_clipboard() {
                ui.ctx().copy_text(text);
            }
        }
        if self.state() == State::Waiting {
            // Now the size is known.
            self.start(ui.ctx(), settings.private_shells);
        }

        if keys && (self.wants_focus || response.clicked() || response.drag_started()) {
            response.request_focus();
            self.wants_focus = false;
        }
        let filter = egui::EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        let focused = response.has_focus() && keys && ui.input(|i| i.focused);
        if focused {
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
            self.keyboard(ui, settings, &mut wanted);
        }
        self.mouse(ui, &response, area, cell);
        self.menu(ui, &response, &mut wanted);
        self.draw(ui, area, cell, &font, scheme, focused);
        self.ask_to_paste(ui.ctx());
        wanted.typed.append(&mut self.pasted);
        self.send(wanted.typed.clone());
        wanted
    }

    fn keyboard(&mut self, ui: &mut Ui, settings: &Settings, wanted: &mut Wanted) {
        let events = ui.input(|i| i.events.clone());
        for event in events {
            let mode = lock(&self.screen).mode();
            let mut data = Vec::new();
            match event {
                Event::Text(text) => {
                    let alt = ui.input(|i| i.modifiers.alt) && !cfg!(target_os = "macos");
                    if alt {
                        data.push(0x1b);
                    }
                    data.extend(text.bytes());
                }
                Event::Ime(egui::ImeEvent::Commit(text)) => data.extend(text.bytes()),
                // Ctrl+C and Ctrl+X come like this. With a selection they
                // copy, as in other terminals.
                Event::Copy | Event::Cut => {
                    let mut screen = lock(&self.screen);
                    if let Some(text) = screen.selected() {
                        ui.ctx().copy_text(text);
                        screen.term.selection = None;
                    } else if !cfg!(target_os = "macos") {
                        data.push(if matches!(event, Event::Copy) { 3 } else { 24 });
                    }
                }
                Event::Paste(text) => self.paste(text),
                Event::MiddleClickPaste { text, .. } => self.paste(text),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if self.shortcut(ui, key, modifiers) {
                        continue;
                    }
                    if key == Key::Enter && self.state() == State::Ended {
                        self.start(ui.ctx(), settings.private_shells);
                        continue;
                    }
                    data = key_bytes(key, modifiers, mode).unwrap_or_default();
                }
                _ => {}
            }
            if !data.is_empty() {
                let mut screen = lock(&self.screen);
                screen.scroll_to_end();
                screen.term.selection = None;
                wanted.typed.extend(data);
            }
        }
    }

    /// Keys for the terminal itself. Returns whether it was one.
    fn shortcut(&mut self, ui: &Ui, key: Key, modifiers: Modifiers) -> bool {
        let mut screen = lock(&self.screen);
        let page = i32::from(screen.size().1) - 1;
        let both = modifiers.ctrl && modifiers.shift || modifiers.mac_cmd;
        match key {
            Key::PageUp if modifiers.shift => screen.scroll(page),
            Key::PageDown if modifiers.shift => screen.scroll(-page),
            Key::C if both => {
                if let Some(text) = screen.selected() {
                    ui.ctx().copy_text(text);
                }
            }
            Key::V if modifiers.ctrl && modifiers.shift => {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            Key::A if both => screen.select_all(),
            Key::K if both => screen.clear(),
            Key::F if both => self.find = Some(self.find.take().unwrap_or_default()),
            _ => return false,
        }
        true
    }

    fn find_bar(&mut self, ui: &mut Ui) {
        let mut close = false;
        ui.horizontal(|ui| {
            let Some(text) = &mut self.find else {
                return;
            };
            ui.label("Find");
            let edit = egui::TextEdit::singleline(text).desired_width(260.0);
            let response = field::show(ui, edit);
            if response.changed() {
                self.not_found = false;
            }
            let id = ui.unique_id().with("was open");
            if !ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
                response.request_focus();
                ui.data_mut(|d| d.insert_temp(id, true));
            }
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let shift = ui.input(|i| i.modifiers.shift);
            let up = ui
                .button(egui::RichText::new("↑").monospace())
                .on_hover_text("Further up (Enter)")
                .clicked();
            let down = ui
                .button(egui::RichText::new("↓").monospace())
                .on_hover_text("Further down (Shift+Enter)")
                .clicked();
            if (enter || up || down) && !text.is_empty() {
                self.not_found = !lock(&self.screen).find(text, !(down || enter && shift));
                response.request_focus();
            }
            if self.not_found {
                ui.colored_label(ui.visuals().warn_fg_color, "Not found");
            }
            close = ui.button("Close").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
            if close {
                ui.data_mut(|d| d.insert_temp(id, false));
            }
        });
        if close {
            self.find = None;
            self.not_found = false;
            self.wants_focus = true;
        }
    }

    fn mouse(&mut self, ui: &Ui, response: &egui::Response, area: Rect, cell: egui::Vec2) {
        let mut screen = lock(&self.screen);
        let (columns, rows) = screen.size();
        let place = |at: Pos2| {
            let x = ((at.x - area.min.x) / cell.x).max(0.0);
            let y = ((at.y - area.min.y) / cell.y).max(0.0);
            let side = if x.fract() < 0.5 {
                Side::Left
            } else {
                Side::Right
            };
            let column = (x as usize).min(usize::from(columns) - 1);
            (column, (y as usize).min(usize::from(rows) - 1), side)
        };
        let (at, modifiers) = ui.input(|i| (i.pointer.latest_pos(), i.modifiers));
        let Some(at) = at else {
            return;
        };
        let (column, row, side) = place(at);
        let point = screen.point(column, row);
        let mode = screen.mode();
        let over = response.hovered();

        // Lines that the wheel was turned.
        if over {
            let turned = ui.input(|i| i.smooth_scroll_delta().y);
            self.wheel += turned / cell.y;
            let lines = self.wheel.trunc();
            self.wheel -= lines;
            let lines = lines as i32;
            if lines != 0 {
                if mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift {
                    let button = if lines > 0 { 64 } else { 65 };
                    let one = mouse_bytes(button, column, row, true, mode, modifiers);
                    let all = one.repeat(lines.unsigned_abs().min(20) as usize);
                    drop(screen);
                    self.send(all);
                    return;
                }
                if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                    let key = if lines > 0 {
                        Key::ArrowUp
                    } else {
                        Key::ArrowDown
                    };
                    let one = key_bytes(key, Modifiers::NONE, mode).unwrap_or_default();
                    drop(screen);
                    self.send(one.repeat(lines.unsigned_abs().min(20) as usize));
                    return;
                }
                screen.scroll(lines);
            }
        }

        // Programs that use the mouse get it, unless Shift is held.
        if mode.intersects(TermMode::MOUSE_MODE) && (!modifiers.shift || self.held.is_some()) {
            let mut data = Vec::new();
            let buttons = [
                PointerButton::Primary,
                PointerButton::Middle,
                PointerButton::Secondary,
            ];
            for (code, button) in (0..).zip(buttons) {
                let (pressed, released) = ui.input(|i| {
                    (
                        i.pointer.button_pressed(button),
                        i.pointer.button_released(button),
                    )
                });
                if pressed && over && self.held.is_none() {
                    data.extend(mouse_bytes(code, column, row, true, mode, modifiers));
                    self.held = Some((code, point));
                }
                if released && self.held.is_some_and(|(held, _)| held == code) {
                    data.extend(mouse_bytes(code, column, row, false, mode, modifiers));
                    self.held = None;
                }
            }
            match &mut self.held {
                Some((code, last)) if *last != point => {
                    if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                        data.extend(mouse_bytes(*code + 32, column, row, true, mode, modifiers));
                    }
                    *last = point;
                }
                _ => {}
            }
            drop(screen);
            self.send(data);
            return;
        }

        if over {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if over && modifiers.command {
            let line: Vec<char> = (0..usize::from(columns))
                .map(|column| screen.term.grid()[screen.point(column, row)].c)
                .collect();
            if let Some(url) = url_at(&line, column) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                if response.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
                return;
            }
        }
        let primary = PointerButton::Primary;
        if response.triple_clicked() {
            screen.select(SelectionType::Lines, point, side);
        } else if response.double_clicked() {
            screen.select(SelectionType::Semantic, point, side);
        } else if response.drag_started_by(primary) {
            let start = ui.input(|i| i.pointer.press_origin()).unwrap_or(at);
            let (column, row, side) = place(start);
            let start = screen.point(column, row);
            let kind = if modifiers.alt {
                SelectionType::Block
            } else {
                SelectionType::Simple
            };
            screen.select(kind, start, side);
            screen.extend_selection(point, side);
        } else if response.dragged_by(primary) {
            // Beyond the edge it scrolls.
            if at.y < area.min.y {
                screen.scroll(1);
                ui.ctx().request_repaint();
            } else if at.y > area.max.y {
                screen.scroll(-1);
                ui.ctx().request_repaint();
            }
            let point = screen.point(column, row);
            screen.extend_selection(point, side);
        } else if response.clicked_by(primary) {
            screen.term.selection = None;
        }
    }

    fn menu(&mut self, ui: &Ui, response: &egui::Response, wanted: &mut Wanted) {
        let mode = lock(&self.screen).mode();
        if mode.intersects(TermMode::MOUSE_MODE)
            && !ui.input(|i| i.modifiers.shift)
            && !response.context_menu_opened()
        {
            return;
        }
        response.context_menu(|ui| {
            let mut screen = lock(&self.screen);
            let selected = screen.selected();
            let item = |ui: &mut Ui, on: bool, text: &str, keys: &str| {
                ui.add_enabled(on, egui::Button::new(text).shortcut_text(keys))
                    .clicked()
            };
            let copy = item(ui, selected.is_some(), "Copy", "Ctrl+Shift+C");
            if let (true, Some(text)) = (copy, selected) {
                ui.ctx().copy_text(text);
                self.wants_focus = true;
            }
            if item(ui, true, "Paste", "Ctrl+Shift+V") {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                self.wants_focus = true;
            }
            if item(ui, true, "Select all", "Ctrl+Shift+A") {
                screen.select_all();
            }
            ui.separator();
            if item(ui, true, "Find…", "Ctrl+Shift+F") {
                self.find.get_or_insert_default();
            }
            if item(ui, true, "Open all output in the editor", "") {
                wanted.output = Some(screen.text());
            }
            if item(ui, true, "Forget what was scrolled away", "Ctrl+Shift+K") {
                screen.clear();
            }
        });
    }

    fn draw(
        &mut self,
        ui: &Ui,
        area: Rect,
        cell: egui::Vec2,
        font: &FontId,
        scheme: &Scheme,
        focused: bool,
    ) {
        let screen = lock(&self.screen);
        let painter = ui.painter_at(area.expand(4.0));
        let content = screen.term.renderable_content();
        let offset = content.display_offset as i32;
        let at = |point: Point| {
            let row = point.line.0 + offset;
            area.min + vec2(point.column.0 as f32 * cell.x, row as f32 * cell.y)
        };
        let cursor = content.cursor;
        let shown = content.mode.contains(TermMode::SHOW_CURSOR) && self.state() != State::Ended;
        let mut run = Run::default();
        for item in content.display_iter {
            let flags = item.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let mut text = scheme.of(item.fg, flags.contains(Flags::BOLD), content.colors);
            let mut back = scheme.of(item.bg, false, content.colors);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut text, &mut back);
            }
            if flags.contains(Flags::DIM) {
                text = text.gamma_multiply(0.65);
            }
            let selection = content.selection.as_ref();
            if selection.is_some_and(|range| range.contains_cell(&item, cursor.point, cursor.shape))
            {
                back = scheme.selection;
            }
            let wide = flags.contains(Flags::WIDE_CHAR);
            let start = at(item.point);
            let own =
                Rect::from_min_size(start, vec2(cell.x * if wide { 2.0 } else { 1.0 }, cell.y));
            if shown && focused && item.point == cursor.point && cursor.shape == CursorShape::Block
            {
                back = scheme.cursor;
                text = scheme.background;
            }
            if back != scheme.background {
                // A little wider, so that no line is seen between two cells.
                painter.rect_filled(own.with_max_x(own.max.x + 0.5), 0.0, back);
            }
            let c = if flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                item.c
            };
            if flags.intersects(Flags::ALL_UNDERLINES) || item.hyperlink().is_some() {
                let y = own.max.y - 1.5;
                painter.hline(own.x_range(), y, Stroke::new(1.0, text));
            }
            if flags.contains(Flags::STRIKEOUT) {
                painter.hline(own.x_range(), own.center().y, Stroke::new(1.0, text));
            }
            if c.is_ascii() && item.zerowidth().is_none() {
                run.add(c, start, text, &painter, font);
                continue;
            }
            run.flush(&painter, font);
            if block(&painter, own, c, text) {
                continue;
            }
            // Other letters may be wider than a cell. Each has its own place.
            let mut letter = c.to_string();
            letter.extend(item.zerowidth().unwrap_or_default());
            painter.text(start, egui::Align2::LEFT_TOP, letter, font.clone(), text);
        }
        run.flush(&painter, font);

        let place = Rect::from_min_size(at(cursor.point), cell);
        if shown && area.expand(1.0).contains_rect(place) {
            let stroke = Stroke::new(1.0, scheme.cursor);
            match cursor.shape {
                CursorShape::Hidden => {}
                CursorShape::Block if focused => {}
                CursorShape::Beam if focused => {
                    painter.rect_filled(place.with_max_x(place.min.x + 2.0), 0.0, scheme.cursor);
                }
                CursorShape::Underline if focused => {
                    painter.rect_filled(place.with_min_y(place.max.y - 2.0), 0.0, scheme.cursor);
                }
                _ => {
                    painter.rect_stroke(place, 0.0, stroke, egui::StrokeKind::Inside);
                }
            }
        }
        if focused {
            // Letters that are put together from several keys.
            let to_global = ui
                .ctx()
                .layer_transform_to_global(ui.layer_id())
                .unwrap_or_default();
            ui.output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    purpose: egui::viewport::IMEPurpose::Terminal,
                    rect: to_global * area,
                    cursor_rect: to_global * place,
                    should_interrupt_composition: false,
                });
            });
        }
        // Where the shown part is, in all of the output.
        let history = screen.term.history_size();
        if history > 0 {
            let all = (history + screen.term.screen_lines()) as f32;
            let top = (history as f32 - offset as f32) / all;
            let track = Rect::from_min_max(
                egui::pos2(area.max.x - 3.0, area.min.y),
                egui::pos2(area.max.x + 3.0, area.max.y),
            );
            let length = (track.height() * screen.term.screen_lines() as f32 / all).max(20.0);
            let y = track.min.y
                + (track.height() - length) * (top / (history as f32 / all)).clamp(0.0, 1.0);
            let bar = Rect::from_min_size(egui::pos2(track.min.x, y), vec2(4.0, length));
            let strength = if offset > 0 { 0.6 } else { 0.25 };
            painter.rect_filled(bar, 2.0, scheme.foreground.gamma_multiply(strength));
        }
    }

    fn ask_to_paste(&mut self, ctx: &egui::Context) {
        let Some(text) = &self.paste else {
            return;
        };
        let lines = text.trim_end().lines().count();
        let shown = egui::Modal::new(egui::Id::unique("paste")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(format!("Paste {lines} lines?"));
            ui.label("The program here may run every line at once.");
            ui.add_space(6.0);
            egui::ScrollArea::both().max_height(240.0).show(ui, |ui| {
                let start: String = text.chars().take(5000).collect();
                ui.monospace(start);
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let paste = ui.button("Paste").clicked();
                (paste, ui.button("Cancel").clicked())
            })
            .inner
        });
        let (paste, cancel) = shown.inner;
        if paste {
            self.pasted.extend(pasted(text, false));
        }
        if paste || cancel || shown.should_close() {
            self.paste = None;
            self.wants_focus = true;
        }
    }
}

/// Letters next to each other in one color, drawn at once.
#[derive(Default)]
struct Run {
    text: String,
    start: Pos2,
    color: Color32,
    /// Spaces at the end, which are not drawn.
    next: Option<f32>,
}

impl Run {
    fn add(&mut self, c: char, at: Pos2, color: Color32, painter: &egui::Painter, font: &FontId) {
        let goes_on = self.next.is_some() && self.start.y == at.y && self.color == color;
        if !goes_on {
            self.flush(painter, font);
            if c == ' ' {
                return;
            }
            self.start = at;
            self.color = color;
        }
        self.text.push(if c.is_ascii_control() { ' ' } else { c });
        self.next = Some(at.x);
    }

    fn flush(&mut self, painter: &egui::Painter, font: &FontId) {
        self.next = None;
        let text = std::mem::take(&mut self.text);
        let text = text.trim_end();
        if !text.is_empty() {
            let galley = painter.layout_no_wrap(text.to_owned(), font.clone(), self.color);
            painter.galley(self.start, galley, self.color);
        }
    }
}

/// Draws the parts of frames and bars itself, so that they touch each other.
fn block(painter: &egui::Painter, cell: Rect, c: char, color: Color32) -> bool {
    let (left, right, top, bottom) = (cell.min.x, cell.max.x, cell.min.y, cell.max.y);
    let mid = cell.center();
    let part = |x0: f32, y0: f32, x1: f32, y1: f32| {
        painter.rect_filled(
            Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1)),
            0.0,
            color,
        );
    };
    let eighth = |n: u32| n as f32 / 8.0;
    match c {
        '█' => part(left, top, right, bottom),
        '▀' => part(left, top, right, mid.y),
        '▁'..='▇' => {
            let n = eighth(c as u32 - '▁' as u32 + 1);
            part(left, bottom - cell.height() * n, right, bottom);
        }
        '▉'..='▏' => {
            let n = eighth(7 - (c as u32 - '▉' as u32));
            part(left, top, left + cell.width() * n, bottom);
        }
        '▐' => part(mid.x, top, right, bottom),
        _ => {
            // Which of the four directions have a line: left, right, up, down.
            let (l, r, u, d, thick) = match c {
                '─' | '╌' | '┄' | '┈' => (true, true, false, false, 1.0),
                '━' => (true, true, false, false, 2.0),
                '│' | '╎' | '┆' | '┊' => (false, false, true, true, 1.0),
                '┃' => (false, false, true, true, 2.0),
                '┌' | '╭' => (false, true, false, true, 1.0),
                '┐' | '╮' => (true, false, false, true, 1.0),
                '└' | '╰' => (false, true, true, false, 1.0),
                '┘' | '╯' => (true, false, true, false, 1.0),
                '├' => (false, true, true, true, 1.0),
                '┤' => (true, false, true, true, 1.0),
                '┬' => (true, true, false, true, 1.0),
                '┴' => (true, true, true, false, 1.0),
                '┼' => (true, true, true, true, 1.0),
                _ => return false,
            };
            let half = thick / 2.0;
            let (x, y) = (mid.x.round(), mid.y.round());
            if l || r {
                part(
                    if l { left } else { x - half },
                    y - half,
                    if r { right } else { x + half },
                    y + half,
                );
            }
            if u || d {
                part(
                    x - half,
                    if u { top } else { y - half },
                    x + half,
                    if d { bottom } else { y + half },
                );
            }
        }
    }
    true
}

/// The address of a page in a line, where the pointer is.
fn url_at(line: &[char], column: usize) -> Option<String> {
    let inside = |c: char| !c.is_whitespace() && !"\"'<>`|\0".contains(c);
    if !line.get(column).is_some_and(|c| inside(*c)) {
        return None;
    }
    let start = line[..column]
        .iter()
        .rposition(|c| !inside(*c))
        .map_or(0, |at| at + 1);
    let end = line[column..]
        .iter()
        .position(|c| !inside(*c))
        .map_or(line.len(), |at| column + at);
    let word: String = line[start..end].iter().collect();
    let at = word.find("https://").or_else(|| word.find("http://"))?;
    Some(
        word[at..]
            .trim_end_matches(['.', ',', ')', ';', ':', ']'])
            .to_owned(),
    )
}

fn mouse_bytes(
    button: u8,
    column: usize,
    row: usize,
    pressed: bool,
    mode: TermMode,
    modifiers: Modifiers,
) -> Vec<u8> {
    let mut code = button;
    code += if modifiers.alt { 8 } else { 0 };
    code += if modifiers.ctrl { 16 } else { 0 };
    let (x, y) = (column + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        return format!("\x1b[<{code};{x};{y}{end}").into_bytes();
    }
    // The older way only knows that some button was released.
    let code = if pressed { code } else { 3 };
    let part = |n: usize| (n + 32).min(255) as u8;
    vec![0x1b, b'[', b'M', code + 32, part(x), part(y)]
}

/// What a key sends. Letters come as text, unless Ctrl is held.
fn key_bytes(key: Key, modifiers: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let alt = modifiers.alt;
    let with_alt = |bytes: &[u8]| {
        let mut all = if alt { vec![0x1b] } else { Vec::new() };
        all.extend(bytes);
        Some(all)
    };
    // The number that stands for the keys that are held.
    let held = 1 + u8::from(modifiers.shift) + 2 * u8::from(alt) + 4 * u8::from(modifiers.ctrl);
    let letter = |end: char| {
        Some(if held > 1 {
            format!("\x1b[1;{held}{end}").into_bytes()
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("\x1bO{end}").into_bytes()
        } else {
            format!("\x1b[{end}").into_bytes()
        })
    };
    let number = |n: u8| {
        Some(if held > 1 {
            format!("\x1b[{n};{held}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        })
    };
    let function = |end: char| {
        Some(if held > 1 {
            format!("\x1b[1;{held}{end}").into_bytes()
        } else {
            format!("\x1bO{end}").into_bytes()
        })
    };
    match key {
        Key::Enter => with_alt(b"\r"),
        Key::Escape => with_alt(b"\x1b"),
        Key::Backspace if modifiers.ctrl => with_alt(b"\x08"),
        Key::Backspace => with_alt(b"\x7f"),
        Key::Tab if modifiers.ctrl => None,
        Key::Tab if modifiers.shift => Some(b"\x1b[Z".to_vec()),
        Key::Tab => with_alt(b"\t"),
        Key::ArrowUp => letter('A'),
        Key::ArrowDown => letter('B'),
        Key::ArrowRight => letter('C'),
        Key::ArrowLeft => letter('D'),
        Key::Home => letter('H'),
        Key::End => letter('F'),
        Key::Insert => number(2),
        Key::Delete => number(3),
        Key::PageUp => number(5),
        Key::PageDown => number(6),
        Key::F1 => function('P'),
        Key::F2 => function('Q'),
        Key::F3 => function('R'),
        Key::F4 => function('S'),
        Key::F5 => number(15),
        Key::F6 => number(17),
        Key::F7 => number(18),
        Key::F8 => number(19),
        Key::F9 => number(20),
        Key::F10 => number(21),
        Key::F11 => number(23),
        Key::F12 => number(24),
        _ if modifiers.ctrl && !modifiers.mac_cmd => {
            let byte = match key {
                Key::Space | Key::Num2 => 0,
                Key::OpenBracket | Key::Num3 => 27,
                Key::Backslash | Key::Num4 => 28,
                Key::CloseBracket | Key::Num5 => 29,
                Key::Num6 => 30,
                Key::Slash | Key::Minus | Key::Num7 => 31,
                Key::Num8 => 127,
                key => {
                    let name = key.name().as_bytes();
                    let [letter @ b'A'..=b'Z'] = name else {
                        return None;
                    };
                    letter - b'A' + 1
                }
            };
            with_alt(&[byte])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_keys() {
        let send = |key, modifiers, mode| {
            String::from_utf8(key_bytes(key, modifiers, mode).unwrap()).unwrap()
        };
        let (none, usual) = (Modifiers::NONE, TermMode::NONE);
        assert_eq!(send(Key::ArrowUp, none, usual), "\x1b[A");
        assert_eq!(send(Key::ArrowUp, none, TermMode::APP_CURSOR), "\x1bOA");
        assert_eq!(send(Key::ArrowLeft, Modifiers::CTRL, usual), "\x1b[1;5D");
        assert_eq!(send(Key::D, Modifiers::CTRL, usual), "\x04");
        assert_eq!(send(Key::Space, Modifiers::CTRL, usual), "\0");
        assert_eq!(send(Key::Tab, Modifiers::SHIFT, usual), "\x1b[Z");
        assert_eq!(send(Key::F5, none, usual), "\x1b[15~");
        assert_eq!(send(Key::F1, none, usual), "\x1bOP");
        assert_eq!(key_bytes(Key::A, none, usual), None);
    }

    #[test]
    fn sends_the_mouse() {
        let sgr = mouse_bytes(0, 4, 2, false, TermMode::SGR_MOUSE, Modifiers::NONE);
        assert_eq!(sgr, b"\x1b[<0;5;3m");
        assert_eq!(
            mouse_bytes(0, 0, 0, true, TermMode::NONE, Modifiers::CTRL),
            b"\x1b[M0!!"
        );
    }

    #[test]
    fn finds_addresses() {
        let line: Vec<char> = "see (https://a.example/x?y=1). ok".chars().collect();
        assert_eq!(url_at(&line, 10).unwrap(), "https://a.example/x?y=1");
        assert_eq!(url_at(&line, 1), None);
        assert_eq!(url_at(&line, 32), None);
    }
}
