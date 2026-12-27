use mixdog_term::frame::{Cell, Color, CursorPos, FrameWriter, Grid, Rgb, Style};
use mixdog_term::testing::VtGrid;

const ROWS: u16 = 40;
const COLS: u16 = 120;

/// The harness's `frame()`: `height` rows, the status line on the last one, the prompt above it, the slash palette
/// above the prompt when open, `t<row>` on the others.
fn frame(height: u16, palette: bool, cols: u16) -> Grid {
    let mut grid = Grid::new(cols, height);
    let status = height - 1;
    let prompt = status - 1;
    for row in 0..height {
        let text = if row == status {
            "STATUSLINE".to_owned()
        } else if row == prompt {
            "PROMPT>".to_owned()
        } else if palette && row + 1 == prompt {
            "SLASHPALETTE".to_owned()
        } else {
            format!("t{row}")
        };
        for (x, ch) in text.chars().enumerate() {
            grid.put_glyph(x as i32, i32::from(row), &ch.to_string(), 1, Style::default(), 0);
        }
    }
    grid
}

fn plain(style: Style) -> Style {
    let flat = |color: Color| match color {
        Color::Literal(rgb) => Color::Rgb(rgb),
        other => other,
    };
    Style { fg: flat(style.fg), bg: flat(style.bg), ..style }
}

/// The screen holds exactly `frame` in its top rows and blank cells below.
fn assert_screen_is(screen: &VtGrid, frame: &Grid, context: &str) {
    let shown = screen.grid();
    assert_eq!(shown.width, frame.width, "{context}: width");
    for y in 0..shown.height {
        for x in 0..shown.width {
            let want = if y < frame.height { frame.cell(x, y).unwrap().clone() } else { Cell::blank() };
            let got = shown.cell(x, y).unwrap();
            if want.is_continuation() {
                assert!(got.is_continuation(), "{context}: continuation at ({x}, {y})");
                continue;
            }
            assert_eq!((got.text(), got.width), (want.text(), want.width), "{context}: glyph at ({x}, {y})");
            assert_eq!(plain(got.style), plain(want.style), "{context}: style at ({x}, {y})");
            assert_eq!(shown.link_url(got.link), frame.link_url(want.link), "{context}: link at ({x}, {y})");
        }
    }
}

struct Session {
    writer: FrameWriter<Vec<u8>>,
    screen: VtGrid,
    replayed: usize,
}

impl Session {
    fn new(rows: u16, cols: u16) -> Self {
        Self { writer: FrameWriter::new(Vec::new(), 3), screen: VtGrid::new(cols, rows), replayed: 0 }
    }

    /// Writes a frame, replays what it wrote, and returns the bytes.
    fn show(&mut self, grid: &Grid, cursor: Option<CursorPos>) -> Vec<u8> {
        self.writer.write_frame(grid, cursor).unwrap();
        let written = self.writer.get_ref()[self.replayed..].to_vec();
        self.replayed = self.writer.get_ref().len();
        self.screen.feed(&written);
        written
    }
}

#[test]
fn a_frame_one_row_short_of_the_screen_leaves_no_stale_row_and_the_next_full_frame_restores_it() {
    let mut session = Session::new(ROWS, COLS);
    let mut previous: Option<u16> = None;
    for (index, height) in [ROWS, ROWS - 1, ROWS - 1, ROWS, ROWS].into_iter().enumerate() {
        let grid = frame(height, false, COLS);
        session.show(&grid, None);
        assert_eq!(session.screen.find_row("PROMPT>"), Some(height - 2), "frame {index}");
        assert_eq!(session.screen.find_row("STATUSLINE"), Some(height - 1), "frame {index}");
        assert_screen_is(&session.screen, &grid, &format!("frame {index}"));
        // The marker never visits a row other than the one its frame puts it on (no bounce through a third row).
        let prompt = session.screen.find_row("PROMPT>");
        if let (Some(before), Some(now)) = (previous, prompt) {
            assert!(before.abs_diff(now) <= 1, "frame {index}: the prompt jumped from {before} to {now}");
        }
        previous = prompt;
    }
}

