//! Annotation import/export.
//! Overlay items (comments, markup, shapes, stamps) are written as standard PDF
//! annotations with explicit appearance streams so Acrobat/PDFelement/browsers render
//! them identically. Each carries /ChillData (base64 JSON) so ChillPDF can make them
//! editable again on reopen.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, Result};
use base64::Engine as _;
use lopdf::{dictionary, Dictionary, IncrementalDocument, Object, ObjectId, Stream, StringFormat};
use serde_json::Value;
use std::collections::HashMap;

pub const CHILL_KEY: &str = "ChillData";

/// Items read from ChillPDF annotations at open time, waiting for the UI.
pub static IMPORTED: std::sync::Mutex<Vec<(u32, Value)>> = std::sync::Mutex::new(Vec::new());

fn has_marker(data: &[u8]) -> bool {
    let needle = b"/ChillData";
    data.windows(needle.len()).any(|w| w == needle)
}

pub fn strip_chill_annotations_quiet(e: &mut Engine, id: u32) {
    // Undo snapshots never contain overlay annotations, so nothing to import.
    let _ = strip_impl(e, id, false);
}

pub fn strip_chill_annotations(e: &mut Engine, id: u32) -> Result<()> {
    strip_impl(e, id, true)
}

fn strip_impl(e: &mut Engine, id: u32, import: bool) -> Result<()> {
    // Fast path: only scan pages when the file mentions our key at all.
    let needs = has_marker(e.doc(id)?.bytes());
    if !needs {
        return Ok(());
    }
    let n = e.page_count(id)?;
    let b = e.b;
    let mut found = Vec::new();
    for p in 0..n {
        let page = e.page(id, p)?;
        let count = unsafe { b.FPDFPage_GetAnnotCount(page) };
        let mut remove = Vec::new();
        for i in 0..count {
            let a = unsafe { b.FPDFPage_GetAnnot(page, i) };
            if a.is_null() {
                continue;
            }
            let has = unsafe { b.FPDFAnnot_HasKey(a, CHILL_KEY) } != 0;
            if has {
                let s = read_wide(|buf, len| unsafe { b.FPDFAnnot_GetStringValue(a, CHILL_KEY, buf as *mut _, len) });
                if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(s.trim()) {
                    if let Ok(mut v) = serde_json::from_slice::<Value>(&raw) {
                        v["page"] = Value::from(p);
                        found.push(v);
                    }
                }
                remove.push(i);
            }
            unsafe { b.FPDFPage_CloseAnnot(a) };
        }
        for i in remove.into_iter().rev() {
            unsafe { b.FPDFPage_RemoveAnnot(page, i) };
        }
    }
    if import && !found.is_empty() {
        let mut g = IMPORTED.lock().unwrap();
        g.retain(|(d, _)| *d != id);
        for v in found {
            g.push((id, v));
        }
    }
    Ok(())
}

pub fn take_imported(doc: u32) -> Vec<Value> {
    let mut g = IMPORTED.lock().unwrap();
    let (mine, rest): (Vec<_>, Vec<_>) = g.drain(..).partition(|(d, _)| *d == doc);
    *g = rest;
    mine.into_iter().map(|(_, v)| v).collect()
}

// ------------------------------------------------------------------ helpers

pub fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string())
}
pub fn f(v: &Value, k: &str, d: f64) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(d)
}
pub fn bo(v: &Value, k: &str) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
}
pub fn rect(v: &Value, k: &str) -> Option<VRect> {
    v.get(k).and_then(|r| serde_json::from_value::<VRect>(r.clone()).ok())
}
pub fn rects(v: &Value, k: &str) -> Vec<VRect> {
    v.get(k).and_then(|r| serde_json::from_value::<Vec<VRect>>(r.clone()).ok()).unwrap_or_default()
}
pub fn paths(v: &Value, k: &str) -> Vec<Vec<[f64; 2]>> {
    v.get(k).and_then(|r| serde_json::from_value::<Vec<Vec<[f64; 2]>>>(r.clone()).ok()).unwrap_or_default()
}

fn rgb01(hex: &str) -> (f64, f64, f64) {
    let (r, g, b) = hex_to_rgb(hex);
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)
}

