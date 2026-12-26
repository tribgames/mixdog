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

use super::invocation::POWERSHELL_LAST_EXIT_MARKER_PREFIX;

/// Wide enough that ordinary lines and paths are not wrapped.
pub(super) const PTY_SIZE: PtySize = PtySize { cols: 200, rows: 50 };
const COLS: usize = PTY_SIZE.cols as usize;
const ROWS: usize = PTY_SIZE.rows as usize;
/// How long a line above the cursor stays as it is before it counts as done: a progress display redraws its lines sooner.
const SETTLE: Duration = Duration::from_millis(700);
/// What stands for a typed secret in later output.
const HIDDEN: &str = "[hidden]";
/// A secret shorter than this is not looked for in later output, where it would match ordinary text: what follows it on its line
/// and the first line after that stay back instead.
const SHORTEST_MASKED: usize = 4;
/// The bytes of a line that scrolled out without having ended that are kept to be handed on whole.
const LONGEST_HELD: usize = 64 * 1024;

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
    /// Where the program went on behind a secret it did not end the line of: what stands before was asked and answered.
    fresh: Option<usize>,
    /// From here on it may tell a secret too short to be looked for: it is not handed on.
    held: Option<usize>,
    changed: Instant,
    /// The text already handed on for the line that starts here (empty for the rows it wrapped to).
    given: Option<String>,
}

impl Row {
    fn new(wrapped: bool, sealed: bool) -> Self {
        Self { cells: Vec::new(), wrapped, sealed, fresh: None, held: None, changed: Instant::now(), given: None }
    }

    fn text(&self) -> String {
        text_of(&self.cells)
    }

    /// Its text as it may be handed on, behind `text`.
    fn add_to(&self, text: &mut String) {
        let (open, held) = self.cells.split_at(self.held.unwrap_or(COLS).min(self.cells.len()));
        text.push_str(&text_of(open));
        if !text_of(held).trim().is_empty() && !text.ends_with(HIDDEN) {
            text.push_str(HIDDEN);
        }
    }
}

fn text_of(cells: &[Cell]) -> String {
    let mut text = String::new();
    for cell in cells {
        text.extend(cell.ch);
        text.extend(&cell.marks);
    }
    text
}

/// The part of a line that scrolled out while the line went on.
#[derive(Default)]
struct Head {
    text: String,
    given: Option<String>,
}

/// What a program shows of a typed secret on the line it was typed on: the secret itself, a sign for each character, the line drawn
/// anew. The first other character is the program's next words and ends it, so a program that shows nothing and goes on behind its
/// question is read again.
struct Echo {
    row: usize,
    /// The row as the program has it, the echo left blank; the screen shows it as it was asked on until the echo ends.
    live: Vec<Cell>,
    secret: Vec<char>,
    /// How much of the secret was shown in one piece, now and at the most.
    at: usize,
    most: usize,
    signs: usize,
    /// What was taken for an echo, while it can still turn out to be the program's own words.
    run: Vec<(usize, char)>,
}

impl Echo {
    fn new(row: usize, live: Vec<Cell>, secret: &str) -> Self {
        Self { row, live, secret: secret.chars().collect(), at: 0, most: 0, signs: 0, run: Vec::new() }
    }

    fn short(&self) -> bool {
        (1..SHORTEST_MASKED).contains(&self.secret.len())
    }

    fn write(&mut self, col: usize, c: char) {
        let end = col + width(c);
        if self.live.len() < end {
            self.live.resize_with(end, Cell::blank);
        }
        self.live[col] = Cell { ch: Some(c), marks: Vec::new() };
        if end == col + 2 {
            self.live[col + 1] = Cell::default();
        }
    }

