//! PDF page and outline encoding. The writer receives points and text, not project data.

use std::{collections::BTreeMap, fmt::Write};

use crate::{board::silkscreen::stroke_glyph, library_graphics::Fill, schematic::TextAlign};

use super::PdfError;

// Type 3 uses one byte per character. The same page can use several font dictionaries.
const CODES: usize = 255;
const GLYPH_STROKE: f64 = 70.;
/// How far [`Page::dim`] moves the current ink toward paper white: half way, so a part that is
/// not fitted still prints legibly in grey.
const DIM_TOWARD_WHITE: f64 = 0.5;

pub(crate) struct Page {
    size: [f64; 2],
    ink: String,
    /// The ink last chosen with [`Page::set_ink`], which [`Page::dim`] lightens.
    rgb: [u8; 3],
    codes: BTreeMap<(char, bool), usize>,
    glyphs: Vec<Glyph>,
    links: Vec<Link>,
}

struct Link {
    rect: [f64; 4],
    destination: usize,
}

struct Glyph {
    unicode: char,
    visible: bool,
    width: f64,
    bounds: [f64; 4],
    ink_x: [f64; 2],
    program: String,
}

impl Page {
    /// Start in PDF points with a paper-sized clip, black ink and round line ends and joins.
    pub(crate) fn new([width, height]: [f64; 2]) -> Self {
        Self {
            size: [width, height],
            ink: format!("q\n0 0 {width:.5} {height:.5} re W n\n1 J 1 j\n"),
            rgb: [0, 0, 0],
            codes: BTreeMap::new(),
            glyphs: Vec::new(),
            links: Vec::new(),
        }
    }

    /// Normalize the click region, clip it to the paper and omit empty/off-paper regions.
    pub(super) fn link(&mut self, a: [f64; 2], b: [f64; 2], destination: usize) {
        let [width, height] = self.size;
        let [left, bottom] = [a[0].min(b[0]).max(0.), a[1].min(b[1]).max(0.)];
        let [right, top] = [a[0].max(b[0]).min(width), a[1].max(b[1]).min(height)];
        if right - left >= 0.00001 && top - bottom >= 0.00001 {
            self.links.push(Link { rect: [left, bottom, right, top], destination });
        }
    }

    /// Set both stroking and nonstroking ink so strokes, fills and text share the print colour.
    pub(crate) fn set_ink(&mut self, rgb: [u8; 3]) {
        self.rgb = rgb;
        let [r, g, b] = rgb.map(|channel| f64::from(channel) / 255.);
        let _ = writeln!(self.ink, "{r:.5} {g:.5} {b:.5} RG\n{r:.5} {g:.5} {b:.5} rg");
    }

    /// With `on`, save the graphics state and print what follows in the current ink moved half
    /// way to paper white, for a part that is not fitted; without, restore the saved state and
    /// with it the full ink. Calls must pair, and [`Self::set_ink`] must not be called between.
    pub(crate) fn dim(&mut self, on: bool) {
        if !on {
            self.ink.push_str("Q\n");
            return;
        }
        let [r, g, b] = self.rgb.map(|channel| {
            let channel = f64::from(channel) / 255.;
            channel + (1. - channel) * DIM_TOWARD_WHITE
        });
        let _ = writeln!(self.ink, "q\n{r:.5} {g:.5} {b:.5} RG\n{r:.5} {g:.5} {b:.5} rg");
    }

    /// Paint a nonempty polyline. A paper fill changes only nonstroking ink, and only for
    /// this path; it must not change the outline or the colour of subsequent text.
    pub(crate) fn path(&mut self, points: impl IntoIterator<Item = [f64; 2]>, width: f64, closed: bool, fill: Fill) {
        let mut points = points.into_iter().peekable();
        if points.peek().is_none() {
            return;
        }
        if fill == Fill::Background {
            self.ink.push_str("q\n1 g\n");
        }
        let _ = writeln!(self.ink, "{width:.5} w");
        path(&mut self.ink, points);
        if closed {
            self.ink.push_str("h\n");
        }
        self.ink.push_str(match fill {
            Fill::None => "S\n",
            Fill::Solid => "B\n",
            Fill::Background => "B\nQ\n",
        });
    }

    /// Scope paper-white ink around lettering glyphs on a Solid fill, restoring the prior
    /// stroking and nonstroking ink afterwards. Viewers paint uncoloured Type 3 glyphs with
    /// either the fill or the stroke colour, so both are set inside the saved state.
    pub(super) fn lettering_white(&mut self, white: bool) {
        self.ink.push_str(if white { "q\n1 g 1 G\n" } else { "Q\n" });
    }

