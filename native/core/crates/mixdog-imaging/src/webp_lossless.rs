//! What the lossless WebP decoder (`image-webp` 0.2) allocates for the entropy codes of a bitstream, found by reading the stream as
//! it does as far as the end of the codes of its main image. The decoder builds a table for every code it reads, and an image may
//! name up to 65536 groups of five codes from a few bits each, so the tables can outgrow the pixels many times over.

/// The decoder's record of one group of five codes (`[HuffmanTree; 5]`), as the list of groups may hold it up to three times over
/// while it grows.
const GROUP_BYTES: u64 = 3 * 5 * 56;
/// A node of the tree a code longer than the table's index takes (`HuffmanTreeNode`).
const NODE_BYTES: u64 = 16;
/// The longest code the decoder's table indexes directly.
const TABLE_BITS: usize = 10;
/// The table and three nodes of a code of two symbols.
const PAIR_BYTES: u64 = 2 * 4 + 3 * NODE_BYTES;

const ALPHABETS: [u32; 5] = [256 + 24, 256, 256, 256, 40];
const LENGTH_CODE_ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
/// The (x, y) offsets of the 120 nearest pixels a backward reference names by a short code (the WebP lossless format's table).
const NEIGHBOURS: [(i8, i8); 120] = [
    (0, 1),
    (1, 0),
    (1, 1),
    (-1, 1),
    (0, 2),
    (2, 0),
    (1, 2),
    (-1, 2),
    (2, 1),
    (-2, 1),
    (2, 2),
    (-2, 2),
    (0, 3),
    (3, 0),
    (1, 3),
    (-1, 3),
    (3, 1),
    (-3, 1),
    (2, 3),
    (-2, 3),
    (3, 2),
    (-3, 2),
    (0, 4),
    (4, 0),
    (1, 4),
    (-1, 4),
    (4, 1),
    (-4, 1),
    (3, 3),
    (-3, 3),
    (2, 4),
    (-2, 4),
    (4, 2),
    (-4, 2),
    (0, 5),
    (3, 4),
    (-3, 4),
    (4, 3),
    (-4, 3),
    (5, 0),
    (1, 5),
    (-1, 5),
    (5, 1),
    (-5, 1),
    (2, 5),
    (-2, 5),
    (5, 2),
    (-5, 2),
    (4, 4),
    (-4, 4),
    (3, 5),
    (-3, 5),
    (5, 3),
    (-5, 3),
    (0, 6),
    (6, 0),
    (1, 6),
    (-1, 6),
    (6, 1),
    (-6, 1),
    (2, 6),
    (-2, 6),
    (6, 2),
    (-6, 2),
    (4, 5),
    (-4, 5),
    (5, 4),
    (-5, 4),
    (3, 6),
    (-3, 6),
    (6, 3),
    (-6, 3),
    (0, 7),
    (7, 0),
    (1, 7),
    (-1, 7),
    (5, 5),
    (-5, 5),
    (7, 1),
    (-7, 1),
    (4, 6),
    (-4, 6),
    (6, 4),
    (-6, 4),
    (2, 7),
    (-2, 7),
    (7, 2),
    (-7, 2),
    (3, 7),
    (-3, 7),
    (7, 3),
    (-7, 3),
    (5, 6),
    (-5, 6),
    (6, 5),
    (-6, 5),
    (8, 0),
    (4, 7),
    (-4, 7),
    (7, 4),
    (-7, 4),
    (8, 1),
    (8, 2),
    (6, 6),
    (-6, 6),
    (8, 3),
    (5, 7),
    (-5, 7),
    (7, 5),
    (-7, 5),
    (8, 4),
    (6, 7),
    (-6, 7),
    (7, 6),
    (-7, 6),
    (8, 5),
    (7, 7),
    (-7, 7),
    (8, 6),
    (8, 7),
];

/// The heap the entropy codes of the lossless stream in `data` take while a `width` x `height` image decodes (`header`: the stream
/// opens with the `VP8L` header, which an alpha chunk leaves out): the tables of every code of every image in it and the list of
/// the main image's groups. `None` where the stream cannot be read as the decoder reads it that far, and where a code is not
/// complete (the decoder would build tables it then decodes differently from what is read here).
pub(crate) fn code_bytes(data: &[u8], width: u32, height: u32, header: bool) -> Option<u64> {
    let mut bits = Bits { data, at: 0 };
    if header {
        let signature = bits.read(8)?;
        let (stored_width, stored_height) = (bits.read(14)? + 1, bits.read(14)? + 1);
        bits.read(1)?;
        if signature != 0x2f || (stored_width, stored_height) != (width, height) || bits.read(3)? != 0 {
            return None;
        }
    }
    let (mut heap, mut x_size, mut seen) = (0, width, [false; 4]);
    while bits.read(1)? == 1 {
        let kind = bits.read(2)? as usize;
        if std::mem::replace(&mut seen[kind], true) {
            return None;
        }
        match kind {
            0 | 1 => {
                let block = bits.read(3)? + 2;
                heap += image(&mut bits, subsampled(x_size, block), subsampled(height, block), Role::Skipped)?.0;
            }
            3 => {
                let colours = bits.read(8)? + 1;
                heap += image(&mut bits, colours, 1, Role::Skipped)?.0;
                x_size = subsampled(
                    x_size,
                    if colours <= 2 {
                        3
                    } else if colours <= 4 {
                        2
                    } else if colours <= 16 {
                        1
                    } else {
                        0
                    },
                );
            }
            _ => {}
        }
    }
    Some(heap + image(&mut bits, x_size, height, Role::Main)?.0)
}

