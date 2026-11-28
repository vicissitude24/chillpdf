//! Text extraction for the selectable text layer, search and pattern finding.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize, Debug, Clone)]
pub struct Run {
    /// text of the run (one word or one glyph cluster)
    pub t: String,
    /// view-space box
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// first char index in the PDFium text page
    pub i: i32,
    /// right edge (relative to x) of each char, for precise partial selection
    pub cx: Vec<f32>,
    /// true when the run ends with a line break
    pub nl: bool,
}

#[derive(Serialize, Debug, Clone)]
pub struct Match {
    pub page: i32,
    pub i: i32,
    pub n: i32,
    pub text: String,
    pub rects: Vec<VRect>,
}

pub struct CharInfo {
    pub ch: char,
    pub idx: i32,
    pub rect: Option<VRect>,
    pub generated: bool,
}

pub fn chars(e: &mut Engine, doc: u32, page: i32) -> Result<(Vec<CharInfo>, Mat)> {
    let info = e.page_info(doc, page)?;
    let tp = e.text_page(doc, page)?;
    let b = e.b;
    let n = unsafe { b.FPDFText_CountChars(tp) };
    let mut out = Vec::with_capacity(n.max(0) as usize);
    for i in 0..n {
        let u = unsafe { b.FPDFText_GetUnicode(tp, i) };
        let ch = char::from_u32(u).unwrap_or('\u{FFFD}');
        let generated = unsafe { b.FPDFText_IsGenerated(tp, i) } == 1;
        let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let ok = unsafe { b.FPDFText_GetLooseCharBox(tp, i, &mut r) } != 0;
        let rect = if ok && !generated && (r.right - r.left).abs() > 0.0 {
            Some(VRect::from_bounds(info.m.map_rect([r.left as f64, r.bottom as f64, r.right as f64, r.top as f64])))
        } else {
            None
        };
        out.push(CharInfo { ch, idx: i, rect, generated });
    }
    Ok((out, info.m))
}

/// Word-level runs used to build the transparent, selectable text layer.
pub fn runs(e: &mut Engine, doc: u32, page: i32) -> Result<Vec<Run>> {
    let (cs, _) = chars(e, doc, page)?;
    let mut runs: Vec<Run> = Vec::new();
    let mut cur: Option<Run> = None;
    let flush = |cur: &mut Option<Run>, runs: &mut Vec<Run>, nl: bool| {
        if let Some(mut r) = cur.take() {
            r.nl = nl;
            runs.push(r);
        } else if nl {
            if let Some(last) = runs.last_mut() {
                last.nl = true;
            }
        }
    };
    for c in cs.iter() {
        if c.ch == '\r' || c.ch == '\n' {
            flush(&mut cur, &mut runs, true);
            continue;
        }
        let Some(rect) = c.rect else {
            // generated space or invisible char
            if c.ch.is_whitespace() {
                flush(&mut cur, &mut runs, false);
            }
            continue;
        };
        if c.ch.is_whitespace() {
            flush(&mut cur, &mut runs, false);
            continue;
        }
        if let Some(r) = cur.as_mut() {
            // Same line? vertical overlap >50% and close horizontally, moving forward.
            let overlap = (r.y + r.h).min(rect.y + rect.h) - r.y.max(rect.y);
            let same_line = overlap > 0.5 * r.h.min(rect.h);
            let gap = rect.x - (r.x + r.w);
            if same_line && gap > -0.5 * rect.h && gap < 0.3 * rect.h.max(r.h) {
                let nx0 = r.x.min(rect.x);
                let ny0 = r.y.min(rect.y);
                let nx1 = (r.x + r.w).max(rect.x + rect.w);
                let ny1 = (r.y + r.h).max(rect.y + rect.h);
                // rebase char edges if x moved left (rare, e.g. combining marks)
                let shift = (r.x - nx0) as f32;
                if shift != 0.0 {
                    for v in r.cx.iter_mut() {
                        *v += shift;
                    }
                }
                r.x = nx0;
                r.y = ny0;
                r.w = nx1 - nx0;
                r.h = ny1 - ny0;
                r.t.push(c.ch);
                r.cx.push((rect.x + rect.w - r.x) as f32);
                continue;
            }
            flush(&mut cur, &mut runs, false);
        }
        cur = Some(Run { t: c.ch.to_string(), x: rect.x, y: rect.y, w: rect.w, h: rect.h, i: c.idx, cx: vec![rect.w as f32], nl: false });
    }
    flush(&mut cur, &mut runs, false);
    Ok(runs)
}

/// Plain text of a page (for copy, export to .txt, read-aloud).
pub fn page_text(e: &mut Engine, doc: u32, page: i32) -> Result<String> {
    let (cs, _) = chars(e, doc, page)?;
    Ok(cs.iter().map(|c| c.ch).filter(|c| *c != '\u{FFFE}' && *c != '\u{2}').collect())
}

