//! What `avif-parse` allocates as it reads a container, worked out from the bytes before it runs.
//!
//! The parser reserves every `mdat`, `iloc` and `auxC` box at the size its header declares before it reads it, sizes its lists of
//! item records by the counts the boxes declare, copies an `auxC` property again for every association that names it, and copies
//! the extents of the primary and alpha items out of the `mdat` boxes it holds. So the boxes it reads are walked here as it walks
//! them, each held to the bytes that remain in its parent (the file, for a top-level box), and what it will reserve and copy is
//! counted: a file whose boxes overrun their parents is refused, and the count is charged before the parser is handed the file. The
//! walk keeps a list of `mdat` bodies and of properties of its own, each smaller than the parser's list it counts, and is refused
//! as soon as the count passes the budget, before either grows further.

/// Why a container is refused before the parser reads it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unfit {
    /// A box runs past its parent.
    Overrun,
    /// What the parser would allocate is beyond the budget.
    Beyond,
}

/// The parser's records, at most this many bytes each: an `iinf` entry (an item id and type), an `iloc` item (an id, a method and
/// its list of extents; 32 measured), an `iloc` extent (a range), an `iref` reference (a type and two ids), an `ipco` property (the
/// largest is the copy of an `auxC` box's list or the mastering-display record), an `ipma` association and the property it names
/// copied out for an item, and an `mdat` box held (its offset and list).
const ITEM_INFO: u64 = 16;
const ILOC_ITEM: u64 = 32;
const ILOC_EXTENT: u64 = 32;
const REFERENCE: u64 = 16;
const PROPERTY: u64 = 48;
const ASSOCIATION: u64 = 8;
const ASSOCIATED: u64 = 64;
const MDAT: u64 = 32;

/// A list the parser pushes to one record at a time, growing by doubling: under three times its records while the old allocation
/// and the new one are both held.
fn pushed(records: u64, size: u64) -> u64 {
    records.saturating_mul(size).saturating_mul(3)
}

/// A box the parser reads: its type, its body and where the body starts in the file.
#[derive(Clone, Copy)]
struct Child<'a> {
    kind: [u8; 4],
    body: &'a [u8],
    at: u64,
}

/// The boxes laid in `data` (whose first byte is at `at` in the file), read as the parser reads a box header: a header cut short
/// ends the walk, as it ends the parser's; a size of zero or under the header, or a box larger than the bytes that remain in
/// `data`, is an overrun.
fn children(data: &[u8], at: u64) -> impl Iterator<Item = Result<Child<'_>, Unfit>> {
    let mut rest = data;
    let mut offset = at;
    let mut stopped = false;
    std::iter::from_fn(move || {
        if stopped || rest.len() < 8 {
            return None;
        }
        let size32 = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
        let kind = [rest[4], rest[5], rest[6], rest[7]];
        let (mut header, size) = match size32 {
            0 => (8, 0),
            1 => {
                let wide = rest.get(8..16)?;
                (16, u64::from_be_bytes([wide[0], wide[1], wide[2], wide[3], wide[4], wide[5], wide[6], wide[7]]))
            }
            size => (8, u64::from(size)),
        };
        if size < header || size > rest.len() as u64 {
            stopped = true;
            return Some(Err(Unfit::Overrun));
        }
        if &kind == b"uuid" && size >= header + 16 {
            header += 16;
        }
        let (size, header) = (size as usize, header as usize);
        let child = Child { kind, body: &rest[header..size], at: offset + header as u64 };
        rest = &rest[size..];
        offset += size as u64;
        Some(Ok(child))
    })
}

/// A big-endian reader of bit fields, as the parser reads `iloc`.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn read(&mut self, bits: usize) -> Option<u64> {
        let mut value = 0u64;
        for _ in 0..bits {
            let byte = *self.data.get(self.at / 8)?;
            value = value << 1 | u64::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value)
    }
}

/// A big-endian field of `size` bytes at `at` in `data`.
fn field(data: &[u8], at: usize, size: usize) -> Option<u64> {
    Some(data.get(at..at.checked_add(size)?)?.iter().fold(0, |value, &byte| value << 8 | u64::from(byte)))
}

