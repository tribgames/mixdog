//! SVG to pixels, the way the Office code asks sharp (libvips `svgload`, librsvg) for it, drawn by resvg.
//!
//! The Office stack hands sharp an SVG in three places: an SVG logo on a PDF page (rendered at up to 4 times its declared size and at most
//! 4000 pixels either way: [`rasterize_logo`]), the pptx kit's icons, gradients and motifs turned into PNG ([`rasterize`] at the default
//! density) and the SVG captures of the pptx HTML build (density 180, then a resize to the placed box: [`rasterize_to`]). All three go through
//! the rules below, which were recorded from sharp 0.35.5 (`fixtures/office-svg`):
//!
//! * the **density** is dots per inch, 72 by default (1 to 100000): physical units (`in`, `cm`, `mm`, `pt`, `pc`) become pixels at that
//!   density, and the whole picture is then scaled by `density / 72`, so `1in` at density 144 is 288 pixels;
//! * the **size** is the declared one: `width` and `height` when both are given in absolute units (percentages count as not given); with a
//!   `viewBox`, the side that is missing follows the viewBox aspect and neither side given is the viewBox size; without a `viewBox`, a side
//!   missing means the size of the drawing's ink (stroke included) and nothing is translated. A negative side is ignored, a zero side is
//!   an error; sizes are rounded half up after the density scale and a size that rounds to nothing is an error;
//! * the picture is drawn into that rounded size at the largest uniform scale that fits it, centred; a page that is the size of its ink is
//!   drawn at its own scale from the corner, and a viewBox without area draws nothing;
//! * a **resize** of an SVG re-renders it: sharp loads the vector at the scale that makes the smaller of the two size ratios exact and then
//!   resamples the (rounded) render to the asked size, which [`rasterize_to`] repeats;
//! * the error sentences are libvips's: `bad dimensions`, `zero-sized image`, the pixel limit, an unsupported format for bytes that are not
//!   SVG, and sharp's own density range sentence.
//!
//! Text is shaped by usvg through the faces of a [`SvgFonts`], which indexes the `mixdog-fonts` registry (the one font source of the
//! product) under the registry's family names and loads each face's bytes only when SVG text needs it; a family that is not registered falls
//! to the registry's first family, as the canvas does. Relative links to files are not followed (a buffer has no base URL); embedded `data:`
//! images are drawn.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_fonts::Face;
use mixdog_fonts::Slant;
use mixdog_fonts::registry::Registry;
use mixdog_fsio::ReadProof;
use mixdog_imaging::DEFAULT_PIXEL_LIMIT;
use mixdog_imaging::Format;
use mixdog_imaging::error::EMPTY_BUFFER;
use mixdog_imaging::error::PIXEL_LIMIT;
use mixdog_imaging::error::UNSUPPORTED_FORMAT;
use mixdog_imaging::error::corrupt_header;
use mixdog_rt::LaneToken;
use resvg::tiny_skia;
use resvg::usvg;
use usvg::fontdb;
use usvg::roxmltree;

use crate::Image;
use crate::RasterError;
use crate::ops::Kernel;
use crate::ops::resize_exact;

mod cairo_pen;

/// sharp's default SVG density.
pub const DEFAULT_DENSITY: f64 = 72.0;

/// The declared size the PDF page keeps for a logo, and the bounds of the raster drawn at it (`pdf-draw.mjs`).
const LOGO_SCALE: f64 = 4.0;
const LOGO_MAX_PIXELS: f64 = 4000.0;

/// The root `font-size` of an SVG without one, which `em` and `ex` lengths are taken from (usvg's default, librsvg's too).
const FONT_SIZE: f64 = 12.0;

/// What `sharp(svg, { density }).metadata()` answers for an SVG.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SvgMetadata {
    pub width: u32,
    pub height: u32,
    /// The density the size was computed at.
    pub density: f64,
}

/// The faces SVG text is drawn with: a lazy index over a `mixdog-fonts` registry whose bytes are read only when SVG text needs them.
#[derive(Clone)]
pub struct SvgFonts {
    catalog: Arc<FontCatalog>,
    empty_db: Arc<fontdb::Database>,
}

struct FontCatalog {
    /// Metadata-only database (empty binary sources) shared with `usvg::FontResolver::default_font_selector`.
    index: Arc<fontdb::Database>,
    selector: usvg::FontSelectionFn<'static>,
    /// Entries in exact registry registration order.
    entries: Vec<CatalogEntry>,
    /// Maps each `index` face ID back to its slot in `entries`.
    by_index_id: HashMap<fontdb::ID, usize>,
    default_family: Option<String>,
}

struct CatalogEntry {
    face: Arc<Face>,
    info: fontdb::FaceInfo,
}

impl CatalogEntry {
    fn family(&self) -> &str {
        self.info.families.first().map_or("", |(name, _)| name.as_str())
    }
}

/// Placeholder binary source for the metadata-only matching index; no font bytes are stored here.
struct EmptyBytes;

impl AsRef<[u8]> for EmptyBytes {
    fn as_ref(&self) -> &[u8] {
        &[]
    }
}

impl SvgFonts {
    /// No faces: SVG text draws nothing.
    pub fn none() -> Self {
        Self {
            catalog: Arc::new(FontCatalog {
                index: Arc::new(fontdb::Database::new()),
                selector: usvg::FontResolver::default_font_selector(),
                entries: Vec::new(),
                by_index_id: HashMap::new(),
                default_family: None,
            }),
            empty_db: Arc::new(fontdb::Database::new()),
        }
    }

    /// Every face of `registry` that can be read, under the family name it is registered under (a registry alias is not a name here).
    /// Scanned lazy faces stay unloaded until prepared via [`SvgFonts::prepare_svg`]; retained snapshots stay read-free without reopening disk.
    pub fn from_registry<P: ReadProof>(_proof: &P, registry: &Registry) -> Self {
        let mut index = fontdb::Database::new();
        let mut entries = Vec::with_capacity(registry.len());
        let mut by_index_id = HashMap::with_capacity(registry.len());
        let empty_source: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(EmptyBytes);
        for id in 0..registry.len() {
            let face = registry.face(id);
            if face.bytes().is_none() && face.path().is_none() {
                continue;
            }
            let Some(style) = face.svg_style() else { continue };
            let info = fontdb::FaceInfo {
                id: fontdb::ID::dummy(),
                source: fontdb::Source::Binary(Arc::clone(&empty_source)),
                index: face.index(),
                families: vec![(registry.family_of(id).to_owned(), fontdb::Language::English_UnitedStates)],
                post_script_name: face.postscript_name.clone(),
                style: fontdb_style(style.slant),
                weight: fontdb::Weight(style.weight),
                stretch: fontdb_stretch(style.width),
                monospaced: false,
            };
            let index_id = index.push_face_info(info.clone());
            let slot = entries.len();
            by_index_id.insert(index_id, slot);
            entries.push(CatalogEntry { face: Arc::clone(face), info });
        }
        let default_family = registry.family_names().next().map(str::to_owned);
        if let Some(default) = &default_family {
            route_unregistered_generics(&mut index, registry, default);
        }
        Self {
            catalog: Arc::new(FontCatalog {
                index: Arc::new(index),
                selector: usvg::FontResolver::default_font_selector(),
                entries,
                by_index_id,
                default_family,
            }),
            empty_db: Arc::new(fontdb::Database::new()),
        }
    }