    /// Save the graphics state and clip later output to the rectangle between two corners, in
    /// PDF points. [`Self::restore`] ends the clip and restores colours set meanwhile.
    pub(super) fn clip_rect(&mut self, a: [f64; 2], b: [f64; 2]) {
        let [left, bottom] = [a[0].min(b[0]), a[1].min(b[1])];
        let [width, height] = [(a[0] - b[0]).abs(), (a[1] - b[1]).abs()];
        let _ = writeln!(self.ink, "q\n{left:.5} {bottom:.5} {width:.5} {height:.5} re W n");
    }

    /// Restore the graphics state saved by [`Self::clip_rect`].
    pub(super) fn restore(&mut self) {
        self.ink.push_str("Q\n");
    }

    /// The page's content stream so far, for tests that check emitted operators.
    #[cfg(test)]
    pub(super) fn ink(&self) -> &str {
        &self.ink
    }

    /// Measure a single line with the same advances used in the emitted font.
    pub(crate) fn text_width(&mut self, height: f64, text: &str) -> Result<f64, PdfError> {
        let mut width = 0.;
        for c in text.chars() {
            let i = self.code(c, true)?;
            width += self.glyphs[i].width;
        }
        Ok(width * height / 1000.)
    }

    /// Horizontal shift from advance-based alignment to the printed stroke edge.
    /// Keep the same text alignment and glyph advances in the PDF text run.
    pub(super) fn ink_shift(&mut self, height: i64, align: TextAlign, text: &str) -> Result<i64, PdfError> {
        let (mut left, mut right, mut pen) = (f64::INFINITY, f64::NEG_INFINITY, 0.);
        for c in text.chars() {
            let i = self.code(c, true)?;
            let glyph = &self.glyphs[i];
            left = left.min(pen + glyph.ink_x[0]);
            right = right.max(pen + glyph.ink_x[1]);
            pen += glyph.width;
        }
        if left > right {
            return Ok(0);
        }
        let shift = match align {
            TextAlign::Start => -left,
            TextAlign::Middle => (pen - left - right) / 2.,
            TextAlign::End => pen - right,
        };
        Ok((shift * height as f64 / 1000.).round() as i64)
    }

    /// Ink limits in downward sheet coordinates, measured from the mid-height
    /// anchor. Match the embedded font's stroke radius and outward rounding.
    /// Using one extent for the whole face keeps baselines independent of spelling.
    pub(super) fn font_vertical_bounds(height: i64) -> Result<(i64, i64), PdfError> {
        let (low, high) = crate::board::silkscreen::stroke_vertical_limits().ok_or(PdfError::FontUnavailable)?;
        let scale = 1000. - GLYPH_STROKE;
        let y = |v: f64| ((0.5 - v / 1000.) * height as f64).round() as i64;
        Ok((y((high * scale + GLYPH_STROKE / 2.).ceil()), y((low * scale - GLYPH_STROKE / 2.).floor())))
    }

    /// Emit real text. The glyph codes only address the drawn face; a ToUnicode map independently
    /// preserves the original scalars for selection and search, including missing-glyph fallbacks.
    pub(crate) fn text(&mut self, at: [f64; 2], height: f64, angle: f64, align: TextAlign, text: &str) -> Result<(), PdfError> {
        self.text_run(at, height, angle, align, text, true)
    }

    /// Emit real text as [`Self::text`] inside a marked-content span whose `/ActualText` is
    /// `actual`, so that readers search and copy `actual` in place of the printed characters, as
    /// for a value printed shortened.
    pub(crate) fn text_standing_for(
        &mut self,
        at: [f64; 2],
        height: f64,
        angle: f64,
        align: TextAlign,
        text: &str,
        actual: &str,
    ) -> Result<(), PdfError> {
        self.ink.push_str("/Span << /ActualText <FEFF");
        for unit in actual.encode_utf16() {
            let _ = write!(self.ink, "{unit:04X}");
        }
        self.ink.push_str("> >> BDC\n");
        let result = self.text_run(at, height, angle, align, text, true);
        self.ink.push_str("EMC\n");
        result
    }

    /// Emit selectable characters with the usual advances and Unicode map but no glyph ink.
    pub(crate) fn searchable_text(&mut self, at: [f64; 2], height: f64, angle: f64, align: TextAlign, text: &str) -> Result<(), PdfError> {
        self.text_run(at, height, angle, align, text, false)
    }

