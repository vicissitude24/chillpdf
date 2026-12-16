//! Paragraph editing with reflow, find & replace, and editable OCR text.
//!
//! * A paragraph is a run of visual lines that share a style and wrap into each other.
//!   Editing one re-wraps only from the first changed line; untouched lines keep their
//!   original objects, so nothing shifts unless it has to.
//! * OCR text is invisible text lying over a scan. Editing it "reveals" the affected
//!   lines: the scanned pixels are covered with the sampled paper colour and real text
//!   in the sampled ink colour takes their place.
//! Author: Jorge Maravilla

use crate::engine::{Engine, RenderOpts, Rgba};
use crate::ffi::*;
use crate::objects::{FontDesc, TextLine, TextStyle};
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Serialize, Debug, Clone)]
pub struct ParaLine {
    pub ids: Vec<i32>,
    pub text: String,
    pub rect: VRect,
}

#[derive(Serialize, Debug, Clone)]
pub struct Paragraph {
    pub lines: Vec<ParaLine>,
    pub text: String,
    pub rect: VRect,
    pub font: FontDesc,
    pub size: f64,
    pub color: String,
    /// baseline-to-baseline distance in points
    pub leading: f64,
    /// invisible OCR text over a scanned image
    pub invisible: bool,
}

#[derive(Serialize, Debug, Default, Clone)]
pub struct ParaEditResult {
    /// true if the original embedded font was kept for every changed line
    pub kept_font: bool,
    pub font_used: String,
    pub lines_before: usize,
    pub lines_after: usize,
    /// OCR text was turned into real, visible text
    pub revealed: bool,
    /// objects below the paragraph that were moved down to make room for new lines
    pub shifted: usize,
    /// the paragraph grew into the content below it (no room to move that down)
    pub overlaps: bool,
}

#[derive(Serialize, Debug, Default)]
pub struct ReplaceResult {
    pub replaced: usize,
    pub pages: Vec<i32>,
    /// replacements where a substitute font had to be used
    pub substituted: usize,
    /// matches that could not be replaced (they span separate text blocks)
    pub skipped: usize,
    /// replacements made in OCR text (scan pixels were replaced by real text)
    pub revealed: usize,
}

fn union(a: &VRect, b: &VRect) -> VRect {
    let (p, q) = (a.bounds(), b.bounds());
    VRect::from_bounds([p[0].min(q[0]), p[1].min(q[1]), p[2].max(q[2]), p[3].max(q[3])])
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(v[v.len() / 2])
}

/// List bullets and numbering start a new paragraph.
pub(crate) fn starts_list_item(s: &str) -> bool {
    let t = s.trim_start();
    let mut ch = t.chars();
    let Some(c0) = ch.next() else { return false };
    if "•◦▪‣·○●■□➢➤✓–—*-".contains(c0) {
        return ch.next().map(|c| c.is_whitespace()).unwrap_or(false);
    }
    // "1." "12)" "a)" "(b)"
    let head: String = t.chars().take(6).collect();
    let body = head.trim_start_matches('(');
    let n = body.chars().take_while(|c| c.is_ascii_alphanumeric()).count();
    if n == 0 || n > 3 {
        return false;
    }
    let digits = body.chars().take(n).all(|c| c.is_ascii_digit());
    let rest: Vec<char> = body.chars().skip(n).collect();
    (digits || n == 1) && matches!(rest.first(), Some('.') | Some(')')) && rest.get(1).map(|c| c.is_whitespace()).unwrap_or(false)
}

fn words(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}

/// Vertical position used to measure line spacing.
fn line_y(l: &TextLine) -> f64 {
    if l.invisible {
        l.rect.y + l.rect.h
    } else {
        l.by
    }
}

