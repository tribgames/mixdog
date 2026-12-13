//! The canonical view a text is searched in (see the parent module's rule), with each view byte's source span.

use super::Context;

/// Unescaping stops after this many rounds (three layers of encoding take three).
const MAX_ROUNDS: usize = 8;
/// A base64 run at least this long before a single line break is a wrapped base64 line, joined with the next.
pub(super) const WRAPPED_RUN: usize = 16;

/// The source bytes `[start, end)` one byte of a view came from.
pub(super) type Span = (usize, usize);

pub(super) use mixdog_js::hex_digit as hex;

pub(crate) fn is_base64(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_')
}

/// The ASCII characters HTML names (`&sol;`, `&plus;`, …).
const ENTITIES: [(&str, u8); 30] = [
    ("amp", b'&'),
    ("lt", b'<'),
    ("gt", b'>'),
    ("quot", b'"'),
    ("apos", b'\''),
    ("sol", b'/'),
    ("bsol", b'\\'),
    ("plus", b'+'),
    ("equals", b'='),
    ("percnt", b'%'),
    ("num", b'#'),
    ("colon", b':'),
    ("semi", b';'),
    ("lowbar", b'_'),
    ("period", b'.'),
    ("comma", b','),
    ("excl", b'!'),
    ("quest", b'?'),
    ("dollar", b'$'),
    ("lpar", b'('),
    ("rpar", b')'),
    ("ast", b'*'),
    ("commat", b'@'),
    ("lsqb", b'['),
    ("rsqb", b']'),
    ("lcub", b'{'),
    ("rcub", b'}'),
    ("verbar", b'|'),
    ("grave", b'`'),
    ("Hat", b'^'),
];
/// The longest HTML reference read (`&#x0010FFFF;`).
const MAX_REFERENCE: usize = 12;

/// What one escape at a position decodes to.
enum Escape {
    /// `len` source bytes are one byte (a percent-escape is a byte, not a character).
    Byte(usize, u8),
    /// `len` source bytes are the UTF-8 bytes of `char`.
    Char(usize, char),
    /// The text ends inside what may still become an escape.
    Unfinished,
    None,
}

fn hex4(bytes: &[u8], at: usize) -> Option<u32> {
    let digits = bytes.get(at..at + 4)?;
    digits.iter().try_fold(0_u32, |value, b| Some(value * 16 + u32::from(hex(*b)?)))
}

/// Whether `rest` is a beginning of `\uXXXX`.
fn json_unit_prefix(rest: &[u8]) -> bool {
    rest.len() < 6 && rest.first().is_none_or(|b| *b == b'\\') && rest.get(1).is_none_or(|b| *b == b'u') && rest.iter().skip(2).all(|b| hex(*b).is_some())
}

