//! PDF → Word (.docx), written locally as Office Open XML — nothing leaves the device.
//!
//! The page is rebuilt as flowing, editable content: paragraphs (with font, size, colour,
//! alignment, indents and spacing taken from the page), tables (from the way text lines
//! up in columns) and pictures, in reading order. Line drawings are not carried over.
//! A second mode stores every page as an exact picture instead.
//! Author: Jorge Maravilla

use crate::engine::{encode_jpeg, encode_png, Engine, RenderOpts};
use crate::ffi::*;
use crate::office::{app_props, core_props, office_font, root_rels, table_blocks, write_out, x, Line, Seg, Zip, DOC_REL, REL_NS, XML};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Debug, Default)]
pub struct DocxOpts {
    /// every page as one exact picture (not editable) instead of flowing text
    #[serde(default)]
    pub pictures: bool,
    #[serde(default)]
    pub dpi: Option<f64>,
    /// font for text whose own font is unknown (OCR text) and the document default
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Serialize, Debug, Default)]
pub struct DocxResult {
    pub pages: usize,
    pub paragraphs: usize,
    pub tables: usize,
    pub images: usize,
    /// scanned pages whose text came from the OCR layer (the scan picture is left out)
    pub ocr_pages: Vec<i32>,
    /// pages stored as a picture: scans without OCR, or everything in picture mode
    pub picture_pages: Vec<i32>,
    /// pages with line drawings (charts, vector logos, rules) that were not carried over
    pub drawings_left_out: Vec<i32>,
    /// pages whose text sits in two or three columns and was put one column after the other
    pub column_pages: Vec<i32>,
}

// ------------------------------------------------------------------ page analysis

#[derive(Clone, PartialEq, Debug)]
struct Fmt {
    font: String,
    size: f64,
    bold: bool,
    italic: bool,
    color: String,
}

#[derive(Clone, Debug)]
struct Word {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    text: String,
    fmt: Fmt,
}

/// Words that sit next to each other on one visual line.
#[derive(Clone, Debug)]
struct Piece {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    words: Vec<Word>,
}

impl Piece {
    fn of(words: Vec<Word>) -> Piece {
        let x0 = words.iter().map(|w| w.x0).fold(f64::MAX, f64::min);
        let x1 = words.iter().map(|w| w.x1).fold(f64::MIN, f64::max);
        let y0 = words.iter().map(|w| w.y0).fold(f64::MAX, f64::min);
        let y1 = words.iter().map(|w| w.y1).fold(f64::MIN, f64::max);
        Piece { x0, x1, y0, y1, words }
    }
    fn text(&self) -> String {
        let mut t = String::new();
        for (i, w) in self.words.iter().enumerate() {
            if i > 0 && w.x0 - self.words[i - 1].x1 > 0.08 * (self.y1 - self.y0) {
                t.push(' ');
            }
            t.push_str(&w.text);
        }
        t
    }
    /// The style most of the line is set in.
    fn main_fmt(&self) -> &Fmt {
        let mut best = (0usize, &self.words[0].fmt);
        let mut i = 0;
        while i < self.words.len() {
            let f = &self.words[i].fmt;
            let mut n = 0;
            let mut j = i;
            while j < self.words.len() && &self.words[j].fmt == f {
                n += self.words[j].text.chars().count();
                j += 1;
            }
            if n > best.0 {
                best = (n, f);
            }
            i = j;
        }
        best.1
    }
    fn size(&self) -> f64 {
        self.main_fmt().size
    }
}

struct Row {
    y0: f64,
    y1: f64,
    /// split at every gap wide enough to be a table cell boundary
    cells: Vec<Piece>,
}

enum ParaKind {
    /// lines that wrap into each other
    Flow(Vec<Piece>),
    /// one line whose parts are far apart: kept on one line with tab stops
    Tabbed(Vec<Piece>),
}

struct Para {
    kind: ParaKind,
    /// the x that sits on the left margin, when it is not the page's own (text columns)
    origin: Option<f64>,
    /// right edge of the area this text wraps in
    wrap_right: f64,
    wrap_left: f64,
    /// colour behind the text when the text itself is light (white on a dark band)
    shade: Option<String>,
}

struct Table {
    cols: Vec<(f64, f64)>,
    /// rows of (column, piece)
    rows: Vec<(f64, f64, Vec<(usize, Piece)>)>,
    /// background colour of every cell, row by row (None = white)
    shades: Vec<Vec<Option<String>>>,
    /// 0 = no rules, 1 = horizontal rules only, 2 = full grid
    borders: u8,
}

/// The colour most of an area of the rendered page has, unless that is (nearly) white.
fn background(img: &crate::engine::Rgba, scale: f64, r: VRect) -> Option<String> {
    let (x0, y0) = (((r.x * scale).floor().max(0.0)) as u32, ((r.y * scale).floor().max(0.0)) as u32);
    let (x1, y1) = ((((r.x + r.w) * scale).ceil() as u32).min(img.w), (((r.y + r.h) * scale).ceil() as u32).min(img.h));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut counts: std::collections::HashMap<(u8, u8, u8), u32> = std::collections::HashMap::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * img.w + x) * 4) as usize;
            *counts.entry((img.data[i] & 0xF8, img.data[i + 1] & 0xF8, img.data[i + 2] & 0xF8)).or_default() += 1;
        }
    }
    let ((r8, g8, b8), n) = counts.into_iter().max_by_key(|c| c.1)?;
    let total = (x1 - x0) * (y1 - y0);
    if n * 2 < total || (r8 >= 232 && g8 >= 232 && b8 >= 232) {
        return None;
    }
    Some(format!("{:02X}{:02X}{:02X}", r8 | 4, g8 | 4, b8 | 4))
}

struct Picture {
    rect: VRect,
    file: String,
    full_page: bool,
}

enum Blk {
    Para(Para),
    Table(Table),
    Pic(Picture),
}

