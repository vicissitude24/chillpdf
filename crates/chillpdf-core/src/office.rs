//! PDF → Excel (.xlsx) and PowerPoint (.pptx), written locally as Office Open XML.
//! Nothing leaves the device: the files are assembled here, part by part.
//! Author: Jorge Maravilla

use crate::engine::{encode_jpeg, Engine, RenderOpts};
use crate::ffi::*;
use crate::objects::FontDesc;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;

// ------------------------------------------------------------------ zip container

pub(crate) struct ZipEntry {
    name: String,
    crc: u32,
    csize: u32,
    usize: u32,
    offset: u32,
    method: u16,
}

/// Minimal ZIP writer (deflate or stored) — all an OOXML package needs.
pub(crate) struct Zip {
    out: Vec<u8>,
    entries: Vec<ZipEntry>,
    dos_time: u16,
    dos_date: u16,
}

impl Zip {
    pub(crate) fn new() -> Zip {
        use chrono::{Datelike, Timelike};
        let now = chrono::Local::now();
        let dos_date = ((((now.year() - 1980).clamp(0, 127)) as u16) << 9) | ((now.month() as u16) << 5) | now.day() as u16;
        let dos_time = ((now.hour() as u16) << 11) | ((now.minute() as u16) << 5) | (now.second() as u16 / 2);
        Zip { out: Vec::new(), entries: Vec::new(), dos_time, dos_date }
    }

    pub(crate) fn add(&mut self, name: &str, data: &[u8], compress: bool) -> Result<()> {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let (body, method) = if compress {
            let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(data)?;
            (enc.finish()?, 8u16)
        } else {
            (data.to_vec(), 0u16)
        };
        if self.out.len() + body.len() > u32::MAX as usize / 2 {
            bail!("The converted file would be too large");
        }
        let e = ZipEntry { name: name.to_string(), crc: crc.sum(), csize: body.len() as u32, usize: data.len() as u32, offset: self.out.len() as u32, method };
        let o = &mut self.out;
        o.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        o.extend_from_slice(&20u16.to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes());
        o.extend_from_slice(&e.method.to_le_bytes());
        o.extend_from_slice(&self.dos_time.to_le_bytes());
        o.extend_from_slice(&self.dos_date.to_le_bytes());
        o.extend_from_slice(&e.crc.to_le_bytes());
        o.extend_from_slice(&e.csize.to_le_bytes());
        o.extend_from_slice(&e.usize.to_le_bytes());
        o.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes());
        o.extend_from_slice(e.name.as_bytes());
        o.extend_from_slice(&body);
        self.entries.push(e);
        Ok(())
    }

    pub(crate) fn text(&mut self, name: &str, xml: &str) -> Result<()> {
        self.add(name, xml.as_bytes(), true)
    }

    pub(crate) fn finish(mut self) -> Vec<u8> {
        let cd_start = self.out.len() as u32;
        for e in &self.entries {
            let o = &mut self.out;
            o.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            o.extend_from_slice(&20u16.to_le_bytes());
            o.extend_from_slice(&20u16.to_le_bytes());
            o.extend_from_slice(&0u16.to_le_bytes());
            o.extend_from_slice(&e.method.to_le_bytes());
            o.extend_from_slice(&self.dos_time.to_le_bytes());
            o.extend_from_slice(&self.dos_date.to_le_bytes());
            o.extend_from_slice(&e.crc.to_le_bytes());
            o.extend_from_slice(&e.csize.to_le_bytes());
            o.extend_from_slice(&e.usize.to_le_bytes());
            o.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            o.extend_from_slice(&[0u8; 12]); // extra, comment, disk, internal + external attrs
            o.extend_from_slice(&e.offset.to_le_bytes());
            o.extend_from_slice(e.name.as_bytes());
        }
        let cd_size = self.out.len() as u32 - cd_start;
        let n = self.entries.len() as u16;
        let o = &mut self.out;
        o.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        o.extend_from_slice(&[0u8; 4]);
        o.extend_from_slice(&n.to_le_bytes());
        o.extend_from_slice(&n.to_le_bytes());
        o.extend_from_slice(&cd_size.to_le_bytes());
        o.extend_from_slice(&cd_start.to_le_bytes());
        o.extend_from_slice(&0u16.to_le_bytes());
        self.out
    }
}

/// Escape text for XML and drop the characters XML 1.0 cannot carry.
pub(crate) fn x(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' | '\n' | '\r' => o.push(c),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => o.push(c),
        }
    }
    o
}

pub(crate) fn write_out(path: &str, bytes: Vec<u8>) -> Result<()> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

pub(crate) const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
pub(crate) const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const DOC_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