fn escape_at(bytes: &[u8], i: usize) -> Escape {
    let rest = &bytes[i..];
    match rest[0] {
        // `%uXXXX`, the escape of JavaScript's `escape()`, is a UTF-16 unit like a JSON `\uXXXX`.
        b'%' if rest.get(1) == Some(&b'u') => match hex4(rest, 2) {
            Some(unit) => char::from_u32(unit).map_or(Escape::None, |c| Escape::Char(6, c)),
            None if rest.len() < 6 && rest.iter().skip(2).all(|b| hex(*b).is_some()) => Escape::Unfinished,
            None => Escape::None,
        },
        b'%' => match (rest.get(1).copied().map(hex), rest.get(2).copied().map(hex)) {
            (Some(Some(high)), Some(Some(low))) => Escape::Byte(3, high * 16 + low),
            (None, _) | (Some(Some(_)), None) => Escape::Unfinished,
            _ => Escape::None,
        },
        b'\\' => match rest.get(1) {
            None => Escape::Unfinished,
            Some(b'u') => {
                let Some(unit) = hex4(rest, 2) else {
                    return if json_unit_prefix(rest) { Escape::Unfinished } else { Escape::None };
                };
                if (0xD800..0xDC00).contains(&unit) {
                    return match hex4(rest, 8).filter(|_| rest.get(6..8) == Some(b"\\u")) {
                        Some(low) if (0xDC00..0xE000).contains(&low) => {
                            char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)).map_or(Escape::None, |c| Escape::Char(12, c))
                        }
                        _ if json_unit_prefix(&rest[6..]) => Escape::Unfinished,
                        _ => Escape::None,
                    };
                }
                char::from_u32(unit).map_or(Escape::None, |c| Escape::Char(6, c))
            }
            Some(&b) => match b {
                b'/' | b'\\' | b'"' => Escape::Byte(2, b),
                b'b' => Escape::Byte(2, 0x08),
                b'f' => Escape::Byte(2, 0x0C),
                b'n' => Escape::Byte(2, b'\n'),
                b'r' => Escape::Byte(2, b'\r'),
                b't' => Escape::Byte(2, b'\t'),
                _ => Escape::None,
            },
        },
        b'&' => {
            let body = &rest[1..rest.len().min(MAX_REFERENCE)];
            let Some(end) = body.iter().position(|b| *b == b';') else {
                return if rest.len() < MAX_REFERENCE && body.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'#') {
                    Escape::Unfinished
                } else {
                    Escape::None
                };
            };
            let name = &body[..end];
            let value = match name {
                [b'#', b'x' | b'X', digits @ ..] if !digits.is_empty() && digits.len() <= 8 => {
                    digits.iter().try_fold(0_u32, |value, b| Some(value * 16 + u32::from(hex(*b)?)))
                }
                [b'#', digits @ ..] if !digits.is_empty() && digits.len() <= 8 => {
                    digits.iter().try_fold(0_u32, |value, b| b.is_ascii_digit().then(|| value * 10 + u32::from(b - b'0')))
                }
                _ => return ENTITIES.iter().find(|(entity, _)| entity.as_bytes() == name).map_or(Escape::None, |(_, byte)| Escape::Byte(end + 2, *byte)),
            };
            value.and_then(char::from_u32).map_or(Escape::None, |c| Escape::Char(end + 2, c))
        }
        _ => Escape::None,
    }
}

/// One layer of the view: its bytes and, unless it is the source itself, the source span of each.
pub(super) struct Layer {
    pub(super) bytes: Vec<u8>,
    spans: Option<Vec<Span>>,
}

impl Layer {
    pub(super) fn span(&self, i: usize) -> Span {
        self.spans.as_ref().map_or((i, i + 1), |spans| spans[i])
    }
}

/// The next layer, built only once something in the current one changes.
struct Next {
    bytes: Vec<u8>,
    spans: Vec<Span>,
    /// The source start of bytes dropped before the first kept one.
    dropped_from: Option<usize>,
}

impl Next {
    fn of_prefix(layer: &Layer, upto: usize) -> Self {
        // A decoded escape is never longer than the escape, so the next layer is at most this one's length: room for all of
        // it once, instead of both vectors growing by doubling through every text that holds an escape.
        let mut bytes = Vec::with_capacity(layer.bytes.len());
        bytes.extend_from_slice(&layer.bytes[..upto]);
        let mut spans = Vec::with_capacity(layer.bytes.len());
        spans.extend((0..upto).map(|i| layer.span(i)));
        Self { bytes, spans, dropped_from: None }
    }

    fn push(&mut self, bytes: &[u8], span: Span) {
        let start = self.dropped_from.take().map_or(span.0, |from| from.min(span.0));
        for byte in bytes {
            self.bytes.push(*byte);
            self.spans.push((start, span.1));
        }
    }

    /// The source bytes belong to the byte before them (the low half of a UTF-16 unit, the break of a wrapped line).
    fn drop(&mut self, span: Span) {
        match self.spans.last_mut() {
            Some(last) => last.1 = span.1,
            None => self.dropped_from = Some(self.dropped_from.map_or(span.0, |from| from.min(span.0))),
        }
    }

    fn into_layer(self) -> Layer {
        Layer { bytes: self.bytes, spans: Some(self.spans) }
    }
}