/// Greedy re-wrap that leaves the original line breaks alone wherever the text is unchanged.
/// `breaks` holds word indices that must start a new line.
fn layout(old: &[String], new_words: &[&str], breaks: &HashSet<usize>, rewrap_all: bool, avail: &dyn Fn(usize) -> f64, width: &mut dyn FnMut(&str) -> f64) -> Vec<String> {
    let n_old = old.len();
    let mut out: Vec<String> = Vec::new();
    let mut k0 = 0;
    let mut wi = 0;
    if !rewrap_all {
        while k0 < n_old {
            let ow = words(&old[k0]);
            let end = wi + ow.len();
            if ow.is_empty() || end > new_words.len() || new_words[wi..end] != ow[..] || (wi + 1..end).any(|i| breaks.contains(&i)) {
                break;
            }
            k0 += 1;
            wi = end;
        }
        // Text added after the last line should first try to fit on that line.
        if k0 == n_old && k0 > 0 && wi < new_words.len() {
            k0 -= 1;
            wi -= words(&old[k0]).len();
        }
        out.extend(old[..k0].iter().cloned());
    }
    let space = width(" ");
    let mut li = k0;
    while wi < new_words.len() {
        // Once the remaining words are exactly the remaining original lines, stop re-wrapping.
        if !rewrap_all && li > k0 && li < n_old && !breaks.iter().any(|&bk| bk > wi) {
            let tail: Vec<&str> = old[li..].iter().flat_map(|l| l.split_whitespace()).collect();
            if tail[..] == new_words[wi..] {
                out.extend(old[li..].iter().cloned());
                return out;
            }
        }
        let room = avail(li);
        let mut line = String::new();
        let mut w = 0.0;
        while wi < new_words.len() {
            if !line.is_empty() && breaks.contains(&wi) {
                break;
            }
            let ww = width(new_words[wi]);
            let add = if line.is_empty() { ww } else { space + ww };
            if !line.is_empty() && w + add > room {
                break;
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(new_words[wi]);
            w += add;
            wi += 1;
        }
        out.push(line);
        li += 1;
    }
    out
}

/// Split edited text into words plus the word indices where the user forced a line break.
fn tokenize(text: &str) -> (Vec<&str>, HashSet<usize>) {
    let mut ws = Vec::new();
    let mut breaks = HashSet::new();
    for (i, hard) in text.split('\n').enumerate() {
        let lw = words(hard);
        if i > 0 && !lw.is_empty() && !ws.is_empty() {
            breaks.insert(ws.len());
        }
        ws.extend(lw);
    }
    (ws, breaks)
}

/// Paper and ink colour of a view-space box, sampled from a rendered page.
fn sample_colors(img: &Rgba, scale: f64, r: &VRect) -> (String, String) {
    let x0 = ((r.x * scale).floor().max(0.0) as u32).min(img.w.saturating_sub(1));
    let y0 = ((r.y * scale).floor().max(0.0) as u32).min(img.h.saturating_sub(1));
    let x1 = (((r.x + r.w) * scale).ceil().max(0.0) as u32).clamp(x0 + 1, img.w);
    let y1 = (((r.y + r.h) * scale).ceil().max(0.0) as u32).clamp(y0 + 1, img.h);
    let mut px: Vec<[u8; 3]> = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * img.w + x) * 4) as usize;
            px.push([img.data[i], img.data[i + 1], img.data[i + 2]]);
        }
    }
    if px.is_empty() {
        return ("#ffffff".into(), "#000000".into());
    }
    let mut bg = [0u8; 3];
    for (c, slot) in bg.iter_mut().enumerate() {
        let mut ch: Vec<u8> = px.iter().map(|p| p[c]).collect();
        ch.sort_unstable();
        // paper is the majority; lean to the bright side of the median to avoid ink bleed
        *slot = ch[(ch.len() * 6 / 10).min(ch.len() - 1)];
    }
    let dist = |p: &[u8; 3]| (0..3).map(|c| (p[c] as i32 - bg[c] as i32).abs()).sum::<i32>();
    let mut far: Vec<&[u8; 3]> = px.iter().filter(|p| dist(p) > 90).collect();
    let ink = if far.len() * 200 < px.len() {
        [0u8; 3]
    } else {
        far.sort_by_key(|p| -dist(p));
        let take = (far.len() / 4).max(1);
        let mut acc = [0u32; 3];
        for p in &far[..take] {
            for c in 0..3 {
                acc[c] += p[c] as u32;
            }
        }
        [(acc[0] / take as u32) as u8, (acc[1] / take as u32) as u8, (acc[2] / take as u32) as u8]
    };
    (color_to_hex(bg[0] as u32, bg[1] as u32, bg[2] as u32), color_to_hex(ink[0] as u32, ink[1] as u32, ink[2] as u32))
}

fn parse_hex(c: &str) -> [u8; 3] {
    let (r, g, b) = hex_to_rgb(c);
    [r as u8, g as u8, b as u8]
}