    /// Loads on demand only the lazy faces needed to lay out `bytes` (including nested SVG images and glyph fallbacks)
    /// using `proof`, so later rendering on a compute lane is read-free. Shape-only SVGs, raster-only SVGs, and already-loaded
    /// or snapshot registries perform no disk I/O; invalid SVGs are ignored here so rendering reports their normal error.
    pub fn prepare_svg<P: ReadProof>(&self, proof: &P, bytes: &[u8]) {
        if self.catalog.all_loaded() || bytes.is_empty() || Format::sniff(bytes) != Some(Format::Svg) {
            return;
        }
        let Ok(document_text) = mixdog_imaging::svg_limits::document_text(bytes) else { return };
        let Ok(document) = parse(&document_text) else { return };
        let root = document.root_element();
        if root.tag_name().name() != "svg" || !may_contain_text(&document) {
            return;
        }
        let rewritten = match extent(&root, DEFAULT_DENSITY) {
            Ok(Extent::Declared) => None,
            Ok(Extent::Derived { width, height, rewrite }) => rewrite.then(|| with_size(&document_text, &root, width, height)),
            Ok(Extent::Ink { unusable, .. }) => (!unusable.is_empty()).then(|| without_attributes(&document_text, &root, &unusable)),
            Err(_) => return,
        };
        let rewritten_doc = match &rewritten {
            Some(text) => match parse(text) {
                Ok(doc) => Some(doc),
                Err(_) => return,
            },
            None => None,
        };
        let target_doc = rewritten_doc.as_ref().unwrap_or(&document);

        let mut failed = vec![false; self.catalog.entries.len()];
        loop {
            let state = Arc::new(PrepareState { failed: failed.clone(), pending: Mutex::new(Vec::new()) });
            let opts = options(self, DEFAULT_DENSITY, usvg::ImageRendering::default(), Some(Arc::clone(&state)));
            let _ = build(target_doc, &opts);
            let pending = state.take_pending();
            if pending.is_empty() {
                break;
            }
            let mut progressed = false;
            for slot in pending {
                if failed[slot] {
                    continue;
                }
                let entry = &self.catalog.entries[slot];
                let usable = entry.face.ensure_loaded(proof).ok().is_some_and(|data| is_usable_face(data, entry.face.index()));
                if !usable {
                    failed[slot] = true;
                }
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
    }
}

struct PrepareState {
    failed: Vec<bool>,
    pending: Mutex<Vec<usize>>,
}

impl PrepareState {
    fn request(&self, slot: usize) {
        let mut pending = self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !pending.contains(&slot) {
            pending.push(slot);
        }
    }

    fn take_pending(&self) -> Vec<usize> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

impl FontCatalog {
    fn all_loaded(&self) -> bool {
        self.entries.iter().all(|entry| entry.face.bytes().is_some())
    }

    fn select_font(&self, font: &usvg::Font, database: &mut Arc<fontdb::Database>, prepare: Option<&PrepareState>) -> Option<fontdb::ID> {
        if self.entries.is_empty() {
            return None;
        }
        let mut index = Arc::clone(&self.index);
        loop {
            let index_id = (self.selector)(font, &mut index)?;
            let slot = self.by_index_id[&index_id];
            if prepare.is_some_and(|state| state.failed[slot]) {
                Arc::make_mut(&mut index).remove_face(index_id);
                continue;
            }
            let entry = &self.entries[slot];
            if let Some(data) = entry.face.bytes() {
                if is_usable_face(data, entry.face.index()) {
                    return Some(push_loaded_entry(entry, data, database));
                }
                Arc::make_mut(&mut index).remove_face(index_id);
                continue;
            }
            if let Some(state) = prepare {
                state.request(slot);
                return None;
            }
            Arc::make_mut(&mut index).remove_face(index_id);
        }
    }

    fn select_fallback(
        &self,
        character: char,
        exclude_fonts: &[fontdb::ID],
        database: &mut Arc<fontdb::Database>,
        prepare: Option<&PrepareState>,
    ) -> Option<fontdb::ID> {
        let &base_font_id = exclude_fonts.first()?;
        let base_face = database.face(base_font_id)?;
        let (base_style, base_weight, base_stretch) = (base_face.style, base_face.weight, base_face.stretch);
        let excluded: Vec<(usize, u32, String)> = exclude_fonts.iter().filter_map(|&id| face_key_in_db(database, id)).collect();

        for (slot, entry) in self.entries.iter().enumerate() {
            if base_style != entry.info.style && base_weight != entry.info.weight && base_stretch != entry.info.stretch {
                continue;
            }
            if prepare.is_some_and(|state| state.failed[slot]) {
                continue;
            }
            if let Some(data) = entry.face.bytes() {
                let ptr = data.as_ptr() as usize;
                let idx = entry.face.index();
                let family = entry.family();
                if excluded.iter().any(|(e_ptr, e_idx, e_family)| *e_ptr == ptr && *e_idx == idx && e_family == family) {
                    continue;
                }
                if !entry.face.covers(character) {
                    continue;
                }
                return Some(push_loaded_entry(entry, data, database));
            }
            if let Some(state) = prepare {
                if !entry.face.covers(character) {
                    continue;
                }
                state.request(slot);
                return None;
            }
        }
        None
    }
}

fn may_contain_text(document: &roxmltree::Document<'_>) -> bool {
    document.descendants().any(|node| node.is_element() && matches!(node.tag_name().name(), "text" | "image" | "feImage"))
}

fn fontdb_style(slant: Slant) -> fontdb::Style {
    match slant {
        Slant::Upright => fontdb::Style::Normal,
        Slant::Italic => fontdb::Style::Italic,
        Slant::Oblique => fontdb::Style::Oblique,
    }
}

fn fontdb_stretch(width: u8) -> fontdb::Stretch {
    match width {
        1 => fontdb::Stretch::UltraCondensed,
        2 => fontdb::Stretch::ExtraCondensed,
        3 => fontdb::Stretch::Condensed,
        4 => fontdb::Stretch::SemiCondensed,
        6 => fontdb::Stretch::SemiExpanded,
        7 => fontdb::Stretch::Expanded,
        8 => fontdb::Stretch::ExtraExpanded,
        9 => fontdb::Stretch::UltraExpanded,
        _ => fontdb::Stretch::Normal,
    }
}

fn is_usable_face(data: &[u8], index: u32) -> bool {
    ttf_parser::Face::parse(data, index).ok().is_some_and(|face| face.units_per_em() != 0)
}

fn face_key_in_db(database: &fontdb::Database, id: fontdb::ID) -> Option<(usize, u32, String)> {
    let family = database.face(id)?.families.first()?.0.clone();
    let (ptr, index) = database.with_face_data(id, |bytes, index| (bytes.as_ptr() as usize, index))?;
    Some((ptr, index, family))
}

fn push_loaded_entry(entry: &CatalogEntry, data: &Arc<[u8]>, database: &mut Arc<fontdb::Database>) -> fontdb::ID {
    let target_ptr = data.as_ptr() as usize;
    let target_index = entry.face.index();
    let target_family = entry.family();
    for existing in database.faces() {
        if existing.index == target_index
            && existing.families.first().is_some_and(|(name, _)| name == target_family)
            && database.with_face_data(existing.id, |bytes, _| bytes.as_ptr() as usize) == Some(target_ptr)
        {
            return existing.id;
        }
    }
    let mut info = entry.info.clone();
    info.id = fontdb::ID::dummy();
    info.source = fontdb::Source::Binary(Arc::new(SharedBytes(Arc::clone(data))));
    Arc::make_mut(database).push_face_info(info)
}

/// Every generic family (`serif`, `sans-serif`, ...) the registry has no face under is routed to `default`.
fn route_unregistered_generics(database: &mut fontdb::Database, registry: &Registry, default: &str) {
    type Setter = fn(&mut fontdb::Database, String);
    let generics: [(fontdb::Family<'static>, Setter); 5] = [
        (fontdb::Family::Serif, fontdb::Database::set_serif_family::<String>),
        (fontdb::Family::SansSerif, fontdb::Database::set_sans_serif_family::<String>),
        (fontdb::Family::Cursive, fontdb::Database::set_cursive_family::<String>),
        (fontdb::Family::Fantasy, fontdb::Database::set_fantasy_family::<String>),
        (fontdb::Family::Monospace, fontdb::Database::set_monospace_family::<String>),
    ];
    for (family, set) in generics {
        if registry.family(database.family_name(&family)).is_none() {
            set(database, default.to_owned());
        }
    }
}

/// Font bytes shared with the registry, as the font database's binary source.
struct SharedBytes(Arc<[u8]>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// An SVG logo rasterised for a PDF page: the pixels, and the size the page places it at (its declared size at the default density).
pub struct Logo {
    pub image: Image,
    pub width: u32,
    pub height: u32,
    /// The density the raster was drawn at.
    pub density: u32,
}

/// The size of `bytes` at `density`: `sharp(bytes, { density }).metadata()` width and height.
pub fn metadata(fonts: &SvgFonts, bytes: &[u8], density: f64) -> Result<SvgMetadata, RasterError> {
    let document = Document::open(fonts, bytes, density)?;
    let (width, height) = document.pixel_size(density / DEFAULT_DENSITY)?;
    Ok(SvgMetadata { width, height, density })
}

/// `sharp(bytes, { density })` as pixels: the picture at its declared size scaled by `density / 72`.
pub fn rasterize(fonts: &SvgFonts, bytes: &[u8], density: f64) -> Result<Image, RasterError> {
    let document = Document::open(fonts, bytes, density)?;
    let (width, height) = document.pixel_size(density / DEFAULT_DENSITY)?;
    document.render(width, height)
}

/// `sharp(bytes, { density }).resize(width, height, { fit: 'fill' })`: the vector is re-rendered at the scale that makes the smaller size
/// ratio exact, and that render is resampled to exactly `width` x `height`.
pub fn rasterize_to(fonts: &SvgFonts, bytes: &[u8], density: f64, width: u32, height: u32) -> Result<Image, RasterError> {
    if width == 0 || height == 0 {
        return Err(RasterError::new("Expected positive integer for width and height"));
    }
    let document = Document::open(fonts, bytes, density)?;
    let factor = density / DEFAULT_DENSITY;
    let (natural_width, natural_height) = document.pixel_size(factor)?;
    let shrink = (f64::from(natural_width) / f64::from(width)).min(f64::from(natural_height) / f64::from(height));
    let (loaded_width, loaded_height) = document.pixel_size(factor / shrink)?;
    let loaded = document.render(loaded_width, loaded_height)?;
    if (loaded_width, loaded_height) == (width, height) { Ok(loaded) } else { Ok(resize_exact(&loaded, width, height, Kernel::Lanczos3)) }
}

/// `pdf-draw.mjs` `rasterizeSvg`: the declared size from the metadata at the default density, and the picture drawn at density
/// `round(72 * scale)` where the scale is 4 (never below 1) cut down so that neither side passes 4000 pixels.
pub fn rasterize_logo(fonts: &SvgFonts, bytes: &[u8]) -> Result<Logo, RasterError> {
    let declared = metadata(fonts, bytes, DEFAULT_DENSITY)?;
    let density = logo_density(declared.width, declared.height);
    let image = rasterize(fonts, bytes, f64::from(density))?;
    Ok(Logo { image, width: declared.width, height: declared.height, density })
}

fn logo_density(width: u32, height: u32) -> u32 {
    let scale = LOGO_SCALE.min(LOGO_MAX_PIXELS / f64::from(width)).min(LOGO_MAX_PIXELS / f64::from(height)).max(1.0);
    round_half_up(DEFAULT_DENSITY * scale) as u32
}

/// [`rasterize`] as a lane job.
pub async fn rasterize_on<L: LaneToken>(lane: L, fonts: SvgFonts, bytes: Vec<u8>, density: f64) -> Result<Image, RasterError> {
    crate::on_lane(lane, move || rasterize(&fonts, &bytes, density)).await?
}

/// [`rasterize_to`] as a lane job.
pub async fn rasterize_to_on<L: LaneToken>(lane: L, fonts: SvgFonts, bytes: Vec<u8>, density: f64, width: u32, height: u32) -> Result<Image, RasterError> {
    crate::on_lane(lane, move || rasterize_to(&fonts, &bytes, density, width, height)).await?
}

/// [`rasterize_logo`] as a lane job.
pub async fn rasterize_logo_on<L: LaneToken>(lane: L, fonts: SvgFonts, bytes: Vec<u8>) -> Result<Logo, RasterError> {
    crate::on_lane(lane, move || rasterize_logo(&fonts, &bytes)).await?
}

/// JavaScript's `Math.round`.
fn round_half_up(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn bad_dimensions() -> RasterError {
    RasterError::new(corrupt_header("svgload_buffer: bad dimensions"))
}

fn invalid_svg() -> RasterError {
    RasterError::new(corrupt_header("invalid SVG data"))
}

/// A side of a page stated without a viewBox.
#[derive(Clone, Copy, PartialEq, Debug)]
enum InkSide {
    Pixels(f64),
    /// A share of the raster's side (`50%` is 0.5).
    Share(f64),
}

impl InkSide {
    fn of(self, raster: u32) -> f64 {
        match self {
            Self::Pixels(pixels) => pixels,
            Self::Share(share) => share * f64::from(raster),
        }
    }
}

/// A parsed SVG, with the size of its page in pixels at the density it was opened at (before the `density / 72` scale).
struct Document {
    tree: usvg::Tree,
    width: f64,
    height: f64,
    /// The page has no size of its own (the raster is the size of its ink): the sides it does state, each a length in pixels or a share of the
    /// raster's own side. A side it does not state is the raster's own, so a page that states none is drawn at its own scale from the corner,
    /// whatever the density.
    ink: Option<(Option<InkSide>, Option<InkSide>)>,
    /// The root's viewBox is stated and has no area: nothing is drawn.
    blank: bool,
    /// The same picture parsed with the smooth image filter, when it has embedded raster images.
    smooth: Option<usvg::Tree>,
}

impl Document {
    /// Opens `bytes`. A picture with embedded raster images is parsed a second time with the smooth image filter: which of the two draws it is
    /// decided at the scale it is rendered at ([`Document::tree_for`]).
    fn open(fonts: &SvgFonts, bytes: &[u8], density: f64) -> Result<Self, RasterError> {
        let mut document = Self::open_with(fonts, bytes, density, usvg::ImageRendering::OptimizeSpeed)?;
        if has_raster_image(document.tree.root()) {
            document.smooth = Some(Self::open_with(fonts, bytes, density, usvg::ImageRendering::Smooth)?.tree);
        }
        Ok(document)
    }

    fn open_with(fonts: &SvgFonts, bytes: &[u8], density: f64, rendering: usvg::ImageRendering) -> Result<Self, RasterError> {
        if !(1.0..=100_000.0).contains(&density) {
            return Err(RasterError::new(format!("Expected number between 1 and 100000 for density but received {density} of type number")));
        }
        if bytes.is_empty() {
            return Err(RasterError::new(EMPTY_BUFFER));
        }
        if Format::sniff(bytes) != Some(Format::Svg) {
            return Err(RasterError::new(UNSUPPORTED_FORMAT));
        }
        // Gzip is inflated to the workspace's one bound (`mixdog_imaging::svg_limits`), not without end.
        let document_text = mixdog_imaging::svg_limits::document_text(bytes).map_err(|_| invalid_svg())?;
        let text: &str = &document_text;
        let options = options(fonts, density, rendering, None);
        let document = parse(text)?;
        let root = document.root_element();
        if root.tag_name().name() != "svg" {
            return Err(invalid_svg());
        }
        let blank = root.attribute("viewBox").is_some_and(|text| view_box_without_area(text));
        match extent(&root, density)? {
            Extent::Declared => {
                let tree = build(&document, &options)?;
                let size = tree.size();
                Ok(Self { width: f64::from(size.width()), height: f64::from(size.height()), tree, ink: None, blank, smooth: None })
            }
            Extent::Derived { width, height, rewrite } => {
                let tree = if rewrite {
                    let text = with_size(text, &root, width, height);
                    build(&parse(&text)?, &options)?
                } else {
                    build(&document, &options)?
                };
                Ok(Self { tree, width, height, ink: None, blank, smooth: None })
            }
            Extent::Ink { unusable, stated } => {
                // A side that is negative or a percentage is no size here and usvg refuses it: the page is the ink without it.
                let stripped;
                let tree = if unusable.is_empty() {
                    build(&document, &options)?
                } else {
                    stripped = without_attributes(text, &root, &unusable);
                    build(&parse(&stripped)?, &options)?
                };
                let ink = tree.root().abs_stroke_bounding_box();
                let (width, height) = (f64::from(ink.width()), f64::from(ink.height()));
                if width <= 0.0 || height <= 0.0 {
                    return Err(bad_dimensions());
                }
                Ok(Self { tree, width, height, ink: Some(stated), blank, smooth: None })
            }
        }
    }

    /// The raster size at `factor` times the page: rounded half up, checked as libvips checks it.
    fn pixel_size(&self, factor: f64) -> Result<(u32, u32), RasterError> {
        let (width, height) = (round_half_up(self.width * factor), round_half_up(self.height * factor));
        if width >= f64::from(i32::MAX) || height >= f64::from(i32::MAX) {
            return Err(RasterError::new(corrupt_header("svgload_buffer: zero-sized image")));
        }
        if width < 1.0 || height < 1.0 {
            return Err(bad_dimensions());
        }
        let (width, height) = (width as u32, height as u32);
        if u64::from(width) * u64::from(height) > DEFAULT_PIXEL_LIMIT {
            return Err(RasterError::new(PIXEL_LIMIT));
        }
        Ok((width, height))
    }

    /// The tree to draw at `scale`: the smooth-filtered one when an embedded image is drawn larger than its own pixels (the bilinear filter
    /// of cairo), else the one that keeps the pixels (an image placed at its own size is laid as it is, one drawn smaller is averaged).
    fn tree_for(&self, scale: f64) -> &usvg::Tree {
        match &self.smooth {
            Some(smooth) if magnifies_an_image(self.tree.root(), scale) => smooth,
            _ => &self.tree,
        }
    }

    /// The page drawn into `width` x `height` at the largest uniform scale that fits, centred; straight RGBA.
    fn render(&self, width: u32, height: u32) -> Result<Image, RasterError> {
        if self.blank {
            return Ok(Image::from_rgba(width, height, 4, vec![0; width as usize * height as usize * 4]));
        }
        let (scale, left, top) = if let Some((stated_width, stated_height)) = self.ink {
            let (page_width, page_height) =
                (stated_width.map_or(f64::from(width), |side| side.of(width)), stated_height.map_or(f64::from(height), |side| side.of(height)));
            let scale = (f64::from(width) / page_width).min(f64::from(height) / page_height);
            (scale, (f64::from(width) - page_width * scale) / 2.0, (f64::from(height) - page_height * scale) / 2.0)
        } else {
            let scale = (f64::from(width) / self.width).min(f64::from(height) / self.height);
            (scale, (f64::from(width) - self.width * scale) / 2.0, (f64::from(height) - self.height * scale) / 2.0)
        };
        // The rasterizer covers an edge in quarters of a pixel (four sub-scanlines of quarter-pixel runs), the SVG renderer sharp uses by
        // exact area. The picture is drawn `factor` times larger in each direction and each pixel is the mean of the `factor` x `factor`
        // block it stands for, which brings an edge within a few levels of exact coverage; a raster too large for that within
        // `SUPERSAMPLE_PIXELS` is drawn as it is.
        let factor = supersample_factor(width, height);
        let tree = self.tree_for(scale);
        let premultiplied = if needs_whole_tree(tree.root()) {
            whole_tree(tree, width, height, factor, scale, left, top)?
        } else {
            paint_shapes(tree, width as usize, height as usize, factor as usize, scale, left, top)?
        };
        // The straight colour is the premultiplied byte over the alpha, truncated: what libvips writes when it takes the rasterizer's
        // premultiplied pixels back to straight alpha.
        let data = premultiplied
            .iter()
            .flat_map(|pixel| {
                let alpha = u32::from(pixel[3]);
                let straight = |channel: u8| if alpha == 0 { 0 } else { (u32::from(channel) * 255 / alpha).min(255) as u8 };
                [straight(pixel[0]), straight(pixel[1]), straight(pixel[2]), pixel[3]]
            })
            .collect();
        Ok(Image::from_rgba(width, height, 4, data))
    }
}

/// Whether the tree has a unit shape-by-shape painting cannot lay on its own: a group blended with what is under it (its mode needs the
/// backdrop), or a pattern-painted shape without area (`resvg::render_node` has no box for it and would drop it).
fn needs_whole_tree(group: &usvg::Group) -> bool {
    group.children().iter().any(|node| match node {
        usvg::Node::Group(inner) => inner.blend_mode() != usvg::BlendMode::Normal || (!inner.should_isolate() && needs_whole_tree(inner)),
        usvg::Node::Path(path) => {
            let pattern = |paint: &usvg::Paint| matches!(paint, usvg::Paint::Pattern(_));
            node.abs_layer_bounding_box().is_none()
                && (path.fill().is_some_and(|fill| pattern(fill.paint())) || path.stroke().is_some_and(|stroke| pattern(stroke.paint())))
        }
        _ => false,
    })
}

/// The premultiplied pixels of the whole tree drawn at once, `factor` times larger and averaged.
fn whole_tree(tree: &usvg::Tree, width: u32, height: u32, factor: u32, scale: f64, left: f64, top: f64) -> Result<Vec<[u8; 4]>, RasterError> {
    let (big_width, big_height) = (width * factor, height * factor);
    let mut pixmap = tiny_skia::Pixmap::new(big_width, big_height).ok_or_else(|| RasterError::new("cannot allocate the SVG raster"))?;
    let k = f64::from(factor);
    let transform = tiny_skia::Transform::from_row((scale * k) as f32, 0.0, 0.0, (scale * k) as f32, (left * k) as f32, (top * k) as f32);
    resvg::render(tree, transform, &mut pixmap.as_mut());
    Ok(mean_of_blocks(pixmap.pixels(), width as usize, height as usize, factor as usize))
}

/// Whether the tree has a raster image (not an SVG one) anywhere.
fn has_raster_image(group: &usvg::Group) -> bool {
    group.children().iter().any(|node| match node {
        usvg::Node::Group(inner) => has_raster_image(inner),
        usvg::Node::Image(image) => !matches!(image.kind(), usvg::ImageKind::SVG(_)),
        _ => false,
    })
}

/// Whether a raster image of the tree is drawn larger than its own pixels at `scale`.
fn magnifies_an_image(group: &usvg::Group, scale: f64) -> bool {
    group.children().iter().any(|node| match node {
        usvg::Node::Group(inner) => magnifies_an_image(inner, scale),
        usvg::Node::Image(image) => {
            let ts = image.abs_transform();
            f64::from(ts.sx).hypot(f64::from(ts.ky)) * scale > 1.0 + 1e-6
        }
        _ => false,
    })
}

/// The units the rasterizer paints one at a time: a shape, an image, a text or a group that is drawn as a whole (opacity, clip, mask, filter),
/// each with the absolute transform of the group it lies in. Plain groups are looked through.
fn paint_units<'a>(group: &'a usvg::Group, out: &mut Vec<(&'a usvg::Node, tiny_skia::Transform)>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(inner) if !inner.should_isolate() => paint_units(inner, out),
            _ => out.push((node, group.abs_transform())),
        }
    }
}

/// The premultiplied pixels of the tree at `width` x `height`, drawn the way cairo draws it: every shape is covered by its own anti-aliased
/// coverage and laid over what is there (so two shapes with one edge leave a pixel less covered than a union would), while the coverage of
/// each shape is taken from a raster `factor` times larger and averaged, which is exact to within a few levels.
fn paint_shapes(tree: &usvg::Tree, width: usize, height: usize, factor: usize, scale: f64, left: f64, top: f64) -> Result<Vec<[u8; 4]>, RasterError> {
    let k = factor as f64;
    let mut units = Vec::new();
    paint_units(tree.root(), &mut units);
    let mut out = vec![[0u8; 4]; width * height];
    for (node, parent) in units {
        let Some((x0, y0, region_width, region_height)) = unit_region(node, scale, left, top, width, height) else { continue };
        if let usvg::Node::Path(path) = node {
            let base = tiny_skia::Transform::from_row(scale as f32, 0.0, 0.0, scale as f32, left as f32, top as f32).pre_concat(parent);
            if cairo_path(path, base, &mut out, width, (x0, y0, region_width, region_height)) {
                continue;
            }
        }
        let mut pixmap = tiny_skia::Pixmap::new((region_width * factor) as u32, (region_height * factor) as u32)
            .ok_or_else(|| RasterError::new("cannot allocate the SVG raster"))?;
        let base =
            tiny_skia::Transform::from_row((scale * k) as f32, 0.0, 0.0, (scale * k) as f32, ((left - x0 as f64) * k) as f32, ((top - y0 as f64) * k) as f32)
                .pre_concat(parent);
        let layer = node.abs_layer_bounding_box();
        // The tolerance cairo flattens a curve at, 0.1 of a device pixel, in the units the path is written in.
        let device = f64::from(parent.sx).hypot(f64::from(parent.ky)) * scale;
        let drawn = match node {
            usvg::Node::Path(path) if device > 0.0 => draw_path(path, base, &mut pixmap, (0.1 / device) as f32),
            _ => false,
        };
        if !drawn {
            let Some(bbox) = layer else { continue };
            // `resvg::render_node` puts the node layer box at the corner: the translation by the box undoes that.
            if resvg::render_node(node, base.pre_translate(bbox.x(), bbox.y()), &mut pixmap.as_mut()).is_none() {
                continue;
            }
        }
        let layer = mean_of_blocks(pixmap.pixels(), region_width, region_height, factor);
        lay_over(&mut out, width, (x0, y0, region_width, region_height), &layer);
    }
    Ok(out)
}

/// The pixel box (left, top, width, height) a paint unit can touch at `scale`, widened by two for the edge pixels and cut to the raster;
/// `None` when it is outside.
fn unit_region(node: &usvg::Node, scale: f64, left: f64, top: f64, width: usize, height: usize) -> Option<(usize, usize, usize, usize)> {
    let layer = node.abs_layer_bounding_box();
    let stroke = match node {
        // The box usvg keeps for an image is moved a second time by the placement of the image: the box is the image rectangle at its
        // absolute transform.
        usvg::Node::Image(image) => {
            image.size().to_rect(0.0, 0.0).and_then(|rect| rect.transform(image.abs_transform())).unwrap_or_else(|| node.abs_stroke_bounding_box())
        }
        _ => node.abs_stroke_bounding_box(),
    };
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (f64::from(stroke.left()), f64::from(stroke.top()), f64::from(stroke.right()), f64::from(stroke.bottom()));
    if let (Some(bbox), false) = (layer, matches!(node, usvg::Node::Image(_))) {
        (min_x, min_y) = (min_x.min(f64::from(bbox.left())), min_y.min(f64::from(bbox.top())));
        (max_x, max_y) = (max_x.max(f64::from(bbox.right())), max_y.max(f64::from(bbox.bottom())));
    }
    let x0 = ((min_x * scale + left).floor() as i64 - 2).max(0);
    let y0 = ((min_y * scale + top).floor() as i64 - 2).max(0);
    let x1 = ((max_x * scale + left).ceil() as i64 + 2).min(width as i64);
    let y1 = ((max_y * scale + top).ceil() as i64 + 2).min(height as i64);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize))
}

/// Lays the premultiplied pixels of `layer` (the size of `region`) over `out`, source-over.
fn lay_over(out: &mut [[u8; 4]], width: usize, region: (usize, usize, usize, usize), layer: &[[u8; 4]]) {
    let (x0, y0, region_width, region_height) = region;
    for row in 0..region_height {
        let target = (y0 + row) * width + x0;
        for (column, source) in layer[row * region_width..(row + 1) * region_width].iter().enumerate() {
            if source[3] == 0 {
                continue;
            }
            let below = &mut out[target + column];
            let keep = 255 - u32::from(source[3]);
            for channel in 0..4 {
                let product = u32::from(below[channel]) * keep + 128;
                below[channel] = (u32::from(source[channel]) + ((product + (product >> 8)) >> 8)).min(255) as u8;
            }
        }
    }
}

/// The paint of a fill or a stroke: a colour or a gradient (a pattern is `None`: it is drawn by `resvg` itself).
fn paint_of(paint: &usvg::Paint, opacity: usvg::Opacity, anti_alias: bool) -> Option<tiny_skia::Paint<'static>> {
    let stops_of = |gradient: &usvg::BaseGradient| -> (Vec<tiny_skia::GradientStop>, tiny_skia::SpreadMode) {
        let mode = match gradient.spread_method() {
            usvg::SpreadMethod::Pad => tiny_skia::SpreadMode::Pad,
            usvg::SpreadMethod::Reflect => tiny_skia::SpreadMode::Reflect,
            usvg::SpreadMethod::Repeat => tiny_skia::SpreadMode::Repeat,
        };
        let stops = gradient
            .stops()
            .iter()
            .map(|stop| {
                let alpha = stop.opacity() * opacity;
                tiny_skia::GradientStop::new(
                    stop.offset().get(),
                    tiny_skia::Color::from_rgba8(stop.color().red, stop.color().green, stop.color().blue, alpha.to_u8()),
                )
            })
            .collect();
        (stops, mode)
    };
    let mut made = tiny_skia::Paint::default();
    match paint {
        usvg::Paint::Color(c) => made.set_color_rgba8(c.red, c.green, c.blue, opacity.to_u8()),
        usvg::Paint::LinearGradient(gradient) => {
            let (stops, mode) = stops_of(gradient);
            made.shader = tiny_skia::LinearGradient::new(
                (gradient.x1(), gradient.y1()).into(),
                (gradient.x2(), gradient.y2()).into(),
                stops,
                mode,
                gradient.transform(),
            )?;
        }
        usvg::Paint::RadialGradient(gradient) => {
            let (stops, mode) = stops_of(gradient);
            made.shader = tiny_skia::RadialGradient::new(
                (gradient.fx(), gradient.fy()).into(),
                (gradient.cx(), gradient.cy()).into(),
                gradient.r().get(),
                stops,
                mode,
                gradient.transform(),
            )?;
        }
        usvg::Paint::Pattern(_) => return None,
    }
    made.anti_alias = anti_alias;
    Some(made)
}

/// The path as cairo walks it: every curve is cut into straight lines until none of its control points is more than `tolerance` (0.1 of a
/// device pixel in cairo) from the chord, so a curve smaller than a few pixels is drawn as the coarse polygon cairo draws.
fn flatten(path: &tiny_skia::Path, tolerance: f32) -> Option<tiny_skia::Path> {
    fn error_squared(a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)) -> f32 {
        let (mut bx, mut by, mut cx, mut cy) = (b.0 - a.0, b.1 - a.1, c.0 - a.0, c.1 - a.1);
        if a != d {
            let (dx, dy) = (d.0 - a.0, d.1 - a.1);
            let v = dx * dx + dy * dy;
            let along = |x: &mut f32, y: &mut f32| {
                let u = *x * dx + *y * dy;
                if u >= v {
                    *x -= dx;
                    *y -= dy;
                } else if u > 0.0 {
                    *x -= u / v * dx;
                    *y -= u / v * dy;
                }
            };
            along(&mut bx, &mut by);
            along(&mut cx, &mut cy);
        }
        (bx * bx + by * by).max(cx * cx + cy * cy)
    }
    fn cubic(out: &mut tiny_skia::PathBuilder, p: [(f32, f32); 4], tolerance_squared: f32, depth: u32) {
        if depth >= 16 || error_squared(p[0], p[1], p[2], p[3]) < tolerance_squared {
            out.line_to(p[3].0, p[3].1);
            return;
        }
        let mid = |u: (f32, f32), v: (f32, f32)| ((u.0 + v.0) / 2.0, (u.1 + v.1) / 2.0);
        let (ab, bc, cd) = (mid(p[0], p[1]), mid(p[1], p[2]), mid(p[2], p[3]));
        let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
        let middle = mid(abc, bcd);
        cubic(out, [p[0], ab, abc, middle], tolerance_squared, depth + 1);
        cubic(out, [middle, bcd, cd, p[3]], tolerance_squared, depth + 1);
    }
    let tolerance_squared = tolerance * tolerance;
    let mut out = tiny_skia::PathBuilder::new();
    let mut at = (0.0f32, 0.0f32);
    for segment in path.segments() {
        match segment {
            tiny_skia::PathSegment::MoveTo(p) => {
                out.move_to(p.x, p.y);
                at = (p.x, p.y);
            }
            tiny_skia::PathSegment::LineTo(p) => {
                out.line_to(p.x, p.y);
                at = (p.x, p.y);
            }
            tiny_skia::PathSegment::QuadTo(c, p) => {
                // The quadratic as the cubic with the same curve.
                let c1 = (at.0 + 2.0 / 3.0 * (c.x - at.0), at.1 + 2.0 / 3.0 * (c.y - at.1));
                let c2 = (p.x + 2.0 / 3.0 * (c.x - p.x), p.y + 2.0 / 3.0 * (c.y - p.y));
                cubic(&mut out, [at, c1, c2, (p.x, p.y)], tolerance_squared, 0);
                at = (p.x, p.y);
            }
            tiny_skia::PathSegment::CubicTo(c1, c2, p) => {
                cubic(&mut out, [at, (c1.x, c1.y), (c2.x, c2.y), (p.x, p.y)], tolerance_squared, 0);
                at = (p.x, p.y);
            }
            tiny_skia::PathSegment::Close => out.close(),
        }
    }
    out.finish()
}