fn num(x: f64) -> String {
    let s = format!("{:.3}", x);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

fn arr(v: &[f64]) -> Object {
    Object::Array(v.iter().map(|x| Object::Real(*x as f32)).collect())
}

fn pdf_text(s: &str) -> Object {
    // UTF-16BE with BOM handles any language.
    let mut bytes = vec![0xFE, 0xFF];
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

/// WinAnsi bytes for Helvetica in appearance streams; unsupported chars become '?'.
fn winansi(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| {
            let u = c as u32;
            match u {
                0x20..=0x7E | 0xA0..=0xFF => u as u8,
                0x20AC => 0x80,
                0x2018 => 0x91,
                0x2019 => 0x92,
                0x201C => 0x93,
                0x201D => 0x94,
                0x2013 => 0x96,
                0x2014 => 0x97,
                0x2022 => 0x95,
                0x2026 => 0x85,
                _ => b'?',
            }
        })
        .collect()
}

fn ps_string(bytes: &[u8]) -> String {
    let mut out = String::from("(");
    for &c in bytes {
        match c {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(c as char);
            }
            0x20..=0x7E => out.push(c as char),
            _ => out.push_str(&format!("\\{:03o}", c)),
        }
    }
    out.push(')');
    out
}

/// Helvetica widths (per 1000 em) for WinAnsi 32..255, used to wrap/fit text.
pub(crate) fn helv_width(c: u8, bold: bool) -> f64 {
    const N: [u16; 95] = [
        278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
    ];
    const B: [u16; 95] = [
        278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
    ];
    if (32..127).contains(&c) {
        (if bold { B } else { N })[(c - 32) as usize] as f64
    } else {
        556.0
    }
}

pub(crate) fn text_width(bytes: &[u8], size: f64, bold: bool) -> f64 {
    bytes.iter().map(|&c| helv_width(c, bold)).sum::<f64>() * size / 1000.0
}

/// Greedy word-wrap of WinAnsi text to `max_w` points.
fn wrap(text: &str, size: f64, max_w: f64, bold: bool) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut cur: Vec<u8> = Vec::new();
        for word in para.split(' ') {
            let w = winansi(word);
            let mut trial = cur.clone();
            if !trial.is_empty() {
                trial.push(b' ');
            }
            trial.extend_from_slice(&w);
            if text_width(&trial, size, bold) <= max_w || cur.is_empty() {
                cur = trial;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur = w;
            }
        }
        lines.push(cur);
    }
    lines
}

// ------------------------------------------------------------------ writer

struct Ctx<'a> {
    inc: &'a mut IncrementalDocument,
    helv: Option<ObjectId>,
    helvb: Option<ObjectId>,
}

impl<'a> Ctx<'a> {
    fn font(&mut self, bold: bool) -> ObjectId {
        let slot = if bold { &mut self.helvb } else { &mut self.helv };
        if let Some(id) = slot {
            return *id;
        }
        let id = self.inc.new_document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => if bold { "Helvetica-Bold" } else { "Helvetica" },
            "Encoding" => "WinAnsiEncoding",
        });
        *slot = Some(id);
        id
    }
}