    /// Takes `c`, drawn at `col` where `asked` stood, as part of the echo; otherwise where the program's own words start.
    fn take(&mut self, col: usize, c: char, asked: Option<&Cell>) -> Option<usize> {
        let whole = self.most == self.secret.len() || self.signs == self.secret.len();
        let next = [self.at, 0].into_iter().find(|at| self.secret.get(*at) == Some(&c));
        if let Some(at) = next {
            self.at = at + 1;
            self.most = self.most.max(self.at);
        } else if matches!(c, '*' | '•' | '●') && self.signs < self.secret.len() {
            self.signs += 1;
        } else if asked.is_none_or(|cell| cell.ch != Some(c)) && c != ' ' {
            // An echo is whole before anything else is written: a shorter piece was not one.
            let own = !whole && self.most.max(self.signs) < SHORTEST_MASKED;
            let mut from = col;
            for (col, c) in std::mem::take(&mut self.run).into_iter().filter(|_| own) {
                self.write(col, c);
                from = from.min(col);
            }
            return Some(from);
        }
        if c != ' ' && !whole && self.run.len() < COLS {
            self.run.push((col, c));
        }
        let shown = if asked.is_some_and(|cell| cell.ch == Some(c)) { c } else { ' ' };
        self.write(col, shown);
        if shown == ' ' && width(c) == 2 {
            self.write(col + 1, ' ');
        }
        None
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
    /// What scrolled out of the line that goes on in the first row.
    head: Option<Head>,
    secrets: Vec<String>,
    echo: Option<Echo>,
    /// The last answer, when it was too short to be looked for, and whether the first line after it is still to come.
    short: Option<(String, bool)>,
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
            head: None,
            secrets: Vec::new(),
            echo: None,
            short: None,
            answered: None,
            revision: 0,
            moved: Instant::now(),
            ended: false,
        }
    }

    fn masked(&self, text: String) -> String {
        self.secrets.iter().fold(text, |text, secret| if text.contains(secret.as_str()) { text.replace(secret.as_str(), HIDDEN) } else { text })
    }

    /// The line that starts at row `from` as it may be handed on, typed secrets not looked for yet, and the row after it.
    fn line(&self, from: usize) -> (String, usize) {
        let mut text = self.head.as_ref().filter(|_| from == 0).map_or_else(String::new, |head| head.text.clone());
        self.rows[from].add_to(&mut text);
        let mut end = from + 1;
        while end < self.rows.len() && self.rows[end].wrapped {
            self.rows[end].add_to(&mut text);
            end += 1;
        }
        text.truncate(text.trim_end().len());
        (text, end)
    }

    /// Hands on the line that starts at row `from` unless it was: the row after it.
    fn give(&mut self, from: usize) -> usize {
        let (text, end) = self.line(from);
        let head = self.head.as_mut().filter(|_| from == 0);
        let given = head.map_or(&mut self.rows[from].given, |head| &mut head.given);
        // A line that was handed on and is blank now was wiped, not written.
        let written = given.as_ref() != Some(&text) && (given.is_none() || !text.is_empty());
        *given = Some(text.clone());
        if written {
            let text = self.masked(text);
            self.done.push_str(&text);
            self.done.push('\n');
        }
        end
    }

    /// The first row scrolls out: its line is handed on, or kept until it ends.
    fn scroll_out(&mut self) {
        if self.rows[1].wrapped {
            let row = &self.rows[0];
            let mut head = self.head.take().unwrap_or_else(|| Head { text: String::new(), given: row.given.clone() });
            row.add_to(&mut head.text);
            if head.text.len() > LONGEST_HELD {
                self.give_start(&mut head);
            }
            self.head = Some(head);
        } else {
            self.give(0);
            self.head = None;
        }
        self.rows.pop_front();
        let up = |row: usize| row.checked_sub(1);
        self.saved.0 = up(self.saved.0).unwrap_or(0);
        self.answered = self.answered.and_then(up);
        self.echo = self.echo.take().and_then(|echo| Some(Echo { row: up(echo.row)?, ..echo }));
    }

    /// Hands on the start of a line that does not end, short of where a secret may stand that is not whole yet.
    fn give_start(&mut self, head: &mut Head) {
        let longest = self.secrets.first().map_or(0, String::len);
        let mut cut = head.text.floor_char_boundary(head.text.len() - longest);
        while let Some(at) = self
            .secrets
            .iter()
            .flat_map(|secret| head.text.match_indices(secret.as_str()))
            .find(|(at, secret)| *at < cut && cut < at + secret.len())
            .map(|(at, _)| at)
        {
            cut = at;
        }
        let start = self.masked(head.text[..cut].to_owned());
        self.done.push_str(&start);
        head.text.drain(..cut);
        head.given = None;
    }

    /// The rows from the top to the last one written, handed on.
    fn give_all(&mut self) {
        let last = self.rows.iter().rposition(|row| !row.text().trim().is_empty());
        let Some(last) = last.or(self.head.as_ref().map(|_| 0)) else { return };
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
            let (text, end) = self.line(at);
            // The script's own closing line, which is no output, is told from output at the command's end.
            if text.contains(POWERSHELL_LAST_EXIT_MARKER_PREFIX) && self.rows.range(end..).all(|row| row.text().trim().is_empty()) {
                return false;
            }
            if self.rows.range(at..end).any(|row| now.saturating_duration_since(row.changed) < SETTLE) {
                return true;
            }
            at = self.give(at);
        }
        false
    }

    /// What is asked on the line row `at` belongs to: all of it, or what the program wrote on it behind a secret. A person has to
    /// see it even where it is not handed on, without a short secret it repeats.
    fn question(&self, at: usize) -> String {
        let mut text = self.head.as_ref().filter(|_| at == 0).map_or_else(String::new, |head| head.text.clone());
        let mut held = false;
        for (n, row) in self.rows.range(at..).enumerate().take_while(|(n, row)| *n == 0 || row.wrapped) {
            let from = if n == 0 { row.fresh.unwrap_or(0).min(row.cells.len()) } else { 0 };
            text.push_str(&text_of(&row.cells[from..]));
            held |= row.held.is_some();
        }
        let text = self.masked(text);
        match &self.short {
            Some((secret, _)) if held => text.replace(secret.as_str(), HIDDEN).trim().to_owned(),
            _ => text.trim().to_owned(),
        }
    }

    /// The last line written between the last answer and row `before`.
    fn reply_before(&self, before: usize) -> Option<String> {
        let mut at = self.answered? + 1;
        let mut reply = None;
        while at < before {
            let (text, end) = self.line(at);
            let text = self.masked(text).trim().to_owned();
            if !self.rows[at].wrapped && self.rows[at].held.is_none() && !text.is_empty() {
                reply = Some(text);
            }
            at = end;
        }
        reply
    }

    fn touch(&mut self) {
        self.revision += 1;
        self.moved = Instant::now();
        let at = self.row;
        self.rows[at].changed = self.moved;
    }

    /// The cursor to the row below, the screen scrolled at its end; `wrapped` when a line goes on there.
    fn down(&mut self, wrapped: bool) {
        let (sealed, held) = (wrapped && self.rows[self.row].sealed, wrapped && self.rows[self.row].held.is_some());
        let echoing = self.echoing();
        if self.row + 1 == ROWS {
            self.rows.push_back(Row::new(wrapped, sealed));
            self.scroll_out();
            self.touch();
        } else {
            self.row += 1;
            if wrapped {
                self.rows[self.row].wrapped = true;
                self.rows[self.row].sealed = sealed;
            }
        }
        if held {
            self.rows[self.row].held = Some(0);
        }
        if echoing {
            // An echo that wraps goes on; the end of its line is its own.
            self.echo = self.echo.take().filter(|_| wrapped).map(|echo| Echo { row: self.row, live: self.rows[self.row].cells.clone(), ..echo });
        }
    }

    fn echoing(&self) -> bool {
        self.echo.as_ref().is_some_and(|echo| echo.row == self.row)
    }

    /// Whether `c`, drawn at the cursor, belongs to a line that stays as it was asked on.
    fn stays_back(&mut self, c: char) -> bool {
        let (row, col) = (self.row, self.col);
        if !self.rows[row].sealed {
            return false;
        }
        let asked = self.rows[row].cells.get(col);
        let Some(from) = self.echo.as_mut().filter(|echo| echo.row == row).and_then(|echo| echo.take(col, c, asked)) else { return true };
        if let Some(echo) = self.echo.take() {
            let at = &mut self.rows[row];
            at.held = if echo.short() { Some(from) } else { at.held };
            (at.cells, at.sealed, at.fresh) = (echo.live, false, Some(from));
        }
        false
    }

    /// Keeps what is drawn at the cursor back where it may tell a short secret.
    fn hold(&mut self, c: char) {
        let (row, col) = (self.row, self.col);
        let below = self.answered.is_none_or(|answered| row > answered) && self.rows[row].fresh.is_none();
        if let Some((_, first @ true)) = self.short.as_mut().filter(|_| below && c != ' ') {
            *first = false;
            self.rows[row].held = Some(0);
        }
        if let Some(held) = &mut self.rows[row].held {
            *held = col.min(*held);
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
        if self.stays_back(c) {
            self.touch();
        } else if self.rows[row].cells.get(col) != Some(&cell) {
            self.hold(c);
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
        if let Some(echo) = self.echo.as_mut().filter(|echo| echo.row == row && col < self.col) {
            echo.signs = 0;
        }
        self.row = row.min(ROWS - 1);
        self.col = col.min(COLS - 1);
    }

    fn blank(&mut self, row: usize, from: usize, to: usize) {
        let sealed = self.rows[row].sealed;
        let cells = match self.echo.as_mut().filter(|echo| echo.row == row) {
            Some(echo) => &mut echo.live,
            None if sealed => return,
            None => &mut self.rows[row].cells,
        };
        if from >= cells.len() {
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
                (self.head, self.echo, self.answered) = (None, None, None);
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

    /// The program's output is whole.
    pub(super) fn ended(&self) -> bool {
        self.lock().1.ended
    }

    /// The lines done since the last call; with `end` all that is left. `true` while a line may still settle.
    pub(super) fn take(&self, end: bool) -> (String, bool) {
        let screen = &mut self.lock().1;
        let unsettled = if end {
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
        while at > 0 && screen.rows[at].wrapped && screen.rows[at].fresh.is_none() {
            at -= 1;
        }
        let text = screen.question(at);
        (!text.is_empty()).then(|| (LastLine { revision: screen.revision, text, open, reply: screen.reply_before(at) }, screen.moved.elapsed()))
    }

    pub(super) fn revision(&self) -> u64 {
        self.lock().1.revision
    }

    /// Makes the screen ready for an answer to what stood on it at `revision`; `false` when it changed since. For a `secret`
    /// the line the cursor stands on is kept as it is now while it is echoed, and the secret is hidden wherever it is written later.
    pub(super) fn answer_at(&self, revision: u64, secret: Option<&str>) -> bool {
        let screen = &mut self.lock().1;
        if screen.revision != revision || screen.ended {
            return false;
        }
        let at = screen.row;
        screen.answered = Some(at);
        screen.short = None;
        if let Some(secret) = secret {
            let echo = Echo::new(at, screen.rows[at].cells.clone(), secret);
            if echo.short() {
                screen.short = Some((secret.to_owned(), true));
            } else if !secret.is_empty() && !screen.secrets.iter().any(|known| known == secret) {
                screen.secrets.push(secret.to_owned());
                // One that holds another is hidden whole.
                screen.secrets.sort_by_key(|known| std::cmp::Reverse(known.len()));
            }
            screen.echo = Some(echo);
            (screen.rows[at].sealed, screen.rows[at].fresh) = (true, None);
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
                text.feed(b"done\r\n");
                assert_eq!(all(&text), "Password:\n[hidden]\ndone\n");
            }
        }
    }

    fn answered(question: &str, secret: &str) -> Arc<PtyText> {
        let text = PtyText::new();
        text.feed(question.as_bytes());
        assert!(text.answer_at(text.revision(), Some(secret)));
        text
    }

    fn question(text: &PtyText) -> Option<String> {
        text.last_line().map(|(line, _)| line.text)
    }

    /// A line longer than the screen is wide, and one longer than the whole screen, are looked through as one.
    #[test]
    fn a_secret_that_wraps_is_hidden_whole_wherever_the_screen_is_read() {
        let text = answered("Password: ", "hunter2");
        let line = format!("{}hunter2 refused", "x".repeat(COLS - 3));
        for part in format!("\r\n{line}\r\nName: ").as_bytes().chunks(7) {
            text.feed(part);
        }
        let reply = text.last_line().unwrap().0.reply.unwrap();
        assert_eq!(reply, line.replace("hunter2", HIDDEN));

        for pad in COLS * ROWS - 8..COLS * ROWS + 8 {
            let text = answered("Password: ", "hunter2");
            let line = format!("{}hunter2{}hunter2 end", "x".repeat(pad), "y".repeat(COLS * 3 - 4));
            text.feed(format!("\r\n{line}\r\n").as_bytes());
            assert_eq!(all(&text), format!("Password:\n{}\n", line.replace("hunter2", HIDDEN)), "{pad}");
        }
        let text = answered("Password: ", "hunter2");
        text.feed(b"\r\n");
        let mut kept = String::new();
        for _ in 0..30_000 {
            text.feed(b"hunter2");
            kept.push_str(&text.take(false).0);
        }
        assert!(!kept.is_empty(), "a line without an end is not kept whole in memory");
        kept.push_str(&all(&text));
        assert_eq!(kept, format!("Password:\n{}\n", HIDDEN.repeat(30_000)));
    }

    /// `read -rsp 'Password: ' a; read -rp 'Again: ' b`: nothing is echoed and no line ends between the two.
    #[test]
    fn what_follows_a_silent_answer_on_its_line_is_shown_and_can_ask() {
        for (secret, next) in [("hunter2", "Again: "), ("Agamemnon", "Again: "), ("again", "Go on? [y/n] "), ("x", "Again: "), ("*?", "** ok? ")] {
            let text = answered("Password: ", secret);
            assert_eq!(question(&text), None, "it is not asked twice");
            text.feed(next.as_bytes());
            assert_eq!(question(&text).as_deref(), Some(next.trim()), "{secret}");
            if secret.len() < SHORTEST_MASKED {
                assert_eq!(all(&text), "Password: [hidden]\n");
            } else {
                assert_eq!(all(&text), format!("Password: {}\n", next.trim()));
            }
        }
        // Echoed, and going on behind it.
        let text = answered("Password: ", "hunter2");
        text.feed(b"hun");
        text.feed(b"ter2");
        assert_eq!(question(&text), None);
        text.feed(b" Again: ");
        assert_eq!(question(&text).as_deref(), Some("Again:"));
        // The line drawn anew for the next question.
        let text = answered("Password: ", "hunter2");
        text.feed(b"\r\x1b[KAgain: ");
        assert_eq!(question(&text).as_deref(), Some("Again:"));
        assert!(text.answer_at(text.revision(), Some("hunter3")));
        text.feed(b"*******\r\nhunter2 hunter3 ok\r\n");
        assert_eq!(all(&text), "Again:\n[hidden] [hidden] ok\n");
    }

    /// Of a secret too short to look for, the answer's line and the first one after it stay back, and only those.
    #[test]
    fn a_short_secret_keeps_two_lines_back_and_no_more() {
        let text = answered("PIN: ", "7");
        text.feed(b"7\r\n\r\nyou typed 7\r\nready 7\r\n");
        assert_eq!(all(&text), "PIN:\n\n[hidden]\nready 7\n");
        // The next question is asked all the same.
        let text = answered("PIN: ", "7");
        text.feed(b"\r\nnot 7, again: ");
        let (line, _) = text.last_line().unwrap();
        assert_eq!((line.text.as_str(), line.reply), ("not [hidden], again:", None));
        assert!(text.answer_at(text.revision(), None));
        text.feed(b"8\r\nok\r\n");
        assert_eq!(all(&text), "PIN:\n[hidden]\nok\n");
        // An empty answer is nothing to keep back.
        let text = answered("Press Enter ", "");
        text.feed(b"\r\nok\r\n");
        assert_eq!(all(&text), "Press Enter\nok\n");
    }

    #[test]
    fn a_line_printed_before_the_secret_was_typed_is_not_given_again() {
        let text = PtyText::new();
        text.feed(b"user hunter2\r\nPassword: ");
        text.lock().1.give(0);
        assert!(text.answer_at(text.revision(), Some("hunter2")));
        text.feed(b"\r\n");
        assert_eq!(all(&text), "user hunter2\nPassword:\n");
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