/// A shape laid the way cairo lays it: its curves flattened at `tolerance` (in the units of its own coordinates), then filled and stroked with a
/// colour or a gradient. `false` for a shape `resvg` has to draw (a pattern paint).
fn draw_path(path: &usvg::Path, transform: tiny_skia::Transform, pixmap: &mut tiny_skia::Pixmap, tolerance: f32) -> bool {
    let anti_alias = path.rendering_mode().use_shape_antialiasing();
    let fill = match path.fill() {
        Some(fill) => match paint_of(fill.paint(), fill.opacity(), anti_alias) {
            Some(paint) => Some((fill, paint)),
            None => return false,
        },
        None => None,
    };
    let stroke = match path.stroke() {
        Some(stroke) => match paint_of(stroke.paint(), stroke.opacity(), anti_alias) {
            Some(paint) => Some((stroke, paint)),
            None => return false,
        },
        None => None,
    };
    if !path.is_visible() {
        return true;
    }
    let Some(flat) = flatten(path.data(), tolerance) else { return true };
    let fill_it = |pixmap: &mut tiny_skia::Pixmap| {
        if let Some((fill, paint)) = &fill {
            let bounds = path.data().bounds();
            if bounds.width() != 0.0 && bounds.height() != 0.0 {
                let rule = match fill.rule() {
                    usvg::FillRule::NonZero => tiny_skia::FillRule::Winding,
                    usvg::FillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
                };
                pixmap.fill_path(&flat, paint, rule, transform, None);
            }
        }
    };
    let stroke_it = |pixmap: &mut tiny_skia::Pixmap| {
        if let Some((stroke, paint)) = &stroke {
            pixmap.stroke_path(&flat, paint, &stroke.to_tiny_skia(), transform, None);
        }
    };
    if path.paint_order() == usvg::PaintOrder::FillAndStroke {
        fill_it(pixmap);
        stroke_it(pixmap);
    } else {
        stroke_it(pixmap);
        fill_it(pixmap);
    }
    true
}