#[cfg(test)]
thread_local! {
    /// The bodies [`Media::holding`] has compared an extent's start with, on this thread.
    static COMPARED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The `mdat` boxes the parser holds, as `(start, length)` of their bodies in the file: in file order, none empty, so ordered by
/// start and apart.
struct Media(Vec<(u64, u64)>);

impl Media {
    /// The body that an extent starting at `start` lies in, as the parser looks for it (the first that holds its start; the bodies
    /// being apart, the only one).
    fn holding(&self, start: u64) -> Option<(u64, u64)> {
        let after = self.0.partition_point(|&(at, _)| {
            #[cfg(test)]
            COMPARED.with(|compared| compared.set(compared.get() + 1));
            at <= start
        });
        self.0[..after].last().copied().filter(|&(at, length)| start - at < length)
    }
}

/// What the parser copies of one item's extents: the bytes, and whether the first extent was taken whole from a body instead.
#[derive(Default)]
struct Copied {
    taken: u64,
    copied: u64,
}

impl Copied {
    /// The most held, beside the `mdat` bodies, while the copies are appended to what was taken: the item's list grows by doubling,
    /// each time holding its old allocation and one up to twice what it then holds. The taken body is its first allocation, already
    /// counted as the `mdat` it was until it is let go.
    fn bytes(&self) -> u64 {
        if self.copied == 0 { 0 } else { self.taken.saturating_mul(2).saturating_add(self.copied.saturating_mul(3)) }
    }
}

/// What the parser allocates reading `bytes`, refused when the boxes overrun or that is beyond `budget`.
pub(crate) fn parser_bytes(bytes: &[u8], budget: u64) -> Result<u64, Unfit> {
    let within = |total: u64| if total > budget { Err(Unfit::Beyond) } else { Ok(total) };
    let mut total = 0u64;
    let mut media = Media(Vec::new());
    let mut meta = None;
    for (index, child) in children(bytes, 0).enumerate() {
        let child = child?;
        match &child.kind {
            // The compatible brands, four bytes each, reserved at the number the box holds.
            b"ftyp" if index == 0 => total = total.saturating_add(child.body.len().saturating_sub(8) as u64),
            // Anything else first is refused before the parser reads further.
            _ if index == 0 => return Ok(0),
            b"meta" if meta.is_none() => meta = Some(child),
            b"meta" => break,
            b"mdat" if !child.body.is_empty() => {
                total = total.saturating_add(child.body.len() as u64);
                within(total.saturating_add(pushed(media.0.len() as u64 + 1, MDAT)))?;
                media.0.push((child.at, child.body.len() as u64));
            }
            _ => {}
        }
    }
    total = total.saturating_add(pushed(media.0.len() as u64, MDAT));
    if let Some(meta) = meta {
        total = total.saturating_add(meta_bytes(meta.body, meta.at, &media, budget.saturating_sub(total))?);
    }
    within(total)
}

/// What the parser allocates reading the body of the `meta` box, which starts at `at` in the file, refused beyond `room`.
fn meta_bytes(body: &[u8], at: u64, media: &Media, room: u64) -> Result<u64, Unfit> {
    // The version and flags, then the boxes.
    let Some(boxes) = body.get(4..) else { return Ok(0) };
    let mut total = 0u64;
    let primary = children(boxes, at + 4).find_map(|child| {
        let child = child.ok()?;
        (&child.kind == b"pitm").then(|| if *child.body.first()? == 0 { field(child.body, 4, 2) } else { field(child.body, 4, 4) })?
    });
    let alpha = match primary {
        Some(primary) => alpha_item(boxes, at + 4, primary, room)?,
        None => None,
    };
    let mut iloc_seen = false;
    for child in children(boxes, at + 4) {
        let child = child?;
        total = total.saturating_add(match &child.kind {
            b"iinf" => iinf_bytes(child)?,
            b"iloc" if !iloc_seen => {
                iloc_seen = true;
                iloc_bytes(child.body, [primary, alpha], media)
            }
            b"iref" => iref_bytes(child)?,
            b"iprp" => iprp_bytes(child, room.saturating_sub(total))?,
            _ => 0,
        });
    }
    Ok(total)
}

/// `iinf`: its list reserved at the count it declares, grown by the `infe` boxes it holds.
fn iinf_bytes(iinf: Child<'_>) -> Result<u64, Unfit> {
    let (count, entries) = match iinf.body.first() {
        Some(0) => (field(iinf.body, 4, 2), 6),
        Some(1) => (field(iinf.body, 4, 4), 8),
        _ => return Ok(0),
    };
    let Some(count) = count else { return Ok(0) };
    let boxes = iinf.body.get(entries..).unwrap_or_default();
    let mut held = 0u64;
    for child in children(boxes, iinf.at + entries as u64) {
        child?;
        held += 1;
    }
    Ok(count.saturating_mul(ITEM_INFO).saturating_add(pushed(held, ITEM_INFO)))
}

/// The type an `auxC` property names for an alpha plane.
const ALPHA_TYPE: &[u8] = b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha";

/// The item the parser takes as the primary item's alpha plane, among the boxes of `meta` (starting at `at` in the file): the
/// first, in the order of the references, that is an auxiliary (`auxl`) of `primary` and is associated with an `auxC` property of
/// the alpha type. The properties and associations are read once, and each auxiliary looked up among the items they name.
fn alpha_item(boxes: &[u8], at: u64, primary: u64, room: u64) -> Result<Option<u64>, Unfit> {
    let mut owners = alpha_owners(boxes, at, room)?;
    if owners.is_empty() {
        return Ok(None);
    }
    owners.sort_unstable();
    owners.dedup();
    let auxiliaries = children(boxes, at).map_while(Result::ok).filter(|child| &child.kind == b"iref").flat_map(|iref| {
        let wide = iref_id_size(iref.body).unwrap_or(0);
        let references = children(iref.body.get(4..).unwrap_or_default(), iref.at + 4).map_while(Result::ok);
        references.filter(move |reference| wide > 0 && &reference.kind == b"auxl").flat_map(move |reference| {
            let from = field(reference.body, 0, wide);
            let count = field(reference.body, wide, 2).unwrap_or(0) as usize;
            (0..count).filter_map(move |index| {
                let to = field(reference.body, wide + 2 + index * wide, wide)?;
                from.filter(|&from| from != primary && to == primary)
            })
        })
    });
    Ok(auxiliaries.into_iter().find(|item| owners.binary_search(item).is_ok()))
}

/// The items the parser finds an `auxC` property of the alpha type associated with: in each `iprp` box, through its last `ipma`,
/// among the properties of its last `ipco` (the ones the parser keeps). The list is refused before it grows beyond `room`.
fn alpha_owners(boxes: &[u8], at: u64, room: u64) -> Result<Vec<u64>, Unfit> {
    let mut owners = Vec::new();
    for iprp in children(boxes, at).map_while(Result::ok).filter(|child| &child.kind == b"iprp") {
        let (mut ipco, mut ipma) = (None, None);
        for child in children(iprp.body, iprp.at).map_while(Result::ok) {
            match &child.kind {
                b"ipco" => ipco = Some(child),
                b"ipma" => ipma = Some(child.body),
                _ => break,
            }
        }
        let (Some(ipco), Some(ipma)) = (ipco, ipma) else { continue };
        // The alpha properties among the first an association can name, by index: a type is what comes before its terminator.
        let mut alpha = [0u64; 0x8000 / 64];
        for (index, property) in children(ipco.body, ipco.at).map_while(Result::ok).take(0x7fff).enumerate() {
            let data = property.body.get(4..).filter(|_| &property.kind == b"auxC" && property.body[..4] == [0, 0, 0, 0]);
            if data.is_some_and(|data| data.starts_with(ALPHA_TYPE) && data.get(ALPHA_TYPE.len()).is_none_or(|&end| end == 0)) {
                alpha[index / 64] |= 1 << (index % 64);
            }
        }
        let mut beyond = false;
        associations(ipma, |owner, index| {
            let named = index.checked_sub(1).is_some_and(|at| alpha[at / 64] >> (at % 64) & 1 == 1);
            let Some(owner) = owner.filter(|_| named && !beyond) else { return };
            beyond = pushed(owners.len() as u64 + 1, 8) > room;
            if !beyond {
                owners.push(owner);
            }
        });
        if beyond {
            return Err(Unfit::Beyond);
        }
    }
    Ok(owners)
}

/// The bytes of an item id in an `iref` body, by its version.
fn iref_id_size(body: &[u8]) -> Option<usize> {
    match body.first() {
        Some(0) => Some(2),
        Some(1) => Some(4),
        _ => None,
    }
}

/// `iref`: a record for every reference of every box it holds.
fn iref_bytes(iref: Child<'_>) -> Result<u64, Unfit> {
    let Some(wide) = iref_id_size(iref.body) else { return Ok(0) };
    let mut references = 0u64;
    for child in children(iref.body.get(4..).unwrap_or_default(), iref.at + 4) {
        references = references.saturating_add(field(child?.body, wide, 2).unwrap_or(0));
    }
    Ok(pushed(references, REFERENCE))
}

/// `iprp`: every `ipco` box's properties (an `auxC` copied out), every `ipma` box's associations, and, for the last of each (which
/// the parser keeps), a copy of the property each association names; refused beyond `room`.
fn iprp_bytes(iprp: Child<'_>, room: u64) -> Result<u64, Unfit> {
    let mut total = 0u64;
    // The size of what the parser keeps of each property of the last `ipco` (`None`: a kind it does not keep), as far as an
    // association can name.
    let mut kept: Vec<Option<u64>> = Vec::new();
    let mut ipma = None;
    for child in children(iprp.body, iprp.at) {
        let child = child?;
        match &child.kind {
            b"ipco" => {
                kept.clear();
                let mut properties = 0u64;
                for property in children(child.body, child.at) {
                    let property = property?;
                    properties += 1;
                    let size = match &property.kind {
                        b"auxC" => Some(property.body.len().saturating_sub(4) as u64),
                        b"pixi" | b"clli" | b"mdcv" => Some(0),
                        _ => None,
                    };
                    total = total.saturating_add(size.unwrap_or(0));
                    if total.saturating_add(pushed(properties, PROPERTY)) > room {
                        return Err(Unfit::Beyond);
                    }
                    if kept.len() < 0x7fff {
                        kept.push(size);
                    }
                }
                total = total.saturating_add(pushed(properties, PROPERTY));
            }
            b"ipma" => {
                total = total.saturating_add(pushed(associations(child.body, |_, _| ()), ASSOCIATION));
                ipma = Some(child.body);
            }
            _ => break,
        }
    }
    if let Some(ipma) = ipma {
        let mut copied = 0u64;
        let named = associations(ipma, |_, index| {
            if let Some(Some(size)) = index.checked_sub(1).and_then(|at| kept.get(at)) {
                copied = copied.saturating_add(*size);
            }
        });
        total = total.saturating_add(copied).saturating_add(pushed(named, ASSOCIATED));
    }
    Ok(total)
}

/// The associations an `ipma` body holds, as far as they are there, each handed to `each` with the item it is of.
fn associations(ipma: &[u8], mut each: impl FnMut(Option<u64>, usize)) -> u64 {
    let (Some(&version), Some(flags)) = (ipma.first(), ipma.get(3)) else { return 0 };
    let (id, wide) = (if version == 0 { 2 } else { 4 }, flags & 1 == 1);
    let Some(entries) = field(ipma, 4, 4) else { return 0 };
    let (mut at, mut found) = (8usize, 0u64);
    for _ in 0..entries {
        let Some(&count) = ipma.get(at + id) else { break };
        let owner = field(ipma, at, id);
        at += id + 1;
        for _ in 0..count {
            let index = if wide { field(ipma, at, 2).map(|value| value & 0x7fff) } else { field(ipma, at, 1).map(|value| value & 0x7f) };
            let Some(index) = index else { return found };
            at += if wide { 2 } else { 1 };
            found += 1;
            each(owner, index as usize);
        }
    }
    found
}

/// `iloc`: its body copied out, its list of items reserved at the count it declares, each item's list of extents at the count the
/// item declares, and the extents of the items the parser loads, `[primary, alpha]`, copied out of the `mdat` bodies.
fn iloc_bytes(body: &[u8], loaded: [Option<u64>; 2], media: &Media) -> u64 {
    let version = match body.first() {
        Some(&version @ 0..=2) if body.get(1..4) == Some(&[0, 0, 0]) => version,
        _ => return 0,
    };
    let content = &body[4..];
    let mut total = content.len() as u64;
    let mut bits = Bits { data: content, at: 0 };
    let read_size = |bits: &mut Bits<'_>| bits.read(4).filter(|size| matches!(size, 0 | 4 | 8)).map(|size| size as usize * 8);
    let (Some(offset_size), Some(length_size), Some(base_size)) = (read_size(&mut bits), read_size(&mut bits), read_size(&mut bits)) else {
        return total;
    };
    let index_size = match version {
        0 => bits.read(4).map(|_| 0),
        _ => read_size(&mut bits),
    };
    let (Some(index_size), Some(items)) = (index_size, bits.read(if version == 2 { 32 } else { 16 })) else { return total };
    total = total.saturating_add(items.saturating_mul(ILOC_ITEM));
    // Of the primary item and of its alpha item; the extents of any other item are not read.
    let mut copies = [Copied::default(), Copied::default()];
    'items: for _ in 0..items {
        let Some(id) = bits.read(if version == 2 { 32 } else { 16 }) else { break };
        let file = match version {
            0 => true,
            _ => match bits.read(12).and(bits.read(4)) {
                Some(0) => true,
                Some(1) => false,
                _ => break,
            },
        };
        let (Some(0), Some(base), Some(extents)) = (bits.read(16), bits.read(base_size), bits.read(16)) else { break };
        if extents == 0 {
            break;
        }
        total = total.saturating_add(extents.saturating_mul(ILOC_EXTENT));
        let slot = loaded.iter().position(|&loaded| loaded == Some(id));
        // The parser takes a body whole only for an item that holds nothing yet.
        let may_take = slot.is_some_and(|slot| copies[slot].taken == 0 && copies[slot].copied == 0);
        // Extents of no bits all start at the base and run to the end of their body: counted at once.
        let repeated = index_size + offset_size + length_size == 0;
        for extent in 0..if repeated { 1 } else { extents } {
            let (Some(_), Some(offset), Some(length)) = (bits.read(index_size), bits.read(offset_size), bits.read(length_size)) else { break 'items };
            let Some(start) = base.checked_add(offset).filter(|_| file) else { continue };
            let Some(copy) = slot.map(|slot| &mut copies[slot]) else { continue };
            let end = if length == 0 { None } else { start.checked_add(length) };
            let Some((at, size)) = media.holding(start) else { continue };
            let bytes = end.map_or(at + size - start, |end| end.min(at + size) - start);
            // Whether that body is exactly `start..end` (`None`: to its end): any body starting at `start` is the one holding it.
            let exactly = at == start && end.is_none_or(|end| end == at + size);
            let (taken, copied) = if extent == 0 && may_take && exactly { (bytes, 0) } else { (0, bytes) };
            let times = if repeated { extents - 1 } else { 0 };
            copy.taken = copy.taken.saturating_add(taken);
            copy.copied = copy.copied.saturating_add(copied).saturating_add(bytes.saturating_mul(times));
        }
    }
    total.saturating_add(copies[0].bytes()).saturating_add(copies[1].bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat()
    }

    #[test]
    fn a_box_is_held_to_its_parent_and_a_cut_header_ends_the_walk() {
        let file = [boxed(b"ftyp", b"avif\0\0\0\0avifmif1"), boxed(b"free", &[0; 4])].concat();
        assert_eq!(parser_bytes(&file, u64::MAX), Ok(8));
        assert_eq!(parser_bytes(&[&file[..], &[0, 0, 0]].concat(), u64::MAX), Ok(8));
        let overrun = [&file[..], &100u32.to_be_bytes(), b"mdat", &[0; 8]].concat();
        assert_eq!(parser_bytes(&overrun, u64::MAX), Err(Unfit::Overrun));
        let nested = [&file[..], &boxed(b"meta", &[&[0, 0, 0, 0][..], &64u32.to_be_bytes(), b"iloc", &[0; 8]].concat())].concat();
        assert_eq!(parser_bytes(&nested, u64::MAX), Err(Unfit::Overrun));
        let unsized_box = [&file[..], &0u32.to_be_bytes(), b"mdat", &[0; 8]].concat();
        assert_eq!(parser_bytes(&unsized_box, u64::MAX), Err(Unfit::Overrun));
    }

    #[test]
    fn every_mdat_body_and_the_lists_that_hold_them_are_counted() {
        let file = [boxed(b"ftyp", b"avif\0\0\0\0"), boxed(b"mdat", &[1; 100]), boxed(b"mdat", &[]), boxed(b"mdat", &[2; 50])].concat();
        let counted = 150 + pushed(2, MDAT);
        assert_eq!(parser_bytes(&file, u64::MAX), Ok(counted));
        assert_eq!((parser_bytes(&file, counted), parser_bytes(&file, counted - 1)), (Ok(counted), Err(Unfit::Beyond)));
    }

    #[test]
    fn an_iloc_is_counted_from_what_it_declares_and_the_extents_it_copies() {
        // Version 0, four-byte offsets and lengths, no base: one item of two extents of the one `mdat`, the first taken whole.
        let mdat = boxed(b"mdat", &[9; 64]);
        let ftyp = boxed(b"ftyp", b"avif\0\0\0\0");
        let build = |first_end: u32| {
            let iloc_body = |at: u32| {
                let mut body = vec![0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 2];
                for (offset, length) in [(at, first_end), (at, 10)] {
                    body.extend_from_slice(&offset.to_be_bytes());
                    body.extend_from_slice(&length.to_be_bytes());
                }
                body
            };
            let meta = |at: u32| boxed(b"meta", &[&[0, 0, 0, 0][..], &boxed(b"pitm", &[0, 0, 0, 0, 0, 1]), &boxed(b"iloc", &iloc_body(at))].concat());
            let at = (ftyp.len() + meta(0).len() + 8) as u32;
            [&ftyp[..], &meta(at), &mdat].concat()
        };
        // The `iloc` body after its version and flags, its one item and two extents, the one `mdat` held.
        let lists = 26 + ILOC_ITEM + 2 * ILOC_EXTENT + pushed(1, MDAT);
        // Taken whole, then 10 bytes appended: beside the `mdat` (the taken body), its list grown to twice the body and the copy
        // held three times over.
        assert_eq!(parser_bytes(&build(64), u64::MAX), Ok(64 + lists + 2 * 64 + 3 * 10));
        // Not the whole body: both copied.
        assert_eq!(parser_bytes(&build(63), u64::MAX), Ok(64 + lists + 3 * (63 + 10)));
    }

    #[test]
    fn each_extent_is_found_among_many_mdat_boxes_without_scanning_them() {
        // One primary item of 20,000 one-byte extents, each in an `mdat` of its own: a scan of the bodies for every extent would
        // be 200 million comparisons.
        const COUNT: u32 = 20_000;
        let ftyp = boxed(b"ftyp", b"avif\0\0\0\0");
        let meta = |first: u32| {
            let mut iloc = vec![0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0];
            iloc.extend_from_slice(&(COUNT as u16).to_be_bytes());
            for index in 0..COUNT {
                iloc.extend_from_slice(&(first + 9 * index).to_be_bytes());
                iloc.extend_from_slice(&1u32.to_be_bytes());
            }
            boxed(b"meta", &[&[0, 0, 0, 0][..], &boxed(b"pitm", &[0, 0, 0, 0, 0, 1]), &boxed(b"iloc", &iloc)].concat())
        };
        let first = (ftyp.len() + meta(0).len() + 8) as u32;
        let mut file = [ftyp, meta(first)].concat();
        for _ in 0..COUNT {
            file.extend_from_slice(&boxed(b"mdat", &[7]));
        }
        let count = u64::from(COUNT);
        // The bodies and their list, the `iloc` body and lists, the first extent taken whole and every other one copied after it.
        let counted = count + pushed(count, MDAT) + 10 + 8 * count + ILOC_ITEM + count * ILOC_EXTENT + 2 + 3 * (count - 1);
        COMPARED.with(|compared| compared.set(0));
        assert_eq!(parser_bytes(&file, u64::MAX), Ok(counted));
        // A search of 20,000 bodies takes about 15 comparisons (log2 of the count).
        let compared = COMPARED.with(std::cell::Cell::get);
        assert!(compared <= count * 20, "{compared} comparisons");
    }
}