/// Grow a view-space box until its edges are clear of ink, so a cover patch hides the whole
/// scanned line (OCR boxes are often a little tighter than the glyphs). Growth is capped so
/// the patch never eats into the neighbouring lines. Also returns the ink coverage (0..1).
fn grow_to_ink(img: &Rgba, scale: f64, r: &VRect, bg: &str) -> (VRect, f64) {
    let bg = parse_hex(bg);
    let is_ink = |x: u32, y: u32| {
        let i = ((y * img.w + x) * 4) as usize;
        (0..3).map(|c| (img.data[i + c] as i32 - bg[c] as i32).abs()).sum::<i32>() > 70
    };
    let cl = |v: f64, hi: u32| (v.max(0.0) as u32).min(hi);
    let (mut x0, mut y0) = (cl((r.x * scale).floor(), img.w - 1), cl((r.y * scale).floor(), img.h - 1));
    let (mut x1, mut y1) = (cl(((r.x + r.w) * scale).ceil(), img.w - 1).max(x0), cl(((r.y + r.h) * scale).ceil(), img.h - 1).max(y0));
    let cap_v = ((r.h * 0.45 + 1.0) * scale) as u32;
    let cap_h = ((r.h * 0.6 + 1.0) * scale) as u32;
    let row_ink = |y: u32, x0: u32, x1: u32| (x0..=x1).any(|x| is_ink(x, y));
    let col_ink = |x: u32, y0: u32, y1: u32| (y0..=y1).any(|y| is_ink(x, y));
    let mut n = 0;
    while y0 > 0 && n < cap_v && row_ink(y0, x0, x1) {
        y0 -= 1;
        n += 1;
    }
    n = 0;
    while y1 + 1 < img.h && n < cap_v && row_ink(y1, x0, x1) {
        y1 += 1;
        n += 1;
    }
    n = 0;
    while x0 > 0 && n < cap_h && col_ink(x0, y0, y1) {
        x0 -= 1;
        n += 1;
    }
    n = 0;
    while x1 + 1 < img.w && n < cap_h && col_ink(x1, y0, y1) {
        x1 += 1;
        n += 1;
    }
    let mut ink = 0usize;
    for y in y0..=y1 {
        for x in x0..=x1 {
            if is_ink(x, y) {
                ink += 1;
            }
        }
    }
    let area = ((x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize).max(1);
    (VRect { x: x0 as f64 / scale - 0.5, y: y0 as f64 / scale - 0.5, w: (x1 - x0 + 1) as f64 / scale + 1.0, h: (y1 - y0 + 1) as f64 / scale + 1.0 }, ink as f64 / area as f64)
}

impl Engine {
    /// Group the visual text lines of a page into paragraphs.
    pub fn text_paragraphs(&mut self, doc: u32, page: i32) -> Result<Vec<Paragraph>> {
        let lines = self.text_lines(doc, page)?;
        // 1) blocks: same style, regular line spacing, common left edge
        let mut blocks: Vec<Vec<TextLine>> = Vec::new();
        for ln in lines {
            let joins = blocks
                .last()
                .map(|b| {
                    let prev = b.last().unwrap();
                    let sz = prev.size.max(ln.size);
                    let same = prev.invisible == ln.invisible
                        && prev.angle.abs() < 0.5
                        && ln.angle.abs() < 0.5
                        && (prev.invisible || (prev.font.name == ln.font.name && prev.color == ln.color))
                        && (prev.size - ln.size).abs() <= if ln.invisible { 0.35 * sz } else { 0.3 };
                    let dy = line_y(&ln) - line_y(prev);
                    let lead_ok = dy > 0.85 * sz && dy < 2.1 * sz && (b.len() < 2 || {
                        let l0 = line_y(&b[1]) - line_y(&b[0]);
                        (dy - l0).abs() < if ln.invisible { 0.35 } else { 0.2 } * l0
                    });
                    let left_ok = if b.len() >= 2 { (ln.rect.x - b[1].rect.x).abs() < 0.8 * sz } else { (ln.rect.x - prev.rect.x).abs() < 4.0 * sz };
                    same && lead_ok && left_ok && !starts_list_item(&ln.text)
                })
                .unwrap_or(false);
            if joins {
                blocks.last_mut().unwrap().push(ln);
            } else {
                blocks.push(vec![ln]);
            }
        }
        // 2) split blocks where a line ends early (the next word would have fitted)
        let mut out = Vec::new();
        for block in blocks {
            let right = block.iter().map(|l| l.rect.x + l.rect.w).fold(f64::MIN, f64::max);
            let mut cur: Vec<TextLine> = Vec::new();
            for ln in block {
                if let Some(prev) = cur.last() {
                    let first = ln.text.split_whitespace().next().unwrap_or("");
                    let est = ln.rect.w * (first.chars().count() as f64 + 1.0) / (ln.text.chars().count().max(1) as f64);
                    if right - (prev.rect.x + prev.rect.w) > est + 0.25 * prev.size {
                        out.push(Self::paragraph_of(std::mem::take(&mut cur)));
                    }
                }
                cur.push(ln);
            }
            if !cur.is_empty() {
                out.push(Self::paragraph_of(cur));
            }
        }
        Ok(out)
    }

    fn paragraph_of(lines: Vec<TextLine>) -> Paragraph {
        let first = &lines[0];
        let rect = lines.iter().skip(1).fold(first.rect, |a, l| union(&a, &l.rect));
        let leading = if lines.len() >= 2 { line_y(&lines[1]) - line_y(&lines[0]) } else { first.size * 1.2 };
        Paragraph {
            text: lines.iter().map(|l| l.text.trim()).collect::<Vec<_>>().join(" "),
            rect,
            font: first.font.clone(),
            size: first.size,
            color: first.color.clone(),
            leading,
            invisible: first.invisible,
            lines: lines.into_iter().map(|l| ParaLine { ids: l.ids, text: l.text, rect: l.rect }).collect(),
        }
    }

    /// Advance width of `text` in text space for `font` at `fsize`.
    fn glyphs_width(&self, font: FPDF_FONT, text: &str, fsize: f32) -> f64 {
        let mut w = 0.0;
        for ch in text.chars() {
            let mut cw = 0f32;
            let ok = unsafe { self.b.FPDFFont_GetGlyphWidth(font, ch as u32, fsize, &mut cw) } != 0;
            w += if ok && cw > 0.0 {
                cw as f64
            } else if ch.is_whitespace() {
                fsize as f64 * 0.27
            } else {
                fsize as f64 * 0.5
            };
        }
        w
    }

    /// Replace the text of a paragraph (list of lines, each a list of object ids) and
    /// re-wrap it inside its original width.
    pub fn edit_paragraph(&mut self, doc: u32, page: i32, lines: &[Vec<i32>], new_text: &str, style: &TextStyle) -> Result<ParaEditResult> {
        if lines.is_empty() {
            bail!("Nothing selected");
        }
        self.checkpoint(doc)?;
        let r = self.edit_paragraph_inner(doc, page, lines, new_text, style, false)?;
        Ok(r)
    }

    fn edit_paragraph_inner(&mut self, doc: u32, page: i32, lines: &[Vec<i32>], new_text: &str, style: &TextStyle, force_reveal: bool) -> Result<ParaEditResult> {
        let all = self.text_lines(doc, page)?;
        let mut old: Vec<TextLine> = Vec::with_capacity(lines.len());
        for ids in lines {
            let l = all.iter().find(|l| l.ids.first() == ids.first()).ok_or_else(|| anyhow!("The text on this page changed — click the paragraph again"))?;
            old.push(l.clone());
        }
        let page_right = all.iter().filter(|l| l.invisible == old[0].invisible).map(|l| l.rect.x + l.rect.w).fold(f64::MIN, f64::max);
        let p = self.page(doc, page)?;
        let b = self.b;
        let handles: Vec<Vec<FPDF_PAGEOBJECT>> = old.iter().map(|l| l.ids.iter().map(|&i| unsafe { b.FPDFPage_GetObject(p, i) }).filter(|o| !o.is_null()).collect()).collect();
        if handles.iter().any(|h| h.is_empty()) {
            bail!("Text object not found");
        }
        if old[0].invisible {
            return self.edit_ocr_paragraph(doc, page, &old, &handles, page_right, new_text, style, force_reveal);
        }
        let info = self.page_info(doc, page)?;
        let n_old = old.len();
        let first = handles[0][0];
        let orig_font = unsafe { b.FPDFTextObj_GetFont(first) };
        let desc = self.font_desc(orig_font);
        let want_bold = style.bold.unwrap_or(desc.bold);
        let want_italic = style.italic.unwrap_or(desc.italic);
        let font_changed = want_bold != desc.bold || want_italic != desc.italic || style.family.is_some();
        let mut fsize = 0f32;
        unsafe { b.FPDFTextObj_GetFontSize(first, &mut fsize) };
        let m0 = self.obj_matrix(first);
        let color = self.fill_hex(first);
        let render_mode = unsafe { b.FPDFTextObj_GetTextRenderMode(first) };
        let ksz = match style.size {
            Some(sz) if old[0].size > 0.0 && (sz - old[0].size).abs() > 0.01 => sz / old[0].size,
            _ => 1.0,
        };
        let (new_words, breaks) = tokenize(new_text);

        // Font used for changed lines: the original when it has every glyph, else a substitute.
        let need_sub = font_changed || !self.font_covers(orig_font, new_text);
        let mut result = ParaEditResult { kept_font: !need_sub, font_used: desc.name.clone(), lines_before: n_old, ..Default::default() };
        let use_font = if need_sub {
            let entry = {
                let fam = style.family.clone();
                let idx = self.fonts();
                let e = match fam {
                    Some(f) => idx.find(&f, want_bold, want_italic, desc.serif, desc.mono),
                    None => idx.find(&desc.name, want_bold, want_italic, desc.serif, desc.mono),
                };
                e.cloned().ok_or_else(|| anyhow!("No substitute font available"))?
            };
            result.font_used = std::path::Path::new(&entry.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            self.load_font_file(doc, &entry.path)?
        } else {
            orig_font
        };

        // Width model: glyph advances scaled to view space, calibrated on the original lines
        // (covers character/word spacing the PDF may apply).
        let vs = (m0.a * m0.a + m0.b * m0.b).sqrt() * (info.m.a * info.m.a + info.m.b * info.m.b).sqrt() * ksz;
        let calib = if need_sub {
            1.0
        } else {
            median(old.iter().filter_map(|l| {
                let raw = self.glyphs_width(orig_font, l.text.trim(), fsize) * vs / ksz;
                (raw > 1.0).then(|| l.rect.w / raw)
            }).collect())
            .unwrap_or(1.0)
            .clamp(0.8, 1.4)
        };
        let right = if n_old >= 2 { old.iter().map(|l| l.rect.x + l.rect.w).fold(f64::MIN, f64::max) } else { (old[0].rect.x + old[0].rect.w).max(page_right) };
        let x_first = old[0].rect.x;
        let x_cont = if n_old >= 2 { old[1].rect.x } else { x_first };
        let avail = |li: usize| right - if li == 0 { x_first } else { x_cont } + 0.6;
        let old_texts: Vec<String> = old.iter().map(|l| l.text.clone()).collect();
        let rewrap_all = font_changed || ksz != 1.0;
        let out = {
            let mut width = |s: &str| self.glyphs_width(use_font, s, fsize) * vs * calib;
            layout(&old_texts, &new_words, &breaks, rewrap_all, &avail, &mut width)
        };
        let n_new = out.len();
        result.lines_after = n_new;

        // Line origins in user space.
        let origins: Vec<(f64, f64)> = handles.iter().map(|h| { let m = self.obj_matrix(h[0]); (m.e, m.f) }).collect();
        let o0 = origins[0];
        let ul = (m0.c * m0.c + m0.d * m0.d).sqrt().max(1e-9);
        let up = (m0.c / ul, m0.d / ul);
        let proj = |v: (f64, f64)| { let t = v.0 * up.0 + v.1 * up.1; (up.0 * t, up.1 * t) };
        let (down, along) = if n_old >= 2 {
            let s01 = (origins[1].0 - o0.0, origins[1].1 - o0.1);
            let d01 = proj(s01);
            let d = if n_old >= 3 { (origins[2].0 - origins[1].0, origins[2].1 - origins[1].1) } else { d01 };
            (d, (s01.0 - d01.0, s01.1 - d01.1, d01.0, d01.1))
        } else {
            let lead = ul * fsize as f64 * 1.2;
            let d = (-up.0 * lead, -up.1 * lead);
            (d, (0.0, 0.0, d.0, d.1))
        };
        let cont0 = (o0.0 + along.0 + along.2 * ksz, o0.1 + along.1 + along.3 * ksz);
        let target = |k: usize| if k == 0 { o0 } else { (cont0.0 + down.0 * ksz * (k - 1) as f64, cont0.1 + down.1 * ksz * (k - 1) as f64) };
        let (cr, cg, cb) = hex_to_rgb(style.color.as_deref().unwrap_or(&color));
        let h = self.doc(doc)?.handle;
        let remove = |o: FPDF_PAGEOBJECT| unsafe {
            b.FPDFPage_RemoveObject(p, o);
            b.FPDFPageObj_Destroy(o);
        };
        // New objects go right behind the paragraph's own objects, so the paragraph stays
        // one run in the content stream (reading order, later edits, text extraction).
        let insert_after = |anchor: FPDF_PAGEOBJECT, obj: FPDF_PAGEOBJECT| unsafe {
            let n = b.FPDFPage_CountObjects(p);
            match (0..n).find(|&i| b.FPDFPage_GetObject(p, i) == anchor) {
                Some(i) => {
                    if b.FPDFPage_InsertObjectAtIndex(p, obj, (i + 1) as usize) == 0 {
                        b.FPDFPage_InsertObject(p, obj);
                    }
                }
                None => {
                    b.FPDFPage_InsertObject(p, obj);
                }
            }
        };
        let mut tail: FPDF_PAGEOBJECT = *handles.last().and_then(|h| h.last()).unwrap();

        // A paragraph that grows pushes the content below it down — as far as the next gap
        // that can absorb the extra lines — when the page has room and the paragraph is not
        // boxed in by a frame or table.
        let lead_old = if n_old >= 2 { (line_y(&old[1]) - line_y(&old[0])).abs() } else { old[0].size * 1.2 };
        let grow = (n_new as f64 * ksz - n_old as f64) * lead_old;
        if grow > 0.5 && info.rot == 0 {
            let own: HashSet<i32> = old.iter().flat_map(|l| l.ids.iter().copied()).collect();
            let bottom = old.iter().map(|l| l.rect.y + l.rect.h).fold(f64::MIN, f64::max);
            let (cl, cr_) = (old.iter().map(|l| l.rect.x).fold(f64::MAX, f64::min), right);
            let objs = self.list_objects(doc, page)?;
            let in_col = |r: &VRect| r.x < cr_ - 1.0 && r.x + r.w > cl + 1.0;
            let backdrop = |r: &VRect| r.w > info.w * 0.9 && r.h > info.h * 0.9;
            let framed = objs.iter().any(|o| !own.contains(&o.idx) && o.kind != "text" && !backdrop(&o.rect) && in_col(&o.rect) && o.rect.y < bottom - 0.5 * lead_old && o.rect.y + o.rect.h > bottom + lead_old);
            let mut below: Vec<&crate::objects::ObjInfo> = objs.iter().filter(|o| !own.contains(&o.idx) && !backdrop(&o.rect) && in_col(&o.rect) && o.rect.y >= bottom - 0.3 * lead_old).collect();
            below.sort_by(|a, b| a.rect.y.partial_cmp(&b.rect.y).unwrap_or(std::cmp::Ordering::Equal));
            let first_gap = below.first().map(|o| o.rect.y - bottom).unwrap_or(f64::MAX);
            if first_gap < grow + 0.9 * lead_old {
                let mut run = bottom;
                let mut moving: Vec<i32> = Vec::new();
                for o in &below {
                    if o.rect.y - run >= grow + lead_old {
                        break;
                    }
                    moving.push(o.idx);
                    run = run.max(o.rect.y + o.rect.h);
                }
                let room = run + grow <= info.h - 12.0;
                if !framed && room {
                    let (ux, uy) = info.m.invert().apply_vec(0.0, grow);
                    for i in &moving {
                        let o = unsafe { b.FPDFPage_GetObject(p, *i) };
                        if !o.is_null() {
                            unsafe { b.FPDFPageObj_Transform(o, 1.0, 0.0, 0.0, 1.0, ux, uy) };
                        }
                    }
                    result.shifted = moving.len();
                } else {
                    result.overlaps = first_gap < grow - 0.2 * lead_old;
                }
            }
        }

        for k in 0..n_new.max(n_old) {
            if k >= n_new {
                for &o in &handles[k] {
                    remove(o);
                }
                continue;
            }
            let t = target(k);
            if k < n_old {
                let unchanged = !font_changed && words(&out[k]) == words(&old[k].text);
                let c = origins[k];
                let mut keep: Vec<FPDF_PAGEOBJECT> = handles[k].clone();
                if !unchanged {
                    if !need_sub {
                        let w = wide(&out[k]);
                        if unsafe { b.FPDFText_SetText(handles[k][0], w.as_ptr()) } == 0 {
                            bail!("PDFium rejected the edited text");
                        }
                        for &o in handles[k].iter().skip(1) {
                            remove(o);
                        }
                        keep.truncate(1);
                    } else {
                        let lm = self.obj_matrix(handles[k][0]);
                        let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, use_font, fsize) };
                        if obj.is_null() {
                            bail!("Unable to create text object");
                        }
                        let w = wide(&out[k]);
                        unsafe {
                            b.FPDFText_SetText(obj, w.as_ptr());
                            b.FPDFPageObj_SetMatrix(obj, &lm.to_fs());
                            b.FPDFTextObj_SetTextRenderMode(obj, render_mode);
                            b.FPDFPageObj_SetFillColor(obj, cr as u32, cg as u32, cb as u32, 255);
                        }
                        insert_after(*handles[k].last().unwrap(), obj);
                        for &o in &handles[k] {
                            remove(o);
                        }
                        keep = vec![obj];
                    }
                }
                let moved = (t.0 - c.0).abs() > 0.01 || (t.1 - c.1).abs() > 0.01;
                for &o in &keep {
                    if ksz != 1.0 || moved {
                        unsafe { b.FPDFPageObj_Transform(o, ksz, 0.0, 0.0, ksz, t.0 - ksz * c.0, t.1 - ksz * c.1) };
                    }
                    if style.color.is_some() {
                        unsafe { b.FPDFPageObj_SetFillColor(o, cr as u32, cg as u32, cb as u32, 255) };
                    }
                }
                if k + 1 >= n_old {
                    tail = *keep.last().unwrap();
                }
            } else {
                let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, use_font, fsize) };
                if obj.is_null() {
                    bail!("Unable to create text object");
                }
                let w = wide(&out[k]);
                let m = Mat { a: m0.a * ksz, b: m0.b * ksz, c: m0.c * ksz, d: m0.d * ksz, e: t.0, f: t.1 };
                unsafe {
                    b.FPDFText_SetText(obj, w.as_ptr());
                    b.FPDFPageObj_SetMatrix(obj, &m.to_fs());
                    b.FPDFTextObj_SetTextRenderMode(obj, render_mode);
                    b.FPDFPageObj_SetFillColor(obj, cr as u32, cg as u32, cb as u32, 255);
                }
                insert_after(tail, obj);
                tail = obj;
            }
        }
        self.commit_page(doc, page)?;
        Ok(result)
    }

    /// Edit (or just convert) OCR text: changed lines become real visible text over a
    /// patch in the paper colour; unchanged lines keep the original scan pixels.
    #[allow(clippy::too_many_arguments)]
    fn edit_ocr_paragraph(&mut self, doc: u32, page: i32, old: &[TextLine], handles: &[Vec<FPDF_PAGEOBJECT>], page_right: f64, new_text: &str, style: &TextStyle, force: bool) -> Result<ParaEditResult> {
        let n_old = old.len();
        const SCALE: f64 = 2.0;
        let img = self.render(doc, page, SCALE, None, RenderOpts { annotations: false, forms: false, grayscale: false, print: false, layers: false })?;
        // Heavy strokes in the scan mean bold type: compare the ink coverage of the lines
        // with what regular and bold faces typically produce.
        let coverage = median(old.iter().map(|l| {
            let (bg, _) = sample_colors(&img, SCALE, &l.rect);
            grow_to_ink(&img, SCALE, &l.rect, &bg).1
        }).collect())
        .unwrap_or(0.0);
        let bold = style.bold.unwrap_or(coverage > 0.33);
        let italic = style.italic.unwrap_or(false);
        let font_path = self.font_path(style.family.as_deref().unwrap_or("Liberation Sans"), bold, italic)?;
        let font = self.load_font_file(doc, &font_path)?;
        // Font size from the ink height of each line (boxes are tight around the glyphs).
        let has_desc = |s: &str| s.chars().any(|c| "gjpqy,;()[]{}|Q".contains(c));
        let has_asc = |s: &str| s.chars().any(|c| c.is_uppercase() || c.is_ascii_digit() || "bdfhklt".contains(c));
        let size = style.size.unwrap_or_else(|| {
            median(old.iter().map(|l| {
                let frac = match (has_asc(&l.text), has_desc(&l.text)) {
                    (true, true) => 0.93,
                    (true, false) => 0.73,
                    (false, true) => 0.74,
                    (false, false) => 0.53,
                };
                l.rect.h / frac
            }).collect())
            .unwrap_or(10.0)
            .clamp(4.0, 200.0)
        });
        let baseline = |l: &TextLine| l.rect.y + l.rect.h - if has_desc(&l.text) { 0.2 * size } else { 0.0 };
        let leading = if n_old >= 2 {
            median((1..n_old).map(|i| baseline(&old[i]) - baseline(&old[i - 1])).collect()).unwrap_or(size * 1.25)
        } else {
            size * 1.25
        };
        let hs = median(old.iter().filter_map(|l| {
            let nat = self.measure(&font_path, l.text.trim(), size);
            (nat > 1.0).then(|| l.rect.w / nat)
        }).collect())
        .unwrap_or(1.0)
        .clamp(0.7, 1.3);
        let right = if n_old >= 2 { old.iter().map(|l| l.rect.x + l.rect.w).fold(f64::MIN, f64::max) } else { (old[0].rect.x + old[0].rect.w).max(page_right) };
        let x_first = old[0].rect.x;
        let x_cont = if n_old >= 2 { old[1].rect.x } else { x_first };
        let avail = |li: usize| right - if li == 0 { x_first } else { x_cont } + 0.6;
        let (new_words, breaks) = tokenize(new_text);
        let old_texts: Vec<String> = old.iter().map(|l| l.text.clone()).collect();
        let restyle = style.size.is_some() || style.family.is_some() || style.bold.is_some() || style.italic.is_some();
        let out = if force {
            // straight conversion: every scanned line stays a line
            old_texts.iter().map(|t| words(t).join(" ")).collect()
        } else {
            let mut width = |s: &str| self.measure(&font_path, s, size) * hs;
            layout(&old_texts, &new_words, &breaks, restyle, &avail, &mut width)
        };
        let n_new = out.len();
        let mut result = ParaEditResult { kept_font: false, font_used: std::path::Path::new(&font_path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), lines_before: n_old, lines_after: n_new, revealed: false, ..Default::default() };

        let p = self.page(doc, page)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        // one ink colour for the whole paragraph (the darkest line is the least washed out)
        let luma = |c: &str| {
            let (r, g, b) = hex_to_rgb(c);
            r as u32 * 3 + g as u32 * 6 + b as u32
        };
        let para_ink = old.iter().map(|l| sample_colors(&img, SCALE, &l.rect).1).min_by_key(|c| luma(c)).unwrap_or_else(|| "#000000".into());
        for k in 0..n_new.max(n_old) {
            let keep = k < n_new && k < n_old && !force && !restyle && style.color.is_none() && words(&out[k]) == words(&old[k].text);
            if keep {
                continue;
            }
            if k < n_old {
                let pad = VRect { x: old[k].rect.x - 1.5, y: old[k].rect.y - 1.5, w: old[k].rect.w + 3.0, h: old[k].rect.h + 3.0 };
                let (bg, _) = sample_colors(&img, SCALE, &pad);
                let (cover, _) = grow_to_ink(&img, SCALE, &pad, &bg);
                self.add_rect(doc, page, cover, Some(&bg), None)?;
                for &o in &handles[k] {
                    unsafe {
                        b.FPDFPage_RemoveObject(p, o);
                        b.FPDFPageObj_Destroy(o);
                    }
                }
            }
            if k >= n_new || out[k].is_empty() {
                continue;
            }
            let (x, by) = if k < n_old { (old[k].rect.x, baseline(&old[k])) } else { (x_cont, baseline(&old[n_old - 1]) + leading * (k + 1 - n_old) as f64) };
            let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, font, size as f32) };
            if obj.is_null() {
                bail!("Unable to create text object");
            }
            let w = wide(&out[k]);
            let base = self.upright(doc, page, x, by)?;
            // a line whose words did not change is fitted to the width it had in the scan
            let hs = if k < n_old && words(&out[k]) == words(&old[k].text) {
                let nat = self.measure(&font_path, out[k].trim(), size);
                if nat > 1.0 { (old[k].rect.w / nat).clamp(0.6, 1.4) } else { hs }
            } else {
                hs
            };
            let m = Mat { a: base.a * hs, b: base.b * hs, ..base };
            let (r, g, bl) = hex_to_rgb(style.color.as_deref().unwrap_or(&para_ink));
            unsafe {
                b.FPDFText_SetText(obj, w.as_ptr());
                b.FPDFPageObj_SetMatrix(obj, &m.to_fs());
                b.FPDFTextObj_SetTextRenderMode(obj, TEXT_RENDER_FILL);
                b.FPDFPageObj_SetFillColor(obj, r as u32, g as u32, bl as u32, 255);
                b.FPDFPage_InsertObject(p, obj);
            }
            result.revealed = true;
        }
        self.commit_page(doc, page)?;
        Ok(result)
    }

    /// Turn the invisible OCR layer of whole pages into real, editable text.
    pub fn ocr_make_editable(&mut self, doc: u32, pages: &[i32], family: Option<String>) -> Result<usize> {
        let style = TextStyle { family, ..TextStyle::default() };
        self.checkpoint(doc)?;
        let mut n = 0;
        for &pg in pages {
            // Later paragraphs first: converting one never renumbers the objects before it.
            let paras: Vec<Paragraph> = self.text_paragraphs(doc, pg)?.into_iter().filter(|p| p.invisible).collect();
            for para in paras.iter().rev() {
                let ids: Vec<Vec<i32>> = para.lines.iter().map(|l| l.ids.clone()).collect();
                let text = para.lines.iter().map(|l| l.text.trim()).collect::<Vec<_>>().join("\n");
                let r = self.edit_paragraph_inner(doc, pg, &ids, &text, &style, true)?;
                n += r.lines_after;
            }
        }
        Ok(n)
    }

    /// Find & replace in page text. With `only`, replaces just the match nearest to that
    /// view-space box on that page (the hit currently shown by Find).
    pub fn replace_text(&mut self, doc: u32, query: &str, with: &str, match_case: bool, whole_word: bool, only: Option<(i32, VRect)>) -> Result<ReplaceResult> {
        if query.trim().is_empty() {
            bail!("Enter the text to find");
        }
        let mut pat = regex::escape(query).replace("\\ ", r"\s+").replace(' ', r"\s+");
        if whole_word {
            pat = format!(r"\b{pat}\b");
        }
        let re = regex::RegexBuilder::new(&pat).case_insensitive(!match_case).build()?;
        let total = if only.is_some() { 0 } else { crate::text::search(self, doc, query, match_case, whole_word, 100_000)?.len() };
        self.checkpoint(doc)?;
        let mut res = ReplaceResult::default();
        let pages: Vec<i32> = match &only {
            Some((pg, _)) => vec![*pg],
            None => (0..self.page_count(doc)?).collect(),
        };
        for pg in pages {
            let paras = self.text_paragraphs(doc, pg)?;
            // For a single replacement pick the paragraph + occurrence closest to the hit.
            let mut pick: Option<(usize, usize, f64)> = None;
            if let Some((_, hit)) = &only {
                let (hx, hy) = (hit.x, hit.y + hit.h / 2.0);
                for (pi, para) in paras.iter().enumerate() {
                    for (oi, m) in re.find_iter(&para.text).enumerate() {
                        // locate the line and horizontal position of this occurrence
                        let mut off = m.start();
                        let mut pos = (para.rect.x, para.rect.y);
                        for l in &para.lines {
                            let len = l.text.trim().len();
                            if off <= len {
                                pos = (l.rect.x + l.rect.w * off as f64 / len.max(1) as f64, l.rect.y + l.rect.h / 2.0);
                                break;
                            }
                            off -= len + 1;
                        }
                        let d = (pos.0 - hx).abs() + 3.0 * (pos.1 - hy).abs();
                        if pick.map(|p| d < p.2).unwrap_or(true) {
                            pick = Some((pi, oi, d));
                        }
                    }
                }
                if pick.is_none() {
                    continue;
                }
            }
            let mut touched = false;
            for (pi, para) in paras.iter().enumerate().rev() {
                let mut count = 0;
                let mut seen = 0;
                let new_text = re
                    .replace_all(&para.text, |c: &regex::Captures| {
                        let this = seen;
                        seen += 1;
                        match pick {
                            Some((ppi, poi, _)) if ppi != pi || poi != this => c[0].to_string(),
                            _ => {
                                count += 1;
                                with.to_string()
                            }
                        }
                    })
                    .into_owned();
                if count == 0 {
                    continue;
                }
                let ids: Vec<Vec<i32>> = para.lines.iter().map(|l| l.ids.clone()).collect();
                let r = self.edit_paragraph_inner(doc, pg, &ids, &new_text, &TextStyle::default(), false)?;
                res.replaced += count;
                if r.revealed {
                    res.revealed += count;
                } else if !r.kept_font {
                    res.substituted += count;
                }
                touched = true;
            }
            if touched {
                res.pages.push(pg);
            }
        }
        res.skipped = total.saturating_sub(res.replaced);
        Ok(res)
    }
}