/// The tolerance (device pixels) cairo flattens a curve at.
const CAIRO_TOLERANCE: f32 = 0.1;
/// The scan converter of cairo's image backend (`cairo-tor-scan-converter.c`): 256 sub-samples across a pixel and 15 sub-rows down it.
const GRID_X: i64 = 256;
const GRID_Y: i64 = 15;

/// A polygon edge in cairo's grid: `x` in 1/256 of a pixel, `y` in 1/15 of a pixel (rounded as `INPUT_TO_GRID_Y` does), top to bottom.
struct GridEdge {
    x: i64,
    y: i64,
    dx: i64,
    bottom: i64,
    direction: i32,
    fixed_y: i64,
    fixed_dy: i64,
}

/// The path as cairo's path holds it: every point rounded to 24.8 fixed point, every curve cut into lines by `_cairo_spline_decompose` (the
/// same halving, in fixed point, until no control point is more than 0.1 pixel from the chord) and every sub-path a list of points that
/// closes by itself.
fn fixed_polygon(path: &tiny_skia::Path) -> Vec<Vec<(i64, i64)>> {
    type Point = (i64, i64);
    let fixed = |value: f32| (f64::from(value) * 256.0).round_ties_even() as i64;
    fn half(a: Point, b: Point) -> Point {
        (a.0 + ((b.0 - a.0) >> 1), a.1 + ((b.1 - a.1) >> 1))
    }
    // `_cairo_spline_error_squared`, in pixels.
    fn error_squared(a: Point, b: Point, c: Point, d: Point) -> f64 {
        let to_pixels = |v: i64| v as f64 / 256.0;
        let (mut bx, mut by) = (to_pixels(b.0 - a.0), to_pixels(b.1 - a.1));
        let (mut cx, mut cy) = (to_pixels(c.0 - a.0), to_pixels(c.1 - a.1));
        if a != d {
            let (dx, dy) = (to_pixels(d.0 - a.0), to_pixels(d.1 - a.1));
            let v = dx * dx + dy * dy;
            let along = |x: &mut f64, y: &mut f64| {
                let u = *x * dx + *y * dy;
                if u <= 0.0 {
                } else if v <= u {
                    *x -= dx;
                    *y -= dy;
                } else {
                    let w = u / v;
                    *x -= w * dx;
                    *y -= w * dy;
                }
            };
            along(&mut bx, &mut by);
            along(&mut cx, &mut cy);
        }
        (bx * bx + by * by).max(cx * cx + cy * cy)
    }
    fn decompose(out: &mut Vec<Point>, p: [Point; 4], tolerance_squared: f64, depth: u32) {
        if depth >= 24 || error_squared(p[0], p[1], p[2], p[3]) < tolerance_squared {
            out.push(p[3]);
            return;
        }
        let (ab, bc, cd) = (half(p[0], p[1]), half(p[1], p[2]), half(p[2], p[3]));
        let (abc, bcd) = (half(ab, bc), half(bc, cd));
        let middle = half(abc, bcd);
        decompose(out, [p[0], ab, abc, middle], tolerance_squared, depth + 1);
        decompose(out, [middle, bcd, cd, p[3]], tolerance_squared, depth + 1);
    }
    let tolerance_squared = f64::from(CAIRO_TOLERANCE) * f64::from(CAIRO_TOLERANCE);
    let mut subpaths: Vec<Vec<Point>> = Vec::new();
    let mut current: Vec<Point> = Vec::new();
    let mut at: Point = (0, 0);
    for segment in path.segments() {
        match segment {
            tiny_skia::PathSegment::MoveTo(p) => {
                if current.len() > 1 {
                    subpaths.push(std::mem::take(&mut current));
                }
                current.clear();
                at = (fixed(p.x), fixed(p.y));
                current.push(at);
            }
            tiny_skia::PathSegment::LineTo(p) => {
                at = (fixed(p.x), fixed(p.y));
                current.push(at);
            }
            tiny_skia::PathSegment::QuadTo(c, p) => {
                let (q, end) = ((fixed(c.x), fixed(c.y)), (fixed(p.x), fixed(p.y)));
                // The quadratic as the cubic with the same curve.
                let third = |from: i64, control: i64| from + (2 * (control - from) + 1).div_euclid(3);
                let b = (third(at.0, q.0), third(at.1, q.1));
                let c2 = (third(end.0, q.0), third(end.1, q.1));
                decompose(&mut current, [at, b, c2, end], tolerance_squared, 0);
                at = end;
            }
            tiny_skia::PathSegment::CubicTo(c1, c2, p) => {
                let end = (fixed(p.x), fixed(p.y));
                decompose(&mut current, [at, (fixed(c1.x), fixed(c1.y)), (fixed(c2.x), fixed(c2.y)), end], tolerance_squared, 0);
                at = end;
            }
            tiny_skia::PathSegment::Close => {
                if current.len() > 1 {
                    let first = current[0];
                    subpaths.push(std::mem::take(&mut current));
                    at = first;
                    current = vec![first];
                }
            }
        }
    }
    if current.len() > 1 {
        subpaths.push(current);
    }
    subpaths
}

/// The edges of a flattened device-space path as cairo's polygon holds them: every sub-path closed, horizontal edges dropped, and each edge's
/// rows taken on the 1/15 grid (an edge that spans no row is dropped).
fn grid_edges(polygon: &[Vec<(i64, i64)>]) -> Vec<GridEdge> {
    let grid_y = |fixed_y: i64| (fixed_y * GRID_Y + 128) >> 8;
    let mut edges = Vec::new();
    let mut add = |from: (i64, i64), to: (i64, i64)| {
        if from.1 == to.1 {
            return;
        }
        let (top, bottom, direction) = if from.1 < to.1 { (from, to, 1) } else { (to, from, -1) };
        let (top_y, bottom_y) = (grid_y(top.1), grid_y(bottom.1));
        if top_y >= bottom_y {
            return;
        }
        edges.push(GridEdge { x: top.0, y: top_y, dx: bottom.0 - top.0, bottom: bottom_y, direction, fixed_y: top.1, fixed_dy: bottom.1 - top.1 });
    };
    for points in polygon {
        for pair in points.windows(2) {
            add(pair[0], pair[1]);
        }
        add(points[points.len() - 1], points[0]);
    }
    edges
}

/// The vertical edges of a polygon as (x, top y, bottom y, direction) in fixed point, horizontal edges dropped; `None` when an edge is neither.
fn vertical_edges(polygon: &[Vec<(i64, i64)>]) -> Option<Vec<(i64, i64, i64, i32)>> {
    let mut verticals = Vec::new();
    let mut add = |from: (i64, i64), to: (i64, i64)| -> bool {
        if from.1 == to.1 {
            return true;
        }
        if from.0 != to.0 {
            return false;
        }
        verticals.push(if from.1 < to.1 { (from.0, from.1, to.1, 1) } else { (from.0, to.1, from.1, -1) });
        true
    };
    for points in polygon {
        for pair in points.windows(2) {
            if !add(pair[0], pair[1]) {
                return None;
            }
        }
        if !add(points[points.len() - 1], points[0]) {
            return None;
        }
    }
    Some(verticals)
}

/// Calls `span` with the start and end of every run the fill rule holds inside, over `crossings` (x, winding direction) sorted by x.
fn for_each_span(crossings: &[(i64, i32)], even_odd: bool, mut span: impl FnMut(i64, i64)) {
    let inside = |winding: i32| if even_odd { winding & 1 != 0 } else { winding != 0 };
    let mut winding = 0i32;
    let mut start = 0i64;
    for &(x, direction) in crossings {
        let was_inside = inside(winding);
        winding += direction;
        match (was_inside, inside(winding)) {
            (false, true) => start = x,
            (true, false) => span(start, x),
            _ => {}
        }
    }
}

/// A rectilinear polygon (every edge vertical or horizontal in 24.8 fixed point) as cairo fills it: `_cairo_path_fixed_fill_rectilinear_to_boxes`
/// turns it into boxes and the rectangular scan converter covers a pixel by the product of the box's fractions of it, in 256ths
/// (`coverage = x * y >> 8`, and 256 is written as 255). The coverage of the union is taken slab by slab between the edges' y values.
/// `None` when an edge is neither vertical nor horizontal.
fn rectilinear_coverage(polygon: &[Vec<(i64, i64)>], even_odd: bool, left: usize, top: usize, width: usize, height: usize) -> Option<Vec<u8>> {
    let verticals = vertical_edges(polygon)?;
    let mut mask = vec![0u8; width * height];
    let mut area = vec![0i64; width];
    let mut breaks: Vec<i64> = Vec::new();
    let mut crossings: Vec<(i64, i32)> = Vec::new();
    for row in 0..height {
        let row_top = (top + row) as i64 * 256;
        let row_bottom = row_top + 256;
        breaks.clear();
        breaks.push(row_top);
        breaks.push(row_bottom);
        for &(_, y0, y1, _) in &verticals {
            for y in [y0, y1] {
                if y > row_top && y < row_bottom {
                    breaks.push(y);
                }
            }
        }
        breaks.sort_unstable();
        breaks.dedup();
        area.iter_mut().for_each(|v| *v = 0);
        let mut touched = false;
        for slab in breaks.windows(2) {
            let (ya, yb) = (slab[0], slab[1]);
            crossings.clear();
            for &(x, y0, y1, direction) in &verticals {
                if y0 <= ya && yb <= y1 {
                    crossings.push((x - left as i64 * 256, direction));
                }
            }
            crossings.sort_by_key(|c| c.0);
            for_each_span(&crossings, even_odd, |start, end| {
                let (a, b) = (start.clamp(0, width as i64 * 256), end.clamp(0, width as i64 * 256));
                let mut at = a;
                while at < b {
                    let column = (at / 256) as usize;
                    let next = ((at / 256 + 1) * 256).min(b);
                    area[column] += (next - at) * (yb - ya);
                    touched = true;
                    at = next;
                }
            });
        }
        if !touched {
            continue;
        }
        for column in 0..width {
            let coverage = (area[column] >> 8).min(256);
            mask[row * width + column] = (coverage - (coverage >> 8)) as u8;
        }
    }
    Some(mask)
}

/// The coverage (0 to 255) of `edges` over the `width` x `height` pixels at (`left`, `top`) as cairo's scan converter gives it: 15 sub-rows
/// per pixel, each row's spans cut at the edges' x on the 1/256 grid by the fill rule, the covered length of a pixel summed over the rows
/// and expanded to 8 bits (`GRID_AREA_TO_ALPHA`).
fn cairo_coverage(edges: &[GridEdge], even_odd: bool, left: usize, top: usize, width: usize, height: usize) -> Vec<u8> {
    let mut mask = vec![0u8; width * height];
    let area = GRID_X * GRID_Y;
    let right = width as i64 * GRID_X;
    let mut sums = vec![0i64; width + 1];
    let mut steps = vec![0i64; width + 2];
    let mut crossings: Vec<(i64, i32)> = Vec::new();
    for row in 0..height {
        sums.iter_mut().for_each(|v| *v = 0);
        steps.iter_mut().for_each(|v| *v = 0);
        let mut touched = false;
        for sub in 0..GRID_Y {
            let y = (top + row) as i64 * GRID_Y + sub;
            crossings.clear();
            for edge in edges {
                if edge.y <= y && y < edge.bottom {
                    let x = edge.x + (((2 * y + 1) * 128 - GRID_Y * edge.fixed_y) * edge.dx).div_euclid(GRID_Y * edge.fixed_dy);
                    crossings.push((x - left as i64 * GRID_X, edge.direction));
                }
            }
            if crossings.is_empty() {
                continue;
            }
            crossings.sort_by_key(|c| c.0);
            for_each_span(&crossings, even_odd, |start, end| {
                let (a, b) = (start.clamp(0, right), end.clamp(0, right));
                if b > a {
                    touched = true;
                    let (ia, ib) = ((a / GRID_X) as usize, (b / GRID_X) as usize);
                    if ia == ib {
                        sums[ia] += b - a;
                    } else {
                        sums[ia] += GRID_X - (a % GRID_X);
                        sums[ib] += b % GRID_X;
                        steps[ia + 1] += GRID_X;
                        steps[ib] -= GRID_X;
                    }
                }
            });
        }
        if !touched {
            continue;
        }
        let mut run = 0i64;
        for column in 0..width {
            run += steps[column];
            let total = sums[column] + run;
            mask[row * width + column] = ((total * 255 + area / 2) / area).min(255) as u8;
        }
    }
    mask
}

