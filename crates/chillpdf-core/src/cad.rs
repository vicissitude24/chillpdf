//! CAD drawings: DXF (and DWG after conversion to DXF) to a vector PDF page.
//!
//! The model space of the drawing is drawn as real PDF vector graphics and text, so it
//! stays sharp at any zoom. Every CAD layer becomes a PDF layer (optional content
//! group), so parts of the plan can be hidden or shown in ChillPDF and in Acrobat.
//! The page carries a measuring scale (PDF viewport /Measure), so distances can be
//! measured in the drawing's own units.
//!
//! Not drawn: paper-space layouts with their viewports, 3D solids and regions, attached
//! pictures and underlays, externally referenced drawings, custom objects of add-on
//! software. The result lists what was left out.
//! Author: Jorge Maravilla

use anyhow::{anyhow, bail, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::path::PathBuf;

// ============================================================================ geometry

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct P {
    x: f64,
    y: f64,
}

fn p(x: f64, y: f64) -> P {
    P { x, y }
}

impl P {
    fn add(self, o: P) -> P {
        p(self.x + o.x, self.y + o.y)
    }
    fn sub(self, o: P) -> P {
        p(self.x - o.x, self.y - o.y)
    }
    fn mul(self, k: f64) -> P {
        p(self.x * k, self.y * k)
    }
    fn len(self) -> f64 {
        self.x.hypot(self.y)
    }
    fn dot(self, o: P) -> f64 {
        self.x * o.x + self.y * o.y
    }
    fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// 2D affine map: x' = a x + c y + e, y' = b x + d y + f.
#[derive(Clone, Copy, Debug)]
struct Aff {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Aff {
    const ID: Aff = Aff { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
    fn tr(x: f64, y: f64) -> Aff {
        Aff { e: x, f: y, ..Aff::ID }
    }
    fn rot(r: f64) -> Aff {
        let (s, c) = r.sin_cos();
        Aff { a: c, b: s, c: -s, d: c, e: 0.0, f: 0.0 }
    }
    fn sc(x: f64, y: f64) -> Aff {
        Aff { a: x, b: 0.0, c: 0.0, d: y, e: 0.0, f: 0.0 }
    }
    /// self ∘ o: apply `o` first, then `self`.
    fn mul(&self, o: &Aff) -> Aff {
        Aff {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }
    fn ap(&self, q: P) -> P {
        p(self.a * q.x + self.c * q.y + self.e, self.b * q.x + self.d * q.y + self.f)
    }
    fn vec(&self, v: P) -> P {
        p(self.a * v.x + self.c * v.y, self.b * v.x + self.d * v.y)
    }
    /// Average linear scale (for line widths and dash lengths).
    fn mag(&self) -> f64 {
        (self.a * self.d - self.b * self.c).abs().sqrt()
    }
}

#[derive(Clone, Copy, Debug)]
enum Seg {
    M(P),
    L(P),
    C(P, P, P),
    Z,
}

fn map_segs(segs: &mut [Seg], m: &Aff) {
    for s in segs.iter_mut() {
        *s = match *s {
            Seg::M(a) => Seg::M(m.ap(a)),
            Seg::L(a) => Seg::L(m.ap(a)),
            Seg::C(a, b, c) => Seg::C(m.ap(a), m.ap(b), m.ap(c)),
            Seg::Z => Seg::Z,
        }
    }
}

/// Elliptical arc as cubic Béziers: point(t) = c + ax cos t + ay sin t, from t0 over
/// `sweep` radians (negative = clockwise). Starts with a move or line to the start.
fn arc_segs(out: &mut Vec<Seg>, c: P, ax: P, ay: P, t0: f64, sweep: f64, connect: bool) {
    let pt = |t: f64| c.add(ax.mul(t.cos())).add(ay.mul(t.sin()));
    let dv = |t: f64| ax.mul(-t.sin()).add(ay.mul(t.cos()));
    let start = pt(t0);
    out.push(if connect { Seg::L(start) } else { Seg::M(start) });
    let n = ((sweep.abs() / (PI / 2.0)).ceil() as usize).clamp(1, 64);
    let h = sweep / n as f64;
    let k = 4.0 / 3.0 * (h / 4.0).tan();
    for i in 0..n {
        let a = t0 + h * i as f64;
        let b = a + h;
        let p0 = pt(a);
        let p3 = pt(b);
        out.push(Seg::C(p0.add(dv(a).mul(k)), p3.sub(dv(b).mul(k)), p3));
    }
}

/// Arc between two polyline vertices with a DXF bulge (tan of a quarter of the angle).
fn bulge_segs(out: &mut Vec<Seg>, a: P, b: P, bulge: f64) {
    let chord = b.sub(a);
    let c = chord.len();
    if bulge.abs() < 1e-9 || c < 1e-12 {
        out.push(Seg::L(b));
        return;
    }
    let theta = 4.0 * bulge.atan();
    let mid = a.add(b).mul(0.5);
    let left = p(-chord.y / c, chord.x / c);
    let h = c * (1.0 - bulge * bulge) / (4.0 * bulge);
    let center = mid.add(left.mul(h));
    let r = a.sub(center).len();
    let t0 = (a.y - center.y).atan2(a.x - center.x);
    let mut tmp = Vec::new();
    arc_segs(&mut tmp, center, p(r, 0.0), p(0.0, r), t0, theta, true);
    // drop the leading line to the start (we are already there)
    out.extend(tmp.into_iter().skip(1));
}

fn norm_sweep_deg(start: f64, end: f64) -> f64 {
    let mut s = (end - start) % 360.0;
    if s <= 1e-9 {
        s += 360.0;
    }
    s
}

fn norm_sweep_rad(start: f64, end: f64) -> f64 {
    let mut s = (end - start) % (2.0 * PI);
    if s <= 1e-9 {
        s += 2.0 * PI;
    }
    s
}

/// NURBS curve sampled to points (de Boor). Falls back to the control polygon.
fn nurbs_points(deg: usize, knots: &[f64], ctrl: &[P], weights: &[f64]) -> Vec<P> {
    let n = ctrl.len();
    if n < 2 || deg == 0 {
        return ctrl.to_vec();
    }
    let deg = deg.min(n - 1);
    let mut u: Vec<f64> = knots.to_vec();
    if u.len() != n + deg + 1 || u.windows(2).any(|w| w[1] < w[0]) {
        // clamped uniform knot vector
        u = Vec::with_capacity(n + deg + 1);
        for i in 0..n + deg + 1 {
            u.push(if i <= deg {
                0.0
            } else if i >= n {
                (n - deg) as f64
            } else {
                (i - deg) as f64
            });
        }
    }
    let w: Vec<f64> = if weights.len() == n { weights.to_vec() } else { vec![1.0; n] };
    let eval = |t: f64| -> P {
        let mut k = deg;
        while k < n - 1 && !(t >= u[k] && t < u[k + 1]) {
            k += 1;
        }
        let mut d: Vec<(f64, f64, f64)> = (0..=deg).map(|j| {
            let i = j + k - deg;
            (ctrl[i].x * w[i], ctrl[i].y * w[i], w[i])
        }).collect();
        for r in 1..=deg {
            for j in (r..=deg).rev() {
                let i = j + k - deg;
                let den = u[i + deg - r + 1] - u[i];
                let al = if den.abs() < 1e-12 { 0.0 } else { (t - u[i]) / den };
                d[j] = ((1.0 - al) * d[j - 1].0 + al * d[j].0, (1.0 - al) * d[j - 1].1 + al * d[j].1, (1.0 - al) * d[j - 1].2 + al * d[j].2);
            }
        }
        let (x, y, ww) = d[deg];
        if ww.abs() < 1e-12 {
            p(x, y)
        } else {
            p(x / ww, y / ww)
        }
    };
    let (t0, t1) = (u[deg], u[n]);
    if !(t1 > t0) {
        return ctrl.to_vec();
    }
    let mut out = Vec::new();
    for k in deg..n {
        let (a, b) = (u[k], u[k + 1]);
        if b <= a {
            continue;
        }
        let steps = 12;
        for s in 0..steps {
            out.push(eval(a + (b - a) * s as f64 / steps as f64));
        }
    }
    // the curve end: evaluate just inside the domain
    out.push(eval(t1 - (t1 - t0) * 1e-9));
    out.retain(|q| q.finite());
    out
}

/// Smooth curve through points (Catmull-Rom as Béziers).
fn through_points(out: &mut Vec<Seg>, pts: &[P]) {
    if pts.is_empty() {
        return;
    }
    out.push(Seg::M(pts[0]));
    if pts.len() == 2 {
        out.push(Seg::L(pts[1]));
        return;
    }
    for i in 0..pts.len() - 1 {
        let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = if i + 2 < pts.len() { pts[i + 2] } else { pts[i + 1] };
        out.push(Seg::C(p1.add(p2.sub(p0).mul(1.0 / 6.0)), p2.sub(p3.sub(p1).mul(1.0 / 6.0)), p2));
    }
}

fn poly_segs(out: &mut Vec<Seg>, pts: &[P], closed: bool) {
    for (i, q) in pts.iter().enumerate() {
        out.push(if i == 0 { Seg::M(*q) } else { Seg::L(*q) });
    }
    if closed && pts.len() > 2 {
        out.push(Seg::Z);
    }
}

/// Map from the entity's object coordinate system (OCS) to world XY, using AutoCAD's
/// arbitrary axis algorithm. `elev` is the OCS z of the entity.
fn ocs(n: [f64; 3], elev: f64) -> Aff {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len < 1e-12 {
        return Aff::ID;
    }
    let n = [n[0] / len, n[1] / len, n[2] / len];
    if n[0].abs() < 1e-9 && n[1].abs() < 1e-9 && n[2] > 0.0 {
        return Aff::ID;
    }
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let unit = |a: [f64; 3]| {
        let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-12);
        [a[0] / l, a[1] / l, a[2] / l]
    };
    let ax = if n[0].abs() < 1.0 / 64.0 && n[1].abs() < 1.0 / 64.0 { unit(cross([0.0, 1.0, 0.0], n)) } else { unit(cross([0.0, 0.0, 1.0], n)) };
    let ay = unit(cross(n, ax));
    Aff { a: ax[0], b: ax[1], c: ay[0], d: ay[1], e: n[0] * elev, f: n[1] * elev }
}

// ============================================================================ colours

/// AutoCAD Color Index to RGB.
fn aci(i: i64) -> u32 {
    let i = i.abs();
    match i {
        1 => 0xFF0000,
        2 => 0xFFFF00,
        3 => 0x00FF00,
        4 => 0x00FFFF,
        5 => 0x0000FF,
        6 => 0xFF00FF,
        7 => 0xFFFFFF,
        8 => 0x808080,
        9 => 0xC0C0C0,
        250 => 0x333333,
        251 => 0x505050,
        252 => 0x696969,
        253 => 0x828282,
        254 => 0xBEBEBE,
        255 => 0xFFFFFF,
        10..=249 => {
            let h = ((i / 10) - 1) as f64 * 15.0;
            let dgt = (i % 10) as usize;
            let v = [255.0, 255.0, 204.0, 204.0, 153.0, 153.0, 127.0, 127.0, 76.0, 76.0][dgt];
            let s = if dgt % 2 == 0 { 1.0 } else { 0.5 };
            let c = v * s;
            let hh = h / 60.0;
            let x = c * (1.0 - ((hh % 2.0) - 1.0).abs());
            let (r, g, b) = match hh as i32 {
                0 => (c, x, 0.0),
                1 => (x, c, 0.0),
                2 => (0.0, c, x),
                3 => (0.0, x, c),
                4 => (x, 0.0, c),
                _ => (c, 0.0, x),
            };
            let m = v - c;
            let q = |t: f64| ((t + m).round().clamp(0.0, 255.0)) as u32;
            (q(r) << 16) | (q(g) << 8) | q(b)
        }
        _ => 0xFFFFFF,
    }
}

/// Lines and text are drawn on white paper: white and near-white become black, the
/// way AutoCAD swaps colour 7.
fn ink(rgb: u32) -> u32 {
    let (r, g, b) = ((rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255);
    if r >= 0xF0 && g >= 0xF0 && b >= 0xF0 {
        return 0;
    }
    // pale colours (yellow, cyan…) are darkened enough to read on paper
    let l = 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64;
    if l > 150.0 {
        let k = 150.0 / l;
        let q = |v: u32| ((v as f64 * k).round() as u32).min(255);
        return (q(r) << 16) | (q(g) << 8) | q(b);
    }
    rgb
}

fn rgb_str(rgb: u32) -> String {
    let c = |v: u32| n3(v as f64 / 255.0);
    format!("{} {} {}", c((rgb >> 16) & 255), c((rgb >> 8) & 255), c(rgb & 255))
}

fn n3(v: f64) -> String {
    if !v.is_finite() || v.abs() < 0.0005 {
        return "0".into();
    }
    let mut s = format!("{v:.3}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".into();
    }
    s
}

// ============================================================================ reading DXF

#[derive(Debug, Clone)]
struct Rec {
    kind: String,
    g: Vec<(i32, String)>,
}

impl Rec {
    fn s(&self, c: i32) -> Option<&str> {
        self.g.iter().find(|(k, _)| *k == c).map(|(_, v)| v.as_str())
    }
    fn f(&self, c: i32) -> Option<f64> {
        self.s(c).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite())
    }
    fn fd(&self, c: i32, d: f64) -> f64 {
        self.f(c).unwrap_or(d)
    }
    fn i(&self, c: i32) -> Option<i64> {
        self.s(c).and_then(|v| {
            let v = v.trim();
            v.parse::<i64>().ok().or_else(|| v.parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| f as i64))
        })
    }
    fn id(&self, c: i32, d: i64) -> i64 {
        self.i(c).unwrap_or(d)
    }
    fn pt(&self, cx: i32) -> P {
        p(self.fd(cx, 0.0), self.fd(cx + 10, 0.0))
    }
    fn has(&self, c: i32) -> bool {
        self.g.iter().any(|(k, _)| *k == c)
    }
    fn normal(&self) -> [f64; 3] {
        [self.fd(210, 0.0), self.fd(220, 0.0), self.fd(230, 1.0)]
    }
    fn up(&self, c: i32) -> String {
        self.s(c).unwrap_or("").trim().to_uppercase()
    }
}

/// Sequential reader over a record's group codes (hatch boundaries, leaders…).
struct Cur<'a> {
    g: &'a [(i32, String)],
    i: usize,
}

impl<'a> Cur<'a> {
    fn peek(&self) -> Option<i32> {
        self.g.get(self.i).map(|(c, _)| *c)
    }
    fn peek2(&self) -> Option<i32> {
        self.g.get(self.i + 1).map(|(c, _)| *c)
    }
    fn next(&mut self) -> Option<(i32, &'a str)> {
        let r = self.g.get(self.i).map(|(c, v)| (*c, v.as_str()));
        if r.is_some() {
            self.i += 1;
        }
        r
    }
    /// Consume the next pair if it has code `c`.
    fn take(&mut self, c: i32) -> Option<&'a str> {
        if self.peek() == Some(c) {
            self.next().map(|(_, v)| v)
        } else {
            None
        }
    }
    fn f(&mut self, c: i32) -> f64 {
        self.take(c).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0)
    }
    fn i(&mut self, c: i32) -> i64 {
        self.take(c).and_then(|v| v.trim().parse::<f64>().ok()).map(|v| v as i64).unwrap_or(0)
    }
    /// Skip forward until code `c` (exclusive). Returns false at the end.
    fn seek(&mut self, c: i32) -> bool {
        while let Some(k) = self.peek() {
            if k == c {
                return true;
            }
            self.i += 1;
        }
        false
    }
}

fn find_header_value(bytes: &[u8], name: &[u8]) -> Option<String> {
    let pos = bytes.windows(name.len()).position(|w| w == name)?;
    let rest = &bytes[pos + name.len()..];
    let mut lines = rest.split(|b| *b == b'\n');
    lines.next()?; // rest of the name line
    lines.next()?; // group code
    let v = lines.next()?;
    Some(String::from_utf8_lossy(v).trim().to_string())
}

fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let ver = find_header_value(bytes, b"$ACADVER").unwrap_or_default();
    let new = ver.is_empty() || ver.as_str() >= "AC1021";
    if new {
        if let Ok(s) = std::str::from_utf8(bytes) {
            return s.to_string();
        }
    }
    let cp = find_header_value(bytes, b"$DWGCODEPAGE").unwrap_or_default().to_uppercase();
    let label = match cp.trim_start_matches("ANSI_") {
        "932" => "shift_jis",
        "936" => "gbk",
        "949" => "euc-kr",
        "950" => "big5",
        "874" => "windows-874",
        n if n.len() == 4 && n.starts_with("125") => {
            return encoding_rs::Encoding::for_label(format!("windows-{n}").as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252).decode(bytes).0.into_owned();
        }
        _ => {
            if let Ok(s) = std::str::from_utf8(bytes) {
                return s.to_string();
            }
            "windows-1252"
        }
    };
    encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252).decode(bytes).0.into_owned()
}

fn read_ascii(bytes: &[u8]) -> Result<Vec<(i32, String)>> {
    let text = decode_text(bytes);
    let mut out = Vec::with_capacity(text.len() / 12);
    let mut lines = text.split('\n');
    while let Some(c) = lines.next() {
        let c = c.trim();
        if c.is_empty() {
            if lines.clone().all(|l| l.trim().is_empty()) {
                break;
            }
            bail!("This is not a DXF drawing (or it is damaged)");
        }
        let code: i32 = c.parse().map_err(|_| anyhow!("This is not a DXF drawing (or it is damaged)"))?;
        let v = lines.next().unwrap_or("");
        let v = v.strip_suffix('\r').unwrap_or(v);
        out.push((code, v.to_string()));
        if code == 0 && v == "EOF" {
            break;
        }
    }
    Ok(out)
}

fn read_binary(bytes: &[u8]) -> Result<Vec<(i32, String)>> {
    const SENTINEL: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\x00";
    let mut i = SENTINEL.len();
    let mut out = Vec::new();
    let need = |i: usize, n: usize| -> Result<()> {
        if i + n > bytes.len() {
            bail!("The binary DXF file is cut off")
        }
        Ok(())
    };
    while i < bytes.len() {
        need(i, 2)?;
        let code = u16::from_le_bytes([bytes[i], bytes[i + 1]]) as i32;
        i += 2;
        let val = match code {
            0..=9 | 100 | 102 | 105 | 300..=309 | 320..=369 | 390..=399 | 410..=419 | 430..=439 | 470..=481 | 999 | 1000..=1003 | 1005..=1009 => {
                let end = bytes[i..].iter().position(|b| *b == 0).ok_or_else(|| anyhow!("The binary DXF file is cut off"))?;
                let s = String::from_utf8_lossy(&bytes[i..i + end]).into_owned();
                i += end + 1;
                s
            }
            10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => {
                need(i, 8)?;
                let v = f64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                i += 8;
                v.to_string()
            }
            60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => {
                need(i, 2)?;
                let v = i16::from_le_bytes([bytes[i], bytes[i + 1]]);
                i += 2;
                v.to_string()
            }
            90..=99 | 420..=429 | 440..=459 | 1071 => {
                need(i, 4)?;
                let v = i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
                i += 4;
                v.to_string()
            }
            160..=169 => {
                need(i, 8)?;
                let v = i64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                i += 8;
                v.to_string()
            }
            290..=299 => {
                need(i, 1)?;
                let v = bytes[i];
                i += 1;
                v.to_string()
            }
            310..=319 | 1004 => {
                need(i, 1)?;
                let n = bytes[i] as usize;
                need(i + 1, n)?;
                let s: String = bytes[i + 1..i + 1 + n].iter().map(|b| format!("{b:02X}")).collect();
                i += 1 + n;
                s
            }
            _ => bail!("This binary DXF file uses an unknown group code ({code})"),
        };
        let end = code == 0 && val == "EOF";
        out.push((code, val));
        if end {
            break;
        }
    }
    Ok(out)
}

struct BlockDef {
    base: P,
    flags: i64,
    ents: Vec<Rec>,
}

struct Dxf {
    header: HashMap<String, Vec<(i32, String)>>,
    tables: HashMap<String, Vec<Rec>>,
    blocks: HashMap<String, BlockDef>,
    entities: Vec<Rec>,
    version: String,
}

fn split_recs(pairs: &[(i32, String)]) -> Vec<Rec> {
    let mut out: Vec<Rec> = Vec::new();
    for (c, v) in pairs {
        if *c == 0 {
            out.push(Rec { kind: v.trim().to_uppercase(), g: Vec::new() });
        } else if let Some(r) = out.last_mut() {
            r.g.push((*c, v.clone()));
        }
    }
    out
}

fn parse_dxf(bytes: &[u8]) -> Result<Dxf> {
    let head = &bytes[..bytes.len().min(32)];
    if head.starts_with(b"AC10") || head.starts_with(b"AC1.") {
        bail!("DWG_FILE");
    }
    let pairs = if bytes.starts_with(b"AutoCAD Binary DXF") { read_binary(bytes)? } else { read_ascii(bytes)? };
    let mut d = Dxf { header: HashMap::new(), tables: HashMap::new(), blocks: HashMap::new(), entities: Vec::new(), version: String::new() };
    let mut i = 0;
    let mut sections = 0;
    while i < pairs.len() {
        if !(pairs[i].0 == 0 && pairs[i].1.trim() == "SECTION") {
            i += 1;
            continue;
        }
        let name = pairs.get(i + 1).map(|p| p.1.trim().to_uppercase()).unwrap_or_default();
        let start = i + 2;
        let mut end = start;
        while end < pairs.len() && !(pairs[end].0 == 0 && pairs[end].1.trim() == "ENDSEC") {
            end += 1;
        }
        let body = &pairs[start.min(end)..end];
        sections += 1;
        match name.as_str() {
            "HEADER" => {
                let mut cur = String::new();
                for (c, v) in body {
                    if *c == 9 {
                        cur = v.trim().to_uppercase();
                        d.header.entry(cur.clone()).or_default();
                    } else if !cur.is_empty() {
                        d.header.entry(cur.clone()).or_default().push((*c, v.clone()));
                    }
                }
            }
            "TABLES" => {
                let mut cur = String::new();
                for r in split_recs(body) {
                    match r.kind.as_str() {
                        "TABLE" => cur = r.up(2),
                        "ENDTAB" => cur.clear(),
                        _ if !cur.is_empty() => d.tables.entry(cur.clone()).or_default().push(r),
                        _ => {}
                    }
                }
            }
            "BLOCKS" => {
                let mut cur: Option<(String, BlockDef)> = None;
                for r in split_recs(body) {
                    match r.kind.as_str() {
                        "BLOCK" => {
                            let name = r.s(2).or(r.s(3)).unwrap_or("").trim().to_uppercase();
                            cur = Some((name, BlockDef { base: r.pt(10), flags: r.id(70, 0), ents: Vec::new() }));
                        }
                        "ENDBLK" => {
                            if let Some((n, b)) = cur.take() {
                                d.blocks.insert(n, b);
                            }
                        }
                        _ => {
                            if let Some((_, b)) = cur.as_mut() {
                                b.ents.push(r);
                            }
                        }
                    }
                }
            }
            "ENTITIES" => d.entities = split_recs(body),
            _ => {}
        }
        i = end + 1;
    }
    if sections == 0 {
        bail!("This is not a DXF drawing (or it is damaged)");
    }
    d.version = d.header.get("$ACADVER").and_then(|v| v.first()).map(|v| v.1.trim().to_string()).unwrap_or_default();
    Ok(d)
}

// ============================================================================ text

/// Fonts available to drawings (paths come from the app's font index).
#[derive(Default, Clone)]
pub struct CadFonts {
    pub sans: Option<PathBuf>,
    pub serif: Option<PathBuf>,
    pub mono: Option<PathBuf>,
    /// wide Unicode coverage (symbols, Greek, Cyrillic…)
    pub fallback: Option<PathBuf>,
    /// Chinese, Japanese, Korean
    pub cjk: Option<PathBuf>,
}

const SANS: u8 = 0;
const SERIF: u8 = 1;
const MONO: u8 = 2;
const FALLBACK: u8 = 3;
const CJK: u8 = 4;

struct Slot {
    path: Option<PathBuf>,
    data: Option<Vec<u8>>,
    loaded: bool,
    upem: f64,
    cap: f64,
    desc: f64,
    used: BTreeMap<u16, char>,
}

struct Fonts {
    slots: Vec<Slot>,
    cache: HashMap<(u8, char), Option<(u8, u16, f64)>>,
}

impl Fonts {
    fn new(f: &CadFonts) -> Fonts {
        let mk = |p: &Option<PathBuf>| Slot { path: p.clone(), data: None, loaded: false, upem: 1000.0, cap: 0.7, desc: 0.21, used: BTreeMap::new() };
        Fonts { slots: vec![mk(&f.sans), mk(&f.serif), mk(&f.mono), mk(&f.fallback), mk(&f.cjk)], cache: HashMap::new() }
    }
    fn load(&mut self, s: u8) -> bool {
        let slot = &mut self.slots[s as usize];
        if !slot.loaded {
            slot.loaded = true;
            if let Some(path) = &slot.path {
                if let Ok(data) = std::fs::read(path) {
                    if let Ok(face) = ttf_parser::Face::parse(&data, 0) {
                        slot.upem = face.units_per_em() as f64;
                        slot.cap = face.capital_height().map(|v| v as f64 / slot.upem).filter(|v| *v > 0.3).unwrap_or(0.7);
                        slot.desc = (-(face.descender() as f64) / slot.upem).max(0.0);
                        drop(face);
                        slot.data = Some(data);
                    }
                }
            }
        }
        slot.data.is_some()
    }
    /// The text font for a style: its own family when available, else sans.
    fn primary(&mut self, want: u8) -> Option<u8> {
        if self.load(want) {
            return Some(want);
        }
        [SANS, FALLBACK].into_iter().find(|s| self.load(*s))
    }
    fn glyph(&mut self, primary: u8, ch: char) -> Option<(u8, u16, f64)> {
        if let Some(v) = self.cache.get(&(primary, ch)) {
            return *v;
        }
        let mut found = None;
        for s in [primary, FALLBACK, CJK, SANS] {
            if !self.load(s) {
                continue;
            }
            let slot = &self.slots[s as usize];
            let data = slot.data.as_ref().unwrap();
            let Ok(face) = ttf_parser::Face::parse(data, 0) else { continue };
            if let Some(g) = face.glyph_index(ch) {
                if g.0 != 0 {
                    let adv = face.glyph_hor_advance(g).unwrap_or(0) as f64 / slot.upem;
                    found = Some((s, g.0, adv));
                    break;
                }
            }
        }
        self.cache.insert((primary, ch), found);
        found
    }
    /// Lay out a string: runs of glyphs per font with their start offset (em) and the
    /// total width (em).
    fn layout(&mut self, text: &str, primary: u8) -> (Vec<(u8, Vec<u16>, f64)>, f64) {
        let mut runs: Vec<(u8, Vec<u16>, f64)> = Vec::new();
        let mut x = 0.0;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            let g = self.glyph(primary, ch).or_else(|| self.glyph(primary, '?'));
            let Some((s, gid, adv)) = g else { continue };
            self.slots[s as usize].used.insert(gid, ch);
            match runs.last_mut() {
                Some(r) if r.0 == s => r.1.push(gid),
                _ => runs.push((s, vec![gid], x)),
            }
            x += adv;
        }
        (runs, x)
    }
    fn width(&mut self, text: &str, primary: u8) -> f64 {
        let mut x = 0.0;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            if let Some((_, _, adv)) = self.glyph(primary, ch).or_else(|| self.glyph(primary, '?')) {
                x += adv;
            }
        }
        x
    }
    fn metrics(&mut self, s: u8) -> (f64, f64) {
        self.load(s);
        let sl = &self.slots[s as usize];
        (sl.cap, sl.desc)
    }
}

/// %%c, %%d, %%p and \U+XXXX in TEXT values.
fn text_specials(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '%' && i + 2 < cs.len() && cs[i + 1] == '%' {
            let k = cs[i + 2].to_ascii_lowercase();
            match k {
                'c' => out.push('Ø'),
                'd' => out.push('°'),
                'p' => out.push('±'),
                '%' => out.push('%'),
                'o' | 'u' | 'k' => {}
                d if d.is_ascii_digit() => {
                    let mut j = i + 2;
                    let mut n = 0u32;
                    while j < cs.len() && j < i + 5 && cs[j].is_ascii_digit() {
                        n = n * 10 + cs[j].to_digit(10).unwrap();
                        j += 1;
                    }
                    if let Some(ch) = char::from_u32(n) {
                        out.push(ch);
                    }
                    i = j;
                    continue;
                }
                _ => {
                    out.push(c);
                    i += 1;
                    continue;
                }
            }
            i += 3;
            continue;
        }
        if c == '\\' && i + 6 < cs.len() + 0 && (cs[i + 1] == 'U' || cs[i + 1] == 'u') && cs[i + 2] == '+' {
            let hex: String = cs[i + 3..(i + 7).min(cs.len())].iter().collect();
            if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                out.push(ch);
                i += 7;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

#[derive(Clone, Debug)]
struct MRun {
    text: String,
    h: f64,
    rgb: Option<u32>,
    font: Option<u8>,
}

fn font_kind(name: &str) -> u8 {
    let n = name.to_lowercase();
    if n.contains("cour") || n.contains("mono") || n.contains("consol") || n.contains("lucida console") {
        MONO
    } else if (n.contains("times") || n.contains("serif") || n.contains("georgia") || n.contains("garamond") || n.contains("cambria") || n.contains("romanc") || n.contains("romant")) && !n.contains("sans") {
        SERIF
    } else {
        SANS
    }
}

/// MTEXT formatting codes → lines of styled runs.
fn parse_mtext(s: &str, h0: f64) -> Vec<Vec<MRun>> {
    #[derive(Clone)]
    struct St {
        h: f64,
        rgb: Option<u32>,
        font: Option<u8>,
    }
    let cs: Vec<char> = s.chars().collect();
    let mut lines: Vec<Vec<MRun>> = vec![Vec::new()];
    let mut st = St { h: h0, rgb: None, font: None };
    let mut stack: Vec<St> = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, lines: &mut Vec<Vec<MRun>>, st: &St| {
        if !buf.is_empty() {
            lines.last_mut().unwrap().push(MRun { text: text_specials(buf), h: st.h, rgb: st.rgb, font: st.font });
            buf.clear();
        }
    };
    let read_arg = |i: &mut usize| -> String {
        let mut v = String::new();
        while *i < cs.len() && cs[*i] != ';' {
            v.push(cs[*i]);
            *i += 1;
        }
        *i += 1; // ';'
        v
    };
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        match c {
            '\\' if i + 1 < cs.len() => {
                let k = cs[i + 1];
                i += 2;
                match k {
                    'P' | 'X' | 'N' => {
                        flush(&mut buf, &mut lines, &st);
                        lines.push(Vec::new());
                    }
                    '~' => buf.push('\u{a0}'),
                    '\\' | '{' | '}' => buf.push(k),
                    'H' => {
                        flush(&mut buf, &mut lines, &st);
                        let v = read_arg(&mut i);
                        let rel = v.ends_with('x') || v.ends_with('X');
                        if let Ok(n) = v.trim_end_matches(['x', 'X']).parse::<f64>() {
                            if n > 0.0 {
                                st.h = if rel { st.h * n } else { n };
                            }
                        }
                    }
                    'C' => {
                        flush(&mut buf, &mut lines, &st);
                        let v = read_arg(&mut i);
                        if let Ok(n) = v.parse::<i64>() {
                            st.rgb = if n == 0 || n == 256 { None } else { Some(aci(n)) };
                        }
                    }
                    'c' => {
                        flush(&mut buf, &mut lines, &st);
                        let v = read_arg(&mut i);
                        if let Ok(n) = v.parse::<u32>() {
                            // stored as 0xBBGGRR
                            st.rgb = Some(((n & 255) << 16) | (n & 0xFF00) | ((n >> 16) & 255));
                        }
                    }
                    'f' | 'F' => {
                        flush(&mut buf, &mut lines, &st);
                        let v = read_arg(&mut i);
                        let name = v.split('|').next().unwrap_or("");
                        st.font = Some(font_kind(name));
                    }
                    'S' => {
                        let v = read_arg(&mut i);
                        let v = v.replace(['^', '#'], "/");
                        buf.push_str(v.trim());
                    }
                    'A' | 'Q' | 'W' | 'T' | 'p' => {
                        let _ = read_arg(&mut i);
                    }
                    'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {}
                    'U' | 'u' if i < cs.len() && cs[i] == '+' => {
                        let hex: String = cs[i + 1..(i + 5).min(cs.len())].iter().collect();
                        if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            buf.push(ch);
                        }
                        i += 5;
                    }
                    'M' | 'm' if i < cs.len() && cs[i] == '+' => {
                        i += 6; // multibyte code: not supported
                    }
                    _ => buf.push(k),
                }
            }
            '{' => {
                flush(&mut buf, &mut lines, &st);
                stack.push(st.clone());
                i += 1;
            }
            '}' => {
                flush(&mut buf, &mut lines, &st);
                if let Some(s) = stack.pop() {
                    st = s;
                }
                i += 1;
            }
            '\n' => {
                flush(&mut buf, &mut lines, &st);
                lines.push(Vec::new());
                i += 1;
            }
            '^' if i + 1 < cs.len() => {
                // caret control codes: ^I tab, ^J line feed, "^ " a literal caret
                let k = cs[i + 1];
                match k {
                    'I' => buf.push(' '),
                    'J' | 'M' => {
                        flush(&mut buf, &mut lines, &st);
                        lines.push(Vec::new());
                    }
                    ' ' => buf.push('^'),
                    _ => {}
                }
                i += 2;
            }
            _ => {
                buf.push(c);
                i += 1;
            }
        }
    }
    flush(&mut buf, &mut lines, &st);
    lines
}

