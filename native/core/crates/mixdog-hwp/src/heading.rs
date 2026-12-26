//! The paragraph headings of outline levels 8 to 10 in a `.hwpx`. Hangul writes each inside a `case` for programs that know
//! a namespace, beside a `default` without a heading. The engine knows only one of the namespaces Hangul has used and takes
//! the `default` for any other, so a save would write the style without its heading.

use std::io::Cursor;
use std::io::Read;

use quick_xml::events::BytesStart;
use quick_xml::events::Event;
use rhwp::model::document::Document;
use rhwp::model::style::HeadType;

use crate::census::part_index;

/// The namespace the engine reads a heading under.
const KNOWN_TO_ENGINE: &str = "http://www.hancom.co.kr/hwpml/2016/paragraph";

struct Heading {
    kind: HeadType,
    numbering: u16,
    level: u8,
}

fn attribute(tag: &BytesStart<'_>, name: &str) -> Option<String> {
    tag.attributes().flatten().find(|attribute| attribute.key.local_name().as_ref() == name).map(|attribute| attribute.value.trim().to_owned())
}

impl Heading {
    fn of(tag: &BytesStart<'_>) -> Self {
        let kind = match attribute(tag, "type").as_deref() {
            Some("OUTLINE") => HeadType::Outline,
            Some("NUMBER" | "NUMBERING") => HeadType::Number,
            Some("BULLET") => HeadType::Bullet,
            _ => HeadType::None,
        };
        let number = |name: &str| attribute(tag, name).and_then(|value| value.parse::<u16>().ok()).unwrap_or(0);
        Self { kind, numbering: number("idRef"), level: u8::try_from(number("level")).unwrap_or(0) }
    }
}

/// Gives the paragraph shapes of `document`, read from the `.hwpx` `bytes`, the headings the engine passed over.
pub fn restore(bytes: &[u8], document: &mut Document) {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else { return };
    let Some(at) = part_index(&zip, "Contents/header.xml") else { return };
    let mut header = Vec::new();
    if zip.by_index(at).is_ok_and(|mut part| part.read_to_end(&mut header).is_ok()) {
        for (id, heading) in passed_over(&String::from_utf8_lossy(&header)) {
            if let Some(shape) = document.doc_info.para_shapes.get_mut(id) {
                shape.head_type = heading.kind;
                shape.numbering_id = heading.numbering;
                shape.para_level = heading.level;
            }
        }
    }
}

/// The headings that stand only in a `case` the engine does not know, by the id of their paragraph shape.
fn passed_over(header: &str) -> Vec<(usize, Heading)> {
    let mut reader = quick_xml::Reader::from_str(header);
    reader.config_mut().check_end_names = false;
    let mut found = Vec::new();
    let mut shape = None;
    let mut case_known = None;
    let mut read_by_engine = false;
    let mut heading = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => match tag.local_name().as_ref() {
                "paraPr" => {
                    shape = attribute(&tag, "id").and_then(|id| id.parse::<usize>().ok());
                    (case_known, read_by_engine, heading) = (None, false, None);
                }
                "case" => case_known = Some(attribute(&tag, "required-namespace").as_deref() == Some(KNOWN_TO_ENGINE)),
                "heading" => match case_known {
                    Some(true) => read_by_engine = true,
                    Some(false) => heading = heading.or_else(|| Some(Heading::of(&tag))),
                    None => {}
                },
                _ => {}
            },
            Ok(Event::End(tag)) => match tag.local_name().as_ref() {
                "case" => case_known = None,
                "paraPr" => {
                    if let (Some(id), Some(heading), false) = (shape.take(), heading.take(), read_by_engine) {
                        found.push((id, heading));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => return found,
            Ok(_) => {}
        }
    }
}