fn subsampled(size: u32, bits: u32) -> u32 {
    (size + (1 << bits) - 1) >> bits
}

/// How far an image of the stream is read: the main one up to the end of its codes; one the decoder only steps over, through its
/// pixels; the entropy image, through its pixels with their values kept, since they name the groups of the main image.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Main,
    Skipped,
    Entropy,
}

/// One image of the stream as [`Role`] says: the heap of its codes, and the pixels of an entropy image (red, green, blue, alpha).
fn image(bits: &mut Bits<'_>, width: u32, height: u32, role: Role) -> Option<(u64, Vec<[u8; 4]>)> {
    let cache_bits = if bits.read(1)? == 1 {
        let cache_bits = bits.read(4)?;
        if !(1..=11).contains(&cache_bits) {
            return None;
        }
        Some(cache_bits)
    } else {
        None
    };
    let (mut heap, mut groups) = (0, 1u32);
    if role == Role::Main && bits.read(1)? == 1 {
        let block = bits.read(3)? + 2;
        let (entropy_heap, entropy) = image(bits, subsampled(width, block), subsampled(height, block), Role::Entropy)?;
        heap += entropy_heap;
        groups = entropy.iter().map(|pixel| u32::from(pixel[0]) << 8 | u32::from(pixel[1])).max().unwrap_or(0) + 1;
    }
    let mut codes = Vec::new();
    for _ in 0..groups {
        for (kind, alphabet) in ALPHABETS.into_iter().enumerate() {
            let cache = if kind == 0 { cache_bits.map_or(0, |cache_bits| 1 << cache_bits) } else { 0 };
            let (code, code_heap) = read_code(bits, alphabet + cache)?;
            heap += code_heap;
            if role != Role::Main {
                codes.push(code);
            }
        }
    }
    heap += u64::from(groups) * GROUP_BYTES;
    if role == Role::Main {
        return Some((heap, Vec::new()));
    }
    let pixels = pixels(bits, width, height, &codes, cache_bits, role == Role::Entropy)?;
    Some((heap, pixels))
}

/// The pixels of an image of one group of `codes`, read to their end; their values when `keep`.
fn pixels(bits: &mut Bits<'_>, width: u32, height: u32, codes: &[Code], cache_bits: Option<u32>, keep: bool) -> Option<Vec<[u8; 4]>> {
    let count = width as usize * height as usize;
    let mut cache = cache_bits.filter(|_| keep).map(|cache_bits| (cache_bits, vec![[0u8; 4]; 1 << cache_bits]));
    let insert = |cache: &mut Option<(u32, Vec<[u8; 4]>)>, [red, green, blue, alpha]: [u8; 4]| {
        if let Some((cache_bits, colours)) = cache {
            let colour = u32::from(red) << 16 | u32::from(green) << 8 | u32::from(blue) | u32::from(alpha) << 24;
            colours[(0x1e35_a7bd_u32.wrapping_mul(colour) >> (32 - *cache_bits)) as usize] = [red, green, blue, alpha];
        }
    };
    let mut values = Vec::new();
    let mut index = 0;
    while index < count {
        let green = codes[0].symbol(bits)?;
        if green < 256 {
            let red = codes[1].symbol(bits)?;
            let blue = codes[2].symbol(bits)?;
            let alpha = codes[3].symbol(bits)?;
            if keep {
                let pixel = [red as u8, green as u8, blue as u8, alpha as u8];
                values.push(pixel);
                insert(&mut cache, pixel);
            }
            index += 1;
        } else if green < 256 + 24 {
            let length = copy_distance(bits, u32::from(green - 256))? as usize;
            let prefix = codes[4].symbol(bits)?;
            let code = copy_distance(bits, u32::from(prefix))? as usize;
            let distance = if code > 120 {
                code - 120
            } else {
                let (x, y) = NEIGHBOURS[code - 1];
                usize::try_from(i64::from(x) + i64::from(y) * i64::from(width)).unwrap_or(0).max(1)
            };
            if index < distance || count - index < length {
                return None;
            }
            if keep {
                for _ in 0..length {
                    let pixel = values[values.len() - distance];
                    values.push(pixel);
                    // The decoder leaves the cache as it is for a run of the pixel before.
                    if distance != 1 {
                        insert(&mut cache, pixel);
                    }
                }
            }
            index += length;
        } else {
            cache_bits?;
            if let Some((_, colours)) = &cache {
                values.push(colours[usize::from(green - 256 - 24)]);
            }
            index += 1;
        }
    }
    Some(values)
}