#[test]
fn a_resize_clears_and_repaints_in_both_directions() {
    let mut session = Session::new(ROWS, COLS);
    session.show(&frame(ROWS, true, COLS), None);
    for (rows, cols) in [(30, 100), (ROWS, COLS), (20, 60)] {
        session.writer.resize();
        session.screen.resize(cols, rows);
        let grid = frame(rows, false, cols);
        let bytes = session.show(&grid, None);
        assert!(String::from_utf8_lossy(&bytes).contains("\x1b[2J"), "{rows}x{cols}: the screen is cleared");
        assert_screen_is(&session.screen, &grid, &format!("{rows}x{cols}"));
        assert_eq!(session.screen.find_row("SLASHPALETTE"), None);
    }
    // A change of width alone is a resize even if the caller did not say so.
    let grid = frame(20, false, 70);
    session.screen.resize(70, 20);
    session.show(&grid, None);
    assert_screen_is(&session.screen, &grid, "width only");
}

/// A small deterministic generator for the frames of the next test.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % limit
    }
}

fn random_frame(rng: &mut Lcg, cols: u16, rows: u16) -> Grid {
    let mut grid = Grid::new(cols, rows);
    let link = grid.intern_link("https://example.com/x");
    let styles = [
        Style::default(),
        Style { bold: true, ..Style::default() },
        Style { fg: Color::Indexed(2), ..Style::default() },
        Style { fg: Color::Rgb(Rgb::new(200, 100, 50)), bg: Color::Indexed(4), ..Style::default() },
        Style { italic: true, underline: true, bg: Color::Rgb(Rgb::new(1, 2, 3)), ..Style::default() },
        Style { dim: true, inverse: true, strikethrough: true, ..Style::default() },
    ];
    let glyphs = ["a", "b", "Z", "9", " ", " ", "-", "日", "本", "語", "é"];
    for y in 0..rows {
        let mut x = 0;
        while x < cols {
            if rng.next(4) == 0 {
                x += 1;
                continue;
            }
            let glyph = glyphs[rng.next(glyphs.len() as u64) as usize];
            let cells = if glyph.chars().next().is_some_and(|c| c as u32 > 0x3000) { 2 } else { 1 };
            let style = styles[rng.next(styles.len() as u64) as usize];
            let linked = if rng.next(5) == 0 { link } else { 0 };
            grid.put_glyph(i32::from(x), i32::from(y), glyph, cells, style, linked);
            x += cells as u16;
        }
    }
    grid
}

#[test]
fn whatever_the_frames_the_replayed_screen_equals_the_frame() {
    let mut rng = Lcg(7);
    let (rows, cols) = (8, 33);
    let mut session = Session::new(rows, cols);
    let mut grid = random_frame(&mut rng, cols, rows);
    session.show(&grid, None);
    assert_screen_is(&session.screen, &grid, "first frame");
    for step in 0..120 {
        // Edit a few cells (some wide), or replace a row, or replace the whole frame.
        match rng.next(6) {
            0 => grid = random_frame(&mut rng, cols, rows),
            1 => {
                let fresh = random_frame(&mut rng, cols, rows);
                let y = rng.next(u64::from(rows)) as u16;
                for x in 0..cols {
                    let cell = fresh.cell(x, y).unwrap().clone();
                    grid.cells[usize::from(y) * usize::from(cols) + usize::from(x)] = cell;
                }
                grid.links.clone_from(&fresh.links);
            }
            _ => {
                for _ in 0..1 + rng.next(4) {
                    let (x, y) = (rng.next(u64::from(cols)) as i32, rng.next(u64::from(rows)) as i32);
                    let wide = rng.next(3) == 0 && x + 1 < i32::from(cols);
                    let (glyph, cells) = if wide { ("日", 2) } else { ("w", 1) };
                    let style = if rng.next(2) == 0 { Style { bold: true, ..Style::default() } } else { Style::default() };
                    grid.put_glyph(x, y, glyph, cells, style, 0);
                }
            }
        }
        // Whatever the edit left must still be a legal grid: no continuation without its head.
        for y in 0..rows {
            for x in 0..cols {
                let cell = grid.cell(x, y).unwrap();
                if cell.is_continuation() {
                    assert!(x > 0 && grid.cell(x - 1, y).unwrap().width == 2, "step {step}: orphan continuation");
                }
            }
        }
        session.show(&grid, None);
        assert_screen_is(&session.screen, &grid, &format!("step {step}"));
    }
}
