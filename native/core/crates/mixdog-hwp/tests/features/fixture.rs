use std::io::Cursor;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;

use mixdog_hwp::HangulFormat;
use mixdog_hwp::HwpEditor;
use mixdog_hwp::HwpError;
use mixdog_hwp::Limits;
use mixdog_hwp::Reading;
use zip::write::SimpleFileOptions;

pub const FORMATS: [HangulFormat; 2] = [HangulFormat::Hwp, HangulFormat::Hwpx];

/// The stream of a `.hwp`'s only section.
pub const SECTION: &str = "/BodyText/Section0";

const HEADER: &str = r##"<?xml version="1.0" encoding="UTF-8"?><hh:head xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core" version="1.4" secCnt="1"><hh:beginNum page="1" footnote="1" endnote="1" pic="1" tbl="1" equation="1"/><hh:refList><hh:fontfaces itemCnt="1"><hh:fontface lang="HANGUL" fontCnt="1"><hh:font id="0" face="바탕" type="TTF" isEmbedded="0"/></hh:fontface></hh:fontfaces><hh:borderFills itemCnt="1"><hh:borderFill id="1" threeD="0" shadow="0" centerLine="NONE" breakCellSeparateLine="0"/></hh:borderFills><hh:charProperties itemCnt="1"><hh:charPr id="0" height="1000" textColor="#000000" shadeColor="none" useFontSpace="0" useKerning="0" symMark="NONE" borderFillIDRef="1"><hh:fontRef hangul="0" latin="0" hanja="0" japanese="0" other="0" symbol="0" user="0"/></hh:charPr></hh:charProperties><hh:paraProperties itemCnt="2"><hh:paraPr id="0"><hh:heading type="NONE" idRef="0" level="0"/></hh:paraPr><hh:paraPr id="1"><hh:heading type="NUMBER" idRef="1" level="0"/></hh:paraPr></hh:paraProperties><hh:styles itemCnt="1"><hh:style id="0" type="PARA" name="바탕글" engName="Normal" paraPrIDRef="0" charPrIDRef="0" nextStyleIDRef="0" langID="1042" lockForm="0"/></hh:styles></hh:refList></hh:head>"##;

const NAMESPACES: &str = r#"xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core""#;

/// One paragraph around `runs`.
pub fn p(runs: &str) -> String {
    format!(r#"<hp:p id="0" paraPrIDRef="0" styleIDRef="0" pageBreak="0" columnBreak="0" merged="0"><hp:run charPrIDRef="0">{runs}</hp:run></hp:p>"#)
}

pub fn t(text: &str) -> String {
    format!("<hp:t>{text}</hp:t>")
}

/// A list of paragraphs, as cells, notes, headers and text boxes hold one.
pub fn sub_list(paragraphs: &str) -> String {
    format!(
        r#"<hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="CENTER" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0">{paragraphs}</hp:subList>"#
    )
}

/// The size and place every object states.
const PLACE: &str = r#"<hp:sz width="8000" widthRelTo="ABSOLUTE" height="1000" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="0" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="PARA" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/>"#;

pub struct Cell<'a> {
    pub at: (u16, u16),
    pub span: (u16, u16),
    pub name: &'a str,
    pub paragraphs: String,
}

pub fn cell(row: u16, column: u16, text: &str) -> Cell<'static> {
    Cell { at: (row, column), span: (1, 1), name: "", paragraphs: p(&t(text)) }
}

