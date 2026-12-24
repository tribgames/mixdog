//! The text of an Office or Hangul file, by the reader its bytes call for.

use std::path::Path;

use mixdog_fsio::ReadProof;
use mixdog_ooxml_text::ExtractOptions;
use mixdog_ooxml_text::Limits;
use mixdog_ooxml_text::extract_ooxml_text_from_buffer;
use mixdog_ooxml_text::hangul::is_hangul_file;
use mixdog_ooxml_text::read_office_file;
use mixdog_ooxml_text::try_extract_ooxml_text_from_buffer;

/// The file's text, or the `Error: ...` line the read tool shows.
pub(super) fn file_text<P: ReadProof>(proof: &P, path: &Path, options: &ExtractOptions) -> String {
    let name = path.to_string_lossy();
    match read_office_file(proof, path) {
        Ok(bytes) if is_hangul_file(&bytes, &name) => mixdog_hwp::extract_hwp_text_from_buffer(&bytes, options),
        Ok(bytes) => extract_ooxml_text_from_buffer(&bytes, &name, options),
        Err(line) => line,
    }
}

/// The text within `limits`, or `None` when the file has none to give.
pub(super) fn try_buffer_text(bytes: &[u8], filename: &str, limits: &Limits) -> Option<String> {
    if is_hangul_file(bytes, filename) {
        mixdog_hwp::try_extract_hwp_text_from_buffer(bytes, limits)
    } else {
        try_extract_ooxml_text_from_buffer(bytes, filename, limits)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn hwpx(text: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let section = format!(
            r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>{text}</hp:t></hp:run></hp:p></hs:sec>"#
        );
        for (name, part) in [
            ("mimetype", "application/hwp+zip"),
            (
                "Contents/content.hpf",
                r#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf/"><opf:manifest><opf:item id="section0" href="Contents/section0.xml" media-type="application/xml"/></opf:manifest><opf:spine><opf:itemref idref="section0"/></opf:spine></opf:package>"#,
            ),
            ("Contents/header.xml", r#"<hh:head xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" version="1.4" secCnt="1"/>"#),
            ("Contents/section0.xml", &section),
        ] {
            zip.start_file(name, stored).unwrap();
            zip.write_all(part.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_hangul_document_is_read_under_any_name() {
        let bytes = hwpx("본문 글");
        for name in ["form.hwpx", "form.hwp", "form.docx", "download"] {
            assert_eq!(try_buffer_text(&bytes, name, &Limits::default()).as_deref(), Some("본문 글"), "{name}");
        }
        assert_eq!(try_buffer_text(b"nothing", "form.hwp", &Limits::default()), None);
        assert_eq!(try_buffer_text(b"nothing", "form.docx", &Limits::default()), None);
    }

    #[test]
    fn a_file_is_refused_in_the_words_of_the_reader_its_name_calls_for() {
        let dir = tempfile::tempdir().unwrap();
        let options = ExtractOptions::default();
        let text = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            file_text(&mixdog_fsio::Unlaned, &path, &options)
        };
        assert_eq!(text("a.hwp", b"nothing"), "Error: this file is not a Hangul document (.hwp or .hwpx)");
        assert_eq!(text("a.docx", b"nothing"), "Error: office extraction failed — not a ZIP container (no end-of-central-directory record)");
        assert_eq!(text("b.hwp", &hwpx("본문")), "본문");
        let missing = file_text(&mixdog_fsio::Unlaned, &dir.path().join("none.hwp"), &options);
        assert!(missing.starts_with("Error: office extraction failed — ENOENT"), "{missing}");
    }
}