fn copy_distance(bits: &mut Bits<'_>, prefix: u32) -> Option<u32> {
    if prefix < 4 {
        return Some(prefix + 1);
    }
    let extra = (prefix - 2) >> 1;
    Some(((2 + (prefix & 1)) << extra) + bits.read(extra)? + 1)
}

/// One code of `alphabet` symbols and the heap the decoder's table and tree for it take.
fn read_code(bits: &mut Bits<'_>, alphabet: u32) -> Option<(Code, u64)> {
    if bits.read(1)? == 1 {
        let pair = bits.read(1)? == 1;
        let wide = bits.read(1)?;
        let zero = bits.read(1 + 7 * wide)?;
        if zero >= alphabet {
            return None;
        }
        if !pair {
            return Some((Code::Single(zero as u16), 0));
        }
        let one = bits.read(8)?;
        if one >= alphabet {
            return None;
        }
        return Some((Code::Pair(zero as u16, one as u16), PAIR_BYTES));
    }
    let mut length_lengths = [0u16; 19];
    let count = 4 + bits.read(4)? as usize;
    for &symbol in &LENGTH_CODE_ORDER[..count] {
        length_lengths[symbol] = bits.read(3)? as u16;
    }
    let (length_code, _) = build(&length_lengths)?;
    let mut left = if bits.read(1)? == 1 {
        let width = 2 + 2 * bits.read(3)?;
        let left = bits.read(width)?;
        if left > alphabet - 2 {
            return None;
        }
        2 + left
    } else {
        alphabet
    };
    let mut lengths = vec![0u16; alphabet as usize];
    let (mut symbol, mut previous) = (0usize, 8);
    while symbol < lengths.len() && left > 0 {
        left -= 1;
        let length = length_code.symbol(bits)?;
        if length < 16 {
            lengths[symbol] = length;
            symbol += 1;
            if length != 0 {
                previous = length;
            }
        } else {
            let (extra, least) = match length {
                16 => (2, 3),
                17 => (3, 3),
                _ => (7, 11),
            };
            let repeat = (bits.read(extra)? + least) as usize;
            if symbol + repeat > lengths.len() {
                return None;
            }
            lengths[symbol..symbol + repeat].fill(if length == 16 { previous } else { 0 });
            symbol += repeat;
        }
    }
    build(&lengths)
}

/// The code of `lengths` (canonical, as the decoder assigns it) and its table and tree: a table indexed by up to [`TABLE_BITS`]
/// bits, and two nodes for every code longer than that.
fn build(lengths: &[u16]) -> Option<(Code, u64)> {
    let mut counts = [0u16; 16];
    for &length in lengths.iter().filter(|&&length| length != 0) {
        counts[usize::from(length)] += 1;
    }
    let used: u32 = counts.iter().map(|&count| u32::from(count)).sum();
    if used <= 1 {
        return Some((Code::Single(lengths.iter().position(|&length| length != 0)? as u16), 0));
    }
    let longest = counts.iter().rposition(|&count| count != 0)?;
    let mut next = 0u32;
    for &count in &counts[1..=longest] {
        next = (next + u32::from(count)) << 1;
    }
    if next != 2 << longest {
        return None;
    }
    let table_bits = longest.min(TABLE_BITS);
    let long: u64 = counts[table_bits + 1..=longest].iter().map(|&count| u64::from(count)).sum();
    let mut symbols = Vec::with_capacity(used as usize);
    for length in 1..=longest as u16 {
        symbols.extend((0..lengths.len() as u16).filter(|&symbol| lengths[usize::from(symbol)] == length));
    }
    Some((Code::Canonical { counts, symbols }, (4 << table_bits) + 2 * long * NODE_BYTES))
}

/// A code as the decoder reads it.
enum Code {
    /// One symbol, read from no bits.
    Single(u16),
    /// Two symbols, one bit.
    Pair(u16, u16),
    /// How many codes of each length, and the symbols in the order of their codes.
    Canonical { counts: [u16; 16], symbols: Vec<u16> },
}

impl Code {
    fn symbol(&self, bits: &mut Bits<'_>) -> Option<u16> {
        match self {
            Code::Single(symbol) => Some(*symbol),
            Code::Pair(zero, one) => Some(if bits.read(1)? == 0 { *zero } else { *one }),
            Code::Canonical { counts, symbols } => {
                let (mut code, mut first, mut index) = (0u32, 0u32, 0u32);
                for &count in &counts[1..] {
                    code |= bits.read(1)?;
                    let count = u32::from(count);
                    if (first..first + count).contains(&code) {
                        return symbols.get((index + code - first) as usize).copied();
                    }
                    index += count;
                    first = (first + count) << 1;
                    code <<= 1;
                }
                None
            }
        }
    }
}

/// Bits read from the low bit of each byte up, as the decoder reads them.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// The next `count` bits, the first the lowest; `None` past the end.
    fn read(&mut self, count: u32) -> Option<u32> {
        let count = count as usize;
        if self.at + count > self.data.len() * 8 {
            return None;
        }
        let mut value = 0;
        for bit in 0..count {
            let at = self.at + bit;
            value |= u32::from(self.data[at / 8] >> (at % 8) & 1) << bit;
        }
        self.at += count;
        Some(value)
    }
}