    /// Encode visible or blank glyphs into the same text positioning and Unicode machinery.
    fn text_run(&mut self, at: [f64; 2], height: f64, angle: f64, align: TextAlign, text: &str, visible: bool) -> Result<(), PdfError> {
        let (sin, cos) = angle.sin_cos();
        for (row, line) in text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let codes = line.chars().map(|c| self.code(c, visible)).collect::<Result<Vec<_>, _>>()?;
            let width: f64 = codes.iter().map(|&i| self.glyphs[i].width * height / 1000.).sum();
            let x = match align {
                TextAlign::Start => 0.,
                TextAlign::Middle => -width / 2.,
                TextAlign::End => -width,
            };
            let y = -height * (0.5 + 1.5 * row as f64);
            let [tx, ty] = [at[0] + cos * x - sin * y, at[1] + sin * x + cos * y];
            let _ = writeln!(self.ink, "BT\n{cos:.6} {sin:.6} {:.6} {cos:.6} {tx:.5} {ty:.5} Tm", -sin);
            for run in codes.chunk_by(|a, b| a / CODES == b / CODES) {
                let _ = write!(self.ink, "/F{} {height:.5} Tf <", run[0] / CODES);
                for &i in run {
                    let _ = write!(self.ink, "{:02X}", i % CODES + 1);
                }
                self.ink.push_str("> Tj\n");
            }
            self.ink.push_str("ET\n");
        }
        Ok(())
    }

    /// Assign each visible or blank form of a Unicode scalar in stable first-use order.
    fn code(&mut self, c: char, visible: bool) -> Result<usize, PdfError> {
        if let Some(&code) = self.codes.get(&(c, visible)) {
            return Ok(code);
        }
        let glyph = stroke_glyph(c).ok_or(PdfError::FontUnavailable)?;
        let scale = (1000. - GLYPH_STROKE) / glyph.cap_height;
        let width = (scale * glyph.advance + GLYPH_STROKE).round();
        let margin = GLYPH_STROKE / 2.;
        let [left, b, right, t] = glyph.paths.iter().flatten().fold([f64::INFINITY, 0., f64::NEG_INFINITY, 0.], |[l, b, r, t], [x, y]| {
            [
                l.min((x * scale - margin).floor()),
                b.min((y * scale - margin).floor()),
                r.max((x * scale + margin).ceil()),
                t.max((y * scale + margin).ceil()),
            ]
        });
        // The font dictionary also encloses the origin. Keep the actual edges for labels.
        let bounds = [left.min(0.), b, right.max(0.), t];
        let [l, b, r, t] = bounds;
        let mut program = format!("{width:.0} 0 {l:.0} {b:.0} {r:.0} {t:.0} d1\n{GLYPH_STROKE} w 1 J 1 j\n");
        if visible {
            for line in glyph.paths {
                if path(&mut program, line.iter().map(|[x, y]| [x * scale, y * scale])) {
                    program.push_str("S\n");
                }
            }
        }
        let code = self.glyphs.len();
        self.glyphs.push(Glyph { unicode: c, visible, width, bounds, ink_x: [left, right], program });
        self.codes.insert((c, visible), code);
        Ok(code)
    }

    /// Encode a single standalone page without an outline.
    pub(super) fn finish(self) -> Result<Vec<u8>, PdfError> {
        let mut document = Document::new();
        document.add_page(self);
        document.finish(&[])
    }
}

/// An outline entry in page order. A child refers to an earlier parent page index.
pub(crate) struct Bookmark<'a> {
    pub(crate) title: &'a str,
    pub(crate) parent: Option<usize>,
}

pub(crate) struct Document {
    objects: Objects,
    pages: Vec<usize>,
    links: Vec<(usize, Vec<Link>)>,
    regular_fonts: BTreeMap<Vec<(char, bool)>, usize>,
}

impl Document {
    /// Reserve the catalog and page tree before assigning page and resource references.
    pub(crate) fn new() -> Self {
        Self { objects: Objects(vec![String::new(); 2]), pages: Vec::new(), links: Vec::new(), regular_fonts: BTreeMap::new() }
    }