struct PageLay {
    w: f64,
    h: f64,
    blocks: Vec<Blk>,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

fn hex6(c: &str) -> String {
    let c = c.trim_start_matches('#').to_uppercase();
    if c.len() == 6 && c.bytes().all(|b| b.is_ascii_hexdigit()) {
        c
    } else {
        "000000".into()
    }
}

/// Group lines (top to bottom, one piece each) into paragraphs.
fn paragraphs(lines: Vec<Piece>, wrap: (f64, f64), origin: Option<f64>) -> Vec<Para> {
    let mut out: Vec<Vec<Piece>> = Vec::new();
    for ln in lines {
        let joins = out
            .last()
            .map(|p| {
                let prev = p.last().unwrap();
                let (fa, fb) = (prev.main_fmt(), ln.main_fmt());
                let sz = fa.size.max(fb.size);
                let same = (fa.size - fb.size).abs() <= 0.6 && fa.bold == fb.bold && fa.font == fb.font;
                let cy = |l: &Piece| (l.y0 + l.y1) / 2.0;
                let dy = cy(&ln) - cy(prev);
                let lead_ok = dy > 0.8 * sz
                    && dy < 2.1 * sz
                    && (p.len() < 2 || {
                        let l0 = cy(&p[1]) - cy(&p[0]);
                        (dy - l0).abs() < 0.22 * l0
                    });
                let left_ok = if p.len() >= 2 { (ln.x0 - p[1].x0).abs() < 0.8 * sz } else { (ln.x0 - prev.x0).abs() < 4.0 * sz };
                // the previous line stopped although this line's first word would have fitted
                let text = ln.text();
                let first = text.split_whitespace().next().unwrap_or("");
                let est = (ln.x1 - ln.x0) * (first.chars().count() as f64 + 1.0) / (text.chars().count().max(1) as f64);
                let ended_early = wrap.1 - prev.x1 > est + 0.25 * sz;
                // centred lines are their own paragraphs unless they share a centre
                same && lead_ok && left_ok && !ended_early && !crate::reflow::starts_list_item(&text)
            })
            .unwrap_or(false);
        if joins {
            out.last_mut().unwrap().push(ln);
        } else {
            out.push(vec![ln]);
        }
    }
    out.into_iter().map(|l| Para { kind: ParaKind::Flow(l), origin, wrap_left: wrap.0, wrap_right: wrap.1, shade: None }).collect()
}

/// The white gap between two text columns, if most lines of the page stay on one side of it.
fn gutter(rows: &[Row], wrap: (f64, f64)) -> Option<(f64, f64)> {
    let width = wrap.1 - wrap.0;
    if rows.len() < 6 || width < 200.0 {
        return None;
    }
    let bins = width.ceil() as usize + 1;
    let mut cover = vec![0usize; bins];
    for r in rows {
        for c in &r.cells {
            let (a, b) = (((c.x0 - wrap.0).floor().max(0.0)) as usize, ((c.x1 - wrap.0).ceil().max(0.0) as usize).min(bins - 1));
            for k in cover.iter_mut().take(b + 1).skip(a) {
                *k += 1;
            }
        }
    }
    let (lo, hi) = ((0.25 * width) as usize, (0.75 * width) as usize);
    let m = *cover[lo..=hi].iter().min()?;
    if m as f64 > 0.2 * rows.len() as f64 {
        return None;
    }
    // widest run of the emptiest bins
    let mut best = (0usize, 0usize);
    let mut k = lo;
    while k <= hi {
        if cover[k] == m {
            let s = k;
            while k <= hi && cover[k] == m {
                k += 1;
            }
            if k - s > best.1 - best.0 {
                best = (s, k);
            }
        } else {
            k += 1;
        }
    }
    if best.1 - best.0 < 8 {
        return None;
    }
    Some((wrap.0 + best.0 as f64, wrap.0 + best.1 as f64))
}

impl Engine {
    fn docx_page(&mut self, doc: u32, page: i32, default_font: &str, zip: &mut Zip, res: &mut DocxResult, pic_no: &mut usize) -> Result<PageLay> {
        let info = self.page_info(doc, page)?;
        let (pw, ph) = (info.w, info.h);
        let mut lay = PageLay { w: pw, h: ph, blocks: Vec::new(), left: f64::MAX, right: f64::MIN, top: f64::MAX, bottom: f64::MIN };
        let objs = self.list_objects(doc, page)?;
        let tls: Vec<_> = self.text_lines(doc, page)?;
        let runs = crate::text::runs(self, doc, page)?;

        // ---- words with their style
        let mut words: Vec<Word> = Vec::new();
        for r in runs.iter().filter(|r| !r.t.trim().is_empty() && r.w > 0.0 && r.h > 0.0) {
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            let hit = tls
                .iter()
                .filter(|l| cx >= l.rect.x - 1.0 && cx <= l.rect.x + l.rect.w + 1.0 && cy >= l.rect.y - 1.0 && cy <= l.rect.y + l.rect.h + 1.0)
                .min_by(|a, b| (a.rect.w * a.rect.h).partial_cmp(&(b.rect.w * b.rect.h)).unwrap_or(std::cmp::Ordering::Equal));
            let fmt = match hit {
                Some(l) if l.angle.abs() > 0.5 => continue, // rotated text is left out
                Some(l) if l.invisible => Fmt { font: default_font.to_string(), size: (l.size * 2.0).round() / 2.0, bold: false, italic: false, color: "000000".into() },
                Some(l) => Fmt { font: office_font(&l.font), size: (l.size * 2.0).round() / 2.0, bold: l.font.bold, italic: l.font.italic, color: hex6(&l.color) },
                None => Fmt { font: default_font.to_string(), size: ((r.h * 0.85) * 2.0).round() / 2.0, bold: false, italic: false, color: "000000".into() },
            };
            let fmt = Fmt { size: fmt.size.clamp(1.0, 400.0), ..fmt };
            words.push(Word { x0: r.x, x1: r.x + r.w, y0: r.y, y1: r.y + r.h, text: r.t.trim().to_string(), fmt });
        }

        // ---- pictures; a picture that fills the page means the page is a scan
        let page_area = (pw * ph).max(1.0);
        let scan = objs.iter().any(|o| o.kind == "image" && o.rect.w * o.rect.h >= 0.6 * page_area);
        let mut pics: Vec<Picture> = Vec::new();
        if scan && words.is_empty() {
            let img = self.render(doc, page, 150.0 / 72.0, None, RenderOpts { print: true, ..Default::default() })?;
            *pic_no += 1;
            let file = format!("image{}.jpg", *pic_no);
            zip.add(&format!("word/media/{file}"), &encode_jpeg(&img, 85)?, false)?;
            res.picture_pages.push(page);
            lay.blocks.push(Blk::Pic(Picture { rect: VRect { x: 0.0, y: 0.0, w: pw, h: ph }, file, full_page: true }));
            return Ok(lay);
        }
        if scan {
            res.ocr_pages.push(page);
        } else {
            for o in objs.iter().filter(|o| o.kind == "image" && o.rect.w >= 6.0 && o.rect.h >= 6.0) {
                let r = o.rect;
                // text lying on a large picture: the picture is a background, not content
                let covered = words.iter().filter(|w| (w.x0 + w.x1) / 2.0 > r.x && (w.x0 + w.x1) / 2.0 < r.x + r.w && (w.y0 + w.y1) / 2.0 > r.y && (w.y0 + w.y1) / 2.0 < r.y + r.h).count();
                if covered >= 3 && r.w * r.h > 0.2 * page_area {
                    continue;
                }
                let Ok(img) = self.extract_image_rgba(doc, page, o.idx) else { continue };
                if img.w == 0 || img.h == 0 {
                    continue;
                }
                let opaque = img.data.chunks_exact(4).all(|p| p[3] == 255);
                *pic_no += 1;
                let (file, bytes) = if opaque && (img.w as u64 * img.h as u64) > 250_000 { (format!("image{}.jpg", *pic_no), encode_jpeg(&img, 85)?) } else { (format!("image{}.png", *pic_no), encode_png(&img)?) };
                zip.add(&format!("word/media/{file}"), &bytes, false)?;
                pics.push(Picture { rect: r, file, full_page: false });
            }
        }

        // ---- rows of cells
        words.sort_by(|a, b| ((a.y0 + a.y1) / 2.0).partial_cmp(&((b.y0 + b.y1) / 2.0)).unwrap_or(std::cmp::Ordering::Equal));
        let mut bands: Vec<(f64, f64, Vec<Word>)> = Vec::new();
        for w in words {
            let cy = (w.y0 + w.y1) / 2.0;
            match bands.last_mut() {
                Some((y0, y1, ws)) if cy < *y1 - 0.25 * (*y1 - *y0) && cy > *y0 => {
                    *y0 = y0.min(w.y0);
                    *y1 = y1.max(w.y1);
                    ws.push(w);
                }
                _ => bands.push((w.y0, w.y1, vec![w])),
            }
        }
        let mut rows: Vec<Row> = Vec::new();
        for (y0, y1, mut ws) in bands {
            ws.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
            let h = y1 - y0;
            let mut cells: Vec<Vec<Word>> = Vec::new();
            for w in ws {
                match cells.last_mut() {
                    Some(c) if w.x0 - c.last().unwrap().x1 < 0.75 * h => c.push(w),
                    _ => cells.push(vec![w]),
                }
            }
            rows.push(Row { y0, y1, cells: cells.into_iter().map(Piece::of).collect() });
        }
        for r in &rows {
            for c in &r.cells {
                lay.left = lay.left.min(c.x0);
                lay.right = lay.right.max(c.x1);
            }
            lay.top = lay.top.min(r.y0);
            lay.bottom = lay.bottom.max(r.y1);
        }
        for p in &pics {
            lay.left = lay.left.min(p.rect.x);
            lay.right = lay.right.max(p.rect.x + p.rect.w);
            lay.top = lay.top.min(p.rect.y);
            lay.bottom = lay.bottom.max(p.rect.y + p.rect.h);
        }
        if lay.left > lay.right {
            return Ok(lay); // empty page
        }
        let wrap = (lay.left, lay.right);

        // ---- text set in two columns: read the left column, then the right one
        let mut col_items: Vec<(f64, Vec<Blk>)> = Vec::new();
        if let Some((g0, g1)) = gutter(&rows, wrap) {
            let crosses = |r: &Row| r.cells.iter().any(|c| c.x0 < g0 && c.x1 > g1);
            let mut keep: Vec<Row> = Vec::new();
            let mut band: Vec<Row> = Vec::new();
            let mut close = |band: &mut Vec<Row>, keep: &mut Vec<Row>, col_items: &mut Vec<(f64, Vec<Blk>)>| {
                if band.is_empty() {
                    return;
                }
                let side = |left: bool| -> Vec<Piece> {
                    band.iter()
                        .filter_map(|r| {
                            let ws: Vec<Word> = r.cells.iter().filter(|c| (c.x1 <= g0 + 0.5) == left).flat_map(|c| c.words.iter().cloned()).collect();
                            if ws.is_empty() { None } else { Some(Piece::of(ws)) }
                        })
                        .collect()
                };
                let (l, r) = (side(true), side(false));
                let span = |v: &[Piece]| (v.iter().map(|p| p.x0).fold(f64::MAX, f64::min), v.iter().map(|p| p.x1).fold(f64::MIN, f64::max));
                let stats = |v: &[Piece]| {
                    let (a, b) = span(v);
                    let n = v.len().max(1) as f64;
                    (v.iter().map(|p| (p.x1 - p.x0) / (b - a).max(1.0)).sum::<f64>() / n, v.iter().map(|p| p.words.len()).sum::<usize>() as f64 / n)
                };
                let prose = l.len() >= 5 && !r.is_empty() && {
                    let ((lf, lw), (rf, rw)) = (stats(&l), stats(&r));
                    let ((la, lb), (ra, rb)) = (span(&l), span(&r));
                    let ratio = (lb - la) / (rb - ra).max(1.0);
                    lf >= 0.72 && lw >= 4.0 && rw >= 4.0 && (r.len() < 4 || rf >= 0.72) && (0.6..=1.67).contains(&ratio)
                };
                if prose {
                    let y = band[0].y0;
                    // Both columns become one full-width flow: the right column is shifted onto
                    // the left one so indents and alignment are measured the same way.
                    let (lsp, rsp) = (span(&l), span(&r));
                    let dx = rsp.0 - lsp.0;
                    let r: Vec<Piece> = r
                        .into_iter()
                        .map(|p| {
                            Piece::of(
                                p.words
                                    .into_iter()
                                    .map(|mut w| {
                                        w.x0 -= dx;
                                        w.x1 -= dx;
                                        w
                                    })
                                    .collect(),
                            )
                        })
                        .collect();
                    let wrapc = (lsp.0, lsp.1.max(rsp.1 - dx));
                    let mut lp = paragraphs(l, wrapc, Some(lsp.0));
                    let mut rp = paragraphs(r, wrapc, Some(lsp.0));
                    // a paragraph cut by the column break is one paragraph again
                    let joins = match (lp.last(), rp.first()) {
                        (Some(Para { kind: ParaKind::Flow(a), .. }), Some(Para { kind: ParaKind::Flow(b), .. })) => {
                            let end = a.last().unwrap().text();
                            let start = b[0].text();
                            !end.trim_end().ends_with(['.', '!', '?', ':', ';']) && start.chars().next().map(|c| c.is_lowercase()).unwrap_or(false) && a[0].main_fmt() == b[0].main_fmt()
                        }
                        _ => false,
                    };
                    if joins {
                        if let (Some(Para { kind: ParaKind::Flow(a), .. }), Para { kind: ParaKind::Flow(b), .. }) = (lp.last_mut(), rp.remove(0)) {
                            a.extend(b);
                        }
                    }
                    col_items.push((y, lp.into_iter().chain(rp).map(Blk::Para).collect()));
                    band.clear();
                } else {
                    keep.append(band);
                }
            };
            for r in rows {
                if crosses(&r) {
                    close(&mut band, &mut keep, &mut col_items);
                    keep.push(r);
                } else {
                    band.push(r);
                }
            }
            close(&mut band, &mut keep, &mut col_items);
            rows = keep;
            if !col_items.is_empty() {
                res.column_pages.push(page);
            }
        }

        // ---- tables and text columns
        let lines: Vec<Line> = rows
            .iter()
            .map(|r| Line { y0: r.y0, y1: r.y1, segs: r.cells.iter().map(|c| Seg { x0: c.x0, x1: c.x1, text: c.text(), bold: c.main_fmt().bold }).collect() })
            .collect();
        let tblocks = table_blocks(&lines);
        let col_of = |cols: &[(f64, f64)], c: &Piece| {
            let ov = |k: &(f64, f64)| (c.x1.min(k.1) - c.x0.max(k.0)).max(0.0);
            match cols.iter().enumerate().max_by(|a, b| ov(a.1).partial_cmp(&ov(b.1)).unwrap_or(std::cmp::Ordering::Equal)) {
                Some((k, col)) if ov(col) > 0.0 => k,
                _ => cols.iter().rposition(|k| k.0 <= c.x0 + 0.5).unwrap_or(0),
            }
        };
        // ordered top-level items: (top y, blocks)
        let mut seq: Vec<(f64, Vec<Blk>)> = Vec::new();
        let mut table_boxes: Vec<VRect> = Vec::new();
        let mut pending: Vec<Piece> = Vec::new(); // single-piece lines waiting to become paragraphs
        let flush = |pending: &mut Vec<Piece>, seq: &mut Vec<(f64, Vec<Blk>)>| {
            if pending.is_empty() {
                return;
            }
            for p in paragraphs(std::mem::take(pending), wrap, None) {
                let y = match &p.kind {
                    ParaKind::Flow(l) | ParaKind::Tabbed(l) => l[0].y0,
                };
                seq.push((y, vec![Blk::Para(p)]));
            }
        };
        let mut page_img: Option<crate::engine::Rgba> = None;
        let mut bi = 0;
        let mut i = 0;
        let mut rows: Vec<Option<Row>> = rows.into_iter().map(Some).collect();
        while i < rows.len() {
            if bi < tblocks.len() && tblocks[bi].0 == i {
                let (_, end, cols) = &tblocks[bi];
                flush(&mut pending, &mut seq);
                let block: Vec<Row> = (i..*end).filter_map(|k| rows[k].take()).collect();
                let y_top = block[0].y0;
                // Is this prose set in columns rather than a table? Then every column is full of text.
                let mut fill = vec![(0.0f64, 0usize, 0usize); cols.len()];
                for r in &block {
                    for c in &r.cells {
                        let k = col_of(cols, c);
                        fill[k].0 += (c.x1 - c.x0) / (cols[k].1 - cols[k].0).max(1.0);
                        fill[k].1 += 1;
                        fill[k].2 += c.words.len();
                    }
                }
                let prose = cols.len() <= 3 && block.len() >= 5 && fill.iter().all(|f| f.1 >= 4 && f.0 / f.1 as f64 >= 0.72 && f.2 as f64 / f.1 as f64 >= 4.0);
                if prose {
                    res.column_pages.push(page);
                    let mut blks = Vec::new();
                    for (k, col) in cols.iter().enumerate() {
                        let mut col_lines: Vec<Piece> = Vec::new();
                        for r in &block {
                            let ws: Vec<Word> = r.cells.iter().filter(|c| col_of(cols, c) == k).flat_map(|c| c.words.iter().cloned()).collect();
                            if !ws.is_empty() {
                                col_lines.push(Piece::of(ws));
                            }
                        }
                        blks.extend(paragraphs(col_lines, *col, Some(col.0)).into_iter().map(Blk::Para));
                    }
                    seq.push((y_top, blks));
                } else {
                    let mut t = Table { cols: cols.clone(), rows: Vec::new(), shades: Vec::new(), borders: 0 };
                    for r in block {
                        let mut cells: Vec<(usize, Piece)> = Vec::new();
                        for c in r.cells {
                            let k = col_of(cols, &c);
                            match cells.iter_mut().find(|x| x.0 == k) {
                                Some(x) => {
                                    let mut ws = std::mem::take(&mut x.1.words);
                                    ws.extend(c.words);
                                    x.1 = Piece::of(ws);
                                }
                                None => cells.push((k, c)),
                            }
                        }
                        t.rows.push((r.y0, r.y1, cells));
                    }
                    let bx = VRect { x: cols[0].0 - 3.0, y: y_top - 3.0, w: cols[cols.len() - 1].1 - cols[0].0 + 6.0, h: t.rows.last().map(|r| r.1).unwrap_or(y_top) - y_top + 6.0 };
                    let inside: Vec<&crate::objects::ObjInfo> = objs.iter().filter(|o| o.kind == "path" && o.rect.x < bx.x + bx.w && o.rect.x + o.rect.w > bx.x && o.rect.y < bx.y + bx.h && o.rect.y + o.rect.h > bx.y).collect();
                    let vertical = inside.iter().filter(|o| o.rect.w <= 2.5 && o.rect.h > 8.0).count();
                    let horizontal = inside.iter().filter(|o| o.rect.h <= 2.5 && o.rect.w > 20.0).count();
                    t.borders = if vertical >= 2 { 2 } else if horizontal >= 2 { 1 } else { 0 };
                    // cell backgrounds (header bands, striped rows), read off the rendered page
                    if page_img.is_none() {
                        page_img = self.render(doc, page, 1.0, None, RenderOpts { print: true, ..Default::default() }).ok();
                    }
                    if let Some(img) = &page_img {
                        for (y0, y1, _) in &t.rows {
                            let row: Vec<Option<String>> = (0..cols.len())
                                .map(|k| {
                                    let x0 = cols[k].0 - 2.0;
                                    let x1 = cols.get(k + 1).map(|n| n.0 - 2.0).unwrap_or(cols[k].1 + 2.0);
                                    background(img, 1.0, VRect { x: x0, y: *y0 - 1.0, w: x1 - x0, h: y1 - y0 + 2.0 })
                                })
                                .collect();
                            t.shades.push(row);
                        }
                    }
                    table_boxes.push(bx);
                    res.tables += 1;
                    seq.push((y_top, vec![Blk::Table(t)]));
                }
                i = *end;
                bi += 1;
                continue;
            }
            let Some(r) = rows[i].take() else {
                i += 1;
                continue;
            };
            i += 1;
            // outside a table, close parts belong together again (stretched justified lines)
            let h = r.y1 - r.y0;
            let mut parts: Vec<Vec<Word>> = Vec::new();
            for c in r.cells {
                match parts.last_mut() {
                    Some(p) if c.x0 - p.last().unwrap().x1 < 1.6 * h => p.extend(c.words),
                    _ => parts.push(c.words),
                }
            }
            let mut parts: Vec<Piece> = parts.into_iter().map(Piece::of).collect();
            if parts.len() == 1 {
                pending.push(parts.remove(0));
            } else {
                flush(&mut pending, &mut seq);
                seq.push((r.y0, vec![Blk::Para(Para { kind: ParaKind::Tabbed(parts), origin: None, wrap_left: wrap.0, wrap_right: wrap.1, shade: None })]));
            }
        }
        flush(&mut pending, &mut seq);
        seq.extend(col_items);
        // light text needs the dark band it stood on
        let light = |c: &str| u32::from_str_radix(c, 16).map(|v| ((v >> 16) & 255) * 3 + ((v >> 8) & 255) * 6 + (v & 255) > 2000).unwrap_or(false);
        for (_, blks) in seq.iter_mut() {
            for b in blks.iter_mut() {
                let Blk::Para(p) = b else { continue };
                let (ParaKind::Flow(l) | ParaKind::Tabbed(l)) = &p.kind;
                if !l.iter().any(|x| light(&x.main_fmt().color)) {
                    continue;
                }
                if page_img.is_none() {
                    page_img = self.render(doc, page, 1.0, None, RenderOpts { print: true, ..Default::default() }).ok();
                }
                if let Some(img) = &page_img {
                    let (x0, x1) = (l.iter().map(|x| x.x0).fold(f64::MAX, f64::min), l.iter().map(|x| x.x1).fold(f64::MIN, f64::max));
                    let (y0, y1) = (l.iter().map(|x| x.y0).fold(f64::MAX, f64::min), l.iter().map(|x| x.y1).fold(f64::MIN, f64::max));
                    p.shade = background(img, 1.0, VRect { x: x0 - 1.0, y: y0 - 1.0, w: x1 - x0 + 2.0, h: y1 - y0 + 2.0 });
                }
            }
        }
        seq.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        // ---- line drawings that are not table rules
        let shapes = objs
            .iter()
            .filter(|o| o.kind == "path" && o.rect.w > 8.0 && o.rect.h > 8.0 && o.rect.w * o.rect.h < 0.9 * page_area)
            .filter(|o| !table_boxes.iter().any(|b| o.rect.x >= b.x - 4.0 && o.rect.y >= b.y - 4.0 && o.rect.x + o.rect.w <= b.x + b.w + 4.0 && o.rect.y + o.rect.h <= b.y + b.h + 4.0))
            .count();
        if shapes >= 3 {
            res.drawings_left_out.push(page);
        }

        // ---- pictures take their place by height on the page
        pics.sort_by(|a, b| a.rect.y.partial_cmp(&b.rect.y).unwrap_or(std::cmp::Ordering::Equal));
        let mut pics = pics.into_iter().peekable();
        for (y, blks) in seq {
            while pics.peek().map(|p| p.rect.y <= y).unwrap_or(false) {
                lay.blocks.push(Blk::Pic(pics.next().unwrap()));
            }
            lay.blocks.extend(blks);
        }
        lay.blocks.extend(pics.map(Blk::Pic));
        Ok(lay)
    }
}

// ------------------------------------------------------------------ WordprocessingML

const W_NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing""#;
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";

fn tw(pt: f64) -> i64 {
    (pt * 20.0).round() as i64
}

fn emu(pt: f64) -> i64 {
    (pt * 12700.0).round() as i64
}

fn rpr(f: &Fmt) -> String {
    let face = x(&f.font);
    format!(
        r#"<w:rPr><w:rFonts w:ascii="{face}" w:hAnsi="{face}" w:eastAsia="{face}" w:cs="{face}"/>{}{}<w:color w:val="{}"/><w:sz w:val="{sz}"/><w:szCs w:val="{sz}"/></w:rPr>"#,
        if f.bold { "<w:b/><w:bCs/>" } else { "" },
        if f.italic { "<w:i/><w:iCs/>" } else { "" },
        f.color,
        sz = ((f.size * 2.0).round() as i64).clamp(2, 3276)
    )
}

/// Runs for one or more lines; lines are joined with a space (none after a hyphen).
fn runs_xml(lines: &[&Piece]) -> String {
    let mut parts: Vec<(Fmt, String)> = Vec::new();
    for (li, ln) in lines.iter().enumerate() {
        for (wi, w) in ln.words.iter().enumerate() {
            let space = if wi > 0 {
                w.x0 - ln.words[wi - 1].x1 > 0.08 * (ln.y1 - ln.y0)
            } else {
                li > 0 && !parts.last().map(|p| p.1.ends_with('-')).unwrap_or(true)
            };
            match parts.last_mut() {
                Some(p) if p.0 == w.fmt => {
                    if space {
                        p.1.push(' ');
                    }
                    p.1.push_str(&w.text);
                }
                Some(p) => {
                    if space {
                        p.1.push(' ');
                    }
                    parts.push((w.fmt.clone(), w.text.clone()));
                }
                None => parts.push((w.fmt.clone(), w.text.clone())),
            }
        }
    }
    parts.iter().map(|(f, t)| format!(r#"<w:r>{}<w:t xml:space="preserve">{}</w:t></w:r>"#, rpr(f), x(t))).collect()
}

fn drawing(rel: usize, id: usize, w: f64, h: f64, anchor_page: bool) -> String {
    let (cx, cy) = (emu(w).max(1), emu(h).max(1));
    let graphic = format!(
        r#"<a:graphic xmlns:a="{A_NS}"><a:graphicData uri="{PIC_NS}"><pic:pic xmlns:pic="{PIC_NS}"><pic:nvPicPr><pic:cNvPr id="{id}" name="Picture {id}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId{rel}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>"#
    );
    if anchor_page {
        format!(
            r#"<w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapNone/><wp:docPr id="{id}" name="Picture {id}"/><wp:cNvGraphicFramePr/>{graphic}</wp:anchor></w:drawing></w:r>"#
        )
    } else {
        format!(
            r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:docPr id="{id}" name="Picture {id}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a="{A_NS}" noChangeAspect="1"/></wp:cNvGraphicFramePr>{graphic}</wp:inline></w:drawing></w:r>"#
        )
    }
}

struct Sect {
    w: f64,
    h: f64,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

impl Sect {
    fn xml(&self, last: bool) -> String {
        format!(
            r#"<w:sectPr>{}<w:pgSz w:w="{}" w:h="{}"{}/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr>"#,
            if last { "" } else { r#"<w:type w:val="nextPage"/>"# },
            tw(self.w),
            tw(self.h),
            if self.w > self.h { r#" w:orient="landscape""# } else { "" },
            tw(self.top),
            tw(self.right),
            tw(self.bottom),
            tw(self.left)
        )
    }
}

/// Body XML of one page. `brk` = this page starts on a new page of the same section.
fn page_xml(lay: &PageLay, s: &Sect, brk: bool, rels: &mut Vec<String>, res: &mut DocxResult, next_id: &mut usize) -> String {
    let mut out = String::new();
    let mut brk = if brk { "<w:pageBreakBefore/>" } else { "" };
    let usable = s.w - s.left - s.right;
    let mut cursor = s.top; // bottom of what has been placed so far
    let mut after_table = false;
    if lay.blocks.is_empty() {
        return format!(r#"<w:p><w:pPr>{brk}<w:spacing w:before="0" w:after="0"/></w:pPr></w:p>"#);
    }
    for b in &lay.blocks {
        match b {
            Blk::Pic(p) => {
                rels.push(p.file.clone());
                let rel = rels.len();
                *next_id += 1;
                if p.full_page {
                    out.push_str(&format!(r#"<w:p><w:pPr>{brk}<w:spacing w:before="0" w:after="0"/></w:pPr>{}</w:p>"#, drawing(rel, *next_id, lay.w, lay.h, true)));
                } else {
                    // keep the picture inside the text area
                    let scale = (usable / p.rect.w).min(1.0);
                    let (w, h) = (p.rect.w * scale, p.rect.h * scale);
                    let (l, r) = (p.rect.x - s.left, s.w - s.right - (p.rect.x + p.rect.w));
                    let (jc, ind) = if l > 0.05 * usable && (l - r).abs() < 0.04 * usable { ("center", 0.0) } else { ("left", l.max(0.0).min((usable - w).max(0.0))) };
                    out.push_str(&format!(
                        r#"<w:p><w:pPr>{brk}<w:spacing w:before="{}" w:after="0"/><w:ind w:left="{}"/><w:jc w:val="{jc}"/></w:pPr>{}</w:p>"#,
                        tw((p.rect.y - cursor).clamp(0.0, 400.0)),
                        tw(ind),
                        drawing(rel, *next_id, w, h, false)
                    ));
                    res.images += 1;
                    cursor = p.rect.y + p.rect.h;
                }
                after_table = false;
            }
            Blk::Table(t) => {
                if !brk.is_empty() {
                    // a table cannot carry the page break itself
                    out.push_str(&format!(r#"<w:p><w:pPr>{brk}<w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/></w:pPr></w:p>"#));
                } else if after_table || t.rows.first().map(|r| r.0 - cursor > 1.0).unwrap_or(false) {
                    // the gap above the table (and the paragraph Word needs between two tables)
                    let gap = t.rows.first().map(|r| r.0 - cursor).unwrap_or(0.0).clamp(1.0, 400.0);
                    out.push_str(&format!(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="{}" w:lineRule="exact"/></w:pPr></w:p>"#, tw(gap).max(20)));
                }
                const PAD: f64 = 2.0;
                let starts: Vec<f64> = t.cols.iter().map(|c| c.0 - PAD).collect();
                let widths: Vec<f64> = (0..t.cols.len()).map(|k| if k + 1 < starts.len() { starts[k + 1] - starts[k] } else { (t.cols[k].1 - t.cols[k].0) * 1.03 + 4.0 * PAD }).collect();
                let total: f64 = widths.iter().sum();
                let b = |n: &str| format!(r#"<w:{n} w:val="single" w:sz="4" w:space="0" w:color="A0A0A0"/>"#);
                let border = match t.borders {
                    2 => format!("<w:tblBorders>{}{}{}{}{}{}</w:tblBorders>", b("top"), b("left"), b("bottom"), b("right"), b("insideH"), b("insideV")),
                    1 => format!("<w:tblBorders>{}{}{}</w:tblBorders>", b("top"), b("bottom"), b("insideH")),
                    _ => String::new(),
                };
                // a column is aligned the way its cells line up
                let col_jc: Vec<Option<&str>> = (0..t.cols.len())
                    .map(|k| {
                        let cells: Vec<&Piece> = t.rows.iter().filter_map(|r| r.2.iter().find(|c| c.0 == k).map(|c| &c.1)).collect();
                        if cells.len() < 2 {
                            return None;
                        }
                        let spread = |f: &dyn Fn(&Piece) -> f64| cells.iter().map(|c| f(c)).fold(f64::MIN, f64::max) - cells.iter().map(|c| f(c)).fold(f64::MAX, f64::min);
                        let (ls, rs, cs) = (spread(&|c| c.x0), spread(&|c| c.x1), spread(&|c| (c.x0 + c.x1) / 2.0));
                        if ls <= 1.5 {
                            Some("left")
                        } else if rs <= 1.5 {
                            Some("right")
                        } else if cs <= 1.5 {
                            Some("center")
                        } else {
                            None
                        }
                    })
                    .collect();
                out.push_str(&format!(
                    r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:tblInd w:w="{}" w:type="dxa"/>{border}<w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="{pad}" w:type="dxa"/><w:right w:w="{pad}" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid>{}</w:tblGrid>"#,
                    tw(total),
                    tw((starts[0] - s.left).max(0.0)),
                    widths.iter().map(|w| format!(r#"<w:gridCol w:w="{}"/>"#, tw(*w))).collect::<String>(),
                    pad = tw(PAD)
                ));
                for (ri, (y0, y1, cells)) in t.rows.iter().enumerate() {
                    let pitch = t.rows.get(ri + 1).map(|n| (n.0 + n.1) / 2.0 - (y0 + y1) / 2.0).unwrap_or((y1 - y0) * 1.25).max(y1 - y0);
                    out.push_str(&format!(r#"<w:tr><w:trPr><w:trHeight w:val="{}" w:hRule="atLeast"/></w:trPr>"#, tw(pitch)));
                    for k in 0..t.cols.len() {
                        let shd = match t.shades.get(ri).and_then(|r| r.get(k)).and_then(|c| c.as_ref()) {
                            Some(c) => format!(r#"<w:shd w:val="clear" w:color="auto" w:fill="{c}"/>"#),
                            None => String::new(),
                        };
                        out.push_str(&format!(r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/>{shd}<w:noWrap/></w:tcPr>"#, tw(widths[k])));
                        match cells.iter().find(|c| c.0 == k) {
                            Some((_, c)) => {
                                let (l, r) = (c.x0 - t.cols[k].0, t.cols[k].1 - c.x1);
                                let jc = match col_jc[k] {
                                    Some(j) => j,
                                    None if r < 2.0 && l > 4.0 => "right",
                                    None if l > 4.0 && (l - r).abs() < 2.0 => "center",
                                    None => "left",
                                };
                                out.push_str(&format!(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0"/><w:jc w:val="{jc}"/></w:pPr>{}</w:p>"#, runs_xml(&[c])));
                            }
                            None => out.push_str(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0"/></w:pPr></w:p>"#),
                        }
                        out.push_str("</w:tc>");
                    }
                    out.push_str("</w:tr>");
                }
                out.push_str("</w:tbl>");
                cursor = t.rows.last().map(|r| r.1).unwrap_or(cursor);
                after_table = true;
            }
            Blk::Para(p) => {
                let left0 = p.origin.unwrap_or(s.left);
                let shd = match &p.shade {
                    Some(c) => format!(r#"<w:shd w:val="clear" w:color="auto" w:fill="{c}"/>"#),
                    None => String::new(),
                };
                match &p.kind {
                    ParaKind::Tabbed(parts) => {
                        let h = parts.iter().map(|c| c.y1 - c.y0).fold(0.0, f64::max);
                        let (y0, y1) = (parts.iter().map(|c| c.y0).fold(f64::MAX, f64::min), parts.iter().map(|c| c.y1).fold(f64::MIN, f64::max));
                        let size = parts.iter().map(|c| c.size()).fold(0.0, f64::max);
                        let lead = size * 1.2;
                        let mut tabs = String::new();
                        let mut body = String::new();
                        for (k, c) in parts.iter().enumerate() {
                            if k > 0 {
                                let right = k + 1 == parts.len() && (p.wrap_right - c.x1).abs() < 3.0;
                                let pos = if right { c.x1 - left0 } else { c.x0 - left0 };
                                tabs.push_str(&format!(r#"<w:tab w:val="{}" w:pos="{}"/>"#, if right { "right" } else { "left" }, tw(pos.clamp(1.0, usable))));
                                body.push_str("<w:r><w:tab/></w:r>");
                            }
                            body.push_str(&runs_xml(&[c]));
                        }
                        let before = ((y0 - cursor) - (lead - h).max(0.0) / 2.0).clamp(0.0, 400.0);
                        out.push_str(&format!(
                            r#"<w:p><w:pPr>{brk}{shd}<w:tabs>{tabs}</w:tabs><w:spacing w:before="{}" w:after="0" w:line="{}" w:lineRule="exact"/><w:ind w:left="{}"/></w:pPr>{body}</w:p>"#,
                            tw(before),
                            tw(lead),
                            tw((parts[0].x0 - left0).max(0.0))
                        ));
                        cursor = y1;
                    }
                    ParaKind::Flow(lines) => {
                        let n = lines.len();
                        let size = lines[0].size();
                        let cy = |l: &Piece| (l.y0 + l.y1) / 2.0;
                        // line pitch: the usual distance between neighbouring lines
                        let mut steps: Vec<f64> = lines.windows(2).map(|w| cy(&w[1]) - cy(&w[0])).filter(|d| *d > 0.0 && *d < 3.0 * size).collect();
                        steps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                        let lead = steps.get(steps.len() / 2).copied().unwrap_or(size * 1.2).max(size);
                        let h0 = lines[0].y1 - lines[0].y0;
                        let gap = lines[0].y0 - cursor;
                        // text from the next column starts higher up the page: use an ordinary paragraph gap
                        let before = if p.origin.is_some() && gap < -1.0 { 0.5 * size } else { (gap - (lead - h0).max(0.0) / 2.0).clamp(0.0, 400.0) };
                        let width = p.wrap_right - p.wrap_left;
                        let max_r = lines.iter().map(|l| l.x1).fold(f64::MIN, f64::max);
                        let body_x = if n >= 2 { lines[1..].iter().map(|l| l.x0).fold(f64::MAX, f64::min) } else { lines[0].x0 };
                        let (l, r) = (lines[0].x0 - p.wrap_left, p.wrap_right - lines[0].x1);
                        let near = |a: f64, b: f64| (a - b).abs() < 0.02 * width + 1.0;
                        let centred = if n == 1 {
                            l > 0.08 * width && (l - r).abs() < 0.04 * width
                        } else {
                            let c0 = (lines[0].x0 + lines[0].x1) / 2.0;
                            lines.iter().all(|x| near((x.x0 + x.x1) / 2.0, c0)) && !lines[1..].iter().all(|x| near(x.x0, lines[1].x0) && near(lines[0].x0, x.x0))
                        };
                        let righted = !centred && if n == 1 { r < 0.02 * width && l > 0.25 * width } else { lines.iter().all(|x| near(x.x1, max_r)) && !lines.iter().all(|x| near(x.x0, lines[0].x0)) };
                        let justified = !centred && !righted && n >= 3 && lines[..n - 1].iter().all(|x| near(x.x1, max_r));
                        let (jc, ind) = if centred {
                            ("center", String::new())
                        } else if righted {
                            ("right", format!(r#"<w:ind w:right="{}"/>"#, tw(if p.origin.is_none() { (usable - (max_r - left0)).max(0.0) } else { 0.0 })))
                        } else {
                            let left = (body_x - left0).max(0.0);
                            let first = if n >= 2 { lines[0].x0 - body_x } else { 0.0 };
                            let first = if first > 1.0 {
                                format!(r#" w:firstLine="{}""#, tw(first))
                            } else if first < -1.0 && left + first >= -0.5 {
                                format!(r#" w:hanging="{}""#, tw(-first))
                            } else {
                                String::new()
                            };
                            // keep multi-line text wrapping where it wrapped on the page (with a little slack)
                            // (text taken out of columns simply uses the full width)
                            let right = if n >= 2 && p.origin.is_none() { (usable - (max_r - left0) - 0.015 * width).max(0.0) } else { 0.0 };
                            (if justified { "both" } else { "left" }, format!(r#"<w:ind w:left="{}" w:right="{}"{first}/>"#, tw(left), tw(right)))
                        };
                        let refs: Vec<&Piece> = lines.iter().collect();
                        out.push_str(&format!(
                            r#"<w:p><w:pPr>{brk}{shd}<w:spacing w:before="{}" w:after="0" w:line="{}" w:lineRule="exact"/>{ind}<w:jc w:val="{jc}"/></w:pPr>{}</w:p>"#,
                            tw(before),
                            tw(lead),
                            runs_xml(&refs)
                        ));
                        cursor = lines[n - 1].y1;
                    }
                }
                res.paragraphs += 1;
                after_table = false;
            }
        }
        brk = "";
    }
    if after_table {
        // Word needs a paragraph after the last table of a page
        out.push_str(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/></w:pPr></w:p>"#);
    }
    out
}

pub fn export_docx(e: &mut Engine, doc: u32, pages: &[i32], out: &str, opts: &DocxOpts) -> Result<DocxResult> {
    if pages.is_empty() {
        bail!("No pages to convert");
    }
    let font = opts.font.clone().filter(|f| !f.trim().is_empty()).unwrap_or_else(|| "Montserrat".into());
    let mut res = DocxResult::default();
    let mut zip = Zip::new();
    let mut pic_no = 0usize;
    let mut lays: Vec<PageLay> = Vec::with_capacity(pages.len());
    for &pg in pages {
        if opts.pictures {
            let info = e.page_info(doc, pg)?;
            let dpi = opts.dpi.unwrap_or(150.0).clamp(72.0, 300.0);
            let img = e.render(doc, pg, dpi / 72.0, None, RenderOpts { print: true, ..Default::default() })?;
            pic_no += 1;
            let file = format!("image{pic_no}.jpg");
            zip.add(&format!("word/media/{file}"), &encode_jpeg(&img, 88)?, false)?;
            res.picture_pages.push(pg);
            lays.push(PageLay { w: info.w, h: info.h, blocks: vec![Blk::Pic(Picture { rect: VRect { x: 0.0, y: 0.0, w: info.w, h: info.h }, file, full_page: true })], left: f64::MAX, right: f64::MIN, top: f64::MAX, bottom: f64::MIN });
        } else {
            lays.push(e.docx_page(doc, pg, &font, &mut zip, &mut res, &mut pic_no)?);
        }
    }
    // sections: runs of pages with the same paper size share margins
    let mut body = String::new();
    let mut rels: Vec<String> = Vec::new();
    let mut next_id = 0usize;
    let mut i = 0;
    while i < lays.len() {
        let mut j = i + 1;
        while j < lays.len() && (lays[j].w - lays[i].w).abs() < 0.5 && (lays[j].h - lays[i].h).abs() < 0.5 {
            j += 1;
        }
        let (w, h) = (lays[i].w, lays[i].h);
        let group = &lays[i..j];
        let with_content: Vec<&PageLay> = group.iter().filter(|l| l.left <= l.right).collect();
        let s = if with_content.is_empty() {
            Sect { w, h, left: 0.0, right: 0.0, top: 0.0, bottom: 0.0 }
        } else {
            let left = with_content.iter().map(|l| l.left).fold(f64::MAX, f64::min).clamp(0.0, w * 0.4);
            let right = (w - with_content.iter().map(|l| l.right).fold(f64::MIN, f64::max)).clamp(0.0, w * 0.4);
            let top = with_content.iter().map(|l| l.top).fold(f64::MAX, f64::min).clamp(0.0, h * 0.4);
            // a short bottom margin leaves room when another font runs a little longer
            let bottom = (h - with_content.iter().map(|l| l.bottom).fold(f64::MIN, f64::max)).clamp(10.0, 28.0);
            Sect { w, h, left, right, top, bottom }
        };
        for (k, lay) in group.iter().enumerate() {
            body.push_str(&page_xml(lay, &s, k > 0, &mut rels, &mut res, &mut next_id));
        }
        if j < lays.len() {
            body.push_str(&format!(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/>{}</w:pPr></w:p>"#, s.xml(false)));
        } else {
            body.push_str(&s.xml(true));
        }
        i = j;
    }
    res.pages = pages.len();
    res.column_pages.dedup();

    let face = x(&font);
    zip.text(
        "[Content_Types].xml",
        &format!(
            r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="jpg" ContentType="image/jpeg"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#
        ),
    )?;
    zip.text("_rels/.rels", &root_rels("word/document.xml"))?;
    zip.text("docProps/core.xml", &core_props(opts.title.as_deref().unwrap_or(""), opts.author.as_deref().unwrap_or("")))?;
    zip.text("docProps/app.xml", &app_props())?;
    zip.text("word/document.xml", &format!(r#"{XML}<w:document {W_NS}><w:body>{body}</w:body></w:document>"#))?;
    let mut rel_xml = format!(r#"<Relationship Id="rIdS" Type="{DOC_REL}/styles" Target="styles.xml"/><Relationship Id="rIdT" Type="{DOC_REL}/settings" Target="settings.xml"/>"#);
    for (k, f) in rels.iter().enumerate() {
        rel_xml.push_str(&format!(r#"<Relationship Id="rId{}" Type="{DOC_REL}/image" Target="media/{f}"/>"#, k + 1));
    }
    zip.text("word/_rels/document.xml.rels", &format!(r#"{XML}<Relationships xmlns="{REL_NS}">{rel_xml}</Relationships>"#))?;
    zip.text(
        "word/styles.xml",
        &format!(
            r#"{XML}<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{face}" w:hAnsi="{face}" w:eastAsia="{face}" w:cs="{face}"/><w:sz w:val="20"/><w:szCs w:val="20"/><w:lang w:val="en-US"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:before="0" w:after="0"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style><w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:uiPriority w:val="99"/><w:semiHidden/><w:unhideWhenUsed/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style></w:styles>"#
        ),
    )?;
    zip.text(
        "word/settings.xml",
        &format!(r#"{XML}<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:defaultTabStop w:val="720"/><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#),
    )?;
    write_out(out, zip.finish())?;
    Ok(res)
}