/// Builds one annotation (dict + appearance) for an overlay item.
/// `m` maps user space -> view space for the item's page.
fn build_annot(ctx: &mut Ctx, item: &Value, m: &Mat, page_ref: ObjectId, author: &str) -> Result<Option<Dictionary>> {
    let kind = s(item, "type").unwrap_or_default();
    let inv = m.invert();
    let color = s(item, "color").unwrap_or_else(|| "#ff0000".into());
    let (cr, cg, cb) = rgb01(&color);
    let opacity = f(item, "opacity", 1.0).clamp(0.05, 1.0);
    let width = f(item, "width", 2.0);
    let to_user = |x: f64, y: f64| inv.apply(x, y);
    let user_rect = |r: &VRect| inv.map_rect(r.bounds());

    let mut d = Dictionary::new();
    let mut ap = String::new();
    let mut res = Dictionary::new();
    let mut bbox: [f64; 4];
    let subtype: &str;

    // local upright box -> user space matrix (for text & icons on rotated pages)
    let local_cm = |r: &VRect| -> Mat {
        let l = Mat { a: 1.0, b: 0.0, c: 0.0, d: -1.0, e: r.x, f: r.y + r.h };
        l.then(&inv)
    };
    let cm_str = |mm: &Mat| format!("{} {} {} {} {} {} cm\n", num(mm.a), num(mm.b), num(mm.c), num(mm.d), num(mm.e), num(mm.f));

    let mut gs = |res: &mut Dictionary, ca: f64, blend: Option<&str>| {
        let mut g = dictionary! { "Type" => "ExtGState", "CA" => ca as f32, "ca" => ca as f32 };
        if let Some(bm) = blend {
            g.set("BM", Object::Name(bm.as_bytes().to_vec()));
        }
        res.set("ExtGState", dictionary! { "G0" => g });
    };

    match kind.as_str() {
        "highlight" | "underline" | "strikeout" | "squiggly" => {
            let qs = rects(item, "quads");
            if qs.is_empty() {
                return Ok(None);
            }
            subtype = match kind.as_str() {
                "highlight" => "Highlight",
                "underline" => "Underline",
                "strikeout" => "StrikeOut",
                _ => "Squiggly",
            };
            let mut quad_points = Vec::new();
            let mut ub = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            if kind == "highlight" {
                gs(&mut res, if opacity >= 1.0 { 1.0 } else { opacity }, Some("Multiply"));
                ap.push_str(&format!("/G0 gs {} {} {} rg\n", num(cr), num(cg), num(cb)));
            } else {
                gs(&mut res, opacity, None);
                ap.push_str(&format!("/G0 gs {} {} {} RG\n", num(cr), num(cg), num(cb)));
            }
            for q in &qs {
                // view corners: UL, UR, LL, LR (Acrobat's QuadPoints order)
                let ul = to_user(q.x, q.y);
                let ur = to_user(q.x + q.w, q.y);
                let ll = to_user(q.x, q.y + q.h);
                let lr = to_user(q.x + q.w, q.y + q.h);
                quad_points.extend_from_slice(&[ul.0, ul.1, ur.0, ur.1, ll.0, ll.1, lr.0, lr.1]);
                for p in [ul, ur, ll, lr] {
                    ub[0] = ub[0].min(p.0);
                    ub[1] = ub[1].min(p.1);
                    ub[2] = ub[2].max(p.0);
                    ub[3] = ub[3].max(p.1);
                }
                let lw = (q.h / 14.0).max(0.6);
                match kind.as_str() {
                    "highlight" => ap.push_str(&format!(
                        "{} {} m {} {} l {} {} l {} {} l h f\n",
                        num(ll.0), num(ll.1), num(lr.0), num(lr.1), num(ur.0), num(ur.1), num(ul.0), num(ul.1)
                    )),
                    "underline" | "strikeout" => {
                        let t = if kind == "underline" { 0.92 } else { 0.55 };
                        let a = to_user(q.x, q.y + q.h * t);
                        let bpt = to_user(q.x + q.w, q.y + q.h * t);
                        ap.push_str(&format!("{} w {} {} m {} {} l S\n", num(lw), num(a.0), num(a.1), num(bpt.0), num(bpt.1)));
                    }
                    _ => {
                        let amp = q.h * 0.06;
                        let step = (q.h * 0.18).max(1.5);
                        let mut x = q.x;
                        let base = q.y + q.h * 0.93;
                        let p0 = to_user(x, base);
                        ap.push_str(&format!("{} w {} {} m ", num(lw), num(p0.0), num(p0.1)));
                        let mut up = true;
                        while x < q.x + q.w {
                            x = (x + step).min(q.x + q.w);
                            let p = to_user(x, if up { base - amp } else { base + amp });
                            ap.push_str(&format!("{} {} l ", num(p.0), num(p.1)));
                            up = !up;
                        }
                        ap.push_str("S\n");
                    }
                }
            }
            d.set("QuadPoints", arr(&quad_points));
            bbox = ub;
        }
        "ink" => {
            subtype = "Ink";
            let ps = paths(item, "paths");
            if ps.is_empty() {
                return Ok(None);
            }
            gs(&mut res, opacity, None);
            ap.push_str(&format!("/G0 gs {} {} {} RG {} w 1 J 1 j\n", num(cr), num(cg), num(cb), num(width)));
            let mut ink_list = Vec::new();
            let mut ub = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for path in &ps {
                let mut flat = Vec::new();
                for (k, pt) in path.iter().enumerate() {
                    let u = to_user(pt[0], pt[1]);
                    flat.push(u.0);
                    flat.push(u.1);
                    ub[0] = ub[0].min(u.0);
                    ub[1] = ub[1].min(u.1);
                    ub[2] = ub[2].max(u.0);
                    ub[3] = ub[3].max(u.1);
                    ap.push_str(&format!("{} {} {} ", num(u.0), num(u.1), if k == 0 { "m" } else { "l" }));
                }
                if path.len() == 1 {
                    let u = to_user(path[0][0], path[0][1]);
                    ap.push_str(&format!("{} {} l ", num(u.0 + 0.01), num(u.1)));
                }
                ap.push_str("S\n");
                ink_list.push(arr(&flat));
            }
            d.set("InkList", Object::Array(ink_list));
            d.set("BS", dictionary! { "W" => width as f32, "S" => "S" });
            bbox = [ub[0] - width, ub[1] - width, ub[2] + width, ub[3] + width];
        }
        "rect" | "ellipse" => {
            let Some(r) = rect(item, "rect") else { return Ok(None) };
            subtype = if kind == "rect" { "Square" } else { "Circle" };
            let ub = user_rect(&r);
            let fill = s(item, "fill").filter(|x| !x.is_empty() && x != "none");
            gs(&mut res, opacity, None);
            ap.push_str(&format!("/G0 gs {} {} {} RG {} w\n", num(cr), num(cg), num(cb), num(width)));
            if let Some(fl) = &fill {
                let (fr, fg, fb) = rgb01(fl);
                ap.push_str(&format!("{} {} {} rg\n", num(fr), num(fg), num(fb)));
                d.set("IC", arr(&[fr, fg, fb]));
            }
            let h = width / 2.0;
            let (x0, y0, x1, y1) = (ub[0] + h, ub[1] + h, ub[2] - h, ub[3] - h);
            if kind == "rect" {
                ap.push_str(&format!("{} {} {} {} re ", num(x0), num(y0), num(x1 - x0), num(y1 - y0)));
            } else {
                let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
                let k = 0.5523;
                ap.push_str(&format!(
                    "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c ",
                    num(cx + rx), num(cy),
                    num(cx + rx), num(cy + k * ry), num(cx + k * rx), num(cy + ry), num(cx), num(cy + ry),
                    num(cx - k * rx), num(cy + ry), num(cx - rx), num(cy + k * ry), num(cx - rx), num(cy),
                    num(cx - rx), num(cy - k * ry), num(cx - k * rx), num(cy - ry), num(cx), num(cy - ry),
                    num(cx + k * rx), num(cy - ry), num(cx + rx), num(cy - k * ry), num(cx + rx), num(cy)
                ));
            }
            ap.push_str(if fill.is_some() { "B\n" } else { "S\n" });
            d.set("BS", dictionary! { "W" => width as f32, "S" => "S" });
            bbox = ub;
        }
        "line" | "arrow" => {
            subtype = "Line";
            let pts = item.get("points").and_then(|p| serde_json::from_value::<Vec<[f64; 2]>>(p.clone()).ok()).unwrap_or_default();
            if pts.len() < 2 {
                return Ok(None);
            }
            let a = to_user(pts[0][0], pts[0][1]);
            let bpt = to_user(pts[1][0], pts[1][1]);
            gs(&mut res, opacity, None);
            ap.push_str(&format!("/G0 gs {} {} {} RG {} w 1 J 1 j {} {} m {} {} l S\n", num(cr), num(cg), num(cb), num(width), num(a.0), num(a.1), num(bpt.0), num(bpt.1)));
            let arrow = kind == "arrow" || bo(item, "arrow");
            if arrow {
                let ang = (bpt.1 - a.1).atan2(bpt.0 - a.0);
                let len = (width * 4.0).max(8.0);
                let spread = 0.45;
                let p1 = (bpt.0 - len * (ang - spread).cos(), bpt.1 - len * (ang - spread).sin());
                let p2 = (bpt.0 - len * (ang + spread).cos(), bpt.1 - len * (ang + spread).sin());
                ap.push_str(&format!("{} {} m {} {} l {} {} l S\n", num(p1.0), num(p1.1), num(bpt.0), num(bpt.1), num(p2.0), num(p2.1)));
                d.set("LE", Object::Array(vec![Object::Name(b"None".to_vec()), Object::Name(b"OpenArrow".to_vec())]));
            }
            d.set("L", arr(&[a.0, a.1, bpt.0, bpt.1]));
            d.set("BS", dictionary! { "W" => width as f32, "S" => "S" });
            let pad = width * 5.0 + 4.0;
            bbox = [a.0.min(bpt.0) - pad, a.1.min(bpt.1) - pad, a.0.max(bpt.0) + pad, a.1.max(bpt.1) + pad];
        }
        "freetext" => {
            let Some(r) = rect(item, "rect") else { return Ok(None) };
            subtype = "FreeText";
            let text = s(item, "text").unwrap_or_default();
            let size = f(item, "size", 12.0);
            let bold = bo(item, "bold");
            let fid = ctx.font(bold);
            res.set("Font", dictionary! { "Helv" => fid });
            gs(&mut res, opacity, None);
            let mut body = String::from("/G0 gs\n");
            body.push_str(&cm_str(&local_cm(&r)));
            if let Some(fl) = s(item, "fill").filter(|x| !x.is_empty() && x != "none") {
                let (fr, fg, fb) = rgb01(&fl);
                body.push_str(&format!("{} {} {} rg 0 0 {} {} re f\n", num(fr), num(fg), num(fb), num(r.w), num(r.h)));
            }
            if let Some(bc) = s(item, "border").filter(|x| !x.is_empty() && x != "none") {
                let (br, bg, bb) = rgb01(&bc);
                body.push_str(&format!("{} {} {} RG 1 w 0.5 0.5 {} {} re S\n", num(br), num(bg), num(bb), num(r.w - 1.0), num(r.h - 1.0)));
            }
            body.push_str(&format!("BT /Helv {} Tf {} {} {} rg\n", num(size), num(cr), num(cg), num(cb)));
            let pad = 2.0;
            let mut y = r.h - pad - size * 0.88;
            for line in wrap(&text, size, r.w - pad * 2.0, bold) {
                body.push_str(&format!("1 0 0 1 {} {} Tm {} Tj\n", num(pad), num(y), ps_string(&line)));
                y -= size * 1.2;
            }
            body.push_str("ET\n");
            ap = format!("q\n{}Q\n", body);
            d.set("Contents", pdf_text(&text));
            d.set("DA", Object::string_literal(format!("/Helv {} Tf {} {} {} rg", num(size), num(cr), num(cg), num(cb))));
            d.set("DR", dictionary! { "Font" => dictionary! { "Helv" => fid } });
            bbox = user_rect(&r);
        }
        "measure" => {
            let pts = item.get("points").and_then(|p| serde_json::from_value::<Vec<[f64; 2]>>(p.clone()).ok()).unwrap_or_default();
            if pts.len() < 2 {
                return Ok(None);
            }
            let mkind = s(item, "kind").unwrap_or_else(|| "distance".into());
            let label = s(item, "label").unwrap_or_default();
            let area = mkind == "area";
            subtype = match mkind.as_str() {
                "distance" => "Line",
                "area" => "Polygon",
                _ => "PolyLine",
            };
            let up: Vec<(f64, f64)> = pts.iter().map(|q| to_user(q[0], q[1])).collect();
            let fid = ctx.font(true);
            res.set("Font", dictionary! { "HelvB" => fid });
            gs(&mut res, opacity, None);
            ap.push_str(&format!("/G0 gs {} {} {} RG {} {} {} rg {} w 1 J 1 j\n", num(cr), num(cg), num(cb), num(cr), num(cg), num(cb), num(width)));
            for (k, q) in up.iter().enumerate() {
                ap.push_str(&format!("{} {} {} ", num(q.0), num(q.1), if k == 0 { "m" } else { "l" }));
            }
            ap.push_str(if area { "h S\n" } else { "S\n" });
            if mkind == "distance" {
                // end ticks (in view space, perpendicular to the line)
                let (a, b) = (pts[0], pts[1]);
                let ang = (b[1] - a[1]).atan2(b[0] - a[0]) + std::f64::consts::FRAC_PI_2;
                for q in [a, b] {
                    let p1 = to_user(q[0] - 5.0 * ang.cos(), q[1] - 5.0 * ang.sin());
                    let p2 = to_user(q[0] + 5.0 * ang.cos(), q[1] + 5.0 * ang.sin());
                    ap.push_str(&format!("{} {} m {} {} l S\n", num(p1.0), num(p1.1), num(p2.0), num(p2.1)));
                }
            }
            // label box, upright on screen
            let (lx, ly) = if area {
                (pts.iter().map(|q| q[0]).sum::<f64>() / pts.len() as f64, pts.iter().map(|q| q[1]).sum::<f64>() / pts.len() as f64)
            } else {
                let k = (pts.len() - 1) / 2;
                ((pts[k][0] + pts[k + 1][0]) / 2.0, (pts[k][1] + pts[k + 1][1]) / 2.0 - 8.0)
            };
            let fs = 8.0;
            let lb = winansi(&label);
            let tw = text_width(&lb, fs, true) + 8.0;
            let lr = VRect { x: lx - tw / 2.0, y: ly - fs * 0.85, w: tw, h: fs * 1.55 };
            ap.push_str(&format!(
                "q\n{}1 1 1 rg {} {} {} RG 0.8 w 0 0 {} {} re B\nBT /HelvB {} Tf {} {} {} rg 1 0 0 1 4 {} Tm {} Tj ET\nQ\n",
                cm_str(&local_cm(&lr)), num(cr), num(cg), num(cb), num(lr.w), num(lr.h), num(fs), num(cr), num(cg), num(cb), num(lr.h * 0.3), ps_string(&lb)
            ));
            let mut flat = Vec::new();
            let mut ub = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for q in &up {
                flat.push(q.0);
                flat.push(q.1);
                ub = [ub[0].min(q.0), ub[1].min(q.1), ub[2].max(q.0), ub[3].max(q.1)];
            }
            for (x, y) in [(lr.x, lr.y), (lr.x + lr.w, lr.y + lr.h)] {
                let u = to_user(x, y);
                ub = [ub[0].min(u.0), ub[1].min(u.1), ub[2].max(u.0), ub[3].max(u.1)];
            }
            if mkind == "distance" {
                d.set("L", arr(&flat[..4]));
                d.set("IT", Object::Name(b"LineDimension".to_vec()));
                d.set("Cap", true);
            } else {
                d.set("Vertices", arr(&flat));
                d.set("IT", Object::Name(if area { b"PolygonDimension".to_vec() } else { b"PolyLineDimension".to_vec() }));
            }
            d.set("BS", dictionary! { "W" => width as f32, "S" => "S" });
            d.set("Contents", pdf_text(&label));
            let pad = 8.0;
            bbox = [ub[0] - pad, ub[1] - pad, ub[2] + pad, ub[3] + pad];
        }
        "note" => {
            let Some(r) = rect(item, "rect") else { return Ok(None) };
            subtype = "Text";
            let contents = s(item, "contents").or_else(|| s(item, "text")).unwrap_or_default();
            d.set("Contents", pdf_text(&contents));
            d.set("Name", Object::Name(b"Comment".to_vec()));
            d.set("Open", false);
            // Speech-bubble icon drawn in a 20x20 local box
            let sc = r.w / 20.0;
            let lm = local_cm(&r);
            ap = format!(
                "q\n{}{} 0 0 {} 0 0 cm\n{} {} {} rg 0.2 0.2 0.2 RG 0.8 w\n1 4 m 1 18 l 19 18 l 19 4 l 9 4 l 5 0.5 l 6 4 l h B\n1 1 1 RG 1.2 w 4 14 m 16 14 l S 4 10.5 m 16 10.5 l S 4 7 m 12 7 l S\nQ\n",
                cm_str(&lm), num(sc), num(sc), num(cr), num(cg), num(cb)
            );
            bbox = user_rect(&r);
            // NoZoom|NoRotate like Acrobat notes
            d.set("F", 4 | 8 | 16);
        }
        "stamp" => {
            let Some(r) = rect(item, "rect") else { return Ok(None) };
            subtype = "Stamp";
            let label = s(item, "label").or_else(|| s(item, "text")).unwrap_or_else(|| "APPROVED".into());
            let sub = s(item, "sub").unwrap_or_default();
            let fid = ctx.font(true);
            res.set("Font", dictionary! { "HelvB" => fid });
            gs(&mut res, opacity, None);
            let lbl = winansi(&label);
            let subb = winansi(&sub);
            let lw = (r.h * 0.06).max(1.0);
            let main_h = if sub.is_empty() { r.h * 0.55 } else { r.h * 0.42 };
            let natural = text_width(&lbl, 1.0, true).max(0.01);
            let size = main_h.min((r.w - 4.0 * lw) / natural);
            let tw = text_width(&lbl, size, true);
            let mut body = format!(
                "/G0 gs\n{}{} {} {} RG {} {} {} rg {} w\n",
                cm_str(&local_cm(&r)), num(cr), num(cg), num(cb), num(cr), num(cg), num(cb), num(lw)
            );
            let rad = r.h * 0.18;
            let (x0, y0, x1, y1) = (lw, lw, r.w - lw, r.h - lw);
            let k = 0.5523 * rad;
            body.push_str(&format!(
                "{} {} m {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c S\n",
                num(x0 + rad), num(y0), num(x1 - rad), num(y0),
                num(x1 - rad + k), num(y0), num(x1), num(y0 + rad - k), num(x1), num(y0 + rad),
                num(x1), num(y1 - rad),
                num(x1), num(y1 - rad + k), num(x1 - rad + k), num(y1), num(x1 - rad), num(y1),
                num(x0 + rad), num(y1),
                num(x0 + rad - k), num(y1), num(x0), num(y1 - rad + k), num(x0), num(y1 - rad),
                num(x0), num(y0 + rad),
                num(x0), num(y0 + rad - k), num(x0 + rad - k), num(y0), num(x0 + rad), num(y0)
            ));
            let ty = if sub.is_empty() { (r.h - size * 0.72) / 2.0 } else { r.h * 0.45 };
            body.push_str(&format!("BT /HelvB {} Tf 1 0 0 1 {} {} Tm {} Tj ET\n", num(size), num((r.w - tw) / 2.0), num(ty), ps_string(&lbl)));
            if !sub.is_empty() {
                let ss = (r.h * 0.2).min((r.w - 4.0 * lw) / text_width(&subb, 1.0, true).max(0.01));
                let sw = text_width(&subb, ss, true);
                body.push_str(&format!("BT /HelvB {} Tf 1 0 0 1 {} {} Tm {} Tj ET\n", num(ss), num((r.w - sw) / 2.0), num(r.h * 0.16), ps_string(&subb)));
            }
            ap = format!("q\n{}Q\n", body);
            d.set("Name", Object::Name(label.replace(' ', "").as_bytes().to_vec()));
            d.set("Contents", pdf_text(&format!("{label} {sub}").trim().to_string()));
            bbox = user_rect(&r);
        }
        _ => return Ok(None),
    }

    // Normalize bbox
    if bbox[2] - bbox[0] < 1.0 {
        bbox[2] = bbox[0] + 1.0;
    }
    if bbox[3] - bbox[1] < 1.0 {
        bbox[3] = bbox[1] + 1.0;
    }
    if kind != "freetext" && kind != "note" && kind != "stamp" {
        ap = format!("q\n{}Q\n", ap);
    }
    let mut stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => arr(&bbox),
            "Resources" => res,
        },
        ap.into_bytes(),
    );
    let _ = stream.compress();
    let ap_id = ctx.inc.new_document.add_object(stream);

    let now = chrono::Local::now().format("D:%Y%m%d%H%M%S").to_string();
    d.set("Type", Object::Name(b"Annot".to_vec()));
    d.set("Subtype", Object::Name(subtype.as_bytes().to_vec()));
    d.set("Rect", arr(&bbox));
    if !d.has(b"F") {
        d.set("F", 4);
    }
    d.set("C", arr(&[cr, cg, cb]));
    if opacity < 1.0 {
        d.set("CA", opacity as f32);
    }
    d.set("P", page_ref);
    d.set("T", pdf_text(&s(item, "author").unwrap_or_else(|| author.to_string())));
    d.set("M", Object::string_literal(now.clone()));
    d.set("CreationDate", Object::string_literal(s(item, "created").unwrap_or(now)));
    if let Some(id) = s(item, "id") {
        d.set("NM", Object::string_literal(id));
    }
    if kind != "freetext" && kind != "note" && kind != "stamp" && kind != "measure" {
        if let Some(c) = s(item, "contents").filter(|c| !c.is_empty()) {
            d.set("Contents", pdf_text(&c));
        }
    }
    d.set("AP", dictionary! { "N" => ap_id });
    let mut stored = item.clone();
    if let Some(o) = stored.as_object_mut() {
        o.remove("page");
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&stored)?);
    d.set(CHILL_KEY, Object::string_literal(b64));
    Ok(Some(d))
}