// ============================================================================ drawing

#[derive(Clone, Debug)]
struct Stroke {
    rgb: u32,
    lw: f64,
    /// polyline width in drawing units (0 = use `lw`)
    wide: f64,
    /// dash pattern in drawing units (on, off, on, off…); empty = solid
    dash: Vec<f64>,
    dots: bool,
}

#[derive(Clone, Debug)]
enum Prim {
    Path { segs: Vec<Seg>, stroke: Option<Stroke>, fill: Option<u32> },
    Hatch { boundary: Vec<Seg>, lines: Vec<(P, P)>, stroke: Stroke },
    Text { m: Aff, slot: u8, gids: Vec<u16>, rgb: u32, w: f64 },
    Infinite { o: P, dir: P, ray: bool, stroke: Stroke },
}

struct Item {
    oc: Vec<u16>,
    prim: Prim,
}

#[derive(Clone)]
struct LayerDef {
    name: String,
    rgb: u32,
    on: bool,
    frozen: bool,
    ltype: String,
    lw: i64,
}

#[derive(Clone)]
struct StyleDef {
    font: u8,
    width: f64,
    oblique: f64,
}

#[derive(Clone)]
struct Attr {
    layer: String,
    rgb: u32,
    lw: i64,
    ltype: String,
}

#[derive(Clone)]
struct Ctx {
    m: Aff,
    oc: Vec<u16>,
    /// properties of the enclosing block reference (for BYBLOCK and layer 0)
    by: Option<Attr>,
    depth: usize,
}

struct Drawer<'a> {
    dxf: &'a Dxf,
    layers: HashMap<String, LayerDef>,
    ltypes: HashMap<String, Vec<f64>>,
    styles: HashMap<String, StyleDef>,
    ltscale: f64,
    lwdefault: i64,
    dimasz: f64,
    items: Vec<Item>,
    oc_names: Vec<String>,
    oc_index: HashMap<String, u16>,
    fonts: Fonts,
    warn: BTreeMap<&'static str, usize>,
    stack: Vec<String>,
    budget: usize,
}

const MAX_ITEMS: usize = 3_000_000;