pub fn table(rows: u16, columns: u16, cells: &[Cell<'_>]) -> String {
    let mut out = format!(
        r#"<hp:tbl id="1" zOrder="0" numberingType="TABLE" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" pageBreak="CELL" repeatHeader="1" rowCnt="{rows}" colCnt="{columns}" cellSpacing="0" borderFillIDRef="1" noAdjust="0">{PLACE}<hp:inMargin left="0" right="0" top="0" bottom="0"/>"#
    );
    for row in 0..rows {
        out.push_str("<hp:tr>");
        for cell in cells.iter().filter(|cell| cell.at.0 == row) {
            let name = if cell.name.is_empty() { String::new() } else { format!(r#" name="{}""#, cell.name) };
            out.push_str(&format!(
                r#"<hp:tc{name} header="0" hasMargin="0" protect="0" editable="0" dirty="0" borderFillIDRef="1">{}<hp:cellAddr colAddr="{}" rowAddr="{row}"/><hp:cellSpan colSpan="{}" rowSpan="{}"/><hp:cellSz width="4000" height="500"/><hp:cellMargin left="0" right="0" top="0" bottom="0"/></hp:tc>"#,
                sub_list(&cell.paragraphs),
                cell.at.1,
                cell.span.1,
                cell.span.0
            ));
        }
        out.push_str("</hp:tr>");
    }
    out + "</hp:tbl>"
}

pub fn equation(script: &str) -> String {
    format!(
        r##"<hp:equation id="1" zOrder="0" numberingType="EQUATION" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" version="Equation Version 60" baseLine="85" textColor="#000000" baseUnit="1000" lineMode="CHAR" font="HYhwpEQ">{PLACE}<hp:script>{script}</hp:script></hp:equation>"##
    )
}

pub fn header(paragraphs: &str) -> String {
    format!(r#"<hp:ctrl><hp:header id="1" applyPageType="BOTH">{}</hp:header></hp:ctrl>"#, sub_list(paragraphs))
}

pub fn footer(paragraphs: &str) -> String {
    format!(r#"<hp:ctrl><hp:footer id="1" applyPageType="BOTH">{}</hp:footer></hp:ctrl>"#, sub_list(paragraphs))
}

pub fn footnote(paragraphs: &str) -> String {
    format!(r#"<hp:ctrl><hp:footNote number="1" suffixChar="41" instId="1">{}</hp:footNote></hp:ctrl>"#, sub_list(paragraphs))
}

pub fn endnote(paragraphs: &str) -> String {
    format!(r#"<hp:ctrl><hp:endNote number="1" suffixChar="41" instId="1">{}</hp:endNote></hp:ctrl>"#, sub_list(paragraphs))
}

pub fn text_box(paragraphs: &str) -> String {
    format!(
        r##"<hp:rect id="1" zOrder="0" numberingType="PICTURE" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" href="" groupLevel="0" instid="1" ratio="0"><hp:offset x="0" y="0"/><hp:orgSz width="8000" height="1000"/><hp:curSz width="8000" height="1000"/><hp:drawText lastWidth="8000" name="" editable="0">{}</hp:drawText><hc:pt0 x="0" y="0"/><hc:pt1 x="8000" y="0"/><hc:pt2 x="8000" y="1000"/><hc:pt3 x="0" y="1000"/>{PLACE}</hp:rect>"##,
        sub_list(paragraphs)
    )
}

pub fn picture(comment: &str) -> String {
    format!(
        r#"<hp:pic id="1" zOrder="0" numberingType="PICTURE" textWrap="SQUARE" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" href="" groupLevel="0" instid="1" reverse="0"><hp:offset x="0" y="0"/><hp:orgSz width="1000" height="1000"/><hp:curSz width="1000" height="1000"/><hc:img binaryItemIDRef="image1" bright="0" contrast="0" effect="REAL_PIC" alpha="0"/>{PLACE}<hp:shapeComment>{comment}</hp:shapeComment></hp:pic>"#
    )
}

/// A click-here field with a prompt, showing `shown`.
pub fn field(id: u32, name: &str, prompt: &str, shown: &str) -> String {
    let inner = format!("Direction:wstring:{}:{prompt} HelpState:wstring:0:  ", prompt.encode_utf16().count());
    format!(
        r#"<hp:ctrl><hp:fieldBegin id="{id}" type="CLICK_HERE" name="{name}" editable="1" dirty="{}" zorder="-1" fieldid="627272811"><hp:parameters cnt="1" name=""><hp:stringParam name="Command" xml:space="preserve">Clickhere:set:{}:{inner}</hp:stringParam></hp:parameters></hp:fieldBegin></hp:ctrl>{}<hp:ctrl><hp:fieldEnd beginIDRef="{id}" fieldid="627272811"/></hp:ctrl>"#,
        u8::from(shown != prompt),
        inner.encode_utf16().count() - 1,
        t(shown)
    )
}

/// A paragraph with a ticked check box and a combo box.
pub fn controls() -> String {
    p(&format!(
        r#"<hp:checkBtn caption="동의함" value="CHECKED" name="동의" enabled="1">{PLACE}</hp:checkBtn><hp:comboBox name="구분" selectedValue="개인" enabled="1">{PLACE}</hp:comboBox>"#
    ))
}

/// The parts of a package, to change before it is built.
pub struct Package {
    pub parts: Vec<(String, Vec<u8>)>,
}

impl Package {
    pub fn new(body: &str) -> Self {
        let section = format!(r#"<?xml version="1.0" encoding="UTF-8"?><hs:sec {NAMESPACES}>{body}</hs:sec>"#);
        let manifest = r#"<?xml version="1.0" encoding="UTF-8"?><opf:package xmlns:opf="http://www.idpf.org/2007/opf/" version="" unique-identifier="" id=""><opf:metadata/><opf:manifest><opf:item id="header" href="Contents/header.xml" media-type="application/xml"/><opf:item id="section0" href="Contents/section0.xml" media-type="application/xml"/></opf:manifest><opf:spine><opf:itemref idref="header" linear="yes"/><opf:itemref idref="section0" linear="yes"/></opf:spine></opf:package>"#;
        let version = r#"<?xml version="1.0" encoding="UTF-8"?><hv:HCFVersion xmlns:hv="http://www.hancom.co.kr/hwpml/2011/version" tagetApplication="WORDPROCESSOR" major="5" minor="1" micro="0" buildNumber="1" os="1" xmlVersion="1.4" application="Hancom Office Hangul" appVersion="12, 0, 0, 1"/>"#;
        let parts = [
            ("mimetype", "application/hwp+zip"),
            ("version.xml", version),
            (
                "META-INF/manifest.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?><odf:manifest xmlns:odf="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#,
            ),
            ("Contents/content.hpf", manifest),
            ("Contents/header.xml", HEADER),
            ("Contents/section0.xml", &section),
        ];
        Self { parts: parts.into_iter().map(|(name, data)| (name.to_owned(), data.as_bytes().to_vec())).collect() }
    }

    pub fn part(&mut self, name: &str) -> &mut Vec<u8> {
        &mut self.parts.iter_mut().find(|(known, _)| known == name).unwrap().1
    }

    /// Rewrites the list of the package's parts.
    pub fn edit_list(&mut self, edit: impl FnOnce(String) -> String) {
        let list = self.part("Contents/content.hpf");
        *list = edit(String::from_utf8(std::mem::take(list)).unwrap()).into_bytes();
    }

    pub fn lock_for_distribution(&mut self) {
        self.edit_list(|list| list.replace(r#"version="""#, r#"version="" hpf:distribution="1""#));
    }

    pub fn build(&self) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in &self.parts {
            zip.start_file(name.as_str(), SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
}

pub fn hwpx(body: &str) -> Vec<u8> {
    Package::new(body).build()
}

/// The same document as a `.hwp`.
pub fn hwp(body: &str) -> Vec<u8> {
    HwpEditor::open(&hwpx(body)).unwrap().save(HangulFormat::Hwp).unwrap().bytes
}

pub fn both(body: &str) -> [Vec<u8>; 2] {
    [hwpx(body), hwp(body)]
}

pub fn read(bytes: &[u8]) -> Reading {
    mixdog_hwp::read(bytes, &Limits::default()).unwrap()
}

pub fn refusal(bytes: &[u8]) -> HwpError {
    mixdog_hwp::read(bytes, &Limits::default()).unwrap_err()
}

/// The bytes of a stream of a `.hwp`.
pub fn stream(bytes: &[u8], path: &str) -> Vec<u8> {
    let mut data = Vec::new();
    cfb::CompoundFile::open(Cursor::new(bytes)).unwrap().open_stream(path).unwrap().read_to_end(&mut data).unwrap();
    data
}

/// `bytes`, a `.hwp`, with the stream at `path` holding `data`.
pub fn with_stream(bytes: &[u8], path: &str, data: &[u8]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes.to_vec())).unwrap();
    file.create_storage_all(std::path::Path::new(path).parent().unwrap()).unwrap();
    file.create_stream(path).unwrap().write_all(data).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// `bytes`, a `.hwp`, with four bytes of its file header replaced.
pub fn with_header_word(bytes: &[u8], at: u64, word: u32) -> Vec<u8> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes.to_vec())).unwrap();
    let mut stream = file.open_stream("/FileHeader").unwrap();
    stream.seek(SeekFrom::Start(at)).unwrap();
    stream.write_all(&word.to_le_bytes()).unwrap();
    drop(stream);
    file.into_inner().into_inner()
}

/// `bytes`, a `.hwp`, with `flags` set in its file header.
pub fn flagged(bytes: &[u8], flags: u32) -> Vec<u8> {
    const FLAGS: usize = 36;
    let held = u32::from_le_bytes(stream(bytes, "/FileHeader")[FLAGS..FLAGS + 4].try_into().unwrap());
    with_header_word(bytes, FLAGS as u64, held | flags)
}