/// Rectangles (view space) covering chars [i, i+n) on a page, merged per line.
pub fn char_rects(e: &mut Engine, doc: u32, page: i32, i: i32, n: i32) -> Result<Vec<VRect>> {
    let info = e.page_info(doc, page)?;
    let tp = e.text_page(doc, page)?;
    let b = e.b;
    let cnt = unsafe { b.FPDFText_CountRects(tp, i, n) };
    let mut out = Vec::new();
    for k in 0..cnt {
        let (mut l, mut t, mut r, mut bo) = (0.0, 0.0, 0.0, 0.0);
        unsafe { b.FPDFText_GetRect(tp, k, &mut l, &mut t, &mut r, &mut bo) };
        out.push(VRect::from_bounds(info.m.map_rect([l, bo, r, t])));
    }
    Ok(out)
}

pub fn search(e: &mut Engine, doc: u32, query: &str, match_case: bool, whole_word: bool, max: usize) -> Result<Vec<Match>> {
    let n = e.page_count(doc)?;
    let mut out = Vec::new();
    if query.is_empty() {
        return Ok(out);
    }
    let q = wide(query);
    let flags: u32 = (if match_case { 1 } else { 0 }) | (if whole_word { 2 } else { 0 });
    for p in 0..n {
        let tp = e.text_page(doc, p)?;
        let b = e.b;
        let found: Vec<(i32, i32)> = unsafe {
            let h = b.FPDFText_FindStart(tp, q.as_ptr(), flags as _, 0);
            let mut v = Vec::new();
            while b.FPDFText_FindNext(h) != 0 {
                v.push((b.FPDFText_GetSchResultIndex(h), b.FPDFText_GetSchCount(h)));
                if v.len() + out.len() >= max {
                    break;
                }
            }
            b.FPDFText_FindClose(h);
            v
        };
        for (i, cnt) in found {
            let rects = char_rects(e, doc, p, i, cnt)?;
            out.push(Match { page: p, i, n: cnt, text: query.to_string(), rects });
        }
        if out.len() >= max {
            break;
        }
        // Keep memory bounded on long documents.
        if n > 50 {
            e.invalidate_text(doc, p);
        }
    }
    Ok(out)
}

/// Built-in sensitive-data patterns for "Search & Redact" (DPO toolkit).
pub fn pattern(name: &str) -> Option<&'static str> {
    Some(match name {
        "email" => r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}",
        "phone" => r"(?:\+?\d{1,3}[\s.\-]?)?(?:\(?\d{2,4}\)?[\s.\-]?)\d{3,4}[\s.\-]?\d{3,4}",
        "ph_tin" => r"\b\d{3}-\d{3}-\d{3}(?:-\d{3,5})?\b",
        "ph_sss" => r"\b\d{2}-\d{7}-\d\b",
        "ph_philsys" => r"\b\d{4}-\d{4}-\d{4}-\d{4}\b",
        "sg_nric" => r"\b[STFGM]\d{7}[A-Z]\b",
        "credit_card" => r"\b(?:\d[ \-]?){13,19}\b",
        "iban" => r"\b[A-Z]{2}\d{2}[A-Z0-9]{11,30}\b",
        "date" => r"\b\d{1,2}[/\-.]\d{1,2}[/\-.]\d{2,4}\b",
        "url" => r"https?://[^\s]+",
        "ipv4" => r"\b(?:\d{1,3}\.){3}\d{1,3}\b",
        _ => return None,
    })
}

/// Regex search over all pages (used for pattern-based redaction).
pub fn find_regex(e: &mut Engine, doc: u32, re: &str, case_insensitive: bool) -> Result<Vec<Match>> {
    let re = regex::RegexBuilder::new(re).case_insensitive(case_insensitive).build()?;
    let n = e.page_count(doc)?;
    let mut out = Vec::new();
    for p in 0..n {
        let (cs, _) = chars(e, doc, p)?;
        // Build a String and a byte-offset -> char-index map.
        let mut s = String::new();
        let mut map: Vec<i32> = Vec::new();
        for c in cs.iter() {
            let ch = if c.ch == '\r' || c.ch == '\n' { '\n' } else { c.ch };
            let start = s.len();
            s.push(ch);
            for _ in start..s.len() {
                map.push(c.idx);
            }
        }
        map.push(cs.len() as i32);
        for m in re.find_iter(&s) {
            let i = map[m.start()];
            let j = map[m.end().min(map.len() - 1)];
            let cnt = (j - i).max(1);
            let rects = char_rects(e, doc, p, i, cnt)?;
            out.push(Match { page: p, i, n: cnt, text: m.as_str().to_string(), rects });
        }
        if n > 50 {
            e.invalidate_text(doc, p);
        }
    }
    Ok(out)
}