/// pixman's `MUL_UN8`.
fn mul_un8(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// Lays one anti-aliased coverage mask of a paint over the picture the way pixman composites a solid or gradient source through an a8 mask.
fn lay(out: &mut [[u8; 4]], width: usize, region: (usize, usize, usize, usize), mask: &[u8], source: &dyn Fn(usize, usize) -> [u8; 4]) {
    let (left, top, region_width, region_height) = region;
    for row in 0..region_height {
        for column in 0..region_width {
            let cover = u32::from(mask[row * region_width + column]);
            if cover == 0 {
                continue;
            }
            let src = source(column, row);
            let below = &mut out[(top + row) * width + left + column];
            let covered_alpha = mul_un8(u32::from(src[3]), cover);
            for channel in 0..4 {
                below[channel] = (mul_un8(u32::from(src[channel]), cover) + mul_un8(u32::from(below[channel]), 255 - covered_alpha)).min(255) as u8;
            }
        }
    }
}

type Source = Box<dyn Fn(usize, usize) -> [u8; 4]>;

fn solid_color(paint: &usvg::Paint, opacity: usvg::Opacity) -> Option<(usvg::Color, f32)> {
    match paint {
        usvg::Paint::Color(c) => Some((*c, opacity.get())),
        _ => None,
    }
}

/// The source of a paint at the pixel (column, row) of a region: a solid colour or the shader at the pixel centre.
fn paint_source(
    paint: &tiny_skia::Paint<'static>,
    color: Option<(usvg::Color, f32)>,
    region_size: (usize, usize),
    user_region: tiny_skia::Rect,
    local: tiny_skia::Transform,
) -> Option<Source> {
    if let Some((c, opacity)) = color {
        let alpha16 = (f64::from(opacity) * 65535.0).round() as u32;
        let premultiplied = |channel: u8| ((((f64::from(channel) / 255.0) * f64::from(opacity) * 65535.0).round() as u32) >> 8) as u8;
        let solid = [premultiplied(c.red), premultiplied(c.green), premultiplied(c.blue), (alpha16 >> 8) as u8];
        return Some(Box::new(move |_, _| solid));
    }
    let mut pixmap = tiny_skia::Pixmap::new(region_size.0 as u32, region_size.1 as u32)?;
    pixmap.fill_rect(user_region, paint, local, None);
    Some(Box::new(move |column, row| {
        let pixel = pixmap.pixel(column as u32, row as u32).expect("inside");
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
    }))
}

/// A fill or a stroke of a path drawn as cairo draws it: the path in device space flattened at 0.1 pixel, scan-converted on cairo's grid and
/// composited over `out`. `false` when the shape is not drawn here (a pattern paint, an aliased shape, a transform that cannot be inverted):
/// nothing has been drawn then.
fn cairo_path(path: &usvg::Path, transform: tiny_skia::Transform, out: &mut [[u8; 4]], width: usize, region: (usize, usize, usize, usize)) -> bool {
    if !path.rendering_mode().use_shape_antialiasing() {
        return false;
    }
    let fill = path.fill().map(|fill| (fill, paint_of(fill.paint(), fill.opacity(), true)));
    let stroke = path.stroke().map(|stroke| (stroke, paint_of(stroke.paint(), stroke.opacity(), true)));
    if fill.as_ref().is_some_and(|(_, paint)| paint.is_none()) || stroke.as_ref().is_some_and(|(_, paint)| paint.is_none()) {
        return false;
    }
    if !path.is_visible() {
        return true;
    }
    let (left, top, region_width, region_height) = region;
    let local = transform.post_translate(-(left as f32), -(top as f32));
    let Some(inverse) = local.invert() else { return false };
    let Some(device_region) = tiny_skia::Rect::from_xywh(0.0, 0.0, region_width as f32, region_height as f32) else { return false };
    let Some(user_region) = device_region.transform(inverse) else { return false };
    let device_scale = f64::from(transform.sx).hypot(f64::from(transform.ky)).max(f64::from(transform.kx).hypot(f64::from(transform.sy)));

    let source_of =
        |paint: &tiny_skia::Paint<'static>, color: Option<(usvg::Color, f32)>| paint_source(paint, color, (region_width, region_height), user_region, local);

    let fill_it = |out: &mut [[u8; 4]]| {
        let Some((fill, Some(paint))) = &fill else { return };
        let bounds = path.data().bounds();
        if bounds.width() == 0.0 || bounds.height() == 0.0 {
            return;
        }
        let Some(device) = path.data().clone().transform(transform) else { return };
        let polygon = fixed_polygon(&device);
        let even_odd = fill.rule() == usvg::FillRule::EvenOdd;
        let mask = rectilinear_coverage(&polygon, even_odd, left, top, region_width, region_height)
            .unwrap_or_else(|| cairo_coverage(&grid_edges(&polygon), even_odd, left, top, region_width, region_height));
        if let Some(source) = source_of(paint, solid_color(fill.paint(), fill.opacity())) {
            lay(out, width, region, &mask, &*source);
        }
    };
    let stroke_it = |out: &mut [[u8; 4]]| {
        let Some((stroke, Some(paint))) = &stroke else { return };
        let styled = stroke.to_tiny_skia();
        let resolution = device_scale.max(f64::EPSILON) as f32;
        // Cairo's compositor drops a one-vertex transformed pen before stroking.
        // Thin strokes which survive that test still participate in scan conversion.
        if cairo_pen::stroke_is_empty(f64::from(styled.width), [transform.sx, transform.ky, transform.kx, transform.sy].map(f64::from)) {
            return;
        }
        // The stroker is given the curve already cut into lines (at 0.1 pixel), dashed, and offsets those.
        let Some(centre) = flatten(path.data(), CAIRO_TOLERANCE / resolution) else { return };
        let dashed;
        let basis = match &styled.dash {
            Some(dash) => match centre.dash(dash, resolution) {
                Some(done) => {
                    dashed = done;
                    &dashed
                }
                None => return,
            },
            None => &centre,
        };
        let Some(outline) = basis.stroke(&styled, resolution) else { return };
        let Some(device) = outline.transform(transform) else { return };
        let polygon = fixed_polygon(&device);
        let mask = cairo_coverage(&grid_edges(&polygon), false, left, top, region_width, region_height);
        if let Some(source) = source_of(paint, solid_color(stroke.paint(), stroke.opacity())) {
            lay(out, width, region, &mask, &*source);
        }
    };
    if path.paint_order() == usvg::PaintOrder::FillAndStroke {
        fill_it(out);
        stroke_it(out);
    } else {
        stroke_it(out);
        fill_it(out);
    }
    true
}

/// The pixels a supersampled raster may have, and the most it is drawn larger by.
const SUPERSAMPLE_PIXELS: u64 = 4_000_000;
const SUPERSAMPLE_MAX: u32 = 8;

/// How many times larger in each direction a raster of `width` x `height` is drawn before it is averaged down (1 when it is too large).
fn supersample_factor(width: u32, height: u32) -> u32 {
    let pixels = u64::from(width) * u64::from(height);
    let mut factor = SUPERSAMPLE_MAX;
    while factor > 1 && pixels * u64::from(factor) * u64::from(factor) > SUPERSAMPLE_PIXELS {
        factor -= 1;
    }
    factor
}

/// The premultiplied pixels of a raster `factor` times larger than `width` x `height`, each the rounded mean of its block.
fn mean_of_blocks(big: &[tiny_skia::PremultipliedColorU8], width: usize, height: usize, factor: usize) -> Vec<[u8; 4]> {
    let big_width = width * factor;
    let area = (factor * factor) as u32;
    let mut out = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 4];
            for row in 0..factor {
                let start = (y * factor + row) * big_width + x * factor;
                for pixel in &big[start..start + factor] {
                    sum[0] += u32::from(pixel.red());
                    sum[1] += u32::from(pixel.green());
                    sum[2] += u32::from(pixel.blue());
                    sum[3] += u32::from(pixel.alpha());
                }
            }
            out.push(sum.map(|total| ((total + area / 2) / area) as u8));
        }
    }
    out
}

fn options(fonts: &SvgFonts, density: f64, rendering: usvg::ImageRendering, prepare: Option<Arc<PrepareState>>) -> usvg::Options<'static> {
    let select_catalog = Arc::clone(&fonts.catalog);
    let fallback_catalog = Arc::clone(&fonts.catalog);
    let select_state = prepare.clone();
    let mut options = usvg::Options {
        dpi: density as f32,
        image_rendering: rendering,
        fontdb: Arc::clone(&fonts.empty_db),
        font_resolver: usvg::FontResolver {
            select_font: Box::new(move |font, database| select_catalog.select_font(font, database, select_state.as_deref())),
            select_fallback: Box::new(move |character, exclude, database| fallback_catalog.select_fallback(character, exclude, database, prepare.as_deref())),
        },
        // A buffer has no base URL: relative links are not followed; `data:` images are.
        image_href_resolver: usvg::ImageHrefResolver { resolve_string: Box::new(|_, _| None), ..usvg::ImageHrefResolver::default() },
        ..usvg::Options::default()
    };
    if let Some(family) = &fonts.catalog.default_family {
        options.font_family = family.clone();
    }
    options
}

fn parse(text: &str) -> Result<roxmltree::Document<'_>, RasterError> {
    let document = roxmltree::Document::parse_with_options(text, mixdog_imaging::svg_limits::parsing_options()).map_err(|_| invalid_svg())?;
    mixdog_imaging::svg_limits::check_depth(&document).map_err(|_| invalid_svg())?;
    Ok(document)
}

fn build(document: &roxmltree::Document<'_>, options: &usvg::Options<'_>) -> Result<usvg::Tree, RasterError> {
    usvg::Tree::from_xmltree(document, options).map_err(|error| match error {
        usvg::Error::InvalidSize => bad_dimensions(),
        _ => invalid_svg(),
    })
}

/// How the size of the page is found.
enum Extent {
    /// Both sides are declared in absolute units: usvg's own size is the page.
    Declared,
    /// The page follows the viewBox. usvg reads a missing or percentage side as 100 percent of the viewBox side, which is not what librsvg
    /// does, so when the root states a width or a height they are replaced by these sizes before usvg reads the tree.
    Derived { width: f64, height: f64, rewrite: bool },
    /// Nothing usable is declared: the size of the ink. `unusable` names the root's `width` and `height` that are stated and cannot be a size.
    Ink { unusable: Vec<&'static str>, stated: (Option<InkSide>, Option<InkSide>) },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    None,
    Px,
    In,
    Cm,
    Mm,
    Pt,
    Pc,
    Em,
    Ex,
    Percent,
}

/// An SVG length: a number and a unit (none of those SVG knows is an invalid length).
fn parse_length(text: &str) -> Option<(f64, Unit)> {
    let text = text.trim();
    let bytes = text.as_bytes();
    let digits = |from: usize| bytes[from..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    end += digits(end);
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        end += digits(end);
    }
    // An exponent needs digits after it: `2em` is two ems.
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let count = digits(end + 1 + sign);
        if count > 0 {
            end += 1 + sign + count;
        }
    }
    let number: f64 = text[..end].parse().ok()?;
    let unit = match &text[end..] {
        "" => Unit::None,
        "px" => Unit::Px,
        "in" => Unit::In,
        "cm" => Unit::Cm,
        "mm" => Unit::Mm,
        "pt" => Unit::Pt,
        "pc" => Unit::Pc,
        "em" => Unit::Em,
        "ex" => Unit::Ex,
        "%" => Unit::Percent,
        _ => return None,
    };
    Some((number, unit))
}

/// The pixels of an absolute length at `dpi`.
fn to_pixels(number: f64, unit: Unit, dpi: f64) -> f64 {
    match unit {
        Unit::None | Unit::Px | Unit::Percent => number,
        Unit::In => number * dpi,
        Unit::Cm => number * dpi / 2.54,
        Unit::Mm => number * dpi / 25.4,
        Unit::Pt => number * dpi / 72.0,
        Unit::Pc => number * dpi / 6.0,
        Unit::Em => number * FONT_SIZE,
        Unit::Ex => number * FONT_SIZE / 2.0,
    }
}

/// The size of a `viewBox` (four numbers; a width or height of nothing is no viewBox).
fn view_box(text: &str) -> Option<(f64, f64)> {
    let numbers: Vec<f64> =
        text.split(|c: char| c.is_whitespace() || c == ',').filter(|part| !part.is_empty()).map(|part| part.parse::<f64>().ok()).collect::<Option<_>>()?;
    match numbers[..] {
        [_, _, width, height] if width > 0.0 && height > 0.0 => Some((width, height)),
        _ => None,
    }
}

/// Whether a `viewBox` is four numbers with a width or height of zero (and neither negative): librsvg draws nothing for it.
/// A negative side makes librsvg refuse the attribute, and the page is drawn as if it had none.
fn view_box_without_area(text: &str) -> bool {
    let numbers: Option<Vec<f64>> =
        text.split(|c: char| c.is_whitespace() || c == ',').filter(|part| !part.is_empty()).map(|part| part.parse::<f64>().ok()).collect();
    matches!(numbers.as_deref(), Some([_, _, width, height]) if *width >= 0.0 && *height >= 0.0 && (*width == 0.0 || *height == 0.0))
}

/// librsvg's rule for the size of a page, from the root element's `width`, `height` and `viewBox`.
fn extent(root: &roxmltree::Node<'_, '_>, dpi: f64) -> Result<Extent, RasterError> {
    let side = |name: &str| -> Result<Option<f64>, RasterError> {
        let Some((number, unit)) = root.attribute(name).and_then(parse_length) else { return Ok(None) };
        // A negative side is as good as not given; a percentage is relative to a container there is not.
        if number < 0.0 || unit == Unit::Percent {
            return Ok(None);
        }
        if number == 0.0 {
            return Err(bad_dimensions());
        }
        Ok(Some(to_pixels(number, unit, dpi)))
    };
    let (width, height) = (side("width")?, side("height")?);
    let view = root.attribute("viewBox").and_then(view_box);
    match (width, height, view) {
        (Some(_), Some(_), _) => Ok(Extent::Declared),
        (width, height, Some((view_width, view_height))) => {
            let (width, height) = match (width, height) {
                (Some(width), None) => (width, width * view_height / view_width),
                (None, Some(height)) => (height * view_width / view_height, height),
                _ => (view_width, view_height),
            };
            let rewrite = root.has_attribute("width") || root.has_attribute("height");
            Ok(Extent::Derived { width, height, rewrite })
        }
        _ => {
            let unusable = ["width", "height"].into_iter().filter(|name| root.has_attribute(*name) && !matches!(side(name), Ok(Some(_)))).collect();
            let stated = |name: &str, pixels: Option<f64>| match (pixels, root.attribute(name).and_then(parse_length)) {
                (Some(pixels), _) => Some(InkSide::Pixels(pixels)),
                (None, Some((number, Unit::Percent))) if number >= 0.0 => Some(InkSide::Share(number / 100.0)),
                _ => None,
            };
            Ok(Extent::Ink { unusable, stated: (stated("width", width), stated("height", height)) })
        }
    }
}