    /// Append a distinct page, reusing embedded regular subsets whose PDF codes agree.
    pub(crate) fn add_page(&mut self, mut page: Page) {
        page.ink.push_str("Q\n");
        let id = self.objects.push(String::new());
        let contents = self.objects.push(stream(&page.ink));
        let mut fonts = String::new();
        for (i, glyphs) in page.glyphs.chunks(CODES).enumerate() {
            let font = self.regular_font(glyphs);
            let _ = write!(fonts, "/F{i} {font} 0 R ");
        }
        let [width, height] = page.size;
        // The dictionary stays open until `finish` has added any link annotations.
        self.objects.fill(
            id,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width:.5} {height:.5}] /Resources << /Font << {fonts}>> >> /Contents {contents} 0 R"
            ),
        );
        self.pages.push(id);
        if !page.links.is_empty() {
            self.links.push((id, page.links));
        }
    }

    /// Share a subset only when its scalars and visible or blank glyph forms match in order.
    fn regular_font(&mut self, glyphs: &[Glyph]) -> usize {
        let codes: Vec<_> = glyphs.iter().map(|glyph| (glyph.unicode, glyph.visible)).collect();
        if let Some(&font) = self.regular_fonts.get(&codes) {
            return font;
        }
        let font = self.objects.font(glyphs);
        self.regular_fonts.insert(codes, font);
        font
    }

    /// Close the page dictionaries, tree and optional outline, then write the xref table.
    pub(crate) fn finish(mut self, bookmarks: &[Bookmark<'_>]) -> Result<Vec<u8>, PdfError> {
        self.add_annotations();
        let mut kids = String::new();
        for (i, page) in self.pages.iter().enumerate() {
            let sep = if i == 0 { "" } else { " " };
            let _ = write!(kids, "{sep}{page} 0 R");
            self.objects.append(*page, " >>");
        }
        self.objects.fill(2, format!("<< /Type /Pages /Count {} /Kids [{kids}] >>", self.pages.len()));
        let mut catalog = String::from("<< /Type /Catalog /Pages 2 0 R");
        if !bookmarks.is_empty() {
            let outline = self.add_outlines(bookmarks);
            let _ = write!(catalog, " /Outlines {outline} 0 R /PageMode /UseOutlines");
        }
        catalog.push_str(" >>");
        self.objects.fill(1, catalog);
        self.objects.encode()
    }

    /// Now that every page has an indirect reference, attach document-internal destinations.
    fn add_annotations(&mut self) {
        for (source, links) in std::mem::take(&mut self.links) {
            let mut annots = String::from(" /Annots [");
            for link in links {
                let [l, b, r, t] = link.rect;
                let Some(dest) = self.pages.get(link.destination) else {
                    debug_assert!(false, "link to missing page {}", link.destination);
                    continue;
                };
                let id = self
                    .objects
                    .push(format!("<< /Type /Annot /Subtype /Link /Rect [{l:.5} {b:.5} {r:.5} {t:.5}] /Border [0 0 0] /Dest [{dest} 0 R /Fit] >>"));
                let _ = write!(annots, "{id} 0 R ");
            }
            annots.push(']');
            self.objects.append(source, &annots);
        }
    }

    /// Emit an open outline tree, with explicit sibling/parent links and one `/Fit` per page.
    fn add_outlines(&mut self, bookmarks: &[Bookmark<'_>]) -> usize {
        debug_assert_eq!(bookmarks.len(), self.pages.len());
        let root = bookmarks.len();
        let mut edges: Vec<_> = (0..=root).map(|_| OutlineLinks::default()).collect();
        for (i, bookmark) in bookmarks.iter().enumerate().rev() {
            // Children follow their parent, so each entry's descendants are complete here.
            let parent = bookmark.parent.unwrap_or(root);
            let descendants = edges.get(i).map_or(0, |links| links.descendants);
            let next = edges.get_mut(parent).and_then(|links| {
                links.last.get_or_insert(i);
                links.descendants += 1 + descendants;
                links.first.replace(i)
            });
            if let Some(links) = edges.get_mut(i) {
                links.next = next;
            }
            if let Some(links) = next.and_then(|sibling| edges.get_mut(sibling)) {
                links.prev = Some(i);
            }
        }
        let base = self.objects.0.len() + 1;
        let entry = |index: usize| base + 1 + index;
        let mut outline = String::from("<< /Type /Outlines");
        if let Some(links) = edges.get(root) {
            links.write_children(&mut outline, entry);
        }
        outline.push_str(" >>");
        self.objects.push(outline);
        for ((bookmark, page), links) in bookmarks.iter().zip(&self.pages).zip(&edges) {
            let parent = bookmark.parent.map_or(base, entry);
            let mut item = String::from("<< /Title <FEFF");
            for unit in bookmark.title.encode_utf16() {
                let _ = write!(item, "{unit:04X}");
            }
            let _ = write!(item, "> /Parent {parent} 0 R /Dest [{page} 0 R /Fit]");
            for (name, sibling) in [("Prev", links.prev), ("Next", links.next)] {
                if let Some(sibling) = sibling {
                    let _ = write!(item, " /{name} {} 0 R", entry(sibling));
                }
            }
            links.write_children(&mut item, entry);
            item.push_str(" >>");
            self.objects.push(item);
        }
        base
    }
}

#[derive(Default)]
struct OutlineLinks {
    first: Option<usize>,
    last: Option<usize>,
    prev: Option<usize>,
    next: Option<usize>,
    descendants: usize,
}

impl OutlineLinks {
    /// Give non-leaves child references and a positive count of visible descendants.
    fn write_children(&self, out: &mut String, entry: impl Fn(usize) -> usize) {
        if let (Some(first), Some(last)) = (self.first, self.last) {
            let _ = write!(out, " /First {} 0 R /Last {} 0 R /Count {}", entry(first), entry(last), self.descendants);
        }
    }
}

/// Append PDF path operators and report whether a path was started.
fn path(out: &mut String, points: impl IntoIterator<Item = [f64; 2]>) -> bool {
    let mut points = points.into_iter();
    let Some([x, y]) = points.next() else { return false };
    let _ = writeln!(out, "{x:.5} {y:.5} m");
    for [x, y] in points {
        let _ = writeln!(out, "{x:.5} {y:.5} l");
    }
    true
}

struct Objects(Vec<String>);

impl Objects {
    /// Add an indirect object and return its one-based reference number.
    fn push(&mut self, object: String) -> usize {
        self.0.push(object);
        self.0.len()
    }

    /// Replace a reserved object by its one-based reference number. References come only from
    /// [`Objects::push`] or the two slots that [`Document::new`] reserves.
    fn fill(&mut self, id: usize, object: String) {
        let slot = id.checked_sub(1).and_then(|index| self.0.get_mut(index));
        debug_assert!(slot.is_some(), "unreserved PDF object {id}");
        if let Some(slot) = slot {
            *slot = object;
        }
    }

    /// Extend a reserved object by its one-based reference number, under the same contract as
    /// [`Objects::fill`].
    fn append(&mut self, id: usize, text: &str) {
        let slot = id.checked_sub(1).and_then(|index| self.0.get_mut(index));
        debug_assert!(slot.is_some(), "unreserved PDF object {id}");
        if let Some(slot) = slot {
            slot.push_str(text);
        }
    }

    /// Build the Type 3 CharProcs, widths and ToUnicode CMap for one code range.
    fn font(&mut self, glyphs: &[Glyph]) -> usize {
        let mut widths = String::new();
        let mut procs = String::new();
        let mut names = String::new();
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /SheetText def\n/CMapType 2 def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
        );
        let notdef = self.push(stream("0 0 d0\n"));
        let _ = write!(procs, "/.notdef {notdef} 0 R ");
        for (chunk, group) in glyphs.chunks(100).enumerate() {
            let _ = writeln!(cmap, "{} beginbfchar", group.len());
            for (i, glyph) in group.iter().enumerate() {
                let code = chunk * 100 + i + 1;
                let id = self.push(stream(&glyph.program));
                let _ = write!(procs, "/g{code} {id} 0 R ");
                let _ = write!(names, "/g{code} ");
                let _ = write!(widths, "{:.0} ", glyph.width);
                let _ = write!(cmap, "<{code:02X}> <");
                for unit in glyph.unicode.encode_utf16(&mut [0; 2]) {
                    let _ = write!(cmap, "{unit:04X}");
                }
                cmap.push_str(">\n");
            }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        let map = self.push(stream(&cmap));
        let [l, b, r, t] =
            glyphs.iter().fold([0_f64; 4], |[l, b, r, t], g| [l.min(g.bounds[0]), b.min(g.bounds[1]), r.max(g.bounds[2]), t.max(g.bounds[3])]);
        self.push(format!("<< /Type /Font /Subtype /Type3 /FontBBox [{l:.0} {b:.0} {r:.0} {t:.0}] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [1 {names}] >> /FirstChar 1 /LastChar {} /Widths [{widths}] /Resources << >> /ToUnicode {map} 0 R >>", glyphs.len()))
    }

    /// Serialize every offset in the fixed-width classic xref format without truncation.
    fn encode(self) -> Result<Vec<u8>, PdfError> {
        let mut out = String::from("%PDF-1.4\n");
        let count = self.0.len() + 1;
        let mut xref = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for (i, object) in self.0.into_iter().enumerate() {
            let _ = writeln!(xref, "{:010} 00000 n ", out.len());
            let _ = writeln!(out, "{} 0 obj\n{object}\nendobj", i + 1);
        }
        let start = out.len();
        if start as u64 >= 10_000_000_000 {
            return Err(PdfError::DocumentTooLarge);
        }
        let _ = write!(out, "{xref}trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
        Ok(out.into_bytes())
    }
}

/// Wrap an ASCII content stream; the final delimiter is not part of its declared bytes.
fn stream(content: &str) -> String {
    format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
}