/// One round of unescaping; `hold` lowers to the source start of an escape the text ends inside.
fn unescape(layer: &Layer, last: bool, hold: &mut usize) -> Option<Layer> {
    let bytes = &layer.bytes;
    // The bytes from the first one an unfinished escape of an earlier round made on are not final: an escape that reads
    // into them is unfinished too (`&#92;u0&#x3` is a `\u0` the next text may finish).
    let settled = (0..bytes.len()).find(|at| layer.span(*at).0 >= *hold).unwrap_or(bytes.len());
    let mut next: Option<Next> = None;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        let escape = match byte {
            b'%' | b'\\' | b'&' if i < settled => escape_at(&bytes[..settled], i),
            b'%' | b'\\' | b'&' => escape_at(bytes, i),
            _ => Escape::None,
        };
        match escape {
            Escape::Byte(len, decoded) => {
                let span = (layer.span(i).0, layer.span(i + len - 1).1);
                next.get_or_insert_with(|| Next::of_prefix(layer, i)).push(&[decoded], span);
                i += len;
                continue;
            }
            Escape::Char(len, decoded) => {
                let span = (layer.span(i).0, layer.span(i + len - 1).1);
                let mut utf8 = [0_u8; 4];
                next.get_or_insert_with(|| Next::of_prefix(layer, i)).push(decoded.encode_utf8(&mut utf8).as_bytes(), span);
                i += len;
                continue;
            }
            Escape::Unfinished if !last => *hold = (*hold).min(layer.span(i).0),
            _ => {}
        }
        if byte == 0 {
            next.get_or_insert_with(|| Next::of_prefix(layer, i)).drop(layer.span(i));
        } else if let Some(next) = next.as_mut() {
            next.push(&[byte], layer.span(i));
        }
        i += 1;
    }
    next.map(Next::into_layer)
}

/// The layer with each single line break inside a base64 run of at least [`WRAPPED_RUN`] characters removed (`context_run`:
/// the run the text handed on before this one ended in). `ends` gets the view positions where a run meets the end of an
/// unfinished text through blanks only: the next text may continue the line.
fn wrap_points(layer: &Layer, context_run: usize, last: bool, settled: usize, ends: &mut Vec<usize>) -> Option<Layer> {
    let bytes = &layer.bytes;
    let mut next: Option<Next> = None;
    let mut run = context_run;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if run >= WRAPPED_RUN && matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            let mut j = i;
            let mut breaks = 0;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r' | b'\n') {
                if bytes[j] == b'\n' || (bytes[j] == b'\r' && bytes.get(j + 1) != Some(&b'\n')) {
                    breaks += 1;
                }
                j += 1;
            }
            if (j == bytes.len() || j == settled) && !last && breaks <= 1 {
                // The next text (or the unfinished escape the blanks run into) may continue the base64 line: the view's
                // position before the break is where a credential that begins on this line would continue.
                ends.push(next.as_ref().map_or(i, |next| next.bytes.len()));
            } else if j < bytes.len() && breaks == 1 && is_base64(bytes[j]) {
                let next = next.get_or_insert_with(|| Next::of_prefix(layer, i));
                for k in i..j {
                    next.drop(layer.span(k));
                }
                i = j;
                continue;
            }
        }
        run = if is_base64(byte) { run + 1 } else { 0 };
        if let Some(next) = next.as_mut() {
            next.push(&[byte], layer.span(i));
        }
        i += 1;
    }
    next.map(Next::into_layer)
}

/// The canonical view of `source` (see the module's rule), the view positions where a wrapped base64 line may continue in
/// the next text, and the source position from which the text is not final (an escape it ends inside).
pub(super) fn canonical(source: &[u8], context: Context, last: bool) -> (Layer, Vec<usize>, usize) {
    let mut hold = source.len();
    let mut layer = Layer { bytes: source.to_vec(), spans: None };
    for _ in 0..MAX_ROUNDS {
        let before = hold;
        match unescape(&layer, last, &mut hold) {
            Some(next) => layer = next,
            // An unfinished inner escape lowered `hold` without decoding anything: re-scan before the new boundary so an
            // outer escape whose body runs into it (`%u\u00`) is held too.
            None if hold < before => {}
            None => break,
        }
    }
    let mut ends = Vec::new();
    let settled = (0..layer.bytes.len()).find(|at| layer.span(*at).0 >= hold).unwrap_or(layer.bytes.len());
    if let Some(joined) = wrap_points(&layer, context.run, last, settled, &mut ends) {
        layer = joined;
    }
    (layer, ends, hold)
}