/// `text` without the named attributes of the root element.
fn without_attributes(text: &str, root: &roxmltree::Node<'_, '_>, names: &[&str]) -> String {
    let mut ranges: Vec<std::ops::Range<usize>> = names.iter().filter_map(|name| root.attribute_node(*name).map(|attribute| attribute.range())).collect();
    ranges.sort_by_key(|range| std::cmp::Reverse(range.start));
    let mut out = text.to_owned();
    for range in ranges {
        out.replace_range(range, "");
    }
    out
}

/// `text` with the root element's `width` and `height` set to `width` and `height` pixels.
fn with_size(text: &str, root: &roxmltree::Node<'_, '_>, width: f64, height: f64) -> String {
    let start = root.range().start;
    let name_end = text[start + 1..].find(|c: char| c.is_whitespace() || c == '/' || c == '>').map_or(text.len(), |at| start + 1 + at);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (name, value) in [("width", width), ("height", height)] {
        match root.attribute_node(name) {
            Some(attribute) => {
                let range = attribute.range_value();
                edits.push((range.start, range.end, value.to_string()));
            }
            None => edits.push((name_end, name_end, format!(" {name}=\"{value}\""))),
        }
    }
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut out = text.to_owned();
    for (from, to, replacement) in edits {
        out.replace_range(from..to, &replacement);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use base64::Engine as _;
    use mixdog_fonts::registry::FaceId;
    use mixdog_fsio::Unlaned;

    use super::*;

    const NS: &str = "xmlns=\"http://www.w3.org/2000/svg\"";

    fn svg(attributes: &str, inner: &str) -> Vec<u8> {
        format!("<svg {NS} {attributes}>{inner}</svg>").into_bytes()
    }

    fn size(bytes: &[u8], density: f64) -> (u32, u32) {
        let meta = metadata(&SvgFonts::none(), bytes, density).unwrap();
        (meta.width, meta.height)
    }

    fn error(result: Result<impl Sized, RasterError>) -> String {
        result.err().expect("an error").message().to_owned()
    }

    #[test]
    fn pixel_sizes_scale_with_the_density_and_round_half_up() {
        assert_eq!(size(&svg("width=\"10\" height=\"20\"", ""), 72.0), (10, 20));
        assert_eq!(size(&svg("width=\"10\" height=\"20\"", ""), 100.0), (14, 28));
        assert_eq!(size(&svg("width=\"10.5\" height=\"20.4\"", ""), 72.0), (11, 20));
        assert_eq!(size(&svg("width=\"10.5\" height=\"20.4\"", ""), 180.0), (26, 51));
    }

    #[test]
    fn physical_units_are_taken_at_the_density_and_scaled_again() {
        let inch = svg("width=\"1in\" height=\"0.5in\"", "");
        assert_eq!(size(&inch, 72.0), (72, 36));
        assert_eq!(size(&inch, 100.0), (139, 69));
        assert_eq!(size(&inch, 144.0), (288, 144));
        assert_eq!(size(&svg("width=\"100pt\" height=\"50pt\"", ""), 180.0), (625, 313));
        assert_eq!(size(&svg("width=\"3cm\" height=\"2mm\"", ""), 100.0), (164, 11));
        assert_eq!(size(&svg("width=\"6pc\" height=\"12pc\"", ""), 144.0), (288, 576));
        // em and ex are pixels at 12 px, whatever the density asks of inches.
        assert_eq!(size(&svg("width=\"2em\" height=\"3ex\"", ""), 100.0), (33, 25));
    }

    #[test]
    fn the_view_box_gives_the_side_that_is_missing() {
        assert_eq!(size(&svg("viewBox=\"0 0 24.4 10.6\"", ""), 72.0), (24, 11));
        assert_eq!(size(&svg("width=\"40\" viewBox=\"0 0 20 10\"", ""), 72.0), (40, 20));
        assert_eq!(size(&svg("height=\"30\" viewBox=\"0 0 20 10\"", ""), 144.0), (120, 60));
        // Percentages are no sizes: the viewBox is the page.
        assert_eq!(size(&svg("width=\"50%\" height=\"50%\" viewBox=\"0 0 40 30\"", ""), 72.0), (40, 30));
        assert_eq!(size(&svg("width=\"1in\" height=\"50%\" viewBox=\"0 0 10 10\"", ""), 72.0), (72, 72));
        // A viewBox of nothing is none.
        assert_eq!(size(&svg("viewBox=\"0 0 0 0\" width=\"5\" height=\"5\"", ""), 144.0), (10, 10));
    }

    #[test]
    fn a_page_without_a_usable_size_is_the_size_of_its_ink_and_is_not_moved() {
        let offset = svg("", "<rect x=\"3\" y=\"4\" width=\"5\" height=\"6\" fill=\"#000\"/>");
        assert_eq!(size(&offset, 72.0), (5, 6));
        assert_eq!(size(&svg("width=\"40\"", "<rect width=\"5\" height=\"5\"/>"), 72.0), (5, 5));
        let image = rasterize(&SvgFonts::none(), &offset, 72.0).unwrap();
        // The rectangle lies at x 3..8, y 4..10 of a page that is 5 x 6: only its corner is inside.
        let alpha = |x: usize, y: usize| image.rgba()[(y * 5 + x) * 4 + 3];
        assert_eq!((alpha(0, 0), alpha(3, 4), alpha(4, 5), alpha(2, 5)), (0, 255, 255, 0));
        let stroked = svg("", "<rect x=\"3\" y=\"4\" width=\"5\" height=\"6\" fill=\"none\" stroke=\"#000\" stroke-width=\"2\"/>");
        assert_eq!(size(&stroked, 72.0), (7, 8));
    }

    #[test]
    fn sizes_that_cannot_be_drawn_are_libvips_errors() {
        let fonts = SvgFonts::none();
        assert_eq!(error(metadata(&fonts, &svg("width=\"0\" height=\"10\"", ""), 72.0)), "Input buffer has corrupt header: svgload_buffer: bad dimensions");
        assert_eq!(error(metadata(&fonts, &svg("width=\"0.2\" height=\"0.2\"", ""), 72.0)), "Input buffer has corrupt header: svgload_buffer: bad dimensions");
        assert_eq!(error(metadata(&fonts, format!("<svg {NS}/>").as_bytes(), 72.0)), "Input buffer has corrupt header: svgload_buffer: bad dimensions");
        assert_eq!(error(metadata(&fonts, &svg("width=\"30000\" height=\"30000\"", ""), 72.0)), "Input image exceeds pixel limit");
        assert_eq!(
            error(metadata(&fonts, &svg("width=\"1e10\" height=\"10\"", ""), 72.0)),
            "Input buffer has corrupt header: svgload_buffer: zero-sized image"
        );
        assert_eq!(error(metadata(&fonts, b"hello", 72.0)), "Input buffer contains unsupported image format");
        assert_eq!(error(metadata(&fonts, b"", 72.0)), "Input Buffer is empty");
        assert!(error(metadata(&fonts, format!("<svg {NS}><rect").as_bytes(), 72.0)).starts_with("Input buffer has corrupt header"));
        // A negative side is ignored: the ink is the page.
        assert_eq!(size(&svg("width=\"-5\" height=\"10\"", "<rect width=\"10\" height=\"10\"/>"), 72.0), (10, 10));
    }

    #[test]
    fn the_density_is_one_to_one_hundred_thousand() {
        let bytes = svg("width=\"10\" height=\"10\"", "");
        assert_eq!(error(rasterize(&SvgFonts::none(), &bytes, 0.5)), "Expected number between 1 and 100000 for density but received 0.5 of type number");
        assert_eq!(
            error(rasterize(&SvgFonts::none(), &bytes, 100_001.0)),
            "Expected number between 1 and 100000 for density but received 100001 of type number"
        );
        assert!(error(rasterize(&SvgFonts::none(), &bytes, f64::NAN)).starts_with("Expected number between 1 and 100000 for density"));
    }

    #[test]
    fn a_page_that_rounds_up_is_drawn_centred_at_its_own_scale() {
        // 10.5 px wide rounds to 11: the rectangle keeps its size and leaves a quarter pixel each side.
        let wide = svg("width=\"10.5\" height=\"10\"", "<rect width=\"10.5\" height=\"10\" fill=\"#000\"/>");
        let image = rasterize(&SvgFonts::none(), &wide, 72.0).unwrap();
        assert_eq!((image.width(), image.height()), (11, 10));
        let row: Vec<u8> = (0..11).map(|x| image.rgba()[x * 4 + 3]).collect();
        assert_eq!(row[1..10], [255; 9]);
        assert!(row[0].abs_diff(191) <= 2 && row[10].abs_diff(191) <= 2, "{row:?}");
        // 10.4 px rounds down to 10: the page shrinks to fit, leaving a fifth of a pixel above and below.
        let narrow = svg("width=\"10.4\" height=\"10\"", "<rect width=\"10.4\" height=\"10\" fill=\"#000\"/>");
        let image = rasterize(&SvgFonts::none(), &narrow, 72.0).unwrap();
        assert_eq!((image.width(), image.height()), (10, 10));
        assert!(image.rgba()[3].abs_diff(207) <= 2);
        assert_eq!(image.rgba()[5 * 40 + 20 + 3], 255);
    }

    fn registered_fonts() -> SvgFonts {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts/LiberationSans-Regular.ttf");
        let mut registry = Registry::new();
        registry.register_file(&mixdog_fsio::Unlaned, &path, Some("Twin Lisu")).expect("the repository face registers");
        SvgFonts::from_registry(&mixdog_fsio::Unlaned, &registry)
    }

    fn text_ink(fonts: &SvgFonts, family: &str) -> bool {
        let page = svg("width=\"60\" height=\"40\"", &format!("<text x=\"4\" y=\"30\" font-size=\"30\" font-family=\"{family}\" fill=\"#000\">H</text>"));
        rasterize(fonts, &page, 72.0).unwrap().rgba().chunks_exact(4).any(|pixel| pixel[3] > 0)
    }

    #[test]
    fn text_is_drawn_in_a_registered_family() {
        assert!(text_ink(&registered_fonts(), "Twin Lisu"));
        assert!(!text_ink(&SvgFonts::none(), "Twin Lisu"));
    }

    fn register_scanned(registry: &mut Registry, file_name: &str, family: &str) -> FaceId {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts").join(file_name);
        let bytes = mixdog_fsio::read(&mixdog_fsio::Unlaned, &path).expect("the repository face reads");
        let faces = mixdog_fonts::face::Face::scanned_at(&path, &bytes).expect("the repository face scans");
        assert_eq!(faces.len(), 1);
        registry.register(Arc::new(faces.into_iter().next().expect("face")), Some(family), Some(&path))
    }

    #[test]
    fn from_registry_defers_face_loading_until_matching_text_renders() {
        let mut registry = Registry::new();
        let alpha_regular = register_scanned(&mut registry, "LiberationSans-Regular.ttf", "Alpha");
        let alpha_italic = register_scanned(&mut registry, "LiberationSans-Italic.ttf", "Alpha");
        let beta_bold = register_scanned(&mut registry, "LiberationSans-Bold.ttf", "Beta");
        let beta_bold_italic = register_scanned(&mut registry, "LiberationSans-BoldItalic.ttf", "Beta");
        for id in [alpha_regular, alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "scanned face {id} starts unloaded");
        }

        let fonts = SvgFonts::from_registry(&Unlaned, &registry);
        for id in [alpha_regular, alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "SvgFonts::from_registry must not eagerly load face {id}");
        }

        let shape_only = svg("width=\"20\" height=\"20\"", "<rect width=\"20\" height=\"20\" fill=\"#000\"/>");
        fonts.prepare_svg(&Unlaned, &shape_only);
        let rendered = rasterize(&fonts, &shape_only, 72.0).expect("shape-only SVG renders");
        assert_eq!((rendered.width(), rendered.height()), (20, 20));
        for id in [alpha_regular, alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "shape-only SVG must not load face {id}");
        }

        let raster_only = svg("width=\"20\" height=\"20\"", "<image width=\"20\" height=\"20\" href=\"data:image/png;base64,AAAA\"/>");
        fonts.prepare_svg(&Unlaned, &raster_only);
        for id in [alpha_regular, alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "raster-only SVG must not load face {id}");
        }

        // Read-free rasterize never performs disk I/O on unloaded lazy faces.
        let alpha_svg = svg("width=\"60\" height=\"40\"", "<text x=\"4\" y=\"30\" font-size=\"30\" font-family=\"Alpha\" fill=\"#000\">H</text>");
        assert!(!rasterize(&fonts, &alpha_svg, 72.0).unwrap().rgba().chunks_exact(4).any(|pixel| pixel[3] > 0));
        for id in [alpha_regular, alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "read-free rasterize must not load face {id}");
        }

        fonts.prepare_svg(&Unlaned, &alpha_svg);
        assert!(registry.face(alpha_regular).bytes().is_some(), "prepare_svg loads matched face");
        for id in [alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "unmatched face {id} stays unloaded");
        }
        assert!(rasterize(&fonts, &alpha_svg, 72.0).unwrap().rgba().chunks_exact(4).any(|pixel| pixel[3] > 0));
        for id in [alpha_italic, beta_bold, beta_bold_italic] {
            assert!(registry.face(id).bytes().is_none(), "unmatched face {id} stays unloaded after render");
        }
    }

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let path = std::env::temp_dir().join(format!("mixdog-raster-svg-{}-{nanos}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            mixdog_fsio::create_dir(&Unlaned, &path).expect("unique scratch dir");
            Self(path)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = mixdog_fsio::remove_dir_all(&Unlaned, &self.0);
        }
    }

    fn standard_font_bytes(file_name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts").join(file_name);
        mixdog_fsio::read(&Unlaned, &path).expect("the repository face reads")
    }

    fn register_scanned_bytes(registry: &mut Registry, path: &Path, bytes: &[u8], family: &str) -> FaceId {
        mixdog_fsio::write(&Unlaned, path, bytes).expect("scratch font writes");
        let faces = Face::scanned_at(path, bytes).expect("scratch font scans");
        assert_eq!(faces.len(), 1);
        registry.register(Arc::new(faces.into_iter().next().expect("face")), Some(family), Some(path))
    }

    fn text_svg(attrs: &str, text: &str) -> Vec<u8> {
        svg("width=\"60\" height=\"40\"", &format!("<text x=\"4\" y=\"30\" font-size=\"30\" {attrs} fill=\"#000\">{text}</text>"))
    }

    fn render_text(fonts: &SvgFonts, attrs: &str, text: &str) -> Image {
        rasterize(fonts, &text_svg(attrs, text), 72.0).expect("text SVG renders")
    }

    fn prepare_and_render(fonts: &SvgFonts, attrs: &str, text: &str) -> Image {
        let page = text_svg(attrs, text);
        fonts.prepare_svg(&Unlaned, &page);
        rasterize(fonts, &page, 72.0).expect("prepared text SVG renders")
    }

    fn single_char_ttf(base: &[u8], ch: char) -> Vec<u8> {
        let gid = ttf_parser::Face::parse(base, 0).expect("base font parses").glyph_index(ch).expect("base font has char").0;
        let cp = u16::try_from(u32::from(ch)).expect("BMP char");
        let mut cmap = Vec::with_capacity(44);
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&3u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&12u32.to_be_bytes());
        cmap.extend_from_slice(&4u16.to_be_bytes());
        cmap.extend_from_slice(&32u16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&4u16.to_be_bytes());
        cmap.extend_from_slice(&4u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&cp.to_be_bytes());
        cmap.extend_from_slice(&0xFFFFu16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&cp.to_be_bytes());
        cmap.extend_from_slice(&0xFFFFu16.to_be_bytes());
        cmap.extend_from_slice(&gid.wrapping_sub(cp).to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(cmap.len(), 44);

        let mut out = base.to_vec();
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        let offset = u32::try_from(out.len()).expect("ttf offset");
        let length = u32::try_from(cmap.len()).expect("cmap length");
        out.extend_from_slice(&cmap);
        let tables = usize::from(u16::from_be_bytes([out[4], out[5]]));
        let mut replaced = false;
        for table in 0..tables {
            let at = 12 + table * 16;
            if &out[at..at + 4] == b"cmap" {
                out[at + 8..at + 12].copy_from_slice(&offset.to_be_bytes());
                out[at + 12..at + 16].copy_from_slice(&length.to_be_bytes());
                replaced = true;
                break;
            }
        }
        assert!(replaced, "base font must contain a cmap table");
        let parsed = ttf_parser::Face::parse(&out, 0).expect("patched font parses");
        assert_eq!(parsed.glyph_index(ch).map(|g| g.0), Some(gid));
        out
    }

    fn ttc_collection(fonts: &[Vec<u8>]) -> Vec<u8> {
        let count = u32::try_from(fonts.len()).expect("collection count");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"ttcf\0\x01\0\0");
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes.resize(12 + fonts.len() * 4, 0);
        for (index, font) in fonts.iter().enumerate() {
            while !bytes.len().is_multiple_of(4) {
                bytes.push(0);
            }
            let base = u32::try_from(bytes.len()).expect("ttc base");
            bytes[12 + index * 4..16 + index * 4].copy_from_slice(&base.to_be_bytes());
            let mut copy = font.clone();
            let tables = usize::from(u16::from_be_bytes([copy[4], copy[5]]));
            for table in 0..tables {
                let at = 12 + table * 16 + 8;
                let offset = u32::from_be_bytes([copy[at], copy[at + 1], copy[at + 2], copy[at + 3]]);
                copy[at..at + 4].copy_from_slice(&(offset + base).to_be_bytes());
            }
            bytes.extend_from_slice(&copy);
        }
        bytes
    }

    #[test]
    fn lazy_svg_matching_preserves_aliases_family_order_styles_generics_and_nested_text() {
        let regular_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts/LiberationSans-Regular.ttf");
        let bold_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts/LiberationSans-Bold.ttf");
        let bold_italic_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mixdog-pdf/assets/standard_fonts/LiberationSans-BoldItalic.ttf");

        let mut eager_regular = Registry::new();
        eager_regular.register_file(&Unlaned, &regular_path, Some("RefRegular")).unwrap();
        let ref_regular = render_text(&SvgFonts::from_registry(&Unlaned, &eager_regular), "font-family=\"RefRegular\"", "H");

        let mut eager_bold = Registry::new();
        eager_bold.register_file(&Unlaned, &bold_path, Some("RefBold")).unwrap();
        let ref_bold = render_text(&SvgFonts::from_registry(&Unlaned, &eager_bold), "font-family=\"RefBold\"", "H");

        let mut eager_bold_italic = Registry::new();
        eager_bold_italic.register_file(&Unlaned, &bold_italic_path, Some("RefBI")).unwrap();
        let ref_bold_italic = render_text(&SvgFonts::from_registry(&Unlaned, &eager_bold_italic), "font-family=\"RefBI\"", "H");

        assert_ne!(ref_regular, ref_bold);
        assert_ne!(ref_bold, ref_bold_italic);

        // Family list order & registered alias (internal name "Liberation Sans" is not registered).
        let mut order_registry = Registry::new();
        let first = register_scanned(&mut order_registry, "LiberationSans-Regular.ttf", "First");
        let second = register_scanned(&mut order_registry, "LiberationSans-Bold.ttf", "Second");
        let order_fonts = SvgFonts::from_registry(&Unlaned, &order_registry);
        assert_eq!(prepare_and_render(&order_fonts, "font-family=\"NoSuchFamily, Second, First\"", "H"), ref_bold);
        assert!(order_registry.face(second).bytes().is_some());
        assert!(order_registry.face(first).bytes().is_none(), "later fallback family stays unloaded");
        assert_eq!(prepare_and_render(&order_fonts, "font-family=\"Liberation Sans\"", "H"), ref_regular);
        assert!(order_registry.face(first).bytes().is_some(), "unregistered internal TTF name falls back to first family");

        // CSS style/weight matching loads only the matched face within a multi-face family.
        let mut style_registry = Registry::new();
        let fam_reg = register_scanned(&mut style_registry, "LiberationSans-Regular.ttf", "Styled");
        let fam_it = register_scanned(&mut style_registry, "LiberationSans-Italic.ttf", "Styled");
        let fam_bold = register_scanned(&mut style_registry, "LiberationSans-Bold.ttf", "Styled");
        let fam_bi = register_scanned(&mut style_registry, "LiberationSans-BoldItalic.ttf", "Styled");
        let style_fonts = SvgFonts::from_registry(&Unlaned, &style_registry);
        assert_eq!(prepare_and_render(&style_fonts, "font-family=\"Styled\" font-weight=\"bold\" font-style=\"italic\"", "H"), ref_bold_italic);
        assert!(style_registry.face(fam_bi).bytes().is_some());
        for id in [fam_reg, fam_it, fam_bold] {
            assert!(style_registry.face(id).bytes().is_none(), "unmatched style face {id} stays unloaded");
        }

        // Generic routing: registered "Arial" serves sans-serif while unregistered serif falls back to first family.
        let mut generic_registry = Registry::new();
        let gen_first = register_scanned(&mut generic_registry, "LiberationSans-Regular.ttf", "First");
        let gen_arial = register_scanned(&mut generic_registry, "LiberationSans-Bold.ttf", "Arial");
        let generic_fonts = SvgFonts::from_registry(&Unlaned, &generic_registry);
        assert_eq!(prepare_and_render(&generic_fonts, "font-family=\"sans-serif\"", "H"), ref_bold);
        assert!(generic_registry.face(gen_arial).bytes().is_some());
        assert!(generic_registry.face(gen_first).bytes().is_none());
        assert_eq!(prepare_and_render(&generic_fonts, "font-family=\"serif\"", "H"), ref_regular);
        assert!(generic_registry.face(gen_first).bytes().is_some());

        // A registry alias is not a family name here: `sans-serif` ("Arial") stays unremapped and falls through to `serif` (First).
        let mut alias_generic = Registry::new();
        let ag_first = register_scanned(&mut alias_generic, "LiberationSans-Regular.ttf", "First");
        let ag_second = register_scanned(&mut alias_generic, "LiberationSans-Bold.ttf", "Second");
        alias_generic.set_alias("Second", "Arial");
        let alias_fonts = SvgFonts::from_registry(&Unlaned, &alias_generic);
        assert_eq!(prepare_and_render(&alias_fonts, "font-family=\"sans-serif\"", "H"), ref_regular);
        assert!(alias_generic.face(ag_first).bytes().is_some());
        assert!(alias_generic.face(ag_second).bytes().is_none());

        // Embedded `data:image/svg+xml` image prepares and renders nested default text without loading unrelated faces.
        let mut nested_registry = Registry::new();
        let nested_default = register_scanned(&mut nested_registry, "LiberationSans-Regular.ttf", "NestedDefault");
        let nested_unused = register_scanned(&mut nested_registry, "LiberationSans-Bold.ttf", "Unused");
        let nested_fonts = SvgFonts::from_registry(&Unlaned, &nested_registry);
        let inner = text_svg("", "H");
        let outer = svg(
            "width=\"60\" height=\"40\"",
            &format!("<image width=\"60\" height=\"40\" href=\"data:image/svg+xml;base64,{}\"/>", base64::engine::general_purpose::STANDARD.encode(&inner)),
        );
        nested_fonts.prepare_svg(&Unlaned, &outer);
        assert!(nested_registry.face(nested_default).bytes().is_some());
        assert!(nested_registry.face(nested_unused).bytes().is_none());
        let nested_rendered = rasterize(&nested_fonts, &outer, 72.0).expect("nested SVG renders");
        assert!(nested_rendered.rgba().chunks_exact(4).any(|pixel| pixel[3] > 0));
        assert_eq!(nested_rendered, rasterize(&SvgFonts::from_registry(&Unlaned, &eager_regular), &outer, 72.0).expect("ref nested SVG renders"));
    }

    #[test]
    fn filter_images_prepare_embedded_svg_text() {
        let mut registry = Registry::new();
        let face = register_scanned(&mut registry, "LiberationSans-Regular.ttf", "Filter");
        let fonts = SvgFonts::from_registry(&Unlaned, &registry);
        let image = base64::engine::general_purpose::STANDARD.encode(text_svg("font-family=\"Filter\"", "H"));
        let outer = svg(
            "width=\"60\" height=\"40\"",
            &format!(
                r##"<defs><filter id="f"><feImage href="data:image/svg+xml;base64,{image}"/></filter></defs><rect width="60" height="40" filter="url(#f)"/>"##
            ),
        );
        fonts.prepare_svg(&Unlaned, &outer);
        assert!(registry.face(face).bytes().is_some());
    }

    #[test]
    fn fallback_finds_missing_glyph_without_retaining_unrelated_faces() {
        let scratch = ScratchDir::new();
        let base = standard_font_bytes("LiberationSans-Regular.ttf");
        let only_h = single_char_ttf(&base, 'H');
        let only_x = single_char_ttf(&base, 'X');
        let only_q = single_char_ttf(&base, 'Q');

        let mut direct_q = Registry::new();
        direct_q.register_described(&scratch.0.join("ref-q.ttf"), &only_q, Some("RefQ")).unwrap();
        let expected_q = render_text(&SvgFonts::from_registry(&Unlaned, &direct_q), "font-family=\"RefQ\"", "Q");
        assert!(expected_q.rgba().chunks_exact(4).any(|pixel| pixel[3] > 0));

        let mut registry = Registry::new();
        let alpha = register_scanned_bytes(&mut registry, &scratch.0.join("alpha.ttf"), &only_h, "Alpha");
        let middle = register_scanned_bytes(&mut registry, &scratch.0.join("middle.ttf"), &only_x, "Middle");
        let fallback = register_scanned_bytes(&mut registry, &scratch.0.join("fallback.ttf"), &only_q, "Fallback");
        let after = register_scanned_bytes(&mut registry, &scratch.0.join("after.ttf"), &only_q, "After");
        let fonts = SvgFonts::from_registry(&Unlaned, &registry);

        assert_eq!(prepare_and_render(&fonts, "font-family=\"Alpha\"", "Q"), expected_q);
        assert!(registry.face(alpha).bytes().is_some(), "primary face loads");
        assert!(registry.face(middle).bytes().is_none(), "non-covering face stays unloaded");
        assert!(registry.face(fallback).bytes().is_some(), "matched fallback face loads");
        assert!(registry.face(after).bytes().is_none(), "later candidate stays unloaded");

        // When no face covers the missing glyph, every candidate remains unloaded.
        let mut miss_registry = Registry::new();
        let m_alpha = register_scanned_bytes(&mut miss_registry, &scratch.0.join("m-alpha.ttf"), &only_h, "Alpha");
        let m_middle = register_scanned_bytes(&mut miss_registry, &scratch.0.join("m-middle.ttf"), &only_x, "Middle");
        let m_fallback = register_scanned_bytes(&mut miss_registry, &scratch.0.join("m-fallback.ttf"), &only_q, "Fallback");
        let miss_fonts = SvgFonts::from_registry(&Unlaned, &miss_registry);
        let _ = prepare_and_render(&miss_fonts, "font-family=\"Alpha\"", "Z");
        assert!(miss_registry.face(m_alpha).bytes().is_some());
        assert!(miss_registry.face(m_middle).bytes().is_none(), "missing glyph must not load non-covering middle face");
        assert!(miss_registry.face(m_fallback).bytes().is_none(), "missing glyph must not load non-covering fallback face");

        // Deleted or stale covering fallback retries deterministically to the next valid covering face.
        let mut retry_registry = Registry::new();
        let r_alpha = register_scanned_bytes(&mut retry_registry, &scratch.0.join("r-alpha.ttf"), &only_h, "Alpha");
        let deleted_fb_path = scratch.0.join("r-deleted-fb.ttf");
        let r_deleted = register_scanned_bytes(&mut retry_registry, &deleted_fb_path, &only_q, "DeletedFb");
        let replaced_fb_path = scratch.0.join("r-replaced-fb.ttf");
        let r_replaced = register_scanned_bytes(&mut retry_registry, &replaced_fb_path, &only_q, "ReplacedFb");
        let r_good = register_scanned_bytes(&mut retry_registry, &scratch.0.join("r-good-fb.ttf"), &only_q, "GoodFb");
        mixdog_fsio::remove_file(&Unlaned, &deleted_fb_path).unwrap();
        mixdog_fsio::write(&Unlaned, &replaced_fb_path, &only_x).unwrap();
        let retry_fonts = SvgFonts::from_registry(&Unlaned, &retry_registry);
        assert_eq!(prepare_and_render(&retry_fonts, "font-family=\"Alpha\"", "Q"), expected_q);
        assert!(retry_registry.face(r_alpha).bytes().is_some());
        assert!(retry_registry.face(r_deleted).bytes().is_none());
        assert!(retry_registry.face(r_replaced).bytes().is_some(), "stale candidate loaded once and failed selected-bytes check");
        assert!(retry_registry.face(r_good).bytes().is_some(), "next valid covering face selected");
    }

    #[test]
    fn retained_snapshots_collections_and_deleted_lazy_files_behave_consistently() {
        let scratch = ScratchDir::new();
        let regular = standard_font_bytes("LiberationSans-Regular.ttf");
        let bold = standard_font_bytes("LiberationSans-Bold.ttf");
        let italic = standard_font_bytes("LiberationSans-Italic.ttf");
        let only_h = single_char_ttf(&regular, 'H');
        let only_x = single_char_ttf(&regular, 'X');

        let mut ref_h_reg = Registry::new();
        ref_h_reg.register_described(&scratch.0.join("ref-h.ttf"), &only_h, Some("RefH")).unwrap();
        let expected_h = render_text(&SvgFonts::from_registry(&Unlaned, &ref_h_reg), "font-family=\"RefH\"", "H");

        let mut ref_bold_reg = Registry::new();
        ref_bold_reg.register_described(&scratch.0.join("ref-b.ttf"), &bold, Some("RefB")).unwrap();
        let expected_bold = render_text(&SvgFonts::from_registry(&Unlaned, &ref_bold_reg), "font-family=\"RefB\"", "H");

        // Retained snapshot renders read-free (without prepare_svg) even after overwriting and deleting disk file.
        let pinned_path = scratch.0.join("pinned.ttf");
        mixdog_fsio::write(&Unlaned, &pinned_path, &only_h).unwrap();
        let mut snapshot_registry = Registry::new();
        snapshot_registry.register_described(&pinned_path, &only_h, Some("Pinned")).unwrap();
        mixdog_fsio::write(&Unlaned, &pinned_path, &only_x).unwrap();
        mixdog_fsio::remove_file(&Unlaned, &pinned_path).unwrap();
        let snapshot_fonts = SvgFonts::from_registry(&Unlaned, &snapshot_registry);
        assert_eq!(render_text(&snapshot_fonts, "font-family=\"Pinned\"", "H"), expected_h);

        // Scanned TTC collection stays unloaded until prepared, shares one backing across members, and leaves neighbours unloaded.
        let ttc_dir = ScratchDir::new();
        let ttc_path = ttc_dir.0.join("snapshot.ttc");
        let neighbour_path = ttc_dir.0.join("neighbour.ttf");
        mixdog_fsio::write(&Unlaned, &ttc_path, &ttc_collection(&[regular.clone(), bold.clone()])).unwrap();
        mixdog_fsio::write(&Unlaned, &neighbour_path, &italic).unwrap();
        let mut ttc_registry = Registry::new();
        assert_eq!(ttc_registry.register_dir(&Unlaned, &ttc_dir.0), 3);
        let neighbour = (0..ttc_registry.len()).find(|&id| ttc_registry.face(id).path() == Some(neighbour_path.as_path())).expect("neighbour");
        let ttc_regular =
            (0..ttc_registry.len()).find(|&id| ttc_registry.face(id).path() == Some(ttc_path.as_path()) && ttc_registry.face(id).index() == 0).expect("ttc 0");
        let ttc_bold =
            (0..ttc_registry.len()).find(|&id| ttc_registry.face(id).path() == Some(ttc_path.as_path()) && ttc_registry.face(id).index() == 1).expect("ttc 1");
        let ttc_fonts = SvgFonts::from_registry(&Unlaned, &ttc_registry);
        for id in [neighbour, ttc_regular, ttc_bold] {
            assert!(ttc_registry.face(id).bytes().is_none());
        }
        assert_eq!(prepare_and_render(&ttc_fonts, "font-family=\"Liberation Sans\" font-weight=\"bold\"", "H"), expected_bold);
        let bold_bytes = ttc_registry.face(ttc_bold).bytes().expect("matched collection face loaded");
        let regular_bytes = ttc_registry.face(ttc_regular).bytes().expect("collection sibling shares loaded bytes");
        assert!(Arc::ptr_eq(bold_bytes, regular_bytes), "TTC members share one backing");
        assert!(ttc_registry.face(neighbour).bytes().is_none(), "neighbour font stays unloaded");

        // A lazy face whose file disappears after scan retries deterministically to the next candidate in the family list.
        let deleted_path = scratch.0.join("deleted.ttf");
        let good_path = scratch.0.join("good.ttf");
        let mut deleted_registry = Registry::new();
        let broken = register_scanned_bytes(&mut deleted_registry, &deleted_path, &regular, "Broken");
        let good = register_scanned_bytes(&mut deleted_registry, &good_path, &bold, "Good");
        mixdog_fsio::remove_file(&Unlaned, &deleted_path).unwrap();
        let deleted_fonts = SvgFonts::from_registry(&Unlaned, &deleted_registry);
        assert_eq!(prepare_and_render(&deleted_fonts, "font-family=\"Broken, Good\"", "H"), expected_bold);
        assert!(deleted_registry.face(broken).bytes().is_none());
        assert!(deleted_registry.face(good).bytes().is_some());
    }

    #[test]
    fn a_family_that_is_not_registered_falls_to_the_registry_default() {
        let fonts = registered_fonts();
        for family in ["Nowhere", "serif", "sans-serif", "cursive", "fantasy", "monospace"] {
            assert!(text_ink(&fonts, family), "{family}");
        }
    }

    #[test]
    fn the_straight_colour_of_a_translucent_fill_is_kept() {
        let half = svg("width=\"2\" height=\"2\"", "<rect width=\"2\" height=\"2\" fill=\"#336699\" fill-opacity=\"0.5\"/>");
        let image = rasterize(&SvgFonts::none(), &half, 72.0).unwrap();
        assert_eq!(image.channels(), 4);
        assert!(image.has_alpha());
        let pixel = &image.rgba()[..4];
        assert!(pixel[3].abs_diff(128) <= 1 && pixel[0].abs_diff(0x33) <= 2 && pixel[1].abs_diff(0x66) <= 2 && pixel[2].abs_diff(0x99) <= 2, "{pixel:?}");
    }

    #[test]
    fn a_box_edge_is_covered_by_its_fixed_point_fraction() {
        // A page of 40 by 24 drawn into 7 by 4 is 7 by 4 centred at its own scale: the box edges fall at 1/6 of a pixel, 43/256 in fixed point, so
        // the edge row covers 213/256 of the pixel and is written 213.
        let page = svg("width=\"40\" height=\"24\" viewBox=\"0 0 40 24\"", "<rect width=\"40\" height=\"24\" fill=\"#36c\"/>");
        let image = rasterize_to(&SvgFonts::none(), &page, 72.0, 7, 4).unwrap();
        assert_eq!(image.rgba()[3], 213);
        assert_eq!(image.rgba()[(7 + 3) * 4 + 3], 255);
    }

    #[test]
    fn a_collapsed_pen_leaves_nothing_but_the_normal_size_draws() {
        let page = svg("width=\"40\" height=\"24\" viewBox=\"0 0 40 24\"", "<path d=\"M0 24 L40 0\" stroke=\"#d33\" stroke-width=\"1\"/>");
        let thin = rasterize_to(&SvgFonts::none(), &page, 180.0, 2, 1).unwrap();
        assert!(thin.rgba().chunks_exact(4).all(|pixel| pixel[3] == 0), "{:?}", thin.rgba());
        let drawn = rasterize(&SvgFonts::none(), &page, 72.0).unwrap();
        assert!(drawn.rgba().chunks_exact(4).any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn a_resize_renders_the_vector_at_the_scale_of_the_smaller_ratio() {
        let fonts = SvgFonts::none();
        let bytes = svg("width=\"20\" height=\"10\" viewBox=\"0 0 20 10\"", "<circle cx=\"10\" cy=\"5\" r=\"4\" fill=\"#d33\"/>");
        // Exactly 4 times the size is a render at density 288: no resampling.
        let direct = rasterize(&fonts, &bytes, 288.0).unwrap();
        assert_eq!(rasterize_to(&fonts, &bytes, 72.0, 80, 40).unwrap(), direct);
        // The render at the smaller ratio is 25 x 13 (12.5 rounds up) and is resampled to the asked 25 x 12.
        let loaded = rasterize(&fonts, &bytes, 90.0).unwrap();
        assert_eq!((loaded.width(), loaded.height()), (25, 13));
        let resized = rasterize_to(&fonts, &bytes, 180.0, 25, 12).unwrap();
        assert_eq!(resized, resize_exact(&loaded, 25, 12, Kernel::Lanczos3));
        assert_eq!(error(rasterize_to(&fonts, &bytes, 72.0, 0, 5)), "Expected positive integer for width and height");
    }

    #[test]
    fn a_resize_keeps_physical_units_at_the_density_and_scales_the_render_linearly() {
        let fonts = SvgFonts::none();
        let inch = svg("width=\"1in\" height=\"0.5in\" viewBox=\"0 0 20 10\"", "<rect width=\"20\" height=\"10\" fill=\"#000\"/>");
        assert_eq!(size(&inch, 100.0), (139, 69));
        let resized = rasterize_to(&fonts, &inch, 100.0, 50, 20).unwrap();
        assert_eq!((resized.width(), resized.height()), (50, 20));
    }

    #[test]
    fn the_pdf_logo_density_is_four_times_cut_to_four_thousand_pixels() {
        assert_eq!(logo_density(120, 40), 288);
        assert_eq!(logo_density(1000, 10), 288);
        assert_eq!(logo_density(1500, 120), 192);
        assert_eq!(logo_density(40, 1400), 206);
        assert_eq!(logo_density(2600, 100), 111);
        // Larger than 4000 pixels: the scale never goes below one.
        assert_eq!(logo_density(5000, 100), 72);
        let logo = rasterize_logo(&SvgFonts::none(), &svg("width=\"120\" height=\"40\"", "<rect width=\"120\" height=\"40\" fill=\"#0B1B3A\"/>")).unwrap();
        assert_eq!((logo.width, logo.height, logo.density), (120, 40, 288));
        assert_eq!((logo.image.width(), logo.image.height()), (480, 160));
    }

    #[test]
    fn lengths_read_numbers_exponents_and_units() {
        assert_eq!(parse_length(" 10px "), Some((10.0, Unit::Px)));
        assert_eq!(parse_length("2em"), Some((2.0, Unit::Em)));
        assert_eq!(parse_length("1e1"), Some((10.0, Unit::None)));
        assert_eq!(parse_length("2.5e+1pt"), Some((25.0, Unit::Pt)));
        assert_eq!(parse_length("-.5in"), Some((-0.5, Unit::In)));
        assert_eq!(parse_length("50%"), Some((50.0, Unit::Percent)));
        assert_eq!(parse_length("10furlong"), None);
        assert_eq!(parse_length("wide"), None);
    }

    #[test]
    fn the_root_size_is_rewritten_in_place() {
        let text = format!("<svg {NS} width=\"40\" viewBox=\"0 0 20 10\"><g/></svg>");
        let document = roxmltree::Document::parse(&text).unwrap();
        // The width keeps its place; a missing height is put right after the tag name.
        assert_eq!(with_size(&text, &document.root_element(), 40.0, 20.0), format!("<svg height=\"20\" {NS} width=\"40\" viewBox=\"0 0 20 10\"><g/></svg>"));
        let single = "<svg width='7'/>";
        let document = roxmltree::Document::parse(single).unwrap();
        assert_eq!(with_size(single, &document.root_element(), 8.5, 3.0), "<svg height=\"3\" width='8.5'/>");
    }

    #[test]
    fn thin_diagonal_strokes_are_kept_and_leave_a_faint_even_tint() {
        let mut paths = String::new();
        for x in (-120..=120).step_by(4) {
            paths.push_str(&format!("<path d=\"M{x} 0L{} 128\"/>", x + 128));
        }
        let page = svg(
            "width=\"128\" height=\"128\"",
            &format!("<rect width=\"128\" height=\"128\" fill=\"white\"/><g fill=\"none\" stroke=\"black\" stroke-width=\"0.05\">{paths}</g>"),
        );
        let image = rasterize(&SvgFonts::none(), &page, 72.0).expect("SVG");
        assert_eq!((image.width(), image.height()), (128, 128));
        let rgba = image.rgba();
        // Each of 16 horizontal bands is a little darker than white but far from black: the hairlines are drawn, not dropped.
        for band in 0..16 {
            let rows = band * 8..band * 8 + 8;
            let sum: u64 = rows.clone().flat_map(|y| (0..128).map(move |x| (y * 128 + x) * 4)).map(|at| u64::from(rgba[at])).sum();
            let mean = sum as f64 / (8.0 * 128.0);
            assert!(mean < 255.0 && mean > 200.0, "band {band}: mean red {mean}");
        }
    }
}
