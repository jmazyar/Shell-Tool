//! What a terminal shows, without how it is drawn.

use crate::link::lock;
use crate::session::Input;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Rgb};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

pub use alacritty_terminal;

struct Size {
    columns: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

#[derive(Default)]
struct Shared {
    /// Where answers to the programs go.
    input: Option<UnboundedSender<Input>>,
    title: Option<String>,
    size: (u16, u16),
    /// Foreground, background, and cursor, for programs that ask for them.
    colors: [Rgb; 3],
    clipboard: Option<String>,
}

/// Takes what the terminal has to say.
#[derive(Clone, Default)]
pub struct Listener(Arc<Mutex<Shared>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut shared = lock(&self.0);
        let answer = match event {
            Event::PtyWrite(text) => text,
            Event::Title(title) => {
                shared.title = Some(
                    title
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(200)
                        .collect(),
                );
                return;
            }
            Event::ResetTitle => {
                shared.title = None;
                return;
            }
            Event::ClipboardStore(_, text) => {
                shared.clipboard = Some(text);
                return;
            }
            Event::ColorRequest(index, format) => match index.checked_sub(256) {
                Some(index @ 0..3) => format(shared.colors[index]),
                _ => return,
            },
            Event::TextAreaSizeRequest(format) => format(WindowSize {
                num_cols: shared.size.0,
                num_lines: shared.size.1,
                cell_width: 8,
                cell_height: 16,
            }),
            // A server must not read the clipboard.
            _ => return,
        };
        if let Some(input) = &shared.input {
            let _ = input.send(Input::Data(answer.into_bytes()));
        }
    }
}

pub struct Screen {
    pub term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    size: (u16, u16),
}

