//! What a command run in a pseudo-terminal wrote, as the plain lines a person would see: colours, titles and cursor moves are
//! played on a small screen, a line drawn again and again counts once, and the lines are handed on when they are done. The raw
//! bytes go nowhere else: the process's feed and its replay ring stay empty, so what a program echoes of a typed secret can be
//! left out here, before any capture, log or viewer holds it.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;

use mixdog_core_api::domain::process::OutputFilter;
use mixdog_core_api::domain::process::PtySize;
use tokio::sync::Notify;
use tokio::time::Instant;
use vte::Params;
use vte::Parser;
use vte::Perform;

/// Wide enough that ordinary lines and paths are not wrapped.
pub(super) const PTY_SIZE: PtySize = PtySize { cols: 200, rows: 50 };
const COLS: usize = PTY_SIZE.cols as usize;
const ROWS: usize = PTY_SIZE.rows as usize;
/// How long a line above the cursor stays as it is before it counts as done: a progress display redraws its lines sooner.
const SETTLE: Duration = Duration::from_millis(700);
/// What stands for a typed secret in later output.
const HIDDEN: &str = "[hidden]";
/// A secret shorter than this is not looked for in later output, where it would match ordinary text; its echo is left out all
/// the same.
const SHORTEST_MASKED: usize = 4;

/// The line the cursor stands on or under, as [`PtyText::last_line`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LastLine {
    /// Moves with every change of the screen.
    pub(super) revision: u64,
    pub(super) text: String,
    /// The cursor stands behind the text: the line has no end yet.
    pub(super) open: bool,
    /// The last line written between the previous answer and this one: what the program said to it.
    pub(super) reply: Option<String>,
}

#[derive(Clone, Default, PartialEq)]
struct Cell {
    /// `None`: the right half of a wide character.
    ch: Option<char>,
    marks: Vec<char>,
}

impl Cell {
    fn blank() -> Self {
        Self { ch: Some(' '), marks: Vec::new() }
    }
}

struct Row {
    cells: Vec<Cell>,
    /// It goes on from the end of the row above.
    wrapped: bool,
    /// A secret was typed on it: it stays as it was before, whatever is drawn there.
    sealed: bool,
    changed: Instant,
    /// The text already handed on for the line that starts here (empty for the rows it wrapped to).
    given: Option<String>,
}

impl Row {
    fn new(wrapped: bool, sealed: bool) -> Self {
        Self { cells: Vec::new(), wrapped, sealed, changed: Instant::now(), given: None }
    }

    fn text(&self) -> String {
        let mut text = String::new();
        for cell in &self.cells {
            text.extend(cell.ch);
            text.extend(&cell.marks);
        }
        text
    }
}

struct Screen {
    /// The visible rows; what scrolls out is handed on.
    rows: VecDeque<Row>,
    row: usize,
    col: usize,
    /// The last column is written: the next character starts a row.
    wrap_pending: bool,
    saved: (usize, usize),
    /// A program draws its own full screen (an editor, a pager): none of it is output.
    alternate: Option<(usize, usize)>,
    done: String,
    secrets: Vec<String>,
    /// The row an answer was given on.
    answered: Option<usize>,
    revision: u64,
    moved: Instant,
    ended: bool,
}