impl<'a> Drawer<'a> {
    fn new(dxf: &'a Dxf, fonts: &CadFonts) -> Drawer<'a> {
        let hv = |name: &str| -> Option<String> { dxf.header.get(name).and_then(|v| v.first()).map(|v| v.1.trim().to_string()) };
        let hf = |name: &str| hv(name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        let mut layers = HashMap::new();
        for r in dxf.tables.get("LAYER").map(|v| v.as_slice()).unwrap_or(&[]) {
            if r.kind != "LAYER" {
                continue;
            }
            let name = r.s(2).unwrap_or("0").trim().to_string();
            let c = r.id(62, 7);
            let rgb = r.i(420).map(|v| v as u32 & 0xFF_FFFF).unwrap_or_else(|| aci(c));
            let flags = r.id(70, 0);
            layers.insert(name.to_uppercase(), LayerDef { name, rgb, on: c >= 0, frozen: flags & 1 != 0, ltype: r.up(6), lw: r.id(370, -3) });
        }
        let mut ltypes = HashMap::new();
        for r in dxf.tables.get("LTYPE").map(|v| v.as_slice()).unwrap_or(&[]) {
            let pat: Vec<f64> = r.g.iter().filter(|(c, _)| *c == 49).filter_map(|(_, v)| v.trim().parse::<f64>().ok()).collect();
            ltypes.insert(r.up(2), pat);
        }
        let mut styles = HashMap::new();
        for r in dxf.tables.get("STYLE").map(|v| v.as_slice()).unwrap_or(&[]) {
            // TrueType family in extended data (1000 after ACAD) or the font file name
            let xfam = r.g.iter().find(|(c, _)| *c == 1000).map(|(_, v)| v.clone()).unwrap_or_default();
            let file = r.s(3).unwrap_or("").to_string();
            let font = font_kind(&format!("{xfam} {file}"));
            styles.insert(r.up(2), StyleDef { font, width: r.f(41).filter(|v| *v > 0.0).unwrap_or(1.0), oblique: r.fd(50, 0.0) });
        }
        let dimscale = hf("$DIMSCALE").filter(|v| *v > 0.0).unwrap_or(1.0);
        let metric = hv("$MEASUREMENT").map(|v| v == "1").unwrap_or(false);
        Drawer {
            dxf,
            layers,
            ltypes,
            styles,
            ltscale: {
                let mut k = hf("$LTSCALE").filter(|v| *v > 0.0).unwrap_or(1.0);
                // model-space line types follow the annotation scale (MSLTSCALE)
                if hv("$MSLTSCALE").as_deref() == Some("1") {
                    if let Some(a) = hf("$CANNOSCALEVALUE").filter(|v| *v > 1e-6 && *v < 1.0) {
                        k /= a;
                    }
                }
                k
            },
            lwdefault: hv("$LWDEFAULT").and_then(|v| v.parse().ok()).unwrap_or(25),
            dimasz: hf("$DIMASZ").filter(|v| *v > 0.0).unwrap_or(if metric { 2.5 } else { 0.18 }) * dimscale,
            items: Vec::new(),
            oc_names: Vec::new(),
            oc_index: HashMap::new(),
            fonts: Fonts::new(fonts),
            warn: BTreeMap::new(),
            stack: Vec::new(),
            budget: MAX_ITEMS,
        }
    }

    fn warn(&mut self, what: &'static str) {
        *self.warn.entry(what).or_default() += 1;
    }

    fn layer(&mut self, name: &str) -> LayerDef {
        let key = name.to_uppercase();
        if let Some(l) = self.layers.get(&key) {
            return l.clone();
        }
        let l = LayerDef { name: name.to_string(), rgb: 0xFFFFFF, on: true, frozen: false, ltype: "CONTINUOUS".into(), lw: -3 };
        self.layers.insert(key, l.clone());
        l
    }

    fn oc_of(&mut self, name: &str) -> u16 {
        let key = name.to_uppercase();
        if let Some(i) = self.oc_index.get(&key) {
            return *i;
        }
        let i = self.oc_names.len() as u16;
        self.oc_names.push(name.to_string());
        self.oc_index.insert(key, i);
        i
    }

    /// Effective layer, colour, line weight and line type of an entity, and its
    /// layer chain for PDF optional content.
    fn attr(&mut self, r: &Rec, ctx: &Ctx) -> (Attr, Vec<u16>) {
        let mut lname = r.s(8).unwrap_or("0").trim().to_string();
        if lname.is_empty() {
            lname = "0".into();
        }
        if lname == "0" {
            if let Some(by) = &ctx.by {
                lname = by.layer.clone();
            }
        }
        let l = self.layer(&lname);
        let idx = self.oc_of(&l.name);
        let mut oc = ctx.oc.clone();
        if oc.last() != Some(&idx) {
            oc.push(idx);
        }
        let rgb = if let Some(tc) = r.i(420) {
            tc as u32 & 0xFF_FFFF
        } else {
            match r.i(62) {
                None | Some(256) => l.rgb,
                Some(0) => ctx.by.as_ref().map(|b| b.rgb).unwrap_or(0xFFFFFF),
                Some(n) => aci(n),
            }
        };
        let lw = match r.i(370) {
            None | Some(-1) => l.lw,
            Some(-2) => ctx.by.as_ref().map(|b| b.lw).unwrap_or(-3),
            Some(v) => v,
        };
        let lt = r.up(6);
        let ltype = match lt.as_str() {
            "" | "BYLAYER" => l.ltype.clone(),
            "BYBLOCK" => ctx.by.as_ref().map(|b| b.ltype.clone()).unwrap_or_default(),
            _ => lt,
        };
        (Attr { layer: l.name, rgb, lw, ltype }, oc)
    }

    fn stroke(&self, a: &Attr, r: &Rec, m: &Aff) -> Stroke {
        let lw = match a.lw {
            v if v < 0 => self.lwdefault.max(0) as f64 / 100.0,
            v => v as f64 / 100.0,
        };
        let lw_pt = if lw <= 0.0 { 0.1 } else { (lw * 72.0 / 25.4).max(0.15) };
        let mut dash = Vec::new();
        let mut dots = false;
        if let Some(pat) = self.ltypes.get(&a.ltype) {
            let k = self.ltscale * r.fd(48, 1.0).abs().max(1e-9) * m.mag();
            if pat.len() >= 2 && pat.iter().any(|v| *v < 0.0) {
                // merge neighbours of the same kind (cyclically) into on/off pairs
                let mut v: Vec<f64> = Vec::new();
                for x in pat {
                    match v.last_mut() {
                        Some(l) if (*l < 0.0) == (*x < 0.0) && *x != 0.0 && *l != 0.0 => *l += x,
                        _ => v.push(*x),
                    }
                }
                if v.first().map(|x| *x < 0.0).unwrap_or(false) {
                    let g = v.remove(0);
                    v.push(g);
                }
                if v.len() >= 2 && (v[0] >= 0.0) == (v[v.len() - 1] >= 0.0) && v[v.len() - 1] >= 0.0 {
                    let last = v.pop().unwrap();
                    v[0] += last;
                }
                let mut ok = Vec::new();
                for (i, x) in v.iter().enumerate() {
                    let want_on = i % 2 == 0;
                    let is_on = *x >= 0.0;
                    if want_on != is_on {
                        ok.clear();
                        break;
                    }
                    if *x == 0.0 {
                        dots = true;
                    }
                    ok.push(x.abs() * k);
                }
                if ok.len() % 2 == 0 && ok.iter().sum::<f64>() > 0.0 {
                    dash = ok;
                }
            }
        }
        Stroke { rgb: ink(a.rgb), lw: lw_pt, wide: 0.0, dash, dots }
    }

    fn push(&mut self, oc: Vec<u16>, prim: Prim) {
        if self.budget == 0 {
            self.warn("objects over the size limit");
            return;
        }
        self.budget -= 1;
        self.items.push(Item { oc, prim });
    }

    fn path(&mut self, oc: Vec<u16>, mut segs: Vec<Seg>, m: &Aff, stroke: Option<Stroke>, fill: Option<u32>) {
        if segs.is_empty() {
            return;
        }
        map_segs(&mut segs, m);
        self.push(oc, Prim::Path { segs, stroke, fill });
    }

    // ------------------------------------------------------------------ entities

    fn draw_list(&mut self, recs: &[Rec], ctx: &Ctx, space: Option<bool>) {
        let mut i = 0;
        while i < recs.len() {
            let r = &recs[i];
            i += 1;
            // children that follow a POLYLINE or an INSERT with attributes
            let mut kids: &[Rec] = &[];
            if r.kind == "POLYLINE" || (r.kind == "INSERT" && r.id(66, 0) == 1) {
                let start = i;
                while i < recs.len() && recs[i].kind != "SEQEND" && (recs[i].kind == "VERTEX" || recs[i].kind == "ATTRIB") {
                    i += 1;
                }
                kids = &recs[start..i];
                if i < recs.len() && recs[i].kind == "SEQEND" {
                    i += 1;
                }
            }
            if let Some(paper) = space {
                if (r.id(67, 0) == 1) != paper {
                    continue;
                }
            }
            if r.id(60, 0) == 1 {
                continue;
            }
            self.entity(r, kids, ctx);
        }
    }

    fn entity(&mut self, r: &Rec, kids: &[Rec], ctx: &Ctx) {
        match r.kind.as_str() {
            "LINE" => {
                let (a, oc) = self.attr(r, ctx);
                let st = self.stroke(&a, r, &ctx.m);
                let p1 = p(r.fd(10, 0.0), r.fd(20, 0.0));
                let p2 = p(r.fd(11, 0.0), r.fd(21, 0.0));
                self.path(oc, vec![Seg::M(p1), Seg::L(p2)], &ctx.m, Some(st), None);
            }
            "POINT" => {
                let (a, oc) = self.attr(r, ctx);
                let mut st = self.stroke(&a, r, &ctx.m);
                st.dash.clear();
                st.dots = true;
                st.lw = st.lw.max(0.8);
                let q = r.pt(10);
                self.path(oc, vec![Seg::M(q), Seg::L(q)], &ctx.m, Some(st), None);
            }
            "CIRCLE" | "ARC" => {
                let (a, oc) = self.attr(r, ctx);
                let m = ctx.m.mul(&ocs(r.normal(), r.fd(30, 0.0)));
                let st = self.stroke(&a, r, &m);
                let c = r.pt(10);
                let rad = r.fd(40, 0.0).abs();
                if rad <= 0.0 {
                    return;
                }
                let mut segs = Vec::new();
                if r.kind == "CIRCLE" {
                    arc_segs(&mut segs, c, p(rad, 0.0), p(0.0, rad), 0.0, 2.0 * PI, false);
                    segs.push(Seg::Z);
                } else {
                    let s = r.fd(50, 0.0);
                    let e = r.fd(51, 360.0);
                    arc_segs(&mut segs, c, p(rad, 0.0), p(0.0, rad), s.to_radians(), norm_sweep_deg(s, e).to_radians(), false);
                }
                self.path(oc, segs, &m, Some(st), None);
            }
            "ELLIPSE" => {
                let (a, oc) = self.attr(r, ctx);
                let st = self.stroke(&a, r, &ctx.m);
                let c = r.pt(10);
                let maj = r.pt(11);
                let ratio = r.fd(40, 1.0);
                let n = r.normal();
                // minor axis = ratio · (N × major), projected to XY
                let mz = r.fd(31, 0.0);
                let cr = [n[1] * mz - n[2] * maj.y, n[2] * maj.x - n[0] * mz];
                let minor = p(cr[0], cr[1]).mul(ratio);
                let t0 = r.fd(41, 0.0);
                let t1 = r.fd(42, 2.0 * PI);
                let full = (t1 - t0 - 2.0 * PI).abs() < 1e-6 || (t1 - t0).abs() < 1e-9;
                let mut segs = Vec::new();
                arc_segs(&mut segs, c, maj, minor, t0, if full { 2.0 * PI } else { norm_sweep_rad(t0, t1) }, false);
                if full {
                    segs.push(Seg::Z);
                }
                self.path(oc, segs, &ctx.m, Some(st), None);
            }
            "LWPOLYLINE" => self.lwpolyline(r, ctx),
            "POLYLINE" => self.polyline(r, kids, ctx),
            "SPLINE" | "HELIX" => self.spline(r, ctx),
            "SOLID" | "TRACE" => {
                let (a, oc) = self.attr(r, ctx);
                let m = ctx.m.mul(&ocs(r.normal(), r.fd(30, 0.0)));
                let pts = [r.pt(10), r.pt(11), r.pt(13), r.pt(12)];
                let mut segs = Vec::new();
                let pts: Vec<P> = if pts[2] == pts[3] { pts[..3].to_vec() } else { pts.to_vec() };
                poly_segs(&mut segs, &pts, true);
                let rgb = ink(a.rgb);
                self.path(oc, segs, &m, None, Some(rgb));
            }
            "3DFACE" => {
                let (a, oc) = self.attr(r, ctx);
                let st = self.stroke(&a, r, &ctx.m);
                let pts = [r.pt(10), r.pt(11), r.pt(12), r.pt(13)];
                let hidden = r.id(70, 0);
                let mut segs = Vec::new();
                for k in 0..4 {
                    if hidden & (1 << k) != 0 {
                        continue;
                    }
                    let (u, v) = (pts[k], pts[(k + 1) % 4]);
                    if u != v {
                        segs.push(Seg::M(u));
                        segs.push(Seg::L(v));
                    }
                }
                self.path(oc, segs, &ctx.m, Some(st), None);
            }
            "TEXT" => self.text(r, ctx, false),
            "ATTRIB" => self.text(r, ctx, true),
            "MTEXT" => self.mtext(r, ctx),
            "INSERT" | "ACAD_TABLE" => self.insert(r, kids, ctx),
            "DIMENSION" | "ARC_DIMENSION" | "LARGE_RADIAL_DIMENSION" => {
                let name = r.s(2).unwrap_or("").trim().to_uppercase();
                if name.is_empty() || !self.dxf.blocks.contains_key(&name) {
                    self.warn("dimensions without their drawn form");
                    return;
                }
                let (a, oc) = self.attr(r, ctx);
                let ip = r.pt(12);
                let m = ctx.m.mul(&Aff::tr(ip.x, ip.y));
                self.block(&name, Aff::ID, &m, a, oc, ctx);
            }
            "HATCH" => self.hatch(r, ctx),
            "LEADER" => self.leader(r, ctx),
            "MULTILEADER" | "MLEADER" => self.mleader(r, ctx),
            "MLINE" => self.mline(r, ctx),
            "XLINE" | "RAY" => {
                let (a, oc) = self.attr(r, ctx);
                let st = self.stroke(&a, r, &ctx.m);
                let o = ctx.m.ap(r.pt(10));
                let d = ctx.m.vec(r.pt(11));
                if d.len() > 0.0 {
                    self.push(oc, Prim::Infinite { o, dir: d.mul(1.0 / d.len()), ray: r.kind == "RAY", stroke: st });
                }
            }
            "VIEWPORT" | "WIPEOUT" | "ATTDEF" | "SEQEND" | "VERTEX" | "LIGHT" | "SUN" | "CAMERA" | "TOLERANCE" => {}
            "IMAGE" | "PDFUNDERLAY" | "DWFUNDERLAY" | "DGNUNDERLAY" | "OLE2FRAME" | "OLEFRAME" => self.warn("attached pictures and underlays"),
            "REGION" | "3DSOLID" | "BODY" | "SURFACE" | "PLANESURFACE" | "EXTRUDEDSURFACE" | "LOFTEDSURFACE" | "REVOLVEDSURFACE" | "SWEPTSURFACE" | "MESH" | "SECTIONOBJECT" => self.warn("3D solids, surfaces and regions"),
            "SHAPE" => self.warn("shapes from .shx shape files"),
            "ARCALIGNEDTEXT" | "RTEXT" => self.warn("text along arcs"),
            "ACAD_PROXY_ENTITY" => {
                if !self.proxy(r, ctx) {
                    self.warn("custom objects from add-on software");
                }
            }
            _ => {
                if !self.proxy(r, ctx) {
                    self.warn("other object types");
                }
            }
        }
    }

    fn lwpolyline(&mut self, r: &Rec, ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let m = ctx.m.mul(&ocs(r.normal(), r.fd(38, 0.0)));
        let mut st = self.stroke(&a, r, &m);
        let mut verts: Vec<(P, f64, f64)> = Vec::new(); // point, bulge, width
        let mut c = Cur { g: &r.g, i: 0 };
        while let Some((code, v)) = c.next() {
            match code {
                10 => {
                    let x = v.trim().parse::<f64>().unwrap_or(0.0);
                    let y = c.f(20);
                    verts.push((p(x, y), 0.0, 0.0));
                }
                42 => {
                    if let Some(l) = verts.last_mut() {
                        l.1 = v.trim().parse().unwrap_or(0.0);
                    }
                }
                40 | 41 => {
                    if let Some(l) = verts.last_mut() {
                        l.2 = l.2.max(v.trim().parse::<f64>().unwrap_or(0.0).abs());
                    }
                }
                _ => {}
            }
        }
        if verts.is_empty() {
            return;
        }
        let closed = r.id(70, 0) & 1 != 0;
        let w = r.f(43).unwrap_or(0.0).abs().max(verts.iter().map(|v| v.2).fold(0.0, f64::max));
        if w > 0.0 {
            st.wide = w * m.mag();
        }
        let segs = vert_segs(&verts.iter().map(|v| (v.0, v.1)).collect::<Vec<_>>(), closed);
        self.path(oc, segs, &m, Some(st), None);
    }

    fn polyline(&mut self, r: &Rec, kids: &[Rec], ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let flags = r.id(70, 0);
        let closed = flags & 1 != 0;
        if flags & 64 != 0 {
            // polyface mesh: vertex positions, then faces with 1-based indices
            let st = self.stroke(&a, r, &ctx.m);
            let pos: Vec<P> = kids.iter().filter(|v| v.id(70, 0) & 64 != 0).map(|v| v.pt(10)).collect();
            let mut segs = Vec::new();
            for f in kids.iter().filter(|v| v.id(70, 0) & 192 == 128) {
                let idx: Vec<i64> = [71, 72, 73, 74].iter().filter_map(|c| f.i(*c)).filter(|v| *v != 0).collect();
                for k in 0..idx.len() {
                    if idx[k] < 0 {
                        continue; // invisible edge
                    }
                    let a = idx[k].unsigned_abs() as usize;
                    let b = idx[(k + 1) % idx.len()].unsigned_abs() as usize;
                    if let (Some(u), Some(v)) = (pos.get(a.wrapping_sub(1)), pos.get(b.wrapping_sub(1))) {
                        segs.push(Seg::M(*u));
                        segs.push(Seg::L(*v));
                    }
                }
            }
            self.path(oc, segs, &ctx.m, Some(st), None);
            return;
        }
        if flags & 16 != 0 {
            // polygon mesh M×N: draw its grid
            let st = self.stroke(&a, r, &ctx.m);
            let (mm, nn) = (r.id(71, 0).max(0) as usize, r.id(72, 0).max(0) as usize);
            let pts: Vec<P> = kids.iter().map(|v| v.pt(10)).collect();
            if mm * nn == 0 || pts.len() < mm * nn {
                return;
            }
            let mut segs = Vec::new();
            for i in 0..mm {
                poly_segs(&mut segs, &pts[i * nn..(i + 1) * nn], false);
            }
            for j in 0..nn {
                let col: Vec<P> = (0..mm).map(|i| pts[i * nn + j]).collect();
                poly_segs(&mut segs, &col, false);
            }
            self.path(oc, segs, &ctx.m, Some(st), None);
            return;
        }
        let is3d = flags & 8 != 0;
        let m = if is3d { ctx.m } else { ctx.m.mul(&ocs(r.normal(), r.fd(30, 0.0))) };
        let mut st = self.stroke(&a, r, &m);
        let fitted = flags & 4 != 0;
        let mut verts: Vec<(P, f64)> = Vec::new();
        let mut wmax = r.fd(40, 0.0).abs().max(r.fd(41, 0.0).abs());
        for v in kids.iter().filter(|v| v.kind == "VERTEX") {
            let vf = v.id(70, 0);
            if fitted && vf & 16 != 0 {
                continue; // spline frame control point
            }
            if !fitted && vf & 16 != 0 {
                continue;
            }
            wmax = wmax.max(v.fd(40, 0.0).abs()).max(v.fd(41, 0.0).abs());
            verts.push((v.pt(10), if is3d { 0.0 } else { v.fd(42, 0.0) }));
        }
        if verts.is_empty() {
            return;
        }
        if wmax > 0.0 {
            st.wide = wmax * m.mag();
        }
        let segs = vert_segs(&verts, closed);
        self.path(oc, segs, &m, Some(st), None);
    }

    fn spline(&mut self, r: &Rec, ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let st = self.stroke(&a, r, &ctx.m);
        let deg = r.id(71, 3).clamp(1, 11) as usize;
        let knots: Vec<f64> = r.g.iter().filter(|(c, _)| *c == 40).filter_map(|(_, v)| v.trim().parse().ok()).collect();
        let weights: Vec<f64> = r.g.iter().filter(|(c, _)| *c == 41).filter_map(|(_, v)| v.trim().parse().ok()).collect();
        let mut ctrl = Vec::new();
        let mut fit = Vec::new();
        let mut c = Cur { g: &r.g, i: 0 };
        while let Some((code, v)) = c.next() {
            let x = v.trim().parse::<f64>().unwrap_or(0.0);
            match code {
                10 => ctrl.push(p(x, c.f(20))),
                11 => fit.push(p(x, c.f(21))),
                _ => {}
            }
        }
        let closed = r.id(70, 0) & 1 != 0;
        let mut segs = Vec::new();
        if ctrl.len() >= 2 {
            let pts = nurbs_points(deg, &knots, &ctrl, &weights);
            poly_segs(&mut segs, &pts, false);
        } else if fit.len() >= 2 {
            if closed {
                fit.push(fit[0]);
            }
            through_points(&mut segs, &fit);
        }
        self.path(oc, segs, &ctx.m, Some(st), None);
    }

    fn block(&mut self, name: &str, inner: Aff, outer: &Aff, a: Attr, oc: Vec<u16>, ctx: &Ctx) {
        let Some(b) = self.dxf.blocks.get(name) else {
            self.warn("references to missing blocks");
            return;
        };
        if b.flags & 4 != 0 {
            self.warn("drawings referenced from other files (xrefs)");
            return;
        }
        if ctx.depth > 24 || self.stack.iter().any(|s| s == name) {
            return;
        }
        let m = outer.mul(&inner).mul(&Aff::tr(-b.base.x, -b.base.y));
        let child = Ctx { m, oc, by: Some(a), depth: ctx.depth + 1 };
        self.stack.push(name.to_string());
        let ents: &'a [Rec] = &self.dxf.blocks.get(name).unwrap().ents;
        self.draw_list(ents, &child, None);
        self.stack.pop();
    }

    fn insert(&mut self, r: &Rec, kids: &[Rec], ctx: &Ctx) {
        let name = r.s(2).unwrap_or("").trim().to_uppercase();
        let (a, oc) = self.attr(r, ctx);
        let base = ctx.m.mul(&ocs(r.normal(), r.fd(30, 0.0)));
        let ip = r.pt(10);
        let sx = r.f(41).unwrap_or(1.0);
        let sy = r.f(42).unwrap_or(1.0);
        let rot = r.fd(50, 0.0).to_radians();
        let (cols, rows) = if r.kind == "INSERT" { (r.id(70, 1).clamp(1, 1000) as usize, r.id(71, 1).clamp(1, 1000) as usize) } else { (1, 1) };
        let (cs, rs) = (r.fd(44, 0.0), r.fd(45, 0.0));
        let outer = base.mul(&Aff::tr(ip.x, ip.y)).mul(&Aff::rot(rot));
        let mut copies = 0;
        'grid: for ri in 0..rows {
            for ci in 0..cols {
                copies += 1;
                if copies > 10_000 {
                    break 'grid;
                }
                let o = outer.mul(&Aff::tr(ci as f64 * cs, ri as f64 * rs));
                self.block(&name, Aff::sc(sx, sy), &o, a.clone(), oc.clone(), ctx);
            }
        }
        for k in kids.iter().filter(|k| k.kind == "ATTRIB") {
            if k.id(70, 0) & 1 != 0 || k.id(60, 0) == 1 {
                continue;
            }
            self.text(k, ctx, true);
        }
    }

    /// TEXT and ATTRIB.
    fn text(&mut self, r: &Rec, ctx: &Ctx, attrib: bool) {
        let raw = r.s(1).unwrap_or("");
        if raw.trim().is_empty() {
            return;
        }
        let s = text_specials(raw);
        let (a, oc) = self.attr(r, ctx);
        let style = self.styles.get(&r.up(7)).cloned().unwrap_or(StyleDef { font: SANS, width: 1.0, oblique: 0.0 });
        let Some(slot) = self.fonts.primary(style.font) else {
            self.warn("text (no font available)");
            return;
        };
        let m = ctx.m.mul(&ocs(r.normal(), r.fd(30, 0.0)));
        let mut h = r.fd(40, 0.0).abs();
        if h <= 0.0 {
            h = 2.5;
        }
        let mut wf = r.f(41).filter(|v| *v > 0.0).unwrap_or(style.width);
        let obl = r.f(51).unwrap_or(style.oblique).to_radians();
        let mut rot = r.fd(50, 0.0).to_radians();
        let hal = r.id(72, 0);
        let val = if attrib { r.id(74, 0) } else { r.id(73, 0) };
        let (cap, desc) = self.fonts.metrics(slot);
        let w_em = self.fonts.width(&s, slot);
        let p1 = r.pt(10);
        let p2 = if r.has(11) { r.pt(11) } else { p1 };
        let mut origin = p1;
        let mut size = h / cap;
        let mut dx = 0.0;
        let mut dy = 0.0;
        if hal == 3 || hal == 5 {
            // aligned / fit between the two points
            let d = p2.sub(p1);
            let len = d.len();
            if len > 0.0 && w_em > 0.0 {
                rot = d.y.atan2(d.x);
                if hal == 3 {
                    size = len / (w_em * wf);
                } else {
                    wf = len / (w_em * size);
                }
            }
        } else if hal != 0 || val != 0 {
            origin = p2;
            let w = w_em * size * wf;
            dx = match hal {
                1 | 4 => -w / 2.0,
                2 => -w,
                _ => 0.0,
            };
            let capd = cap * size;
            dy = if hal == 4 {
                -capd / 2.0
            } else {
                match val {
                    1 => desc * size,
                    2 => -capd / 2.0,
                    3 => -capd,
                    _ => 0.0,
                }
            };
        }
        let gen = r.id(71, 0);
        let mir = Aff::sc(if gen & 2 != 0 { -1.0 } else { 1.0 }, if gen & 4 != 0 { -1.0 } else { 1.0 });
        // em space → local: scale, width factor, oblique, alignment shift
        let glyph = Aff { a: size * wf, b: 0.0, c: size * obl.tan(), d: size, e: dx, f: dy };
        let tm = m.mul(&Aff::tr(origin.x, origin.y)).mul(&Aff::rot(rot)).mul(&mir).mul(&glyph);
        self.emit_text(oc, tm, &s, slot, ink(a.rgb));
    }

    fn emit_text(&mut self, oc: Vec<u16>, tm: Aff, s: &str, slot: u8, rgb: u32) {
        let (runs, _) = self.fonts.layout(s, slot);
        for (fs, gids, x) in runs {
            let w = gids.len() as f64;
            let m = tm.mul(&Aff::tr(x, 0.0));
            self.push(oc.clone(), Prim::Text { m, slot: fs, gids, rgb, w });
        }
    }

    fn mtext(&mut self, r: &Rec, ctx: &Ctx) {
        let mut raw = String::new();
        for (c, v) in &r.g {
            if *c == 3 {
                raw.push_str(v);
            }
        }
        raw.push_str(r.s(1).unwrap_or(""));
        if raw.trim().is_empty() {
            return;
        }
        let (a, oc) = self.attr(r, ctx);
        let style = self.styles.get(&r.up(7)).cloned().unwrap_or(StyleDef { font: SANS, width: 1.0, oblique: 0.0 });
        let mut h = r.fd(40, 0.0).abs();
        if h <= 0.0 {
            h = 2.5;
        }
        let width = r.fd(41, 0.0).max(0.0);
        let attach = r.id(71, 1).clamp(1, 9);
        let spacing = r.f(44).filter(|v| *v > 0.0).unwrap_or(1.0);
        let n = r.normal();
        let o = ocs(n, 0.0);
        let rot = if r.has(11) {
            // x-axis direction in world coordinates
            let d = p(r.fd(11, 1.0), r.fd(21, 0.0));
            d.y.atan2(d.x)
        } else {
            let a = r.fd(50, 0.0);
            let v = o.vec(p(a.cos(), a.sin()));
            v.y.atan2(v.x)
        };
        let lines = parse_mtext(&raw, h);
        self.layout_mtext(oc, lines, ctx.m, r.pt(10), rot, width, attach, spacing, style.font, ink(a.rgb));
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_mtext(&mut self, oc: Vec<u16>, lines: Vec<Vec<MRun>>, m: Aff, at: P, rot: f64, width: f64, attach: i64, spacing: f64, font: u8, rgb: u32) {
        let Some(base_slot) = self.fonts.primary(font) else {
            self.warn("text (no font available)");
            return;
        };
        let (cap, _) = self.fonts.metrics(base_slot);
        // word wrap: tokens keep their run style
        struct Tok {
            text: String,
            h: f64,
            rgb: Option<u32>,
            slot: u8,
            w: f64,
        }
        let mut out_lines: Vec<Vec<Tok>> = Vec::new();
        for line in lines {
            let mut cur: Vec<Tok> = Vec::new();
            let mut cur_w = 0.0;
            let mut toks: Vec<Tok> = Vec::new();
            for run in line {
                let slot = run.font.and_then(|f| self.fonts.primary(f)).unwrap_or(base_slot);
                let size = run.h / cap;
                let mut word = String::new();
                let push_word = |word: &mut String, toks: &mut Vec<Tok>, fonts: &mut Fonts| {
                    if !word.is_empty() {
                        let w = fonts.width(word, slot) * size;
                        toks.push(Tok { text: std::mem::take(word), h: run.h, rgb: run.rgb, slot, w });
                    }
                };
                for ch in run.text.chars() {
                    if ch == ' ' {
                        push_word(&mut word, &mut toks, &mut self.fonts);
                        word.push(' ');
                        push_word(&mut word, &mut toks, &mut self.fonts);
                    } else {
                        word.push(ch);
                    }
                }
                push_word(&mut word, &mut toks, &mut self.fonts);
            }
            for t in toks {
                if width > 0.0 && cur_w + t.w > width * 1.0001 && !cur.is_empty() && t.text != " " {
                    while cur.last().map(|t: &Tok| t.text == " ").unwrap_or(false) {
                        cur.pop();
                    }
                    out_lines.push(std::mem::take(&mut cur));
                    cur_w = 0.0;
                }
                if cur.is_empty() && t.text == " " && width > 0.0 && !out_lines.is_empty() {
                    continue;
                }
                cur_w += t.w;
                cur.push(t);
            }
            out_lines.push(cur);
        }
        if out_lines.iter().all(|l| l.iter().all(|t| t.text.trim().is_empty())) {
            return;
        }
        // vertical positions of baselines (y down from the top of the text box)
        let line_h: Vec<f64> = out_lines.iter().map(|l| l.iter().map(|t| t.h).fold(0.0, f64::max)).collect();
        let mut base_y = Vec::new();
        let mut y = 0.0;
        for (i, lh) in line_h.iter().enumerate() {
            let lh = if *lh > 0.0 { *lh } else { line_h.iter().cloned().fold(0.0, f64::max) };
            if i == 0 {
                y = lh;
            } else {
                y += lh * 5.0 / 3.0 * spacing;
            }
            base_y.push(y);
        }
        let total = y;
        let vshift = match (attach - 1) / 3 {
            0 => 0.0,
            1 => total / 2.0,
            _ => total,
        };
        let hfrac = ((attach - 1) % 3) as f64 * 0.5;
        let frame = m.mul(&Aff::tr(at.x, at.y)).mul(&Aff::rot(rot));
        for (i, line) in out_lines.iter().enumerate() {
            let lw: f64 = line.iter().map(|t| t.w).sum();
            let mut x = -hfrac * lw;
            let by = -base_y[i] + vshift;
            for t in line {
                if !t.text.trim().is_empty() {
                    let size = t.h / cap;
                    let tm = frame.mul(&Aff { a: size, b: 0.0, c: 0.0, d: size, e: x, f: by });
                    let c = t.rgb.map(ink).unwrap_or(rgb);
                    self.emit_text(oc.clone(), tm, &t.text, t.slot, c);
                }
                x += t.w;
            }
        }
    }

    fn arrow(&mut self, oc: Vec<u16>, tip: P, from: P, size: f64, rgb: u32) {
        let d = tip.sub(from);
        let l = d.len();
        if l <= 0.0 || size <= 0.0 {
            return;
        }
        let u = d.mul(1.0 / l);
        let n = p(-u.y, u.x);
        let back = tip.sub(u.mul(size));
        let segs = vec![Seg::M(tip), Seg::L(back.add(n.mul(size / 6.0))), Seg::L(back.sub(n.mul(size / 6.0))), Seg::Z];
        self.push(oc, Prim::Path { segs, stroke: None, fill: Some(rgb) });
    }

    fn leader(&mut self, r: &Rec, ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let st = self.stroke(&a, r, &ctx.m);
        let mut pts = Vec::new();
        let mut c = Cur { g: &r.g, i: 0 };
        while let Some((code, v)) = c.next() {
            if code == 10 {
                pts.push(p(v.trim().parse().unwrap_or(0.0), c.f(20)));
            }
        }
        if pts.len() < 2 {
            return;
        }
        let w: Vec<P> = pts.iter().map(|q| ctx.m.ap(*q)).collect();
        if r.id(71, 1) != 0 {
            let size = self.dimasz * ctx.m.mag();
            self.arrow(oc.clone(), w[0], w[1], size, st.rgb);
        }
        let mut segs = Vec::new();
        poly_segs(&mut segs, &w, false);
        self.push(oc, Prim::Path { segs, stroke: Some(st), fill: None });
    }

    fn mleader(&mut self, r: &Rec, ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let st = self.stroke(&a, r, &ctx.m);
        let mut c = Cur { g: &r.g, i: 0 };
        let (mut text, mut text_at, mut text_h, mut text_dir, mut text_w, mut arrow) = (String::new(), None, 0.0, p(1.0, 0.0), 0.0, 0.0);
        let mut lines: Vec<Vec<P>> = Vec::new();
        let mut depth = 0; // 1 context, 2 leader, 3 leader line
        let mut last: Option<P> = None;
        let mut dog: (P, f64) = (p(0.0, 0.0), 0.0);
        let mut doglegs: Vec<(P, P)> = Vec::new();
        while let Some((code, v)) = c.next() {
            let num = || v.trim().parse::<f64>().unwrap_or(0.0);
            match (depth, code) {
                (_, 300) => depth = 1,
                (_, 302) => {
                    depth = 2;
                    last = None;
                    dog = (p(0.0, 0.0), 0.0);
                }
                (_, 304) if v.trim() == "LEADER_LINE{" => {
                    depth = 3;
                    lines.push(Vec::new());
                }
                (3, 305) => depth = 2,
                (2, 303) => {
                    if let Some(l) = last {
                        if dog.1 > 0.0 && dog.0.len() > 0.0 {
                            doglegs.push((l, l.add(dog.0.mul(dog.1 / dog.0.len()))));
                        }
                    }
                    depth = 1;
                }
                (1, 301) => depth = 0,
                (1, 304) => text = v.to_string(),
                (1, 12) => text_at = Some(p(num(), c.f(22))),
                (1, 13) => text_dir = p(num(), c.f(23)),
                (1, 41) => text_h = num(),
                (1, 43) => text_w = num(),
                (1, 140) => arrow = num(),
                (2, 10) => last = Some(p(num(), c.f(20))),
                (2, 11) => dog.0 = p(num(), c.f(21)),
                (2, 40) => dog.1 = num(),
                (3, 10) => {
                    let q = p(num(), c.f(20));
                    if let Some(l) = lines.last_mut() {
                        l.push(q);
                    }
                }
                _ => {}
            }
            // leader lines end at the landing point of their leader
            if code == 303 {
                if let Some(l) = last {
                    for line in lines.iter_mut() {
                        if line.last() != Some(&l) && !line.is_empty() && !line.contains(&l) {
                            line.push(l);
                        }
                    }
                }
            }
        }
        let m = ctx.m;
        for line in &lines {
            if line.len() < 2 {
                continue;
            }
            let w: Vec<P> = line.iter().map(|q| m.ap(*q)).collect();
            let size = if arrow > 0.0 { arrow } else { self.dimasz } * m.mag();
            self.arrow(oc.clone(), w[0], w[1], size, st.rgb);
            let mut segs = Vec::new();
            poly_segs(&mut segs, &w, false);
            self.push(oc.clone(), Prim::Path { segs, stroke: Some(st.clone()), fill: None });
        }
        for (u, v) in doglegs {
            self.push(oc.clone(), Prim::Path { segs: vec![Seg::M(m.ap(u)), Seg::L(m.ap(v))], stroke: Some(st.clone()), fill: None });
        }
        if let Some(at) = text_at {
            if !text.trim().is_empty() {
                let h = if text_h > 0.0 { text_h } else { 2.5 };
                let rot = text_dir.y.atan2(text_dir.x);
                let lines = parse_mtext(&text, h);
                self.layout_mtext(oc, lines, m, at, rot, text_w, 1, 1.0, SANS, ink(a.rgb));
            }
        }
    }

    fn mline(&mut self, r: &Rec, ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let st = self.stroke(&a, r, &ctx.m);
        let n_el = r.id(73, 0).max(0) as usize;
        let closed = r.id(71, 0) & 2 != 0;
        let mut c = Cur { g: &r.g, i: 0 };
        let mut verts: Vec<(P, P, Vec<f64>)> = Vec::new(); // vertex, miter, offsets
        if !c.seek(11) {
            return;
        }
        while c.peek() == Some(11) {
            let v = p(c.f(11), c.f(21));
            c.take(31);
            c.take(12);
            c.take(22);
            c.take(32);
            let mi = p(c.f(13), c.f(23));
            c.take(33);
            let mut offs = Vec::new();
            for _ in 0..n_el {
                let np = c.i(74).max(0);
                let mut first = None;
                for k in 0..np {
                    let val = c.f(41);
                    if k == 0 {
                        first = Some(val);
                    }
                }
                let nf = c.i(75).max(0);
                for _ in 0..nf {
                    c.take(42);
                }
                offs.push(first.unwrap_or(0.0));
            }
            verts.push((v, mi, offs));
            // skip to the next vertex
            while let Some(k) = c.peek() {
                if k == 11 {
                    break;
                }
                c.i += 1;
            }
        }
        let mut segs = Vec::new();
        for e in 0..n_el {
            let pts: Vec<P> = verts.iter().map(|(v, mi, o)| v.add(mi.mul(*o.get(e).unwrap_or(&0.0)))).collect();
            poly_segs(&mut segs, &pts, closed);
        }
        self.path(oc, segs, &ctx.m, Some(st), None);
    }

    fn hatch(&mut self, r: &Rec, ctx: &Ctx) {
        let (a, oc) = self.attr(r, ctx);
        let elev = r.f(30).unwrap_or(0.0);
        let m = ctx.m.mul(&ocs(r.normal(), elev));
        let solid = r.id(70, 0) == 1;
        let mut c = Cur { g: &r.g, i: 0 };
        if !c.seek(91) {
            return;
        }
        let npaths = c.i(91).max(0) as usize;
        let mut boundary: Vec<Seg> = Vec::new();
        let mut local_pts: Vec<P> = Vec::new();
        for _ in 0..npaths {
            if !c.seek(92) {
                break;
            }
            let flags = c.i(92);
            let mut segs: Vec<Seg> = Vec::new();
            if flags & 2 != 0 {
                let has_bulge = c.i(72) != 0;
                let closed = c.i(73) != 0;
                let n = c.i(93).max(0) as usize;
                let mut verts = Vec::with_capacity(n);
                for _ in 0..n {
                    let x = c.f(10);
                    let y = c.f(20);
                    let b = if has_bulge || c.peek() == Some(42) { c.f(42) } else { 0.0 };
                    verts.push((p(x, y), b));
                }
                let _ = closed;
                segs = vert_segs(&verts, true);
            } else {
                let ne = c.i(93).max(0) as usize;
                for ei in 0..ne {
                    let et = c.i(72);
                    let connect = !segs.is_empty();
                    match et {
                        1 => {
                            let a1 = p(c.f(10), c.f(20));
                            let a2 = p(c.f(11), c.f(21));
                            segs.push(if connect { Seg::L(a1) } else { Seg::M(a1) });
                            segs.push(Seg::L(a2));
                        }
                        2 => {
                            let ce = p(c.f(10), c.f(20));
                            let rad = c.f(40);
                            let s = c.f(50);
                            let e = c.f(51);
                            let ccw = c.i(73) != 0;
                            // clockwise edges store mirrored angles
                            let (s, e) = if ccw { (s, e) } else { (360.0 - e, 360.0 - s) };
                            arc_segs(&mut segs, ce, p(rad, 0.0), p(0.0, rad), s.to_radians(), norm_sweep_deg(s, e).to_radians(), connect);
                        }
                        3 => {
                            let ce = p(c.f(10), c.f(20));
                            let maj = p(c.f(11), c.f(21));
                            let ratio = c.f(40);
                            let s = c.f(50);
                            let e = c.f(51);
                            let ccw = c.i(73) != 0;
                            let minor = p(-maj.y, maj.x).mul(ratio);
                            let (s, e) = if ccw { (s, e) } else { (360.0 - e, 360.0 - s) };
                            arc_segs(&mut segs, ce, maj, minor, s.to_radians(), norm_sweep_deg(s, e).to_radians(), connect);
                        }
                        4 => {
                            let deg = c.i(94).clamp(1, 11) as usize;
                            let rational = c.i(73) != 0;
                            c.take(74);
                            let nk = c.i(95).max(0) as usize;
                            let nc = c.i(96).max(0) as usize;
                            let mut knots = Vec::with_capacity(nk);
                            for _ in 0..nk {
                                knots.push(c.f(40));
                            }
                            let mut ctrl = Vec::with_capacity(nc);
                            let mut w = Vec::new();
                            for _ in 0..nc {
                                ctrl.push(p(c.f(10), c.f(20)));
                                if rational || c.peek() == Some(42) {
                                    w.push(c.f(42));
                                }
                            }
                            let last_edge = ei + 1 == ne;
                            let mut fit = Vec::new();
                            if c.peek() == Some(97) && (c.peek2() == Some(11) || !last_edge) {
                                let nf = c.i(97).max(0) as usize;
                                for _ in 0..nf {
                                    fit.push(p(c.f(11), c.f(21)));
                                }
                                for code in [12, 22, 13, 23] {
                                    c.take(code);
                                }
                            }
                            if ctrl.len() >= 2 {
                                let pts = nurbs_points(deg, &knots, &ctrl, &w);
                                for (k, q) in pts.iter().enumerate() {
                                    segs.push(if k == 0 && !connect { Seg::M(*q) } else { Seg::L(*q) });
                                }
                            } else if fit.len() >= 2 {
                                // curve through the fit points
                                let mut tmp = Vec::new();
                                through_points(&mut tmp, &fit);
                                for (k, sg) in tmp.into_iter().enumerate() {
                                    segs.push(match sg {
                                        Seg::M(q) if k == 0 && connect => Seg::L(q),
                                        other => other,
                                    });
                                }
                            }
                        }
                        _ => break,
                    }
                }
                if !segs.is_empty() {
                    segs.push(Seg::Z);
                }
            }
            // source boundary objects
            if c.peek() == Some(97) {
                let n = c.i(97).max(0);
                for _ in 0..n {
                    c.take(330);
                }
            }
            for s in &segs {
                match s {
                    Seg::M(q) | Seg::L(q) => local_pts.push(*q),
                    Seg::C(a1, a2, a3) => local_pts.extend([*a1, *a2, *a3]),
                    Seg::Z => {}
                }
            }
            boundary.extend(segs);
        }
        if boundary.is_empty() {
            return;
        }
        // gradient fills use their first colour
        let mut rgb = a.rgb;
        if r.id(450, 0) == 1 {
            if let Some(tc) = r.g.iter().skip_while(|(c, _)| *c != 463).find(|(c, _)| *c == 421).and_then(|(_, v)| v.trim().parse::<i64>().ok()) {
                rgb = tc as u32 & 0xFF_FFFF;
            }
        }
        if solid {
            let mut segs = boundary;
            map_segs(&mut segs, &m);
            self.push(oc, Prim::Path { segs, stroke: None, fill: Some(ink(rgb)) });
            return;
        }
        // pattern lines: 53 angle, 43/44 base, 45/46 offset, 79 dash count, 49 dashes
        let mut defs: Vec<(f64, P, P, Vec<f64>)> = Vec::new();
        if c.seek(78) {
            let n = c.i(78).max(0) as usize;
            for _ in 0..n {
                if !c.seek(53) {
                    break;
                }
                let ang = c.f(53).to_radians();
                let base = p(c.f(43), c.f(44));
                let off = p(c.f(45), c.f(46));
                let nd = c.i(79).max(0) as usize;
                let mut dashes = Vec::with_capacity(nd);
                for _ in 0..nd {
                    dashes.push(c.f(49));
                }
                defs.push((ang, base, off, dashes));
            }
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for q in &local_pts {
            x0 = x0.min(q.x);
            y0 = y0.min(q.y);
            x1 = x1.max(q.x);
            y1 = y1.max(q.y);
        }
        let corners = [p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)];
        let mut lines: Vec<(P, P)> = Vec::new();
        let mut too_many = defs.is_empty();
        let mut dots = false;
        'defs: for (ang, base, off, dashes) in &defs {
            let u = p(ang.cos(), ang.sin());
            let nrm = p(-u.y, u.x);
            let dist = off.dot(nrm);
            if dist.abs() < 1e-9 {
                continue;
            }
            let ts: Vec<f64> = corners.iter().map(|q| q.sub(*base).dot(nrm) / dist).collect();
            let k0 = ts.iter().cloned().fold(f64::MAX, f64::min).floor() as i64;
            let k1 = ts.iter().cloned().fold(f64::MIN, f64::max).ceil() as i64;
            if k1 - k0 > 20_000 {
                too_many = true;
                break;
            }
            let period: f64 = dashes.iter().map(|d| d.abs()).sum();
            for k in k0..=k1 {
                let o = base.add(off.mul(k as f64));
                let ss: Vec<f64> = corners.iter().map(|q| q.sub(o).dot(u)).collect();
                let s0 = ss.iter().cloned().fold(f64::MAX, f64::min);
                let s1 = ss.iter().cloned().fold(f64::MIN, f64::max);
                if dashes.is_empty() || period <= 1e-12 {
                    lines.push((o.add(u.mul(s0)), o.add(u.mul(s1))));
                } else {
                    let mut s = (s0 / period).floor() * period;
                    while s < s1 {
                        for d in dashes {
                            let l = d.abs();
                            if *d >= 0.0 {
                                let a1 = s.max(s0);
                                let a2 = (s + l).min(s1);
                                if a2 >= a1 {
                                    if *d == 0.0 {
                                        dots = true;
                                    }
                                    lines.push((o.add(u.mul(a1)), o.add(u.mul(a2))));
                                }
                            }
                            s += l;
                        }
                        if lines.len() > 400_000 {
                            too_many = true;
                            break 'defs;
                        }
                    }
                }
            }
        }
        if too_many {
            // pattern far too dense to draw line by line: a light tint of its colour
            let mut segs = boundary;
            map_segs(&mut segs, &m);
            let ink_rgb = ink(rgb);
            let mix = |c: u32| ((c as f64) * 0.25 + 255.0 * 0.75) as u32;
            let light = (mix((ink_rgb >> 16) & 255) << 16) | (mix((ink_rgb >> 8) & 255) << 8) | mix(ink_rgb & 255);
            self.push(oc, Prim::Path { segs, stroke: None, fill: Some(light) });
            return;
        }
        let mut segs = boundary;
        map_segs(&mut segs, &m);
        let lines: Vec<(P, P)> = lines.into_iter().map(|(u, v)| (m.ap(u), m.ap(v))).collect();
        let mut st = self.stroke(&a, r, &m);
        st.rgb = ink(rgb);
        st.dash.clear();
        st.dots = dots;
        st.lw = st.lw.min(0.5);
        self.push(oc, Prim::Hatch { boundary: segs, lines, stroke: st });
    }
}

/// Polyline vertices with bulges to path segments.
fn vert_segs(verts: &[(P, f64)], closed: bool) -> Vec<Seg> {
    let mut segs = Vec::new();
    if verts.is_empty() {
        return segs;
    }
    segs.push(Seg::M(verts[0].0));
    let n = verts.len();
    let count = if closed { n } else { n - 1 };
    for i in 0..count {
        let (a, b) = (verts[i], verts[(i + 1) % n]);
        bulge_segs(&mut segs, a.0, b.0, a.1);
    }
    if closed && n > 1 {
        segs.push(Seg::Z);
    }
    if n == 1 {
        segs.push(Seg::L(verts[0].0));
    }
    segs
}

// ============================================================================ extents

fn item_points(it: &Item, out: &mut Vec<P>) {
    match &it.prim {
        Prim::Path { segs, .. } | Prim::Hatch { boundary: segs, .. } => {
            for s in segs {
                match s {
                    Seg::M(q) | Seg::L(q) => out.push(*q),
                    Seg::C(a, b, c) => out.extend([*a, *b, *c]),
                    Seg::Z => {}
                }
            }
        }
        Prim::Text { m, w, .. } => {
            // rough box: glyph count × 0.6 em wide, from descender to cap height
            let ww = w * 0.6;
            out.extend([m.ap(p(0.0, -0.2)), m.ap(p(ww, -0.2)), m.ap(p(ww, 0.8)), m.ap(p(0.0, 0.8))]);
        }
        Prim::Infinite { .. } => {}
    }
}

fn bbox(pts: &[P]) -> Option<(f64, f64, f64, f64)> {
    let mut b: Option<(f64, f64, f64, f64)> = None;
    for q in pts {
        if !q.finite() || q.x.abs() > 1e15 || q.y.abs() > 1e15 {
            continue;
        }
        b = Some(match b {
            None => (q.x, q.y, q.x, q.y),
            Some((a, c, d, e)) => (a.min(q.x), c.min(q.y), d.max(q.x), e.max(q.y)),
        });
    }
    b
}

/// Drawing extents, leaving out a few objects far away from everything else (a common
/// cause of plans that show up tiny). Returns the box and how many objects lie outside.
fn extents(items: &[Item]) -> Option<((f64, f64, f64, f64), usize)> {
    let mut boxes = Vec::with_capacity(items.len());
    let mut pts = Vec::new();
    for it in items {
        pts.clear();
        item_points(it, &mut pts);
        if let Some(b) = bbox(&pts) {
            boxes.push(b);
        }
    }
    if boxes.is_empty() {
        return None;
    }
    let full = boxes.iter().fold(boxes[0], |a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
    if boxes.len() < 50 {
        return Some((full, 0));
    }
    let q = |mut v: Vec<f64>, lo: f64, hi: f64| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len() - 1;
        (v[(n as f64 * lo) as usize], v[(n as f64 * hi).ceil() as usize])
    };
    let (xa, xb) = q(boxes.iter().map(|b| (b.0 + b.2) / 2.0).collect(), 0.005, 0.995);
    let (ya, yb) = q(boxes.iter().map(|b| (b.1 + b.3) / 2.0).collect(), 0.005, 0.995);
    let tw = (xb - xa).max(1e-9);
    let th = (yb - ya).max(1e-9);
    let fw = (full.2 - full.0).max(1e-9);
    let fh = (full.3 - full.1).max(1e-9);
    if (tw * th) / (fw * fh) > 0.02 || tw / fw > 0.1 && th / fh > 0.1 {
        return Some((full, 0));
    }
    // keep everything that lies within the core box grown by 25%
    let g = (xa - tw * 0.25, ya - th * 0.25, xb + tw * 0.25, yb + th * 0.25);
    let mut out = 0;
    let mut kept: Option<(f64, f64, f64, f64)> = None;
    for b in &boxes {
        let inside = b.0 >= g.0 && b.1 >= g.1 && b.2 <= g.2 && b.3 <= g.3;
        if inside {
            kept = Some(match kept {
                None => *b,
                Some(k) => (k.0.min(b.0), k.1.min(b.1), k.2.max(b.2), k.3.max(b.3)),
            });
        } else {
            out += 1;
        }
    }
    Some((kept.unwrap_or(full), out))
}

// ============================================================================ PDF

#[derive(Default)]
struct GState {
    stroke: Option<u32>,
    fill: Option<u32>,
    w: Option<String>,
    dash: Option<String>,
    cap: Option<u8>,
}

fn emit_path_ops(out: &mut String, segs: &[Seg], w: &Aff) {
    for s in segs {
        match s {
            Seg::M(q) => {
                let q = w.ap(*q);
                let _ = write!(out, "{} {} m\n", n3(q.x), n3(q.y));
            }
            Seg::L(q) => {
                let q = w.ap(*q);
                let _ = write!(out, "{} {} l\n", n3(q.x), n3(q.y));
            }
            Seg::C(a, b, c) => {
                let (a, b, c) = (w.ap(*a), w.ap(*b), w.ap(*c));
                let _ = write!(out, "{} {} {} {} {} {} c\n", n3(a.x), n3(a.y), n3(b.x), n3(b.y), n3(c.x), n3(c.y));
            }
            Seg::Z => out.push_str("h\n"),
        }
    }
}

fn set_stroke(out: &mut String, gs: &mut GState, st: &Stroke, scale: f64) {
    if gs.stroke != Some(st.rgb) {
        let _ = write!(out, "{} RG\n", rgb_str(st.rgb));
        gs.stroke = Some(st.rgb);
    }
    let w = if st.wide > 0.0 { (st.wide * scale).max(st.lw) } else { st.lw };
    let ws = n3(w);
    if gs.w.as_deref() != Some(ws.as_str()) {
        let _ = write!(out, "{ws} w\n");
        gs.w = Some(ws);
    }
    let mut dash = "[] 0 d".to_string();
    if !st.dash.is_empty() && st.wide <= 0.0 {
        let v: Vec<f64> = st.dash.iter().map(|d| d * scale).collect();
        if v.iter().sum::<f64>() >= 0.3 {
            dash = format!("[{}] 0 d", v.iter().map(|d| n3(d.max(0.0))).collect::<Vec<_>>().join(" "));
        }
    }
    if gs.dash.as_deref() != Some(dash.as_str()) {
        let _ = write!(out, "{dash}\n");
        gs.dash = Some(dash);
    }
    let cap = if st.dots || st.wide > 0.0 { 1 } else { 0 };
    if gs.cap != Some(cap) {
        let _ = write!(out, "{cap} J {cap} j\n");
        gs.cap = Some(cap);
    }
}

fn set_fill(out: &mut String, gs: &mut GState, rgb: u32) {
    if gs.fill != Some(rgb) {
        let _ = write!(out, "{} rg\n", rgb_str(rgb));
        gs.fill = Some(rgb);
    }
}

fn clip_line(o: P, d: P, ray: bool, b: (f64, f64, f64, f64)) -> Option<(P, P)> {
    let (mut t0, mut t1) = (if ray { 0.0 } else { f64::MIN }, f64::MAX);
    for (pv, qv) in [(-d.x, o.x - b.0), (d.x, b.2 - o.x), (-d.y, o.y - b.1), (d.y, b.3 - o.y)] {
        if pv.abs() < 1e-15 {
            if qv < 0.0 {
                return None;
            }
        } else {
            let t = qv / pv;
            if pv < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    Some((o.add(d.mul(t0)), o.add(d.mul(t1))))
}

fn pdf_string(s: &str) -> Object {
    if s.is_ascii() {
        Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut v = vec![0xFE, 0xFF];
        for u in s.encode_utf16() {
            v.extend(u.to_be_bytes());
        }
        Object::String(v, StringFormat::Hexadecimal)
    }
}

fn name(s: &str) -> Object {
    Object::Name(s.as_bytes().to_vec())
}

fn compressed(dict: Dictionary, data: Vec<u8>) -> Stream {
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    let mut enc = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = enc.write_all(&data);
    let z = enc.finish().unwrap_or_default();
    let mut s = Stream::new(dict, z).with_compression(false);
    s.dict.set("Filter", name("FlateDecode"));
    s
}

fn font_objects(doc: &mut Document, slot: &Slot, tag: usize) -> Option<ObjectId> {
    let data = slot.data.as_ref()?;
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    let upem = face.units_per_em() as f64;
    let k = 1000.0 / upem;
    let mut keep: BTreeSet<u16> = slot.used.keys().cloned().collect();
    keep.insert(0);
    let program = crate::pdfa_fonts::subset_ttf(data, &keep).unwrap_or_else(|| data.clone());
    let ps = face
        .names()
        .into_iter()
        .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .and_then(|n| n.to_string())
        .unwrap_or_else(|| "Font".into())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>();
    let mut t = tag;
    let mut prefix = String::new();
    for _ in 0..6 {
        prefix.push((b'A' + (t % 26) as u8) as char);
        t /= 26;
    }
    let base = format!("{prefix}+{ps}");
    let len1 = program.len() as i64;
    let mut fdict = Dictionary::new();
    fdict.set("Length1", Object::Integer(len1));
    let file = doc.add_object(Object::Stream(compressed(fdict, program)));
    let bb = face.global_bounding_box();
    let mut fd = Dictionary::new();
    fd.set("Type", name("FontDescriptor"));
    fd.set("FontName", name(&base));
    fd.set("Flags", Object::Integer(32));
    fd.set("FontBBox", Object::Array([bb.x_min, bb.y_min, bb.x_max, bb.y_max].iter().map(|v| Object::Integer((*v as f64 * k).round() as i64)).collect()));
    fd.set("ItalicAngle", Object::Integer(0));
    fd.set("Ascent", Object::Integer((face.ascender() as f64 * k).round() as i64));
    fd.set("Descent", Object::Integer((face.descender() as f64 * k).round() as i64));
    fd.set("CapHeight", Object::Integer((face.capital_height().unwrap_or(700) as f64 * k).round() as i64));
    fd.set("StemV", Object::Integer(80));
    fd.set("FontFile2", Object::Reference(file));
    let fd_id = doc.add_object(Object::Dictionary(fd));
    let mut widths = Vec::new();
    for gid in slot.used.keys() {
        let adv = face.glyph_hor_advance(ttf_parser::GlyphId(*gid)).unwrap_or(0) as f64 * k;
        widths.push(Object::Integer(*gid as i64));
        widths.push(Object::Array(vec![Object::Integer(adv.round() as i64)]));
    }
    let mut cid = Dictionary::new();
    cid.set("Type", name("Font"));
    cid.set("Subtype", name("CIDFontType2"));
    cid.set("BaseFont", name(&base));
    let mut si = Dictionary::new();
    si.set("Registry", Object::String(b"Adobe".to_vec(), StringFormat::Literal));
    si.set("Ordering", Object::String(b"Identity".to_vec(), StringFormat::Literal));
    si.set("Supplement", Object::Integer(0));
    cid.set("CIDSystemInfo", Object::Dictionary(si));
    cid.set("FontDescriptor", Object::Reference(fd_id));
    cid.set("DW", Object::Integer(1000));
    cid.set("W", Object::Array(widths));
    cid.set("CIDToGIDMap", name("Identity"));
    let cid_id = doc.add_object(Object::Dictionary(cid));
    // ToUnicode
    let mut cmap = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    let entries: Vec<(&u16, &char)> = slot.used.iter().collect();
    for chunk in entries.chunks(100) {
        let _ = write!(cmap, "{} beginbfchar\n", chunk.len());
        for (g, ch) in chunk {
            let mut buf = [0u16; 2];
            let hex: String = ch.encode_utf16(&mut buf).iter().map(|u| format!("{u:04X}")).collect();
            let _ = write!(cmap, "<{:04X}> <{}>\n", g, hex);
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let tu = doc.add_object(Object::Stream(compressed(Dictionary::new(), cmap.into_bytes())));
    let mut f = Dictionary::new();
    f.set("Type", name("Font"));
    f.set("Subtype", name("Type0"));
    f.set("BaseFont", name(&base));
    f.set("Encoding", name("Identity-H"));
    f.set("DescendantFonts", Object::Array(vec![Object::Reference(cid_id)]));
    f.set("ToUnicode", Object::Reference(tu));
    Some(doc.add_object(Object::Dictionary(f)))
}

// ============================================================================ API

#[derive(Default, Clone)]
pub struct CadOpts {
    pub title: String,
    pub author: String,
    pub fonts: CadFonts,
}

#[derive(Serialize, Clone, Debug)]
pub struct CadLayer {
    pub name: String,
    pub color: String,
    pub visible: bool,
    pub objects: usize,
}

/// How lengths on the page translate to the drawing: `real` units per page millimetre.
#[derive(Serialize, Clone, Debug)]
pub struct CadScale {
    pub real_per_mm: f64,
    pub unit: String,
    pub assumed: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct CadInfo {
    pub version: String,
    pub layers: Vec<CadLayer>,
    pub objects: usize,
    pub warnings: Vec<String>,
    pub scale: CadScale,
    pub space: String,
    pub width: f64,
    pub height: f64,
}

fn version_name(v: &str) -> String {
    match v {
        "AC1009" => "AutoCAD R12",
        "AC1012" => "AutoCAD R13",
        "AC1014" => "AutoCAD R14",
        "AC1015" => "AutoCAD 2000",
        "AC1018" => "AutoCAD 2004",
        "AC1021" => "AutoCAD 2007",
        "AC1024" => "AutoCAD 2010",
        "AC1027" => "AutoCAD 2013",
        "AC1032" => "AutoCAD 2018",
        "" => "DXF",
        _ => return format!("DXF {v}"),
    }
    .to_string()
}

fn warning_text(what: &str, n: usize) -> String {
    format!("{n} × {what} not shown")
}

/// Convert a DXF drawing to a one-page vector PDF with one PDF layer per CAD layer.
pub fn dxf_to_pdf(bytes: &[u8], opts: &CadOpts) -> Result<(Vec<u8>, CadInfo)> {
    let dxf = parse_dxf(bytes)?;
    let mut dr = Drawer::new(&dxf, &opts.fonts);
    let ctx = Ctx { m: Aff::ID, oc: Vec::new(), by: None, depth: 0 };
    let ents: &[Rec] = &dxf.entities;
    dr.draw_list(ents, &ctx, Some(false));
    let mut space = "model";
    let paper_count = ents.iter().filter(|r| r.id(67, 0) == 1 && r.kind != "VIEWPORT").count();
    if dr.items.is_empty() && paper_count > 0 {
        dr.draw_list(ents, &ctx, Some(true));
        space = "paper";
    } else if paper_count > 0 {
        dr.warn("objects on layout sheets (paper space)");
        if let Some(n) = dr.warn.get_mut("objects on layout sheets (paper space)") {
            *n = paper_count;
        }
    }
    let Some((ext, outside)) = extents(&dr.items) else {
        bail!("This drawing has nothing to show (its model space is empty)");
    };
    if outside > 0 {
        *dr.warn.entry("objects far away from the plan (left off the page)").or_default() += outside;
    }
    // page: the drawing's long side becomes 400 mm, plus a 10 mm margin
    let (ew, eh) = ((ext.2 - ext.0).max(0.0), (ext.3 - ext.1).max(0.0));
    let long = ew.max(eh);
    let s = if long > 0.0 { 1133.86 / long } else { 1.0 };
    let margin = 28.35;
    let pw = (ew * s + 2.0 * margin).max(72.0);
    let ph = (eh * s + 2.0 * margin).max(72.0);
    let w = Aff { a: s, b: 0.0, c: 0.0, d: s, e: margin - ext.0 * s + (pw - (ew * s + 2.0 * margin)) / 2.0, f: margin - ext.1 * s + (ph - (eh * s + 2.0 * margin)) / 2.0 };
    let inv_page = {
        let m = 2.0 * margin / s;
        (ext.0 - m, ext.1 - m, ext.2 + m, ext.3 + m)
    };

    // ---------------------------------------------------------------- content stream
    let used: BTreeSet<u16> = dr.items.iter().flat_map(|i| i.oc.iter().cloned()).collect();
    let mut out = String::with_capacity(dr.items.len() * 40);
    let mut gs = GState::default();
    let mut open: Vec<u16> = Vec::new();
    let mut per_layer: HashMap<u16, usize> = HashMap::new();
    for it in &dr.items {
        if let Some(l) = it.oc.last() {
            *per_layer.entry(*l).or_default() += 1;
        }
        let common = open.iter().zip(it.oc.iter()).take_while(|(a, b)| a == b).count();
        while open.len() > common {
            out.push_str("EMC\n");
            open.pop();
        }
        for l in &it.oc[common..] {
            let _ = write!(out, "/OC /L{l} BDC\n");
            open.push(*l);
        }
        match &it.prim {
            Prim::Path { segs, stroke, fill } => {
                if let Some(st) = stroke {
                    set_stroke(&mut out, &mut gs, st, s);
                }
                if let Some(f) = fill {
                    set_fill(&mut out, &mut gs, *f);
                }
                emit_path_ops(&mut out, segs, &w);
                out.push_str(match (stroke.is_some(), fill.is_some()) {
                    (true, true) => "B*\n",
                    (false, true) => "f*\n",
                    _ => "S\n",
                });
            }
            Prim::Hatch { boundary, lines, stroke } => {
                out.push_str("q\n");
                emit_path_ops(&mut out, boundary, &w);
                out.push_str("W* n\n");
                let saved = std::mem::take(&mut gs);
                set_stroke(&mut out, &mut gs, stroke, s);
                for (a, b) in lines {
                    let (a, b) = (w.ap(*a), w.ap(*b));
                    let _ = write!(out, "{} {} m {} {} l\n", n3(a.x), n3(a.y), n3(b.x), n3(b.y));
                }
                out.push_str("S\nQ\n");
                gs = saved;
            }
            Prim::Text { m, slot, gids, rgb, .. } => {
                set_fill(&mut out, &mut gs, *rgb);
                let tm = w.mul(m);
                let hex: String = gids.iter().map(|g| format!("{g:04X}")).collect();
                let _ = write!(out, "BT /F{slot} 1 Tf {} {} {} {} {} {} Tm <{hex}> Tj ET\n", n3(tm.a), n3(tm.b), n3(tm.c), n3(tm.d), n3(tm.e), n3(tm.f));
            }
            Prim::Infinite { o, dir, ray, stroke } => {
                if let Some((a, b)) = clip_line(*o, *dir, *ray, inv_page) {
                    set_stroke(&mut out, &mut gs, stroke, s);
                    let (a, b) = (w.ap(a), w.ap(b));
                    let _ = write!(out, "{} {} m {} {} l S\n", n3(a.x), n3(a.y), n3(b.x), n3(b.y));
                }
            }
        }
    }
    while open.pop().is_some() {
        out.push_str("EMC\n");
    }

    // ---------------------------------------------------------------- objects
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut fonts_dict = Dictionary::new();
    let mut tag = 7usize;
    for (i, slot) in dr.fonts.slots.iter().enumerate() {
        if slot.used.is_empty() {
            continue;
        }
        tag += 131;
        if let Some(id) = font_objects(&mut doc, slot, tag) {
            fonts_dict.set(format!("F{i}"), Object::Reference(id));
        }
    }
    // layers, sorted by name
    let mut order: Vec<u16> = used.iter().cloned().collect();
    order.sort_by_key(|i| dr.oc_names[*i as usize].to_lowercase());
    let mut props = Dictionary::new();
    let mut ocgs = Vec::new();
    let mut on = Vec::new();
    let mut off = Vec::new();
    let mut layers_info = Vec::new();
    for i in &order {
        let lname = dr.oc_names[*i as usize].clone();
        let l = dr.layers.get(&lname.to_uppercase()).cloned().unwrap_or(LayerDef { name: lname.clone(), rgb: 0, on: true, frozen: false, ltype: String::new(), lw: -3 });
        let mut d = Dictionary::new();
        d.set("Type", name("OCG"));
        d.set("Name", pdf_string(&lname));
        let id = doc.add_object(Object::Dictionary(d));
        props.set(format!("L{i}"), Object::Reference(id));
        ocgs.push(Object::Reference(id));
        // Defpoints holds dimension anchor points and is never printed by AutoCAD
        let visible = l.on && !l.frozen && !lname.eq_ignore_ascii_case("DEFPOINTS");
        if visible {
            on.push(Object::Reference(id));
        } else {
            off.push(Object::Reference(id));
        }
        layers_info.push(CadLayer { name: lname, color: format!("#{:06X}", l.rgb & 0xFF_FFFF), visible, objects: per_layer.get(i).cloned().unwrap_or(0) });
    }
    let mut res = Dictionary::new();
    if !fonts_dict.is_empty() {
        res.set("Font", Object::Dictionary(fonts_dict));
    }
    if !props.is_empty() {
        res.set("Properties", Object::Dictionary(props));
    }
    let content_id = doc.add_object(Object::Stream(compressed(Dictionary::new(), out.into_bytes())));

    // measuring: drawing units per page point
    let header_int = |n: &str| dxf.header.get(n).and_then(|v| v.first()).and_then(|v| v.1.trim().parse::<i64>().ok());
    let metric = header_int("$MEASUREMENT").map(|v| v == 1);
    let (mut unit, mut factor, assumed) = match header_int("$INSUNITS").unwrap_or(0) {
        1 => ("in", 1.0, false),
        2 => ("ft", 1.0, false),
        4 => ("mm", 1.0, false),
        5 => ("cm", 1.0, false),
        6 => ("m", 1.0, false),
        14 => ("dm", 1.0, false),
        _ => {
            // imperial drawings wider than 3000 units are almost always millimetres in practice
            if metric == Some(false) && long <= 3000.0 {
                ("in", 1.0, true)
            } else {
                ("mm", 1.0, true)
            }
        }
    };
    if unit == "dm" {
        unit = "cm";
        factor = 10.0;
    }
    if unit == "mm" && long > 20_000.0 {
        unit = "m";
        factor = 0.001;
    }
    if unit == "in" && long > 600.0 {
        unit = "ft";
        factor = 1.0 / 12.0;
    }
    let per_pt = factor / s;
    let per_mm = per_pt * 72.0 / 25.4;
    let mut x_fmt = Dictionary::new();
    x_fmt.set("Type", name("NumberFormat"));
    x_fmt.set("U", pdf_string(unit));
    x_fmt.set("C", Object::Real(per_pt as f32));
    x_fmt.set("D", Object::Integer(100));
    let mut a_fmt = Dictionary::new();
    a_fmt.set("Type", name("NumberFormat"));
    a_fmt.set("U", pdf_string(&format!("sq {unit}")));
    a_fmt.set("C", Object::Real(1.0));
    a_fmt.set("D", Object::Integer(100));
    let mut d_fmt = Dictionary::new();
    d_fmt.set("Type", name("NumberFormat"));
    d_fmt.set("U", pdf_string(unit));
    d_fmt.set("C", Object::Real(1.0));
    d_fmt.set("D", Object::Integer(100));
    let mut measure = Dictionary::new();
    measure.set("Type", name("Measure"));
    measure.set("Subtype", name("RL"));
    measure.set("R", pdf_string(&format!("1 mm = {} {unit}", n3(per_mm))));
    measure.set("X", Object::Array(vec![Object::Dictionary(x_fmt)]));
    measure.set("D", Object::Array(vec![Object::Dictionary(d_fmt)]));
    measure.set("A", Object::Array(vec![Object::Dictionary(a_fmt)]));
    let mut vp = Dictionary::new();
    vp.set("Type", name("Viewport"));
    vp.set("BBox", Object::Array([0.0, 0.0, pw, ph].iter().map(|v| Object::Real(*v as f32)).collect()));
    vp.set("Name", pdf_string("Model"));
    vp.set("Measure", Object::Dictionary(measure));

    let mut page = Dictionary::new();
    page.set("Type", name("Page"));
    page.set("Parent", Object::Reference(pages_id));
    page.set("MediaBox", Object::Array(vec![Object::Integer(0), Object::Integer(0), Object::Real(pw as f32), Object::Real(ph as f32)]));
    page.set("Resources", Object::Dictionary(res));
    page.set("Contents", Object::Reference(content_id));
    page.set("VP", Object::Array(vec![Object::Dictionary(vp)]));
    let page_id = doc.add_object(Object::Dictionary(page));
    let mut pages = Dictionary::new();
    pages.set("Type", name("Pages"));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let mut cat = Dictionary::new();
    cat.set("Type", name("Catalog"));
    cat.set("Pages", Object::Reference(pages_id));
    if !ocgs.is_empty() {
        let mut d = Dictionary::new();
        d.set("Name", pdf_string("Layers"));
        d.set("BaseState", name("ON"));
        d.set("Order", Object::Array(ocgs.clone()));
        d.set("ON", Object::Array(on));
        d.set("OFF", Object::Array(off));
        let mut ocp = Dictionary::new();
        ocp.set("OCGs", Object::Array(ocgs));
        ocp.set("D", Object::Dictionary(d));
        cat.set("OCProperties", Object::Dictionary(ocp));
        cat.set("PageMode", name("UseOC"));
    }
    let cat_id = doc.add_object(Object::Dictionary(cat));
    let mut info = Dictionary::new();
    info.set("Title", pdf_string(&opts.title));
    if !opts.author.is_empty() {
        info.set("Author", pdf_string(&opts.author));
    }
    info.set("Creator", pdf_string(&format!("ChillPDF (from {})", version_name(&dxf.version))));
    info.set("Producer", pdf_string("ChillPDF"));
    info.set("CreationDate", pdf_string(&chrono::Local::now().format("D:%Y%m%d%H%M%S").to_string()));
    let info_id = doc.add_object(Object::Dictionary(info));
    doc.trailer.set("Root", Object::Reference(cat_id));
    doc.trailer.set("Info", Object::Reference(info_id));
    let mut buf = Vec::new();
    doc.save_to(&mut buf)?;

    let mut warnings: Vec<String> = dr.warn.iter().map(|(k, n)| warning_text(k, *n)).collect();
    if assumed {
        warnings.push(format!("The drawing does not say which unit it uses; ChillPDF assumed {}.", if unit == "in" || unit == "ft" { "inches" } else { "millimetres" }));
    }
    let info = CadInfo {
        version: version_name(&dxf.version),
        objects: dr.items.len(),
        layers: layers_info,
        warnings,
        scale: CadScale { real_per_mm: per_mm, unit: unit.to_string(), assumed },
        space: space.into(),
        width: ew * factor,
        height: eh * factor,
    };
    Ok((buf, info))
}

// ============================================================================ proxy graphics

/// Little-endian reader over one proxy-graphics chunk, 4-byte aligned after each read.
struct Bs<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Bs<'a> {
    fn align(&mut self) {
        self.i = (self.i + 3) & !3;
    }
    fn u32(&mut self) -> Option<u32> {
        let v = u32::from_le_bytes(self.b.get(self.i..self.i + 4)?.try_into().ok()?);
        self.i += 4;
        Some(v)
    }
    fn f(&mut self) -> Option<f64> {
        let v = f64::from_le_bytes(self.b.get(self.i..self.i + 8)?.try_into().ok()?);
        self.i += 8;
        if v.is_finite() {
            Some(v)
        } else {
            None
        }
    }
    fn v3(&mut self) -> Option<[f64; 3]> {
        Some([self.f()?, self.f()?, self.f()?])
    }
    fn pstr(&mut self, utf8: bool) -> Option<String> {
        let end = self.b[self.i.min(self.b.len())..].iter().position(|c| *c == 0)? + self.i;
        let raw = &self.b[self.i..end];
        self.i = end + 1;
        self.align();
        Some(if utf8 { String::from_utf8_lossy(raw).into_owned() } else { encoding_rs::WINDOWS_1252.decode(raw).0.into_owned() })
    }
    fn pustr(&mut self) -> Option<String> {
        let mut j = self.i;
        let mut units = Vec::new();
        loop {
            let u = u16::from_le_bytes(self.b.get(j..j + 2)?.try_into().ok()?);
            j += 2;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        self.i = j;
        self.align();
        Some(String::from_utf16_lossy(&units))
    }
}

/// MSB-first bit reader (DWG bit-coded values, used by proxy LWPOLYLINE).
struct Bits<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Bits<'a> {
    fn bits(&mut self, n: usize) -> Option<u64> {
        let mut v = 0u64;
        for _ in 0..n {
            let byte = *self.b.get(self.i >> 3)?;
            v = (v << 1) | ((byte >> (7 - (self.i & 7))) & 1) as u64;
            self.i += 1;
        }
        Some(v)
    }
    fn byte(&mut self) -> Option<u8> {
        self.bits(8).map(|v| v as u8)
    }
    fn raw_f(&mut self) -> Option<f64> {
        let mut d = [0u8; 8];
        for x in d.iter_mut() {
            *x = self.byte()?;
        }
        Some(f64::from_le_bytes(d))
    }
    fn raw_l(&mut self) -> Option<i32> {
        let mut d = [0u8; 4];
        for x in d.iter_mut() {
            *x = self.byte()?;
        }
        Some(i32::from_le_bytes(d))
    }
    fn bs(&mut self) -> Option<i64> {
        Some(match self.bits(2)? {
            0 => i16::from_le_bytes([self.byte()?, self.byte()?]) as i64,
            1 => self.byte()? as i64,
            2 => 0,
            _ => 256,
        })
    }
    fn bl(&mut self) -> Option<i64> {
        Some(match self.bits(2)? {
            0 => self.raw_l()? as i64,
            1 => self.byte()? as i64,
            2 => 0,
            _ => 256,
        })
    }
    fn bd(&mut self) -> Option<f64> {
        Some(match self.bits(2)? {
            0 => self.raw_f()?,
            1 => 1.0,
            2 => 0.0,
            _ => return None,
        })
    }
    fn dd(&mut self, def: f64) -> Option<f64> {
        let mut d = def.to_le_bytes();
        Some(match self.bits(2)? {
            0 => def,
            1 => {
                for k in 0..4 {
                    d[k] = self.byte()?;
                }
                f64::from_le_bytes(d)
            }
            2 => {
                d[4] = self.byte()?;
                d[5] = self.byte()?;
                for k in 0..4 {
                    d[k] = self.byte()?;
                }
                f64::from_le_bytes(d)
            }
            _ => self.raw_f()?,
        })
    }
}

fn hex_bytes(s: &str, out: &mut Vec<u8>) {
    let b = s.trim().as_bytes();
    let val = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    for pair in b.chunks(2) {
        if let [h, l] = pair {
            if let (Some(h), Some(l)) = (val(*h), val(*l)) {
                out.push(h << 4 | l);
            }
        }
    }
}

/// The proxy graphics bytes of an entity: the 310 chunks that follow its 92 (or 160) size.
fn proxy_bytes(r: &Rec) -> Option<Vec<u8>> {
    let pos = r.g.windows(2).position(|w| (w[0].0 == 92 || w[0].0 == 160) && w[1].0 == 310)?;
    let mut out = Vec::new();
    for (c, v) in &r.g[pos + 1..] {
        if *c != 310 {
            break;
        }
        hex_bytes(v, &mut out);
    }
    if out.len() > 16 {
        Some(out)
    } else {
        None
    }
}

impl<'a> Drawer<'a> {
    /// Draw the picture that add-on software stores with its custom objects.
    /// Returns false when there is none (or it cannot be read).
    fn proxy(&mut self, r: &Rec, ctx: &Ctx) -> bool {
        let Some(data) = proxy_bytes(r) else { return false };
        let (base_attr, base_oc) = self.attr(r, ctx);
        let layer_names: Vec<String> = self.dxf.tables.get("LAYER").map(|v| v.iter().filter(|l| l.kind == "LAYER").map(|l| l.s(2).unwrap_or("0").trim().to_string()).collect()).unwrap_or_default();
        let utf8 = self.dxf.version.as_str() >= "AC1021" || self.dxf.version.is_empty();
        let mut attr = base_attr.clone();
        let mut oc = base_oc.clone();
        let mut fill = false;
        let mut mats: Vec<Aff> = Vec::new();
        let mut drawn = 0usize;
        let mut i = 8usize;
        let mut guard = 0;
        while i + 8 <= data.len() && guard < 200_000 {
            guard += 1;
            let size = u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            let kind = u32::from_le_bytes(data[i + 4..i + 8].try_into().unwrap());
            if size < 8 || i + size > data.len() {
                break;
            }
            let body = &data[i + 8..i + size];
            i += size;
            let m = ctx.m.mul(mats.last().unwrap_or(&Aff::ID));
            let mut bs = Bs { b: body, i: 0 };
            let fake = Rec { kind: String::new(), g: Vec::new() };
            let stroke = |me: &Self, attr: &Attr| me.stroke(attr, &fake, &m);
            match kind {
                14 => {
                    // colour index
                    if let Some(c) = bs.u32() {
                        attr.rgb = match c {
                            0 => ctx.by.as_ref().map(|b| b.rgb).unwrap_or(base_attr.rgb),
                            1..=255 => aci(c as i64),
                            _ => self.layer(&attr.layer).rgb,
                        };
                    }
                }
                16 => {
                    if let Some(n) = bs.u32() {
                        if let Some(name) = layer_names.get(n as usize) {
                            let l = self.layer(name);
                            attr.layer = l.name.clone();
                            let idx = self.oc_of(&l.name);
                            oc = ctx.oc.clone();
                            if oc.last() != Some(&idx) {
                                oc.push(idx);
                            }
                        }
                    }
                }
                20 => fill = bs.u32().unwrap_or(0) != 0,
                22 => {
                    if let Some(v) = bs.u32() {
                        match v >> 24 {
                            0xC2 => attr.rgb = v & 0xFF_FFFF,
                            0xC3 => attr.rgb = aci((v & 0xFF) as i64),
                            0xC1 => attr.rgb = ctx.by.as_ref().map(|b| b.rgb).unwrap_or(base_attr.rgb),
                            _ => attr.rgb = self.layer(&attr.layer).rgb,
                        }
                    }
                }
                23 => {
                    if let Some(v) = bs.u32() {
                        attr.lw = if v > 211 { -3 } else { v as i64 };
                    }
                }
                29 | 30 => {
                    let mut v = [0.0; 16];
                    let mut ok = true;
                    for x in v.iter_mut() {
                        match bs.f() {
                            Some(f) => *x = f,
                            None => ok = false,
                        }
                    }
                    if ok {
                        let top = *mats.last().unwrap_or(&Aff::ID);
                        mats.push(top.mul(&Aff { a: v[0], c: v[1], e: v[3], b: v[4], d: v[5], f: v[7] }));
                    }
                }
                31 => {
                    mats.pop();
                }
                2 => {
                    // circle: centre, radius, normal
                    if let (Some(c), Some(rad)) = (bs.v3(), bs.f()) {
                        let mut segs = Vec::new();
                        arc_segs(&mut segs, p(c[0], c[1]), p(rad, 0.0), p(0.0, rad), 0.0, 2.0 * PI, false);
                        segs.push(Seg::Z);
                        let st = stroke(self, &attr);
                        let f = if fill { Some(ink(attr.rgb)) } else { None };
                        self.path(oc.clone(), segs, &m, if f.is_some() { None } else { Some(st) }, f);
                        drawn += 1;
                    }
                }
                3 | 5 => {
                    if let (Some(a), Some(b), Some(c)) = (bs.v3(), bs.v3(), bs.v3()) {
                        let (a, b, c) = (p(a[0], a[1]), p(b[0], b[1]), p(c[0], c[1]));
                        let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
                        if d.abs() > 1e-12 {
                            let sq = |q: P| q.x * q.x + q.y * q.y;
                            let cx = (sq(a) * (b.y - c.y) + sq(b) * (c.y - a.y) + sq(c) * (a.y - b.y)) / d;
                            let cy = (sq(a) * (c.x - b.x) + sq(b) * (a.x - c.x) + sq(c) * (b.x - a.x)) / d;
                            let ce = p(cx, cy);
                            let rad = a.sub(ce).len();
                            let ang = |q: P| (q.y - cy).atan2(q.x - cx);
                            let mut segs = Vec::new();
                            if kind == 3 {
                                arc_segs(&mut segs, ce, p(rad, 0.0), p(0.0, rad), 0.0, 2.0 * PI, false);
                                segs.push(Seg::Z);
                            } else {
                                // from a through b to c
                                let (t0, t1, tm) = (ang(a), ang(c), ang(b));
                                let ccw = norm_sweep_rad(t0, t1);
                                let via = norm_sweep_rad(t0, tm);
                                let sweep = if via <= ccw { ccw } else { ccw - 2.0 * PI };
                                arc_segs(&mut segs, ce, p(rad, 0.0), p(0.0, rad), t0, sweep, false);
                            }
                            let st = stroke(self, &attr);
                            self.path(oc.clone(), segs, &m, Some(st), None);
                            drawn += 1;
                        }
                    }
                }
                4 => {
                    // centre, radius, normal, start vector, sweep
                    if let (Some(c), Some(rad), Some(n), Some(sv), Some(sweep)) = (bs.v3(), bs.f(), bs.v3(), bs.v3(), bs.f()) {
                        let flip = n[2] < 0.0;
                        let t0 = sv[1].atan2(sv[0]);
                        let sweep = if flip { -sweep } else { sweep };
                        let mut segs = Vec::new();
                        arc_segs(&mut segs, p(c[0], c[1]), p(rad, 0.0), p(0.0, rad), t0, sweep, false);
                        let st = stroke(self, &attr);
                        self.path(oc.clone(), segs, &m, Some(st), None);
                        drawn += 1;
                    }
                }
                44 => {
                    if let (Some(c), Some(_n), Some(maj), Some(min), Some(s), Some(e), Some(ang)) = (bs.v3(), bs.v3(), bs.f(), bs.f(), bs.f(), bs.f(), bs.f()) {
                        let ax = p(ang.cos(), ang.sin()).mul(maj);
                        let ay = p(-ang.sin(), ang.cos()).mul(min);
                        let mut segs = Vec::new();
                        arc_segs(&mut segs, p(c[0], c[1]), ax, ay, s, norm_sweep_rad(s, e), false);
                        let st = stroke(self, &attr);
                        self.path(oc.clone(), segs, &m, Some(st), None);
                        drawn += 1;
                    }
                }
                6 | 7 | 32 => {
                    let n = bs.u32().unwrap_or(0) as usize;
                    if n == 0 || n > 1_000_000 {
                        continue;
                    }
                    let mut pts = Vec::with_capacity(n);
                    for _ in 0..n {
                        match bs.v3() {
                            Some(v) => pts.push(p(v[0], v[1])),
                            None => break,
                        }
                    }
                    if pts.len() == 1 {
                        pts.push(pts[0]);
                    }
                    let mut segs = Vec::new();
                    poly_segs(&mut segs, &pts, kind == 7);
                    if kind == 7 && fill {
                        self.path(oc.clone(), segs, &m, None, Some(ink(attr.rgb)));
                    } else {
                        let st = stroke(self, &attr);
                        self.path(oc.clone(), segs, &m, Some(st), None);
                    }
                    drawn += 1;
                }
                33 => {
                    if let Some((verts, closed, w)) = proxy_lwpolyline(body, self.dxf.version.as_str() >= "AC1024") {
                        let mut st = stroke(self, &attr);
                        if w > 0.0 {
                            st.wide = w * m.mag();
                        }
                        let segs = vert_segs(&verts, closed);
                        self.path(oc.clone(), segs, &m, Some(st), None);
                        drawn += 1;
                    }
                }
                10 | 11 | 36 | 38 => {
                    let (Some(pos), Some(_n), Some(dir)) = (bs.v3(), bs.v3(), bs.v3()) else { continue };
                    let (text, h, wf, obl, flags) = if kind == 10 || kind == 36 {
                        let (Some(h), Some(wf), Some(obl)) = (bs.f(), bs.f(), bs.f()) else { continue };
                        let t = if kind == 36 { bs.pustr() } else { bs.pstr(utf8) };
                        (t.unwrap_or_default(), h, wf, obl, 0)
                    } else {
                        let t = if kind == 38 { bs.pustr() } else { bs.pstr(utf8) };
                        let _ = (bs.u32(), bs.u32());
                        let (Some(h), Some(wf), Some(obl), _) = (bs.f(), bs.f(), bs.f(), bs.f()) else { continue };
                        let back = bs.u32().unwrap_or(0);
                        let up = bs.u32().unwrap_or(0);
                        (t.unwrap_or_default(), h, wf, obl, (back != 0) as i64 * 2 + (up != 0) as i64 * 4)
                    };
                    let s = text_specials(&text);
                    if s.trim().is_empty() || h <= 0.0 {
                        continue;
                    }
                    let Some(slot) = self.fonts.primary(SANS) else { continue };
                    let (cap, _) = self.fonts.metrics(slot);
                    let size = h / cap;
                    let rot = dir[1].atan2(dir[0]);
                    let mir = Aff::sc(if flags & 2 != 0 { -1.0 } else { 1.0 }, if flags & 4 != 0 { -1.0 } else { 1.0 });
                    let wf = if wf > 0.0 { wf } else { 1.0 };
                    let glyph = Aff { a: size * wf, b: 0.0, c: size * obl.tan(), d: size, e: 0.0, f: 0.0 };
                    let tm = m.mul(&Aff::tr(pos[0], pos[1])).mul(&Aff::rot(rot)).mul(&mir).mul(&glyph);
                    self.emit_text(oc.clone(), tm, &s, slot, ink(attr.rgb));
                    drawn += 1;
                }
                _ => {}
            }
            if matches!(kind, 2..=13 | 32 | 33 | 36 | 38 | 44) {
                fill = false;
            }
        }
        drawn > 0
    }
}

fn proxy_lwpolyline(body: &[u8], r2010: bool) -> Option<(Vec<(P, f64)>, bool, f64)> {
    let mut b = Bits { b: body, i: 0 };
    let _bytes = b.raw_l()?;
    let flag = b.bs()?;
    let mut width = 0.0;
    if flag & 4 != 0 {
        width = b.bd()?.abs();
    }
    if flag & 8 != 0 {
        b.bd()?;
    }
    if flag & 2 != 0 {
        b.bd()?;
    }
    if flag & 1 != 0 {
        b.bd()?;
        b.bd()?;
        b.bd()?;
    }
    let closed = flag & 512 != 0;
    let n = b.bl()?;
    if n <= 0 || n > 1_000_000 {
        return None;
    }
    let nb = if flag & 16 != 0 { b.bl()? } else { 0 };
    let (mut nid, mut nw) = (0, 0);
    if r2010 {
        if flag & 1024 != 0 {
            nid = b.bl()?;
        }
        if flag & 32 != 0 {
            nw = b.bl()?;
        }
    }
    let mut pts = vec![p(b.raw_f()?, b.raw_f()?)];
    for _ in 1..n {
        let prev = *pts.last().unwrap();
        let x = b.dd(prev.x)?;
        let y = b.dd(prev.y)?;
        pts.push(p(x, y));
    }
    let mut bulges = Vec::new();
    for _ in 0..nb.clamp(0, 1_000_000) {
        bulges.push(b.bd()?);
    }
    for _ in 0..nid.clamp(0, 1_000_000) {
        b.bl()?;
    }
    for _ in 0..nw.clamp(0, 1_000_000) {
        let (s, e) = (b.bd()?, b.bd()?);
        width = width.max(s.abs()).max(e.abs());
    }
    if pts.iter().any(|q| !q.finite()) {
        return None;
    }
    let verts = pts.iter().enumerate().map(|(k, q)| (*q, bulges.get(k).cloned().unwrap_or(0.0))).collect();
    Some((verts, closed, width))
}