impl Screen {
    pub fn new(size: (u16, u16), scrollback: usize) -> Self {
        let listener = Listener::default();
        lock(&listener.0).size = size;
        let config = Config {
            scrolling_history: scrollback,
            // Programs may fill the clipboard, but not read it.
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        let term = Term::new(config, &Self::dimensions(size), listener.clone());
        Self {
            term,
            parser: Processor::new(),
            listener,
            size,
        }
    }

    fn dimensions(size: (u16, u16)) -> Size {
        Size {
            columns: usize::from(size.0).max(2),
            rows: usize::from(size.1).max(1),
        }
    }

    /// Where answers to the programs go from now on.
    pub fn connect(&mut self, input: Option<UnboundedSender<Input>>) {
        lock(&self.listener.0).input = input;
    }

    pub fn set_colors(&mut self, colors: [Rgb; 3]) {
        lock(&self.listener.0).colors = colors;
    }

    pub fn title(&self) -> Option<String> {
        lock(&self.listener.0).title.clone()
    }

    /// What a program put in the clipboard, once.
    pub fn take_clipboard(&self) -> Option<String> {
        lock(&self.listener.0).clipboard.take()
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// A line of the app itself, between those of the programs.
    pub fn note(&mut self, text: &str, color: u8) {
        // Back to the usual screen and colors, whatever a program left behind.
        let column = self.term.grid().cursor.point.column.0;
        let start = if column == 0 { "" } else { "\r\n" };
        let text = text.replace('\n', "\r\n");
        self.write(format!("\x1b[0m{start}\x1b[{color}m{text}\x1b[0m\r\n").as_bytes());
    }

    /// Leaves the modes that a program had turned on when it was cut off.
    pub fn ended(&mut self) {
        self.write(b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b[?25h\x1b[0m");
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Returns whether it was another size before.
    pub fn resize(&mut self, size: (u16, u16)) -> bool {
        if size == self.size {
            return false;
        }
        self.size = size;
        lock(&self.listener.0).size = size;
        self.term.resize(Self::dimensions(size));
        true
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// The place of a column and a row that are shown.
    pub fn point(&self, column: usize, row: usize) -> Point {
        let line = row as i32 - self.term.grid().display_offset() as i32;
        let last = self.term.columns() - 1;
        Point::new(Line(line), Column(column.min(last)))
    }

    pub fn select(&mut self, kind: SelectionType, point: Point, side: Side) {
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn extend_selection(&mut self, point: Point, side: Side) {
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn select_all(&mut self) {
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        self.select(SelectionType::Simple, start, Side::Left);
        self.extend_selection(end, Side::Right);
    }

    pub fn selected(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Looks for a text, upwards or downwards from what is selected, and
    /// selects it. Returns whether it was found.
    pub fn find(&mut self, text: &str, up: bool) -> bool {
        let escaped: String = text
            .chars()
            .flat_map(|c| {
                let special = c.is_ascii_punctuation();
                special.then_some('\\').into_iter().chain([c])
            })
            .collect();
        // Without capital letters in it, they do not matter.
        let Ok(mut regex) = RegexSearch::new(&escaped) else {
            return false;
        };
        let range = self
            .term
            .selection
            .as_ref()
            .and_then(|s| s.to_range(&self.term));
        let (direction, side) = if up {
            (Direction::Left, Side::Left)
        } else {
            (Direction::Right, Side::Left)
        };
        use alacritty_terminal::index::Boundary;
        let origin = match (range, up) {
            (Some(range), true) => range.start.sub(&self.term, Boundary::None, 1),
            (Some(range), false) => range.start.add(&self.term, Boundary::None, 1),
            (None, _) => Point::new(self.term.bottommost_line(), self.term.last_column()),
        };
        let Some(found) = self
            .term
            .search_next(&mut regex, origin, direction, side, None)
        else {
            return false;
        };
        self.select(SelectionType::Simple, *found.start(), Side::Left);
        self.extend_selection(*found.end(), Side::Right);
        self.term.scroll_to_point(*found.start());
        true
    }

    /// Everything, with the lines that were scrolled away.
    pub fn text(&self) -> String {
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        self.term.bounds_to_string(start, end)
    }

    pub fn clear(&mut self) {
        // Everything but the line with the cursor.
        self.term.grid_mut().clear_history();
        self.term.selection = None;
    }

    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_end(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }
}

/// Makes text ready to be pasted. A server can't be made to run a part of it
/// before the user has looked at it, where the program knows about pasting.
pub fn pasted(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // Without what would end the paste early.
        let text = text.replace('\x1b', "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::cell::Flags;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn shows_text_and_colors() {
        let mut screen = Screen::new((20, 4), 100);
        screen.write("one\r\n\x1b[1;31mtwö 订\x1b[0m\r\n".as_bytes());
        assert_eq!(screen.text().trim_end(), "one\ntwö 订");
        let cell = &screen.term.grid()[Line(1)][Column(0)];
        assert!(cell.flags.contains(Flags::BOLD));
        screen.note("done", 33);
        assert!(screen.text().contains("done"));
        assert!(screen.resize((10, 4)) && !screen.resize((10, 4)));
    }

    #[test]
    fn answers_programs() {
        let mut screen = Screen::new((20, 4), 100);
        let (input, mut inputs) = unbounded_channel();
        screen.connect(Some(input));
        screen.write(b"\x1b[6n\x1b]0;a title\x07");
        let Ok(Input::Data(data)) = inputs.try_recv() else {
            panic!("no answer")
        };
        assert_eq!(data, b"\x1b[1;1R");
        assert_eq!(screen.title().unwrap(), "a title");
        // Filling the clipboard works, and reading it does not.
        screen.write(b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07");
        assert_eq!(screen.take_clipboard().unwrap(), "hi");
        assert!(inputs.try_recv().is_err());
    }

    #[test]
    fn finds_and_selects() {
        let mut screen = Screen::new((20, 3), 100);
        for n in 0..30 {
            screen.write(format!("line {n} a.b\r\n").as_bytes());
        }
        assert!(screen.find("LINE 7", true) == screen.find("LINE 7", true));
        assert!(screen.find("line 7", true));
        assert_eq!(screen.selected().unwrap(), "line 7");
        assert!(screen.find("a.b", true));
        assert!(!screen.find("axb", true));
        screen.select_all();
        assert_eq!(screen.selected().unwrap().lines().count(), 30);
    }

    #[test]
    fn makes_pasted_text_safe() {
        assert_eq!(pasted("a\nb\r\n", false), b"a\rb\r");
        assert_eq!(pasted("a\x1b[201~b", true), b"\x1b[200~a[201~b\x1b[201~");
    }
}