pub(crate) fn core_props(title: &str, author: &str) -> String {
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    format!(
        r#"{XML}<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:title>{}</dc:title><dc:creator>{}</dc:creator><cp:lastModifiedBy>{}</cp:lastModifiedBy><dcterms:created xsi:type="dcterms:W3CDTF">{now}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{now}</dcterms:modified></cp:coreProperties>"#,
        x(title),
        x(author),
        x(author)
    )
}

pub(crate) fn app_props() -> String {
    format!(r#"{XML}<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>ChillPDF</Application></Properties>"#)
}

pub(crate) fn root_rels(main: &str) -> String {
    format!(
        r#"{XML}<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{DOC_REL}/officeDocument" Target="{main}"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="{DOC_REL}/extended-properties" Target="docProps/app.xml"/></Relationships>"#
    )
}

// ------------------------------------------------------------------ Excel

#[derive(Deserialize, Debug, Default)]
pub struct XlsxOpts {
    /// all pages on one sheet instead of one sheet per page
    #[serde(default)]
    pub single_sheet: bool,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Serialize, Debug, Default)]
pub struct XlsxResult {
    pub sheets: usize,
    pub rows: usize,
    pub cells: usize,
    /// groups of rows that were recognised as tables (aligned columns)
    pub tables: usize,
    /// pages that had no text at all (scans that were not OCR'd)
    pub empty_pages: Vec<i32>,
}

#[derive(Clone, Debug)]
pub(crate) struct Seg {
    pub(crate) x0: f64,
    pub(crate) x1: f64,
    pub(crate) text: String,
    pub(crate) bold: bool,
}

pub(crate) struct Line {
    pub(crate) y0: f64,
    pub(crate) y1: f64,
    pub(crate) segs: Vec<Seg>,
}

struct OutCell {
    col: usize,
    text: String,
    bold: bool,
    /// part of a recognised table (its length may widen the column)
    tab: bool,
}

struct SheetData {
    name: String,
    rows: Vec<Vec<OutCell>>,
    /// column widths in points, by column index
    widths: Vec<f64>,
}

/// Text lines of a page, each split into cells wherever the words are far apart.
fn page_lines(e: &mut Engine, doc: u32, page: i32) -> Result<Vec<Line>> {
    let runs = crate::text::runs(e, doc, page)?;
    let bold_boxes: Vec<VRect> = e.text_lines(doc, page)?.into_iter().filter(|l| l.font.bold).map(|l| l.rect).collect();
    let is_bold = |cx: f64, cy: f64| bold_boxes.iter().any(|r| cx >= r.x && cx <= r.x + r.w && cy >= r.y - 1.0 && cy <= r.y + r.h + 1.0);
    let mut words: Vec<&crate::text::Run> = runs.iter().filter(|r| !r.t.trim().is_empty() && r.w > 0.0 && r.h > 0.0).collect();
    words.sort_by(|a, b| (a.y + a.h / 2.0).partial_cmp(&(b.y + b.h / 2.0)).unwrap_or(std::cmp::Ordering::Equal));
    // rows: words whose vertical centres fall into the same band
    let mut rows: Vec<(f64, f64, Vec<&crate::text::Run>)> = Vec::new();
    for w in words {
        let cy = w.y + w.h / 2.0;
        match rows.last_mut() {
            Some((y0, y1, ws)) if cy < *y1 - 0.25 * (*y1 - *y0) && cy > *y0 => {
                *y0 = y0.min(w.y);
                *y1 = y1.max(w.y + w.h);
                ws.push(w);
            }
            _ => rows.push((w.y, w.y + w.h, vec![w])),
        }
    }
    let mut out = Vec::with_capacity(rows.len());
    for (y0, y1, mut ws) in rows {
        ws.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let h = y1 - y0;
        let mut segs: Vec<Seg> = Vec::new();
        for w in ws {
            let bold = is_bold(w.x + w.w / 2.0, w.y + w.h / 2.0);
            match segs.last_mut() {
                // a normal word space is about a quarter of the line height
                Some(s) if w.x - s.x1 < 0.75 * h => {
                    if w.x - s.x1 > 0.08 * h {
                        s.text.push(' ');
                    }
                    s.text.push_str(&w.t);
                    s.x1 = s.x1.max(w.x + w.w);
                    s.bold = s.bold && bold;
                }
                _ => segs.push(Seg { x0: w.x, x1: w.x + w.w, text: w.t.clone(), bold }),
            }
        }
        out.push(Line { y0, y1, segs });
    }
    Ok(out)
}