/// The columns `c` takes: East Asian wide and emoji ranges two, combining marks none.
fn width(c: char) -> usize {
    match u32::from(c) {
        0x0300..=0x036F | 0x1160..=0x11FF | 0x200B..=0x200F | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F => 0,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0xA4CF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F680..=0x1F6FF
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

impl Screen {
    fn new() -> Self {
        Self {
            rows: (0..ROWS).map(|_| Row::new(false, false)).collect(),
            row: 0,
            col: 0,
            wrap_pending: false,
            saved: (0, 0),
            alternate: None,
            done: String::new(),
            secrets: Vec::new(),
            answered: None,
            revision: 0,
            moved: Instant::now(),
            ended: false,
        }
    }

    fn masked(&self, text: String) -> String {
        self.secrets.iter().fold(text, |text, secret| if text.contains(secret.as_str()) { text.replace(secret.as_str(), HIDDEN) } else { text })
    }

    /// The line that starts at row `from`: its text and the row after it.
    fn line(&self, from: usize) -> (String, usize) {
        let mut end = from + 1;
        let mut text = self.rows[from].text();
        while end < self.rows.len() && self.rows[end].wrapped {
            text.push_str(&self.rows[end].text());
            end += 1;
        }
        (self.masked(text).trim_end().to_owned(), end)
    }

    /// Hands on the line that starts at row `from` unless it was: the row after it.
    fn give(&mut self, from: usize) -> usize {
        let (text, end) = self.line(from);
        let given = self.rows[from].given.as_ref();
        // A line that was handed on and is blank now was wiped, not written.
        if given != Some(&text) && (given.is_none() || !text.is_empty()) {
            self.done.push_str(&text);
            self.done.push('\n');
        }
        self.rows[from].given = Some(text);
        for row in self.rows.range_mut(from + 1..end) {
            row.given = Some(String::new());
        }
        end
    }

    /// The rows from the top to the last one written, handed on.
    fn give_all(&mut self) {
        let Some(last) = self.rows.iter().rposition(|row| !row.text().trim().is_empty()) else { return };
        let mut at = 0;
        while at <= last {
            at = self.give(at);
        }
    }

    /// The lines above the cursor's that no longer change, handed on in order; `true` while some may still settle.
    fn give_settled(&mut self, now: Instant) -> bool {
        let mut cursor = self.row;
        while cursor > 0 && self.rows[cursor].wrapped {
            cursor -= 1;
        }
        let mut at = 0;
        while at < cursor {
            let (_, end) = self.line(at);
            if self.rows.range(at..end).any(|row| now.saturating_duration_since(row.changed) < SETTLE) {
                return true;
            }
            at = self.give(at);
        }
        false
    }

    fn touch(&mut self) {
        self.revision += 1;
        self.moved = Instant::now();
        let at = self.row;
        self.rows[at].changed = self.moved;
    }

    /// The cursor to the row below, the screen scrolled at its end; `wrapped` when a line goes on there.
    fn down(&mut self, wrapped: bool) {
        let sealed = wrapped && self.rows[self.row].sealed;
        if self.row + 1 == ROWS {
            if self.rows[0].given.is_none() || !self.rows[0].wrapped {
                self.give(0);
            }
            self.rows.pop_front();
            self.rows.push_back(Row::new(wrapped, sealed));
            self.saved.0 = self.saved.0.saturating_sub(1);
            self.answered = self.answered.and_then(|row| row.checked_sub(1));
            self.touch();
        } else {
            self.row += 1;
            if wrapped {
                self.rows[self.row].wrapped = true;
                self.rows[self.row].sealed = sealed;
            }
        }
    }

    fn put(&mut self, c: char) {
        let wide = width(c);
        if wide == 0 {
            let (row, col) = (self.row, self.col.saturating_sub(1));
            if !self.rows[row].sealed
                && let Some(cell) = self.rows[row].cells.get_mut(col)
            {
                cell.marks.push(c);
            }
            return;
        }
        if self.wrap_pending || self.col + wide > COLS {
            self.wrap_pending = false;
            self.col = 0;
            self.down(true);
        }
        let (row, col) = (self.row, self.col);
        let cell = Cell { ch: Some(c), marks: Vec::new() };
        if self.rows[row].sealed {
            self.touch();
        } else if self.rows[row].cells.get(col) != Some(&cell) {
            let cells = &mut self.rows[row].cells;
            if cells.len() < col + wide {
                cells.resize_with(col + wide, Cell::blank);
            }
            cells[col] = cell;
            if wide == 2 {
                cells[col + 1] = Cell::default();
            }
            self.touch();
        }
        self.col += wide;
        if self.col >= COLS {
            self.col = COLS - 1;
            self.wrap_pending = true;
        }
    }

    fn place(&mut self, row: usize, col: usize) {
        self.wrap_pending = false;
        self.row = row.min(ROWS - 1);
        self.col = col.min(COLS - 1);
    }

    fn blank(&mut self, row: usize, from: usize, to: usize) {
        let sealed = self.rows[row].sealed;
        let cells = &mut self.rows[row].cells;
        if sealed || from >= cells.len() {
            return;
        }
        if to >= cells.len() {
            cells.truncate(from);
        } else {
            cells[from..to].fill(Cell::blank());
        }
        self.rows[row].changed = Instant::now();
        self.touch();
    }

    fn erase_screen(&mut self, mode: usize) {
        let (row, col) = (self.row, self.col);
        match mode {
            0 => {
                self.blank(row, col, COLS);
                (row + 1..ROWS).for_each(|at| self.blank(at, 0, COLS));
            }
            1 => {
                (0..row).for_each(|at| self.blank(at, 0, COLS));
                self.blank(row, 0, col + 1);
            }
            _ => {
                // What a clear wipes was output.
                self.give_all();
                for at in &mut self.rows {
                    *at = Row::new(false, false);
                }
                self.answered = None;
                self.touch();
            }
        }
    }
}

fn param(params: &Params, index: usize, default: usize) -> usize {
    params.iter().nth(index).and_then(|sub| sub.first()).copied().filter(|v| *v != 0).map_or(default, usize::from)
}

impl Perform for Screen {
    fn print(&mut self, c: char) {
        if self.alternate.is_none() {
            self.put(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if self.alternate.is_some() {
            return;
        }
        match byte {
            b'\r' => self.place(self.row, 0),
            b'\n' | 0x0b | 0x0c => {
                self.wrap_pending = false;
                self.down(false);
            }
            0x08 => self.place(self.row, self.col.saturating_sub(1)),
            b'\t' => self.place(self.row, (self.col / 8 + 1) * 8),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        if intermediates == b"?" && matches!(action, 'h' | 'l') {
            if params.iter().any(|mode| matches!(mode, [47 | 1047 | 1049])) {
                match (action, self.alternate) {
                    ('h', None) => self.alternate = Some((self.row, self.col)),
                    ('l', Some((row, col))) => {
                        self.alternate = None;
                        self.place(row, col);
                    }
                    _ => {}
                }
            }
            return;
        }
        if !intermediates.is_empty() || self.alternate.is_some() {
            return;
        }
        let (row, col) = (self.row, self.col);
        let n = param(params, 0, 1);
        match action {
            'A' => self.place(row.saturating_sub(n), col),
            'B' => self.place(row + n, col),
            'C' => self.place(row, col + n),
            'D' => self.place(row, col.saturating_sub(n)),
            'E' => self.place(row + n, 0),
            'F' => self.place(row.saturating_sub(n), 0),
            'G' | '`' => self.place(row, n - 1),
            'd' => self.place(n - 1, col),
            'H' | 'f' => self.place(n - 1, param(params, 1, 1) - 1),
            'J' => self.erase_screen(param(params, 0, 0)),
            'K' => match param(params, 0, 0) {
                0 => self.blank(row, col, COLS),
                1 => self.blank(row, 0, col + 1),
                _ => self.blank(row, 0, COLS),
            },
            'X' => self.blank(row, col, col + n),
            'P' => {
                let sealed = self.rows[row].sealed;
                let cells = &mut self.rows[row].cells;
                if !sealed && col < cells.len() {
                    cells.drain(col..(col + n).min(cells.len()));
                    self.touch();
                }
            }
            '@' => {
                let sealed = self.rows[row].sealed;
                let cells = &mut self.rows[row].cells;
                if !sealed && col < cells.len() {
                    cells.splice(col..col, std::iter::repeat_n(Cell::blank(), n.min(COLS)));
                    cells.truncate(COLS);
                    self.touch();
                }
            }
            's' => self.saved = (row, col),
            'u' => self.place(self.saved.0, self.saved.1),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if !intermediates.is_empty() || self.alternate.is_some() {
            return;
        }
        match byte {
            b'7' => self.saved = (self.row, self.col),
            b'8' => self.place(self.saved.0, self.saved.1),
            b'M' => self.place(self.row.saturating_sub(1), self.col),
            _ => {}
        }
    }
}

/// The screen of one command, filled by its reader thread and read by its collector.
pub(super) struct PtyText {
    screen: Mutex<(Parser, Screen)>,
    changed: Notify,
}

impl PtyText {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self { screen: Mutex::new((Parser::new(), Screen::new())), changed: Notify::new() })
    }

    /// What the process manager runs the command's output through.
    pub(super) fn filter(self: &Arc<Self>) -> Box<dyn OutputFilter> {
        Box::new(PtyFeed(self.clone()))
    }

    fn lock(&self) -> MutexGuard<'_, (Parser, Screen)> {
        self.screen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn feed(&self, bytes: &[u8]) {
        {
            let (parser, screen) = &mut *self.lock();
            let stood = (screen.row, screen.col, screen.revision);
            parser.advance(screen, bytes);
            // A pseudo-console moves the cursor about and back without the program having written.
            if screen.revision == stood.2 && (screen.row, screen.col) != (stood.0, stood.1) {
                screen.revision += 1;
                screen.moved = Instant::now();
            }
        }
        self.changed.notify_one();
    }

    /// The program wrote, or its output ended.
    pub(super) async fn changed(&self) {
        self.changed.notified().await;
    }

    /// The lines done since the last call; with `end` all that is left. `true` while a line may still settle.
    pub(super) fn take(&self, end: bool) -> (String, bool) {
        let screen = &mut self.lock().1;
        let unsettled = if end || screen.ended {
            screen.give_all();
            false
        } else {
            screen.give_settled(Instant::now())
        };
        (std::mem::take(&mut screen.done), unsettled)
    }

    /// The last line written, and how long the screen has not changed. `None` where nothing is asked for that can be told: an
    /// empty screen, a program's own full screen, or a line a secret was typed on.
    pub(super) fn last_line(&self) -> Option<(LastLine, Duration)> {
        let screen = &self.lock().1;
        if screen.alternate.is_some() || screen.ended {
            return None;
        }
        let mut at = screen.rows.range(..=screen.row).rposition(|row| !row.text().trim().is_empty())?;
        let open = at == screen.row && {
            let written = screen.rows[at].cells.iter().rposition(|cell| cell.ch != Some(' ')).map_or(0, |last| last + 1);
            screen.wrap_pending || screen.col >= written
        };
        if screen.rows.range(at..=screen.row).any(|row| row.sealed) {
            return None;
        }
        while at > 0 && screen.rows[at].wrapped {
            at -= 1;
        }
        let (text, _) = screen.line(at);
        let reply = screen
            .answered
            .filter(|answered| *answered < at)
            .and_then(|answered| (answered + 1..at).rev().map(|row| screen.masked(screen.rows[row].text()).trim().to_owned()).find(|text| !text.is_empty()));
        Some((LastLine { revision: screen.revision, text: text.trim().to_owned(), open, reply }, screen.moved.elapsed()))
    }

    pub(super) fn revision(&self) -> u64 {
        self.lock().1.revision
    }

    /// Makes the screen ready for an answer to what stood on it at `revision`; `false` when it changed since. For a `secret`
    /// the line the cursor stands on is kept as it is now, and the secret is hidden wherever it is written later.
    pub(super) fn answer_at(&self, revision: u64, secret: Option<&str>) -> bool {
        let screen = &mut self.lock().1;
        if screen.revision != revision || screen.ended {
            return false;
        }
        screen.answered = Some(screen.row);
        if let Some(secret) = secret {
            let row = screen.row;
            screen.rows[row].sealed = true;
            if secret.chars().count() >= SHORTEST_MASKED && !screen.secrets.iter().any(|known| known == secret) {
                screen.secrets.push(secret.to_owned());
                // One that holds another is hidden whole.
                screen.secrets.sort_by_key(|known| std::cmp::Reverse(known.len()));
            }
        }
        true
    }
}

struct PtyFeed(Arc<PtyText>);

impl OutputFilter for PtyFeed {
    fn filter(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.0.feed(bytes);
        Vec::new()
    }

    fn finish(&mut self) -> Vec<u8> {
        self.0.lock().1.ended = true;
        self.0.changed.notify_one();
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &PtyText) -> String {
        text.take(true).0
    }

    fn played(output: &str) -> String {
        let text = PtyText::new();
        text.feed(output.as_bytes());
        all(&text)
    }

    #[test]
    fn colours_titles_and_redrawn_lines_leave_plain_lines() {
        assert_eq!(played("\x1b[?25l\x1b[2J\x1b[H\x1b]0;title\x07\x1b[31mred\x1b[m plain\r\n"), "red plain\n");
        assert_eq!(played("10%\r50%\r100%\r\ndone\r\n"), "100%\ndone\n");
        assert_eq!(played("a 1\r\nb 1\r\n\x1b[2Aa 2\r\nb 2\r\n"), "a 2\nb 2\n");
        assert_eq!(played("before\r\n\x1b[?1049h\x1b[Hpager text\x1b[?1049lafter\r\n"), "before\nafter\n");
        assert_eq!(played("one\r\n\r\ntwo\r\n"), "one\n\ntwo\n");
        assert_eq!(played("kept\r\n\x1b[2J\x1b[Hnext"), "kept\nnext\n");
    }

    #[test]
    fn a_long_line_and_wide_characters_stay_whole_and_what_scrolls_out_comes_once() {
        let long = "가나다 ".repeat(90);
        assert_eq!(played(&format!("{long}\r\n")), format!("{}\n", long.trim_end()));
        let lines: String = (0..200).map(|n| format!("line {n}\r\n")).collect();
        assert_eq!(played(&lines), lines.replace('\r', ""));
    }

    #[tokio::test(start_paused = true)]
    async fn a_line_is_handed_on_once_it_no_longer_changes() {
        let text = PtyText::new();
        text.feed(b"first\r\nName: ");
        assert_eq!(text.take(false), (String::new(), true));
        tokio::time::advance(SETTLE).await;
        assert_eq!(text.take(false), ("first\n".to_owned(), false));
        assert_eq!(text.take(false).0, "");
        text.feed(b"Ada\r\n");
        assert_eq!(all(&text), "Name: Ada\n");
    }

    #[test]
    fn the_last_line_is_open_only_while_the_cursor_stands_behind_it() {
        let text = PtyText::new();
        assert_eq!(text.last_line(), None);
        text.feed("a\r\n비밀번호: ".as_bytes());
        let (line, _) = text.last_line().unwrap();
        assert_eq!((line.text.as_str(), line.open), ("비밀번호:", true));
        text.feed(b"\r\n");
        let (line, _) = text.last_line().unwrap();
        assert_eq!((line.text.as_str(), line.open), ("비밀번호:", false));
        text.feed(b"\x1b[?1049h");
        assert_eq!(text.last_line(), None);
    }

    /// Whatever a program makes of a typed secret: its echo as it is, as stars, split in chunks and by cursor moves, drawn again,
    /// wrapped to further rows, and printed later.
    #[test]
    fn nothing_of_a_typed_secret_is_handed_on() {
        let long = "S3cret".repeat(60);
        for (secret, echo) in [
            ("hunter2", "hunter2".to_owned()),
            ("hunter2", "*******".to_owned()),
            ("hunter2", "h\x1b[Cu\x08\x08\x1b[Khunter2".to_owned()),
            ("hunter2", "\x1b[2K\x1b[GPassword: hunter2".to_owned()),
            ("hunter2hunter2", "\rhunter2hunter2".to_owned()),
            ("7", "7".to_owned()),
            (long.as_str(), long.clone()),
        ] {
            let text = PtyText::new();
            text.feed(b"Password: ");
            assert!(text.answer_at(text.revision(), Some(secret)));
            for part in echo.as_bytes().chunks(3) {
                text.feed(part);
            }
            assert_eq!(text.last_line(), None, "the line a secret was typed on is never shown");
            text.feed(b"\r\nwelcome\r\n");
            if secret.len() >= SHORTEST_MASKED {
                text.feed(format!("you typed {secret}!\r\n").as_bytes());
                assert_eq!(all(&text), "Password:\nwelcome\nyou typed [hidden]!\n", "{echo:?}");
            } else {
                assert_eq!(all(&text), "Password:\nwelcome\n");
            }
        }
    }

    #[test]
    fn an_answer_is_refused_once_the_screen_moved_on() {
        let text = PtyText::new();
        text.feed(b"Go on? ");
        let asked = text.revision();
        text.feed(b"\r\n");
        assert!(!text.answer_at(asked, None));
        assert!(text.answer_at(text.revision(), None));
    }
}