pub fn is_annotation_kind(kind: &str) -> bool {
    matches!(kind, "highlight" | "underline" | "strikeout" | "squiggly" | "ink" | "rect" | "ellipse" | "line" | "arrow" | "freetext" | "note" | "stamp" | "measure" | "link" | "field")
}

/// Append annotations for `items` to `bytes` as an incremental update.
/// `mats[page]` maps user space -> view space. Also updates document metadata.
pub fn write_annotations(bytes: Vec<u8>, items: &[Value], mats: &HashMap<i32, Mat>, author: &str, meta: &HashMap<String, String>, outline: Option<&[Value]>) -> Result<Vec<u8>> {
    let mut inc: IncrementalDocument = bytes.as_slice().try_into().map_err(|e| anyhow!("Unable to parse PDF for saving annotations: {e}"))?;
    let pages = inc.get_prev_documents().get_pages();
    let mut per_page: HashMap<i32, Vec<ObjectId>> = HashMap::new();
    {
        let mut ctx = Ctx { inc: &mut inc, helv: None, helvb: None };
        for item in items {
            let page = item.get("page").and_then(|p| p.as_i64()).unwrap_or(0) as i32;
            let Some(page_id) = pages.get(&((page + 1) as u32)).copied() else { continue };
            let Some(m) = mats.get(&page) else { continue };
            let kind = s(item, "type").unwrap_or_default();
            if kind == "field" {
                continue; // handled below (needs the AcroForm)
            }
            if kind == "link" {
                if let Some(dict) = crate::structure::build_link(item, m, page_id, &pages) {
                    let id = ctx.inc.new_document.add_object(dict);
                    per_page.entry(page).or_default().push(id);
                }
                continue;
            }
            if let Some(dict) = build_annot(&mut ctx, item, m, page_id, author)? {
                let id = ctx.inc.new_document.add_object(dict);
                per_page.entry(page).or_default().push(id);
            }
        }
    }
    let field_items: Vec<&Value> = items.iter().filter(|i| s(i, "type").as_deref() == Some("field")).collect();
    for (page, id) in crate::structure::write_fields(&mut inc, &field_items, mats, &pages)? {
        per_page.entry(page).or_default().push(id);
    }
    if let Some(ol) = outline {
        crate::structure::write_outline(&mut inc, ol, &pages)?;
    }
    for (page, ids) in per_page {
        let page_id = pages[&((page + 1) as u32)];
        inc.opt_clone_object_to_new_document(page_id)?;
        // Resolve existing /Annots (inline array or reference)
        let existing: Vec<Object> = {
            let prev = inc.get_prev_documents();
            let pd = prev.get_dictionary(page_id)?;
            match pd.get(b"Annots") {
                Ok(Object::Array(a)) => a.clone(),
                Ok(Object::Reference(r)) => prev.get_object(*r).ok().and_then(|o| o.as_array().ok().cloned()).unwrap_or_default(),
                _ => Vec::new(),
            }
        };
        let mut all = existing;
        all.extend(ids.into_iter().map(Object::Reference));
        let pd = inc.new_document.get_dictionary_mut(page_id)?;
        pd.set("Annots", Object::Array(all));
    }
    apply_info(&mut inc, meta)?;
    let mut out = Vec::with_capacity(inc.get_prev_documents_bytes().len() + 65536);
    inc.save_to(&mut out)?;
    Ok(out)
}

/// Update /Info (Producer, ModDate, and any user-provided fields) in an incremental update.
pub fn apply_info(inc: &mut IncrementalDocument, meta: &HashMap<String, String>) -> Result<()> {
    let prev = inc.get_prev_documents();
    let info_ref = prev.trailer.get(b"Info").ok().and_then(|o| o.as_reference().ok());
    let mut info = match info_ref {
        Some(r) => prev.get_dictionary(r).cloned().unwrap_or_default(),
        None => Dictionary::new(),
    };
    for (k, v) in meta {
        if v.is_empty() {
            info.remove(k.as_bytes());
        } else {
            info.set(k.as_bytes().to_vec(), pdf_text(v));
        }
    }
    info.set("Producer", pdf_text("ChillPDF"));
    info.set("ModDate", Object::string_literal(chrono::Local::now().format("D:%Y%m%d%H%M%S").to_string()));
    match info_ref {
        Some(r) => {
            inc.new_document.set_object(r, Object::Dictionary(info));
        }
        None => {
            let id = inc.new_document.add_object(info);
            inc.new_document.trailer.set("Info", Object::Reference(id));
        }
    }
    Ok(())
}