/// Column boundaries of a table block: the vertical white rivers between its cells.
fn rivers(lines: &[&Line]) -> Vec<(f64, f64)> {
    let x0 = lines.iter().flat_map(|l| l.segs.iter().map(|s| s.x0)).fold(f64::MAX, f64::min);
    let x1 = lines.iter().flat_map(|l| l.segs.iter().map(|s| s.x1)).fold(f64::MIN, f64::max);
    if x1 <= x0 {
        return vec![];
    }
    const STEP: f64 = 0.5;
    let n = ((x1 - x0) / STEP).ceil() as usize + 1;
    let mut cover = vec![0u32; n];
    for l in lines {
        for s in &l.segs {
            let a = ((s.x0 - x0) / STEP).floor().max(0.0) as usize;
            let b = (((s.x1 - x0) / STEP).ceil() as usize).min(n - 1);
            for c in &mut cover[a..=b] {
                *c += 1;
            }
        }
    }
    // a stray cell that spans two columns (a centred sub-heading) must not weld them together
    let allow = if lines.len() >= 8 { 1 } else { 0 };
    let mut cols = Vec::new();
    let mut start: Option<usize> = None;
    let mut gap = 0usize;
    for (i, &c) in cover.iter().enumerate() {
        if c > allow {
            if start.is_none() {
                start = Some(i);
            }
            gap = 0;
        } else if let Some(s) = start {
            gap += 1;
            if gap as f64 * STEP >= 2.5 {
                cols.push((x0 + s as f64 * STEP, x0 + (i - gap) as f64 * STEP));
                start = None;
                gap = 0;
            }
        }
    }
    if let Some(s) = start {
        cols.push((x0 + s as f64 * STEP, x1));
    }
    cols
}

/// Runs of rows that line up in columns: (first row, one past the last row, column bounds).
pub(crate) fn table_blocks(lines: &[Line]) -> Vec<(usize, usize, Vec<(f64, f64)>)> {
    if lines.is_empty() {
        return Vec::new();
    }
    let left = lines.iter().flat_map(|l| l.segs.first().map(|s| s.x0)).fold(f64::MAX, f64::min);
    let right = lines.iter().flat_map(|l| l.segs.last().map(|s| s.x1)).fold(f64::MIN, f64::max);
    let wide = 0.5 * (right - left);
    let tabular = |l: &Line| l.segs.len() >= 2;
    let narrow = |l: &Line| l.segs.len() == 1 && l.segs[0].x1 - l.segs[0].x0 < wide;
    // 1) table blocks: rows with several cells, plus short one-cell rows between them
    let mut blocks: Vec<(usize, usize, Vec<(f64, f64)>)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !tabular(&lines[i]) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut last_tab = i;
        while j < lines.len() && (tabular(&lines[j]) || narrow(&lines[j])) {
            let h = lines[j].y1 - lines[j].y0;
            if lines[j].y0 - lines[j - 1].y1 > 2.5 * h {
                break;
            }
            if tabular(&lines[j]) {
                last_tab = j;
            }
            j += 1;
        }
        let end = last_tab + 1; // trailing one-cell rows are ordinary text again
        let block: Vec<&Line> = lines[i..end].iter().collect();
        let cols = rivers(&block);
        // one lone row with a gap in it ("Invoice no. …      Date: …") is not a table
        if cols.len() >= 2 && block.iter().filter(|l| tabular(l)).count() >= 2 {
            blocks.push((i, end, cols));
        }
        i = end;
    }
    blocks
}

fn page_sheet(lines: &[Line], rows: &mut Vec<Vec<OutCell>>, widths: &mut Vec<f64>) -> usize {
    if lines.is_empty() {
        return 0;
    }
    let blocks = table_blocks(lines);
    // 2) the page's main grid: stray multi-part lines are dropped into its columns
    let main: Option<Vec<(f64, f64)>> = blocks.iter().max_by_key(|b| b.1 - b.0).map(|b| b.2.clone());
    // Inside a table a cell goes to the column it overlaps most (headers are often wider
    // than the numbers below them). A stray line outside a table starts in the column its
    // left edge falls in and simply runs across the later ones.
    let by_edge = |cols: &[(f64, f64)], s: &Seg| cols.iter().rposition(|c| c.0 <= s.x0 + 0.5).unwrap_or(0);
    let by_overlap = |cols: &[(f64, f64)], s: &Seg| {
        let ov = |c: &(f64, f64)| (s.x1.min(c.1) - s.x0.max(c.0)).max(0.0);
        match cols.iter().enumerate().max_by(|a, b| ov(a.1).partial_cmp(&ov(b.1)).unwrap_or(std::cmp::Ordering::Equal)) {
            Some((k, c)) if ov(c) > 0.0 => k,
            _ => by_edge(cols, s),
        }
    };
    let emit = |cols: Option<&[(f64, f64)]>, in_table: bool, l: &Line, rows: &mut Vec<Vec<OutCell>>| {
        let mut cells: Vec<OutCell> = Vec::new();
        for (k, s) in l.segs.iter().enumerate() {
            let col = match cols {
                Some(c) if in_table => by_overlap(c, s),
                Some(c) => by_edge(c, s),
                None => k,
            };
            match cells.iter_mut().find(|c| c.col == col) {
                Some(c) => {
                    c.text.push(' ');
                    c.text.push_str(&s.text);
                    c.bold = c.bold && s.bold;
                }
                None => cells.push(OutCell { col, text: s.text.clone(), bold: s.bold, tab: in_table }),
            }
        }
        rows.push(cells);
    };
    let mut bi = 0;
    let mut i = 0;
    while i < lines.len() {
        if bi < blocks.len() && blocks[bi].0 == i {
            let (_, end, cols) = &blocks[bi];
            if widths.len() < cols.len() {
                widths.resize(cols.len(), 0.0);
            }
            for (k, c) in cols.iter().enumerate() {
                let next = cols.get(k + 1).map(|n| n.0).unwrap_or(c.1 + 6.0);
                widths[k] = widths[k].max(next - c.0);
            }
            for l in &lines[i..*end] {
                emit(Some(cols), true, l, rows);
            }
            i = *end;
            bi += 1;
        } else if lines[i].segs.len() == 1 {
            // ordinary text line: one cell in column A (it simply overflows to the right)
            let s = &lines[i].segs[0];
            rows.push(vec![OutCell { col: 0, text: s.text.clone(), bold: s.bold, tab: false }]);
            i += 1;
        } else {
            emit(main.as_deref(), false, &lines[i], rows);
            i += 1;
        }
    }
    blocks.len()
}

fn col_name(mut i: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (i % 26) as u8);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap()
}

/// Recognise plain numbers: returns (value as written for the file, built-in number format id).
fn as_number(t: &str) -> Option<(String, u32)> {
    let s = t.trim();
    let (neg, s) = match s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        Some(inner) => (true, inner),
        None => match s.strip_prefix('-').or_else(|| s.strip_prefix('\u{2212}')) {
            Some(r) => (true, r),
            None => (false, s),
        },
    };
    let (pct, s) = match s.strip_suffix('%') {
        Some(r) => (true, r.trim_end()),
        None => (false, s),
    };
    if s.is_empty() || !s.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    if frac.is_some_and(|f| f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let grouped = int.contains(',');
    if grouped {
        let parts: Vec<&str> = int.split(',').collect();
        if parts[0].is_empty() || parts[0].len() > 3 || parts[1..].iter().any(|p| p.len() != 3) || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
            return None;
        }
    } else if !int.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits: String = int.chars().filter(|c| *c != ',').collect();
    // codes, phone and account numbers keep their exact digits as text
    if digits.len() > 15 || (digits.len() > 1 && digits.starts_with('0') && frac.is_none()) {
        return None;
    }
    let dec = frac.map(|f| f.len()).unwrap_or(0);
    let mut v = digits;
    if let Some(f) = frac {
        v.push('.');
        v.push_str(f);
    }
    if pct {
        let n: f64 = v.parse().ok()?;
        let n = if neg { -n } else { n } / 100.0;
        return Some((format!("{n}"), if dec == 0 { 9 } else { 10 }));
    }
    if neg {
        v.insert(0, '-');
    }
    let fmt = match (grouped, dec) {
        (true, 0) => 3,
        (true, 2) => 4,
        (false, 2) => 2,
        _ => 0,
    };
    Some((v, fmt))
}

const NUM_FMTS: [u32; 6] = [0, 2, 3, 4, 9, 10];

pub fn export_xlsx(e: &mut Engine, doc: u32, pages: &[i32], out: &str, opts: &XlsxOpts) -> Result<XlsxResult> {
    let mut res = XlsxResult::default();
    let mut sheets: Vec<SheetData> = Vec::new();
    for &pg in pages {
        let lines = page_lines(e, doc, pg)?;
        if lines.is_empty() {
            res.empty_pages.push(pg);
        }
        if opts.single_sheet {
            if sheets.is_empty() {
                sheets.push(SheetData { name: "Document".into(), rows: Vec::new(), widths: Vec::new() });
            }
            let s = &mut sheets[0];
            if !s.rows.is_empty() && !lines.is_empty() {
                s.rows.push(Vec::new());
            }
            res.tables += page_sheet(&lines, &mut s.rows, &mut s.widths);
        } else {
            let mut s = SheetData { name: format!("Page {}", pg + 1), rows: Vec::new(), widths: Vec::new() };
            res.tables += page_sheet(&lines, &mut s.rows, &mut s.widths);
            sheets.push(s);
        }
    }
    if sheets.iter().all(|s| s.rows.is_empty()) {
        bail!("No text found on these pages. If this is a scan, run OCR first (Convert → OCR).");
    }
    let font = x(opts.font.as_deref().filter(|f| !f.trim().is_empty()).unwrap_or("Montserrat"));
    let author = opts.author.clone().unwrap_or_default();
    let title = opts.title.clone().unwrap_or_default();

    let mut strings: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut zip = Zip::new();
    let mut types = format!(
        r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>"#
    );
    let mut wb_sheets = String::new();
    let mut wb_rels = String::new();
    let mut sheet_xml: Vec<String> = Vec::new();
    for (si, s) in sheets.iter().enumerate() {
        let n = si + 1;
        types.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#));
        wb_sheets.push_str(&format!(r#"<sheet name="{}" sheetId="{n}" r:id="rId{n}"/>"#, x(&s.name)));
        wb_rels.push_str(&format!(r#"<Relationship Id="rId{n}" Type="{DOC_REL}/worksheet" Target="worksheets/sheet{n}.xml"/>"#));
        let mut sx = format!(r#"{XML}<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetPr><pageSetUpPr fitToPage="1"/></sheetPr><sheetFormatPr defaultRowHeight="15"/>"#);
        if !s.widths.is_empty() {
            // widest table cell per column, so numbers never show as ####
            let mut longest = vec![0usize; s.widths.len()];
            for row in &s.rows {
                for c in row.iter().filter(|c| c.tab) {
                    if let Some(l) = longest.get_mut(c.col) {
                        *l = (*l).max(c.text.chars().count());
                    }
                }
            }
            sx.push_str("<cols>");
            for (k, w) in s.widths.iter().enumerate() {
                // points → Excel character units (a digit of the default font is ~5.6 pt wide)
                let chars = (w / 5.6).max(longest[k] as f64 * 1.2 + 2.0).clamp(6.0, 70.0);
                sx.push_str(&format!(r#"<col min="{0}" max="{0}" width="{chars:.2}" customWidth="1"/>"#, k + 1));
            }
            sx.push_str("</cols>");
        }
        sx.push_str("<sheetData>");
        for (ri, row) in s.rows.iter().enumerate() {
            if row.is_empty() {
                continue;
            }
            res.rows += 1;
            sx.push_str(&format!(r#"<row r="{}">"#, ri + 1));
            let mut cells: Vec<&OutCell> = row.iter().collect();
            cells.sort_by_key(|c| c.col);
            for c in cells {
                res.cells += 1;
                let r = format!("{}{}", col_name(c.col), ri + 1);
                let b = c.bold as usize;
                match as_number(&c.text) {
                    Some((v, fmt)) => {
                        let style = NUM_FMTS.iter().position(|f| *f == fmt).unwrap_or(0) * 2 + b;
                        sx.push_str(&format!(r#"<c r="{r}" s="{style}"><v>{v}</v></c>"#));
                    }
                    None => {
                        let id = *index.entry(c.text.clone()).or_insert_with(|| {
                            strings.push(c.text.clone());
                            strings.len() - 1
                        });
                        sx.push_str(&format!(r#"<c r="{r}" s="{b}" t="s"><v>{id}</v></c>"#));
                    }
                }
            }
            sx.push_str("</row>");
        }
        // printing: as wide as one page, as many pages long as needed
        sx.push_str(r#"</sheetData><pageMargins left="0.5" right="0.5" top="0.6" bottom="0.6" header="0.3" footer="0.3"/><pageSetup orientation="portrait" fitToWidth="1" fitToHeight="0"/></worksheet>"#);
        sheet_xml.push(sx);
    }
    types.push_str("</Types>");
    let n = sheets.len();
    wb_rels.push_str(&format!(r#"<Relationship Id="rId{}" Type="{DOC_REL}/styles" Target="styles.xml"/><Relationship Id="rId{}" Type="{DOC_REL}/sharedStrings" Target="sharedStrings.xml"/>"#, n + 1, n + 2));

    let mut xfs = String::new();
    for f in NUM_FMTS {
        for b in 0..2 {
            xfs.push_str(&format!(r#"<xf numFmtId="{f}" fontId="{b}" fillId="0" borderId="0" xfId="0" applyNumberFormat="1" applyFont="1"/>"#));
        }
    }
    let styles = format!(
        r#"{XML}<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="10"/><name val="{font}"/><family val="2"/></font><font><b/><sz val="10"/><name val="{font}"/><family val="2"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="{}">{xfs}</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#,
        NUM_FMTS.len() * 2
    );
    let mut sst = format!(r#"{XML}<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{0}" uniqueCount="{0}">"#, strings.len());
    for s in &strings {
        sst.push_str(&format!(r#"<si><t xml:space="preserve">{}</t></si>"#, x(s)));
    }
    sst.push_str("</sst>");

    zip.text("[Content_Types].xml", &types)?;
    zip.text("_rels/.rels", &root_rels("xl/workbook.xml"))?;
    zip.text("docProps/core.xml", &core_props(&title, &author))?;
    zip.text("docProps/app.xml", &app_props())?;
    zip.text(
        "xl/workbook.xml",
        &format!(r#"{XML}<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{DOC_REL}"><sheets>{wb_sheets}</sheets></workbook>"#),
    )?;
    zip.text("xl/_rels/workbook.xml.rels", &format!(r#"{XML}<Relationships xmlns="{REL_NS}">{wb_rels}</Relationships>"#))?;
    zip.text("xl/styles.xml", &styles)?;
    zip.text("xl/sharedStrings.xml", &sst)?;
    for (i, sx) in sheet_xml.iter().enumerate() {
        zip.text(&format!("xl/worksheets/sheet{}.xml", i + 1), sx)?;
    }
    write_out(out, zip.finish())?;
    res.sheets = n;
    Ok(res)
}

// ------------------------------------------------------------------ PowerPoint

#[derive(Deserialize, Debug, Default)]
pub struct PptxOpts {
    /// true: text becomes editable text boxes over a picture of everything else;
    /// false: every slide is one exact picture of the page
    #[serde(default = "yes")]
    pub editable: bool,
    #[serde(default)]
    pub dpi: Option<f64>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Debug, Default)]
pub struct PptxResult {
    pub slides: usize,
    pub text_boxes: usize,
    /// pages whose text stayed in the picture (scans, rotated or vertical text)
    pub picture_only: Vec<i32>,
}

const EMU: f64 = 12700.0;

/// The typeface name Office should use for a PDF font.
pub(crate) fn office_font(f: &FontDesc) -> String {
    let n = format!("{} {}", f.family, f.name).to_lowercase().replace([' ', '-', '_'], "");
    for (key, name) in [
        ("timesnewroman", "Times New Roman"),
        ("times", "Times New Roman"),
        ("liberationserif", "Times New Roman"),
        ("helvetica", "Arial"),
        ("arial", "Arial"),
        ("liberationsans", "Arial"),
        ("couriernew", "Courier New"),
        ("courier", "Courier New"),
        ("liberationmono", "Courier New"),
        ("calibri", "Calibri"),
        ("carlito", "Calibri"),
        ("cambria", "Cambria"),
        ("caladea", "Cambria"),
        ("montserrat", "Montserrat"),
    ] {
        if n.contains(key) {
            return name.to_string();
        }
    }
    let raw = if f.family.trim().is_empty() { f.name.as_str() } else { f.family.as_str() };
    let raw = raw.split_once('+').map(|p| p.1).unwrap_or(raw);
    let base = raw.split(['-', ',']).next().unwrap_or("").trim();
    let base = base.strip_suffix("PSMT").or_else(|| base.strip_suffix("MT")).or_else(|| base.strip_suffix("PS")).unwrap_or(base);
    if base.is_empty() {
        return if f.mono { "Courier New" } else if f.serif { "Times New Roman" } else { "Arial" }.to_string();
    }
    // "OpenSans" → "Open Sans"
    let mut out = String::new();
    let cs: Vec<char> = base.chars().collect();
    for (i, c) in cs.iter().enumerate() {
        if i > 0 && c.is_uppercase() && cs[i - 1].is_lowercase() {
            out.push(' ');
        }
        out.push(*c);
    }
    out
}

const P_NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
const GRP: &str = r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>"#;

fn theme_xml() -> String {
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
    let line = r#"<a:ln w="6350" cap="flat" cmpd="sng" algn="ctr"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln>"#;
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>";
    let fonts = r#"<a:latin typeface="Montserrat"/><a:ea typeface=""/><a:cs typeface=""/>"#;
    format!(
        r#"{XML}<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="ChillPDF"><a:themeElements><a:clrScheme name="ChillPDF"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1F2937"/></a:dk2><a:lt2><a:srgbClr val="F3F4F6"/></a:lt2><a:accent1><a:srgbClr val="0D9488"/></a:accent1><a:accent2><a:srgbClr val="2563EB"/></a:accent2><a:accent3><a:srgbClr val="D97706"/></a:accent3><a:accent4><a:srgbClr val="7C3AED"/></a:accent4><a:accent5><a:srgbClr val="DC2626"/></a:accent5><a:accent6><a:srgbClr val="16A34A"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="ChillPDF"><a:majorFont>{fonts}</a:majorFont><a:minorFont>{fonts}</a:minorFont></a:fontScheme><a:fmtScheme name="ChillPDF"><a:fillStyleLst>{fill}{fill}{fill}</a:fillStyleLst><a:lnStyleLst>{line}{line}{line}</a:lnStyleLst><a:effectStyleLst>{effect}{effect}{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}{fill}{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
    )
}

pub fn export_pptx(e: &mut Engine, doc: u32, pages: &[i32], out: &str, opts: &PptxOpts) -> Result<PptxResult> {
    if pages.is_empty() {
        bail!("No pages to convert");
    }
    let dpi = opts.dpi.unwrap_or(150.0).clamp(72.0, 300.0);
    let first = e.page_info(doc, pages[0])?;
    // PowerPoint accepts slides between 1 and 56 inches
    let fit = (1.0f64).min(4032.0 / first.w.max(first.h)).max(72.0 / first.w.min(first.h).max(1.0));
    let (sw, sh) = (first.w * fit, first.h * fit);
    let (cx, cy) = ((sw * EMU).round() as i64, (sh * EMU).round() as i64);

    // Text that becomes text boxes is taken out of a scratch copy, so the picture behind
    // the boxes shows everything else (images, lines, fills) exactly as on the page.
    let scratch = if opts.editable {
        let bytes = e.save_bytes(doc, false)?;
        let pw = e.doc(doc)?.password.clone();
        Some(e.open_bytes(bytes, "pptx-scratch", None, pw)?.id)
    } else {
        None
    };
    let result = (|| -> Result<(Zip, PptxResult)> {
        let mut res = PptxResult::default();
        let mut zip = Zip::new();
        let mut types = format!(
            r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="jpg" ContentType="image/jpeg"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>"#
        );
        let mut sld_ids = String::new();
        let mut pres_rels = format!(r#"<Relationship Id="rId1" Type="{DOC_REL}/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="{DOC_REL}/theme" Target="theme/theme1.xml"/>"#);
        for (k, &pg) in pages.iter().enumerate() {
            let n = k + 1;
            let info = e.page_info(doc, pg)?;
            let s = (sw / info.w).min(sh / info.h);
            let (ox, oy) = ((sw - info.w * s) / 2.0, (sh - info.h * s) / 2.0);
            let emu = |v: f64| (v * EMU).round() as i64;
            let mut shapes = String::new();
            let mut boxes = 0usize;
            let mut id = 3;
            let src = match scratch {
                Some(sc) => {
                    let lines = e.text_lines(doc, pg)?;
                    let paras = e.text_paragraphs(doc, pg)?;
                    let mut strip: Vec<i32> = Vec::new();
                    for para in paras.iter().filter(|p| !p.invisible && !p.text.trim().is_empty()) {
                        let Some(l0) = lines.iter().find(|l| l.ids.first() == para.lines[0].ids.first()) else { continue };
                        if l0.angle.abs() > 0.5 {
                            continue; // rotated text stays part of the picture
                        }
                        let multi = para.lines.len() > 1;
                        let lead = if multi { para.leading.max(para.size) } else { para.size * 1.2 };
                        let top = l0.by - lead + 0.22 * para.size;
                        let w = if multi { para.rect.w * 1.02 + 2.0 } else { para.rect.w + 4.0 };
                        let h = lead * para.lines.len() as f64 + 0.3 * para.size;
                        let face = x(&office_font(&para.font));
                        let color = para.color.trim_start_matches('#').to_uppercase();
                        let color = if color.len() == 6 && color.bytes().all(|b| b.is_ascii_hexdigit()) { color } else { "000000".into() };
                        shapes.push_str(&format!(
                            r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Text {}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="{}" lIns="0" tIns="0" rIns="0" bIns="0" rtlCol="0" anchor="t"><a:noAutofit/></a:bodyPr><a:lstStyle/><a:p><a:pPr><a:lnSpc><a:spcPts val="{}"/></a:lnSpc></a:pPr><a:r><a:rPr lang="en-US" sz="{}" b="{}" i="{}" dirty="0"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill><a:latin typeface="{face}"/><a:cs typeface="{face}"/></a:rPr><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>"#,
                            boxes + 1,
                            emu(ox + para.rect.x * s),
                            emu(oy + top * s),
                            emu(w * s),
                            emu(h * s),
                            if multi { "square" } else { "none" },
                            (lead * s * 100.0).round() as i64,
                            ((para.size * s * 100.0).round() as i64).clamp(100, 400_000),
                            para.font.bold as u8,
                            para.font.italic as u8,
                            x(para.text.trim())
                        ));
                        id += 1;
                        boxes += 1;
                        strip.extend(para.lines.iter().flat_map(|l| l.ids.iter().copied()));
                    }
                    if boxes == 0 {
                        res.picture_only.push(pg);
                    } else {
                        let p = e.page(sc, pg)?;
                        let b = e.b;
                        let handles: Vec<_> = strip.iter().map(|&i| unsafe { b.FPDFPage_GetObject(p, i) }).filter(|o| !o.is_null()).collect();
                        for o in handles {
                            unsafe {
                                b.FPDFPage_RemoveObject(p, o);
                                b.FPDFPageObj_Destroy(o);
                            }
                        }
                        e.commit_page(sc, pg)?;
                    }
                    sc
                }
                None => doc,
            };
            let img = e.render(src, pg, dpi / 72.0, None, RenderOpts { print: true, ..Default::default() })?;
            zip.add(&format!("ppt/media/image{n}.jpg"), &encode_jpeg(&img, 88)?, false)?;
            res.text_boxes += boxes;
            let slide = format!(
                r#"{XML}<p:sld {P_NS}><p:cSld><p:spTree>{GRP}<p:pic><p:nvPicPr><p:cNvPr id="2" name="Page {} picture"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#,
                pg + 1,
                emu(ox),
                emu(oy),
                emu(info.w * s),
                emu(info.h * s)
            );
            zip.text(&format!("ppt/slides/slide{n}.xml"), &slide)?;
            zip.text(
                &format!("ppt/slides/_rels/slide{n}.xml.rels"),
                &format!(r#"{XML}<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{DOC_REL}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="{DOC_REL}/image" Target="../media/image{n}.jpg"/></Relationships>"#),
            )?;
            types.push_str(&format!(r#"<Override PartName="/ppt/slides/slide{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#));
            sld_ids.push_str(&format!(r#"<p:sldId id="{}" r:id="rId{}"/>"#, 255 + n, n + 2));
            pres_rels.push_str(&format!(r#"<Relationship Id="rId{}" Type="{DOC_REL}/slide" Target="slides/slide{n}.xml"/>"#, n + 2));
        }
        types.push_str("</Types>");
        zip.text("[Content_Types].xml", &types)?;
        zip.text("_rels/.rels", &root_rels("ppt/presentation.xml"))?;
        zip.text("docProps/core.xml", &core_props(opts.title.as_deref().unwrap_or(""), opts.author.as_deref().unwrap_or("")))?;
        zip.text("docProps/app.xml", &app_props())?;
        zip.text(
            "ppt/presentation.xml",
            &format!(r#"{XML}<p:presentation {P_NS}><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx="{cx}" cy="{cy}"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#),
        )?;
        zip.text("ppt/_rels/presentation.xml.rels", &format!(r#"{XML}<Relationships xmlns="{REL_NS}">{pres_rels}</Relationships>"#))?;
        zip.text(
            "ppt/slideMasters/slideMaster1.xml",
            &format!(r#"{XML}<p:sldMaster {P_NS}><p:cSld><p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree>{GRP}</p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle><a:lvl1pPr><a:defRPr sz="4400"/></a:lvl1pPr></p:titleStyle><p:bodyStyle><a:lvl1pPr><a:defRPr sz="1800"/></a:lvl1pPr></p:bodyStyle><p:otherStyle><a:lvl1pPr><a:defRPr sz="1800"/></a:lvl1pPr></p:otherStyle></p:txStyles></p:sldMaster>"#),
        )?;
        zip.text(
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            &format!(r#"{XML}<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{DOC_REL}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="{DOC_REL}/theme" Target="../theme/theme1.xml"/></Relationships>"#),
        )?;
        zip.text(
            "ppt/slideLayouts/slideLayout1.xml",
            &format!(r#"{XML}<p:sldLayout {P_NS} type="blank" preserve="1"><p:cSld name="Blank"><p:spTree>{GRP}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#),
        )?;
        zip.text(
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            &format!(r#"{XML}<Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{DOC_REL}/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#),
        )?;
        zip.text("ppt/theme/theme1.xml", &theme_xml())?;
        res.slides = pages.len();
        Ok((zip, res))
    })();
    if let Some(sc) = scratch {
        let _ = e.close(sc);
    }
    let (zip, res) = result?;
    write_out(out, zip.finish())?;
    Ok(res)
}
