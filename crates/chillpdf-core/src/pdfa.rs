//! PDF/A-2b: conversion for long-term archiving and a built-in check of the main rules.
//!
//! The converter repairs what can be repaired without changing how a page looks
//! (metadata, colour profile, fonts that are only named, scripts, forbidden actions,
//! attachments, annotation flags) and can turn a page that cannot be repaired into a
//! picture. The check covers the rules that fail most often; it is not a full
//! ISO 19005-2 validation.
//! Author: Jorge Maravilla

use crate::engine::{encode_jpeg, Engine, RenderOpts, Rgba};
use crate::ffi::*;
use crate::fonts::{norm, parse_base_font, FontIndex};
use crate::pdfa_fonts::build_simple;
use anyhow::{anyhow, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Deserialize, Debug)]
#[serde(default)]
pub struct PdfaOpts {
    pub title: Option<String>,
    pub author: Option<String>,
    /// turn pages that cannot be repaired into pictures
    pub pictures: bool,
    pub dpi: f64,
}

impl Default for PdfaOpts {
    fn default() -> Self {
        PdfaOpts { title: None, author: None, pictures: true, dpi: 200.0 }
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct Issue {
    /// clause of ISO 19005-2
    pub rule: String,
    pub text: String,
    /// 1-based page numbers, empty when the problem is not tied to pages
    pub pages: Vec<usize>,
}

#[derive(Serialize, Debug, Default)]
pub struct PdfaCheck {
    /// what the file itself claims, e.g. "PDF/A-2B"
    pub claim: Option<String>,
    pub issues: Vec<Issue>,
    pub ok: bool,
}

#[derive(Serialize, Debug, Default)]
pub struct PdfaResult {
    pub changes: Vec<String>,
    pub fonts: Vec<String>,
    pub picture_pages: Vec<usize>,
    /// why each of those pages became a picture, in plain words
    pub picture_why: Vec<String>,
    pub remaining: Vec<Issue>,
    pub ok: bool,
}

// ---------------------------------------------------------------- helpers

fn resolve<'a>(doc: &'a Document, mut o: &'a Object) -> &'a Object {
    for _ in 0..8 {
        match o {
            Object::Reference(r) => match doc.get_object(*r) {
                Ok(t) => o = t,
                Err(_) => return o,
            },
            _ => break,
        }
    }
    o
}

fn dict_of<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Dictionary> {
    match resolve(doc, o) {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

fn name<'a>(d: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    d.get(key).ok().and_then(|o| o.as_name().ok())
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

fn text_of(o: &Object) -> Option<String> {
    let Object::String(b, _) = o else { return None };
    let s = if b.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&b[3..]).into_owned()
    } else {
        b.iter().map(|c| *c as char).collect()
    };
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn pdf_text(t: &str) -> Object {
    if t.is_ascii() {
        return Object::String(t.as_bytes().to_vec(), StringFormat::Literal);
    }
    let mut bytes = vec![0xFE, 0xFF];
    for u in t.encode_utf16() {
        bytes.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// "D:20240131120000+08'00'" -> "2024-01-31T12:00:00+08:00"
fn iso_date(pdf: &str) -> Option<String> {
    let s = pdf.strip_prefix("D:").unwrap_or(pdf);
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return None;
    }
    let part = |a: usize, b: usize, def: &str| digits.get(a..b).map(|x| x.to_string()).unwrap_or_else(|| def.to_string());
    let (y, mo, d, h, mi, se) = (part(0, 4, "0000"), part(4, 6, "01"), part(6, 8, "01"), part(8, 10, "00"), part(10, 12, "00"), part(12, 14, "00"));
    let (mon, day, hr, min, sec): (u32, u32, u32, u32, u32) = (mo.parse().ok()?, d.parse().ok()?, h.parse().ok()?, mi.parse().ok()?, se.parse().ok()?);
    if !(1..=12).contains(&mon) || !(1..=31).contains(&day) || hr > 23 || min > 59 || sec > 59 {
        return None;
    }
    let rest = &s[digits.len()..];
    let tz = match rest.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let t: String = rest[1..].chars().filter(|c| c.is_ascii_digit()).collect();
            let hh = t.get(0..2).unwrap_or("00");
            let mm = t.get(2..4).unwrap_or("00");
            if hh.parse::<u32>().ok()? > 23 || mm.parse::<u32>().ok()? > 59 {
                return None;
            }
            format!("{sign}{hh}:{mm}")
        }
        _ => "Z".to_string(),
    };
    Some(format!("{y}-{mo}-{d}T{h}:{mi}:{se}{tz}"))
}

/// Visit every dictionary of an object, nested ones included.
fn visit(o: &mut Object, f: &mut dyn FnMut(&mut Dictionary)) {
    match o {
        Object::Dictionary(d) => {
            f(d);
            for (_, v) in d.iter_mut() {
                visit(v, f);
            }
        }
        Object::Stream(s) => {
            f(&mut s.dict);
            for (_, v) in s.dict.iter_mut() {
                visit(v, f);
            }
        }
        Object::Array(a) => {
            for v in a.iter_mut() {
                visit(v, f);
            }
        }
        _ => {}
    }
}

/// Run `f` on the dictionary stored under `key` of object `owner`, direct or referenced.
fn with_sub<R>(doc: &mut Document, owner: ObjectId, key: &[u8], f: impl FnOnce(&mut Dictionary) -> R) -> Option<R> {
    let target = match doc.get_dictionary(owner).ok()?.get(key).ok()? {
        Object::Reference(r) => Some(*r),
        Object::Dictionary(_) => None,
        _ => return None,
    };
    match target {
        Some(id) => doc.get_dictionary_mut(id).ok().map(f),
        None => match doc.get_dictionary_mut(owner).ok()?.get_mut(key).ok()? {
            Object::Dictionary(d) => Some(f(d)),
            _ => None,
        },
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

// ---------------------------------------------------------------- colour profile

/// A small sRGB profile (ICC v2 matrix/TRC) built from the published sRGB primaries.
fn srgb_icc() -> Vec<u8> {
    fn s15(v: f64) -> [u8; 4] {
        ((v * 65536.0).round() as i32).to_be_bytes()
    }
    fn xyz(x: f64, y: f64, z: f64) -> Vec<u8> {
        let mut v = b"XYZ \0\0\0\0".to_vec();
        v.extend(s15(x));
        v.extend(s15(y));
        v.extend(s15(z));
        v
    }
    let text = b"sRGB IEC61966-2.1";
    let mut desc = b"desc\0\0\0\0".to_vec();
    desc.extend((text.len() as u32 + 1).to_be_bytes());
    desc.extend_from_slice(text);
    desc.push(0);
    desc.extend([0u8; 4 + 4 + 2 + 1 + 67]);
    let mut cprt = b"text\0\0\0\0".to_vec();
    cprt.extend_from_slice(b"No copyright, use freely\0");
    let mut trc = b"curv\0\0\0\0".to_vec();
    trc.extend(1024u32.to_be_bytes());
    for i in 0..1024 {
        let c = i as f64 / 1023.0;
        let l = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        trc.extend(((l * 65535.0).round() as u16).to_be_bytes());
    }
    let blocks: Vec<(Vec<&[u8; 4]>, Vec<u8>)> = vec![
        (vec![b"desc"], desc),
        (vec![b"cprt"], cprt),
        (vec![b"wtpt"], xyz(0.95045, 1.0, 1.08905)),
        (vec![b"rXYZ"], xyz(0.43607, 0.22249, 0.01392)),
        (vec![b"gXYZ"], xyz(0.38515, 0.71687, 0.09708)),
        (vec![b"bXYZ"], xyz(0.14307, 0.06061, 0.71410)),
        (vec![b"rTRC", b"gTRC", b"bTRC"], trc),
    ];
    let tags: usize = blocks.iter().map(|b| b.0.len()).sum();
    let mut table: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    let base = 128 + 4 + tags * 12;
    for (names, bytes) in &blocks {
        let off = base + data.len();
        for n in names {
            table.extend_from_slice(*n);
            table.extend((off as u32).to_be_bytes());
            table.extend((bytes.len() as u32).to_be_bytes());
        }
        data.extend_from_slice(bytes);
        while data.len() % 4 != 0 {
            data.push(0);
        }
    }
    let mut p = vec![0u8; 128];
    p[0..4].copy_from_slice(&((base + data.len()) as u32).to_be_bytes());
    p[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    p[12..16].copy_from_slice(b"mntr");
    p[16..20].copy_from_slice(b"RGB ");
    p[20..24].copy_from_slice(b"XYZ ");
    for (i, v) in [2026u16, 1, 1, 0, 0, 0].iter().enumerate() {
        p[24 + i * 2..26 + i * 2].copy_from_slice(&v.to_be_bytes());
    }
    p[36..40].copy_from_slice(b"acsp");
    p[68..72].copy_from_slice(&s15(0.9642));
    p[72..76].copy_from_slice(&s15(1.0));
    p[76..80].copy_from_slice(&s15(0.8249));
    p.extend((tags as u32).to_be_bytes());
    p.extend(table);
    p.extend(data);
    p
}

// ---------------------------------------------------------------- what a page uses

const CMYK_NAMES: [&[u8]; 2] = [b"DeviceCMYK", b"CMYK"];

fn is_space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// What a content stream asks for, by resource name.
#[derive(Default)]
struct Ops {
    fonts: BTreeSet<Vec<u8>>,
    xobjects: BTreeSet<Vec<u8>>,
    spaces: BTreeSet<Vec<u8>>,
    patterns: BTreeSet<Vec<u8>>,
    shadings: BTreeSet<Vec<u8>>,
    states: BTreeSet<Vec<u8>>,
    cmyk: bool,
}

/// Read the operators of a content stream that pick resources or device CMYK.
fn scan_content(c: &[u8]) -> Ops {
    let mut ops = Ops::default();
    let n = c.len();
    let mut i = 0;
    let mut last_name: &[u8] = b"";
    let mut name_just_before = false;
    let mut in_image = false;
    while i < n {
        let ch = c[i];
        if is_space(ch) {
            i += 1;
        } else if ch == b'%' {
            while i < n && c[i] != b'\n' && c[i] != b'\r' {
                i += 1;
            }
        } else if ch == b'(' {
            let mut depth = 1;
            i += 1;
            while i < n && depth > 0 {
                match c[i] {
                    b'\\' => i += 1,
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            name_just_before = false;
        } else if ch == b'<' {
            if c.get(i + 1) == Some(&b'<') {
                i += 2;
            } else {
                while i < n && c[i] != b'>' {
                    i += 1;
                }
                i += 1;
            }
            name_just_before = false;
        } else if ch == b'/' {
            let s = i + 1;
            i += 1;
            while i < n && !is_space(c[i]) && !is_delim(c[i]) {
                i += 1;
            }
            last_name = &c[s..i];
            name_just_before = true;
            if in_image && CMYK_NAMES.contains(&last_name) {
                ops.cmyk = true;
            }
        } else if is_delim(ch) {
            i += 1;
        } else {
            let s = i;
            while i < n && !is_space(c[i]) && !is_delim(c[i]) {
                i += 1;
            }
            let t = &c[s..i];
            if matches!(t[0], b'0'..=b'9' | b'+' | b'-' | b'.') {
                name_just_before = false;
                continue;
            }
            match t {
                b"k" | b"K" => ops.cmyk = true,
                b"Tf" => {
                    ops.fonts.insert(last_name.to_vec());
                }
                b"Do" => {
                    ops.xobjects.insert(last_name.to_vec());
                }
                b"cs" | b"CS" => {
                    if last_name == b"DeviceCMYK" {
                        ops.cmyk = true;
                    } else if !matches!(last_name, b"DeviceRGB" | b"DeviceGray" | b"Pattern") {
                        ops.spaces.insert(last_name.to_vec());
                    }
                }
                b"scn" | b"SCN" if name_just_before => {
                    ops.patterns.insert(last_name.to_vec());
                }
                b"sh" => {
                    ops.shadings.insert(last_name.to_vec());
                }
                b"gs" => {
                    ops.states.insert(last_name.to_vec());
                }
                b"BI" => in_image = true,
                b"ID" => {
                    in_image = false;
                    let mut j = i + 1;
                    loop {
                        if j + 1 >= n {
                            i = n;
                            break;
                        }
                        if c[j] == b'E' && c[j + 1] == b'I' && is_space(c[j - 1]) && (j + 2 >= n || is_space(c[j + 2])) {
                            i = j + 2;
                            break;
                        }
                        j += 1;
                    }
                }
                _ => {}
            }
            if !in_image {
                last_name = b"";
            }
            name_just_before = false;
        }
    }
    ops
}

fn stream_data(s: &Stream) -> Option<Vec<u8>> {
    if s.dict.has(b"Filter") {
        s.decompressed_content().ok()
    } else {
        Some(s.content.clone())
    }
}

#[derive(Default)]
struct Usage {
    fonts: BTreeSet<ObjectId>,
    /// fonts written directly into a resource dictionary that are not embedded
    loose_fonts: Vec<String>,
    cmyk: bool,
}

/// Follows what a page really draws with: only resources its content names count,
/// because many programs share one resource dictionary between all pages.
struct Walker<'a> {
    doc: &'a Document,
    seen: HashSet<ObjectId>,
    u: Usage,
}

impl<'a> Walker<'a> {
    fn cs_bad(&self, o: &Object, depth: u8) -> bool {
        if depth > 6 {
            return false;
        }
        match resolve(self.doc, o) {
            Object::Name(n) => n == b"DeviceCMYK",
            Object::Array(a) => match a.first().and_then(|f| f.as_name().ok()) {
                Some(b"Indexed") => a.get(1).is_some_and(|b| self.cs_bad(b, depth + 1)),
                Some(b"Separation") | Some(b"DeviceN") => a.get(2).is_some_and(|b| self.cs_bad(b, depth + 1)),
                Some(b"Pattern") => a.get(1).is_some_and(|b| self.cs_bad(b, depth + 1)),
                _ => false,
            },
            _ => false,
        }
    }

    fn font(&mut self, o: &'a Object, outer: Option<&'a Dictionary>) {
        match o {
            Object::Reference(id) => {
                if !self.u.fonts.insert(*id) {
                    return;
                }
                let Ok(d) = self.doc.get_dictionary(*id) else { return };
                if name(d, b"Subtype") == Some(b"Type3") {
                    self.type3(d, outer);
                }
            }
            Object::Dictionary(d) => {
                if name(d, b"Subtype") == Some(b"Type3") {
                    self.type3(d, outer);
                } else if let Some(n) = font_missing(self.doc, d) {
                    self.u.loose_fonts.push(n);
                }
            }
            _ => {}
        }
    }

    fn type3(&mut self, d: &'a Dictionary, outer: Option<&'a Dictionary>) {
        let res = d.get(b"Resources").ok().and_then(|r| dict_of(self.doc, r)).or(outer);
        if let Some(cp) = d.get(b"CharProcs").ok().and_then(|r| dict_of(self.doc, r)) {
            for (_, v) in cp.iter() {
                if let Object::Stream(s) = resolve(self.doc, v) {
                    self.content(&[s], res);
                }
            }
        }
    }

    fn content(&mut self, streams: &[&'a Stream], res: Option<&'a Dictionary>) {
        let mut data = Vec::new();
        for s in streams {
            match stream_data(s) {
                Some(d) => {
                    data.extend_from_slice(&d);
                    data.push(b'\n');
                }
                None => {
                    // unreadable content: assume it uses everything it could
                    if let Some(r) = res {
                        self.everything(r);
                    }
                    return;
                }
            }
        }
        let ops = scan_content(&data);
        self.u.cmyk |= ops.cmyk;
        let Some(r) = res else { return };
        let doc = self.doc;
        let sub = |k: &[u8]| r.get(k).ok().and_then(|o| dict_of(doc, o));
        if let Some(f) = sub(b"Font") {
            for n in &ops.fonts {
                if let Ok(v) = f.get(n.as_slice()) {
                    self.font(v, res);
                }
            }
        }
        if let Some(x) = sub(b"XObject") {
            for n in &ops.xobjects {
                if let Ok(v) = x.get(n.as_slice()) {
                    self.xobject(v, res);
                }
            }
        }
        if let Some(cs) = sub(b"ColorSpace") {
            for n in &ops.spaces {
                if cs.get(n.as_slice()).is_ok_and(|v| self.cs_bad(v, 0)) {
                    self.u.cmyk = true;
                }
            }
        }
        if let Some(p) = sub(b"Pattern") {
            for n in &ops.patterns {
                if let Ok(v) = p.get(n.as_slice()) {
                    self.pattern(v, res);
                }
            }
        }
        if let Some(s) = sub(b"Shading") {
            for n in &ops.shadings {
                if let Ok(v) = s.get(n.as_slice()) {
                    self.shading(v);
                }
            }
        }
        if let Some(g) = sub(b"ExtGState") {
            for n in &ops.states {
                if let Ok(v) = g.get(n.as_slice()) {
                    self.state(v, res);
                }
            }
        }
    }

    fn shading(&mut self, v: &'a Object) {
        if dict_of(self.doc, v).and_then(|d| d.get(b"ColorSpace").ok()).is_some_and(|c| self.cs_bad(c, 0)) {
            self.u.cmyk = true;
        }
    }

    fn state(&mut self, v: &'a Object, outer: Option<&'a Dictionary>) {
        if let Some(m) = dict_of(self.doc, v).and_then(|d| d.get(b"SMask").ok()).and_then(|m| dict_of(self.doc, m)) {
            if let Ok(form) = m.get(b"G") {
                self.xobject(form, outer);
            }
        }
    }

    fn pattern(&mut self, v: &'a Object, outer: Option<&'a Dictionary>) {
        match resolve(self.doc, v) {
            Object::Stream(_) => self.xobject(v, outer),
            Object::Dictionary(d) => {
                if let Ok(sh) = d.get(b"Shading") {
                    self.shading(sh);
                }
            }
            _ => {}
        }
    }

    fn xobject(&mut self, o: &'a Object, outer: Option<&'a Dictionary>) {
        if let Object::Reference(id) = o {
            if !self.seen.insert(*id) {
                return;
            }
        }
        let Object::Stream(s) = resolve(self.doc, o) else { return };
        if name(&s.dict, b"Subtype") == Some(b"Image") {
            if s.dict.get(b"ColorSpace").is_ok_and(|c| self.cs_bad(c, 0)) {
                self.u.cmyk = true;
            }
            return;
        }
        if let Some(g) = s.dict.get(b"Group").ok().and_then(|g| dict_of(self.doc, g)) {
            if g.get(b"CS").is_ok_and(|c| self.cs_bad(c, 0)) {
                self.u.cmyk = true;
            }
        }
        let res = s.dict.get(b"Resources").ok().and_then(|r| dict_of(self.doc, r)).or(outer);
        self.content(&[s], res);
    }

    /// Every resource of a dictionary, for content that cannot be read.
    fn everything(&mut self, r: &'a Dictionary) {
        let doc = self.doc;
        let sub = |k: &[u8]| r.get(k).ok().and_then(|o| dict_of(doc, o));
        if let Some(f) = sub(b"Font") {
            for (_, v) in f.iter() {
                self.font(v, Some(r));
            }
        }
        if let Some(x) = sub(b"XObject") {
            for (_, v) in x.iter() {
                self.xobject(v, Some(r));
            }
        }
        if let Some(c) = sub(b"ColorSpace") {
            for (k, v) in c.iter() {
                if !k.starts_with(b"Default") && self.cs_bad(v, 0) {
                    self.u.cmyk = true;
                }
            }
        }
        if let Some(p) = sub(b"Pattern") {
            for (_, v) in p.iter() {
                self.pattern(v, Some(r));
            }
        }
        if let Some(s) = sub(b"Shading") {
            for (_, v) in s.iter() {
                self.shading(v);
            }
        }
        if let Some(g) = sub(b"ExtGState") {
            for (_, v) in g.iter() {
                self.state(v, Some(r));
            }
        }
    }
}

fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut id = page;
    for _ in 0..32 {
        let d = doc.get_dictionary(id).ok()?;
        if let Ok(v) = d.get(key) {
            return Some(v);
        }
        id = d.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

fn annot_refs(doc: &Document, page: ObjectId) -> Vec<Object> {
    match doc.get_dictionary(page).ok().and_then(|d| d.get(b"Annots").ok()).map(|a| resolve(doc, a)) {
        Some(Object::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

fn scan_page(doc: &Document, page: ObjectId) -> Usage {
    let mut w = Walker { doc, seen: HashSet::new(), u: Usage::default() };
    let res = inherited(doc, page, b"Resources").and_then(|r| dict_of(doc, r));
    let streams: Vec<&Stream> = doc
        .get_page_contents(page)
        .into_iter()
        .filter_map(|id| match doc.get_object(id) {
            Ok(Object::Stream(s)) => Some(s),
            _ => None,
        })
        .collect();
    w.content(&streams, res);
    if let Some(g) = doc.get_dictionary(page).ok().and_then(|d| d.get(b"Group").ok()).and_then(|g| dict_of(doc, g)) {
        if g.get(b"CS").is_ok_and(|c| w.cs_bad(c, 0)) {
            w.u.cmyk = true;
        }
    }
    let annots: Vec<&Object> = match doc.get_dictionary(page).ok().and_then(|d| d.get(b"Annots").ok()).map(|a| resolve(doc, a)) {
        Some(Object::Array(a)) => a.iter().collect(),
        _ => Vec::new(),
    };
    for a in annots {
        let Some(d) = dict_of(doc, a) else { continue };
        let Some(n) = d.get(b"AP").ok().and_then(|ap| dict_of(doc, ap)).and_then(|ap| ap.get(b"N").ok()) else { continue };
        match resolve(doc, n) {
            Object::Stream(_) => w.xobject(n, None),
            Object::Dictionary(states) => {
                for (_, v) in states.iter() {
                    w.xobject(v, None);
                }
            }
            _ => {}
        }
    }
    w.u
}

/// Name of the font when its program is not embedded.
fn font_missing(doc: &Document, d: &Dictionary) -> Option<String> {
    let base = || name(d, b"BaseFont").map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_else(|| "(unnamed font)".into());
    let has_file = |fd: &Dictionary| fd.has(b"FontFile") || fd.has(b"FontFile2") || fd.has(b"FontFile3");
    match name(d, b"Subtype") {
        Some(b"Type3") => None,
        Some(b"Type0") => {
            let desc = match d.get(b"DescendantFonts").ok().map(|o| resolve(doc, o)) {
                Some(Object::Array(a)) => a.first().and_then(|f| dict_of(doc, f)),
                _ => None,
            };
            let ok = desc.and_then(|c| c.get(b"FontDescriptor").ok()).and_then(|f| dict_of(doc, f)).is_some_and(has_file);
            (!ok).then(base)
        }
        _ => {
            let ok = d.get(b"FontDescriptor").ok().and_then(|f| dict_of(doc, f)).is_some_and(has_file);
            (!ok).then(base)
        }
    }
}

// ---------------------------------------------------------------- annotations and actions

const FLAG_INVISIBLE: i64 = 1;
const FLAG_HIDDEN: i64 = 2;
const FLAG_PRINT: i64 = 4;
const FLAG_NO_VIEW: i64 = 32;
const FLAG_TOGGLE_NO_VIEW: i64 = 256;

const ANNOT_TYPES: [&[u8]; 24] = [
    b"Text", b"Link", b"FreeText", b"Line", b"Square", b"Circle", b"Polygon", b"PolyLine", b"Highlight", b"Underline", b"Squiggly", b"StrikeOut",
    b"Stamp", b"Caret", b"Ink", b"Popup", b"Widget", b"PrinterMark", b"TrapNet", b"Watermark", b"Redact", b"FileAttachment", b"Sound", b"Movie",
];

fn field_type<'a>(doc: &'a Document, d: &'a Dictionary) -> Option<&'a [u8]> {
    let mut cur = d;
    for _ in 0..16 {
        if let Some(t) = name(cur, b"FT") {
            return Some(t);
        }
        cur = dict_of(doc, cur.get(b"Parent").ok()?)?;
    }
    None
}

fn needs_appearance(doc: &Document, d: &Dictionary) -> bool {
    let sub = name(d, b"Subtype").unwrap_or(b"");
    if sub == b"Popup" || sub == b"Link" {
        return false;
    }
    if let Some(Object::Array(r)) = d.get(b"Rect").ok().map(|r| resolve(doc, r)) {
        let v: Vec<f64> = r.iter().filter_map(num).collect();
        if v.len() == 4 && v[0] == v[2] && v[1] == v[3] {
            return false;
        }
    }
    let has = d.get(b"AP").ok().and_then(|ap| dict_of(doc, ap)).is_some_and(|ap| ap.has(b"N"));
    !has
}

enum AnnotFault {
    Forbidden,
    Hidden,
    NoPrint,
    NoAppearance,
    ExtraAppearance,
    Action,
    ButtonAppearance,
}

/// A button widget whose normal appearance is one stream instead of named states.
fn button_stream(doc: &Document, d: &Dictionary) -> bool {
    name(d, b"Subtype") == Some(b"Widget")
        && field_type(doc, d) == Some(b"Btn")
        && d.get(b"AP").ok().and_then(|ap| dict_of(doc, ap)).and_then(|ap| ap.get(b"N").ok()).is_some_and(|n| matches!(resolve(doc, n), Object::Stream(_)))
}

fn annot_faults(doc: &Document, d: &Dictionary) -> Vec<AnnotFault> {
    let mut v = Vec::new();
    let sub = name(d, b"Subtype").unwrap_or(b"");
    if !ANNOT_TYPES.contains(&sub) || matches!(sub, b"Sound" | b"Movie" | b"FileAttachment") {
        v.push(AnnotFault::Forbidden);
        return v;
    }
    let flags = d.get(b"F").ok().and_then(|f| f.as_i64().ok());
    let f = flags.unwrap_or(0);
    if f & (FLAG_HIDDEN | FLAG_NO_VIEW | FLAG_INVISIBLE | FLAG_TOGGLE_NO_VIEW) != 0 {
        v.push(AnnotFault::Hidden);
    }
    if sub != b"Popup" && f & FLAG_PRINT == 0 {
        v.push(AnnotFault::NoPrint);
    }
    if needs_appearance(doc, d) {
        v.push(AnnotFault::NoAppearance);
    }
    if d.get(b"AP").ok().and_then(|ap| dict_of(doc, ap)).is_some_and(|ap| ap.has(b"D") || ap.has(b"R")) {
        v.push(AnnotFault::ExtraAppearance);
    }
    if sub == b"Widget" && (d.has(b"A") || d.has(b"AA")) {
        v.push(AnnotFault::Action);
    }
    if button_stream(doc, d) {
        v.push(AnnotFault::ButtonAppearance);
    }
    v
}

fn forbidden_s(d: &Dictionary) -> bool {
    match name(d, b"S") {
        Some(b"Launch" | b"Sound" | b"Movie" | b"ResetForm" | b"ImportData" | b"Hide" | b"SetOCGState" | b"Rendition" | b"Trans" | b"GoTo3DView" | b"JavaScript") => true,
        Some(b"Named") => !matches!(name(d, b"N"), Some(b"NextPage" | b"PrevPage" | b"FirstPage" | b"LastPage")),
        _ => false,
    }
}

fn action_bad(o: &Object, bad: &HashSet<ObjectId>) -> bool {
    match o {
        Object::Reference(r) => bad.contains(r),
        Object::Dictionary(d) => forbidden_s(d) || d.get(b"Next").is_ok_and(|n| action_bad(n, bad)),
        Object::Array(a) => a.iter().any(|x| action_bad(x, bad)),
        _ => false,
    }
}

/// Objects that are forbidden actions, or lead to one through /Next.
fn bad_actions(doc: &Document) -> HashSet<ObjectId> {
    let mut bad: HashSet<ObjectId> = HashSet::new();
    for (id, o) in doc.objects.iter() {
        if let Object::Dictionary(d) = o {
            if forbidden_s(d) {
                bad.insert(*id);
            }
        }
    }
    for _ in 0..6 {
        let mut more = Vec::new();
        for (id, o) in doc.objects.iter() {
            if let Object::Dictionary(d) = o {
                if d.has(b"S") && !bad.contains(id) && d.get(b"Next").is_ok_and(|n| action_bad(n, &bad)) {
                    more.push(*id);
                }
            }
        }
        if more.is_empty() {
            break;
        }
        bad.extend(more);
    }
    bad
}

// ---------------------------------------------------------------- the check

fn claim_of(doc: &Document, cat: &Dictionary) -> Option<String> {
    let Object::Stream(s) = resolve(doc, cat.get(b"Metadata").ok()?) else { return None };
    let data = stream_data(s).unwrap_or_default();
    let x = String::from_utf8_lossy(&data);
    let grab = |key: &str| -> Option<String> {
        let re = regex::Regex::new(&format!(r#"pdfaid:{key}\s*(?:=\s*["']([^"']+)["']|>\s*([^<\s]+)\s*<)"#)).ok()?;
        let c = re.captures(&x)?;
        c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_string())
    };
    let part = grab("part")?;
    Some(format!("PDF/A-{part}{}", grab("conformance").unwrap_or_default()))
}

fn analyze(doc: &Document) -> PdfaCheck {
    let mut issues: Vec<Issue> = Vec::new();
    let mut add = |rule: &str, text: String, pages: Vec<usize>| issues.push(Issue { rule: rule.into(), text, pages });
    let cat_id = doc.trailer.get(b"Root").ok().and_then(|r| r.as_reference().ok());
    let empty = Dictionary::new();
    let cat = cat_id.and_then(|c| doc.get_dictionary(c).ok()).unwrap_or(&empty);
    let claim = claim_of(doc, cat);
    if claim.is_none() {
        add("6.6.2", "No XMP metadata that identifies the file as PDF/A".into(), vec![]);
    }
    if doc.trailer.has(b"Encrypt") {
        add("6.1.3", "The file is password protected (encryption is not allowed)".into(), vec![]);
    }
    if !doc.trailer.has(b"ID") {
        add("6.1.3", "The file has no file identifier".into(), vec![]);
    }
    // colour profile
    let mut intent_n: Option<i64> = None;
    if let Some(Object::Array(a)) = cat.get(b"OutputIntents").ok().map(|o| resolve(doc, o)) {
        for it in a {
            let Some(d) = dict_of(doc, it) else { continue };
            if name(d, b"S") == Some(b"GTS_PDFA1") {
                if let Some(Object::Stream(p)) = d.get(b"DestOutputProfile").ok().map(|p| resolve(doc, p)) {
                    intent_n = p.dict.get(b"N").ok().and_then(|n| n.as_i64().ok()).or(Some(3));
                }
            }
        }
    }
    if intent_n.is_none() {
        add("6.2.3", "No PDF/A output intent (colour profile), so device colours have no defined meaning".into(), vec![]);
    }
    // pages: fonts and colours
    let pages = doc.get_pages();
    let mut font_pages: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut cmyk_pages = Vec::new();
    let mut annot_counts = [0usize; 7];
    let mut annot_pages: [Vec<usize>; 7] = Default::default();
    for (no, pid) in pages.iter() {
        let no = *no as usize;
        let u = scan_page(doc, *pid);
        let mut missing: Vec<String> = u.loose_fonts.clone();
        for f in &u.fonts {
            if let Some(n) = doc.get_dictionary(*f).ok().and_then(|d| font_missing(doc, d)) {
                missing.push(n);
            }
        }
        for m in missing {
            let e = font_pages.entry(m).or_default();
            if !e.contains(&no) {
                e.push(no);
            }
        }
        if u.cmyk && intent_n != Some(4) {
            cmyk_pages.push(no);
        }
        for a in annot_refs(doc, *pid) {
            let Some(d) = dict_of(doc, &a) else { continue };
            for f in annot_faults(doc, d) {
                let i = f as usize;
                annot_counts[i] += 1;
                if !annot_pages[i].contains(&no) {
                    annot_pages[i].push(no);
                }
            }
        }
    }
    for (font, pg) in font_pages {
        add("6.2.11.4", format!("Font {font} is not embedded"), pg);
    }
    if !cmyk_pages.is_empty() {
        add("6.2.4.3", "CMYK colours are used without a CMYK colour profile".into(), cmyk_pages);
    }
    let texts = [
        ("6.3.1", "annotation of a type that is not allowed (sound, movie, file attachment, 3D …)", "annotations of a type that is not allowed (sound, movie, file attachment, 3D …)"),
        ("6.3.2", "hidden annotation", "hidden annotations"),
        ("6.3.2", "annotation that is not set to print", "annotations that are not set to print"),
        ("6.3.3", "annotation or form field without a stored appearance", "annotations or form fields without a stored appearance"),
        ("6.3.3", "annotation with extra (rollover / down) appearances", "annotations with extra (rollover / down) appearances"),
        ("6.4.1", "form field with an action", "form fields with actions"),
        ("6.3.3", "button whose appearance is not stored as named states", "buttons whose appearance is not stored as named states"),
    ];
    for (i, (rule, one, many)) in texts.iter().enumerate() {
        if annot_counts[i] > 0 {
            add(rule, plural(annot_counts[i], one, many), std::mem::take(&mut annot_pages[i]));
        }
    }
    // scripts and actions
    let bad = bad_actions(doc);
    let mut aa = 0;
    let mut lzw = 0;
    let mut ext = 0;
    let mut interp = 0;
    let mut cid_map = 0;
    for (_, o) in doc.objects.iter() {
        let (d, stream) = match o {
            Object::Dictionary(d) => (d, false),
            Object::Stream(s) => (&s.dict, true),
            _ => continue,
        };
        if d.has(b"AA") {
            aa += 1;
        }
        if name(d, b"Subtype") == Some(b"CIDFontType2") && !d.has(b"CIDToGIDMap") {
            cid_map += 1;
        }
        if stream {
            let lz = match d.get(b"Filter") {
                Ok(Object::Name(n)) => n == b"LZWDecode",
                Ok(Object::Array(a)) => a.iter().any(|f| f.as_name().ok() == Some(b"LZWDecode".as_slice())),
                _ => false,
            };
            if lz {
                lzw += 1;
            }
            if d.has(b"F") || d.has(b"FFilter") || d.has(b"FDecodeParms") {
                ext += 1;
            }
            if name(d, b"Subtype") == Some(b"Image") && d.get(b"Interpolate").ok().and_then(|i| i.as_bool().ok()) == Some(true) {
                interp += 1;
            }
        }
    }
    let open_bad = cat.get(b"OpenAction").is_ok_and(|a| action_bad(a, &bad));
    let names = cat.get(b"Names").ok().and_then(|n| dict_of(doc, n));
    let js_names = names.is_some_and(|n| n.has(b"JavaScript"));
    if !bad.is_empty() || open_bad || js_names {
        add("6.5.1", "JavaScript or actions that are not allowed (launch, reset form, sound, movie …)".into(), vec![]);
    }
    if aa > 0 {
        add("6.5.2", plural(aa, "object with automatic (additional) actions", "objects with automatic (additional) actions"), vec![]);
    }
    if names.is_some_and(|n| n.has(b"EmbeddedFiles")) {
        add("6.8", "Embedded file attachments (only PDF/A files may be attached in PDF/A-2)".into(), vec![]);
    }
    if let Some(af) = cat.get(b"AcroForm").ok().and_then(|a| dict_of(doc, a)) {
        if af.has(b"XFA") {
            add("6.4.2", "The form contains XFA data".into(), vec![]);
        }
        if af.get(b"NeedAppearances").ok().and_then(|n| n.as_bool().ok()) == Some(true) {
            add("6.4.1", "The form asks the viewer to redraw the fields (NeedAppearances)".into(), vec![]);
        }
    }
    if lzw > 0 {
        add("6.1.7.2", plural(lzw, "stream uses LZW compression", "streams use LZW compression"), vec![]);
    }
    if ext > 0 {
        add("6.1.7.1", plural(ext, "stream points to an external file", "streams point to external files"), vec![]);
    }
    if interp > 0 {
        add("6.2.8", plural(interp, "picture asks for interpolation", "pictures ask for interpolation"), vec![]);
    }
    if cid_map > 0 {
        add("6.2.11.3.2", plural(cid_map, "embedded font has no glyph map (CIDToGIDMap)", "embedded fonts have no glyph map (CIDToGIDMap)"), vec![]);
    }
    if cat.has(b"Requirements") {
        add("6.11", "The file lists viewer requirements".into(), vec![]);
    }
    let ok = issues.is_empty();
    PdfaCheck { claim, issues, ok }
}

/// Check the main PDF/A-2b rules on a file as it is on disk.
pub fn check(bytes: &[u8], password: Option<&str>) -> Result<PdfaCheck> {
    let mut doc = Document::load_mem(bytes).map_err(|e| anyhow!("Unable to parse PDF: {e}"))?;
    let encrypted = doc.is_encrypted();
    if encrypted {
        let _ = doc.decrypt(password.unwrap_or(""));
    }
    let mut c = analyze(&doc);
    if encrypted && !c.issues.iter().any(|i| i.text.contains("password")) {
        c.issues.insert(0, Issue { rule: "6.1.3".into(), text: "The file is password protected (encryption is not allowed)".into(), pages: vec![] });
        c.ok = false;
    }
    Ok(c)
}

// ---------------------------------------------------------------- conversion steps

fn strip_actions(doc: &mut Document, r: &mut PdfaResult) {
    let bad = bad_actions(doc);
    let (mut scripts, mut actions, mut auto) = (0usize, 0usize, 0usize);
    let js: HashSet<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, o)| matches!(o, Object::Dictionary(d) if name(d, b"S") == Some(b"JavaScript")))
        .map(|(id, _)| *id)
        .collect();
    let mut f = |d: &mut Dictionary| {
        if d.remove(b"AA").is_some() {
            auto += 1;
        }
        for key in [b"A".as_slice(), b"OpenAction".as_slice()] {
            if d.get(key).is_ok_and(|a| action_bad(a, &bad)) {
                let is_js = match d.get(key) {
                    Ok(Object::Reference(id)) => js.contains(id),
                    Ok(Object::Dictionary(a)) => name(a, b"S") == Some(b"JavaScript"),
                    _ => false,
                };
                if is_js {
                    scripts += 1;
                } else {
                    actions += 1;
                }
                d.remove(key);
            }
        }
        if d.get(b"Next").is_ok_and(|n| action_bad(n, &bad)) {
            d.remove(b"Next");
            actions += 1;
        }
    };
    for o in doc.objects.values_mut() {
        visit(o, &mut f);
    }
    if scripts > 0 {
        r.changes.push(format!("{} removed", plural(scripts, "JavaScript action", "JavaScript actions")));
    }
    if actions > 0 {
        r.changes.push(format!("{} removed (reset form, launch, sound, movie …)", plural(actions, "action that PDF/A forbids", "actions that PDF/A forbids")));
    }
    if auto > 0 {
        r.changes.push(format!("{} removed (calculations, formatting and other scripts that run by themselves)", plural(auto, "set of automatic actions", "sets of automatic actions")));
    }
}

fn clean_catalog(doc: &mut Document, cat: ObjectId, r: &mut PdfaResult) {
    let mut js = false;
    let mut files = false;
    with_sub(doc, cat, b"Names", |n| {
        js = n.remove(b"JavaScript").is_some();
        files = n.remove(b"EmbeddedFiles").is_some();
    });
    if js {
        r.changes.push("Document-level JavaScript removed".into());
    }
    let mut xfa = false;
    with_sub(doc, cat, b"AcroForm", |a| {
        xfa = a.remove(b"XFA").is_some();
        a.remove(b"NeedAppearances");
        a.remove(b"SigFlags");
        a.remove(b"CO");
    });
    if xfa {
        r.changes.push("XFA form data removed (the ordinary form fields stay)".into());
    }
    let fix_config = |c: &mut Dictionary| {
        c.remove(b"AS");
        if !c.has(b"Name") {
            c.set("Name", Object::string_literal("Default"));
        }
    };
    let configs: Vec<ObjectId> = with_sub(doc, cat, b"OCProperties", |oc| {
        if let Ok(Object::Dictionary(d)) = oc.get_mut(b"D") {
            fix_config(d);
        }
        let mut refs: Vec<ObjectId> = oc.get(b"D").ok().and_then(|d| d.as_reference().ok()).into_iter().collect();
        if let Ok(Object::Array(a)) = oc.get_mut(b"Configs") {
            for (i, c) in a.iter_mut().enumerate() {
                match c {
                    Object::Dictionary(d) => {
                        d.remove(b"AS");
                        if !d.has(b"Name") {
                            d.set("Name", Object::string_literal(format!("Configuration {}", i + 1)));
                        }
                    }
                    Object::Reference(id) => refs.push(*id),
                    _ => {}
                }
            }
        }
        refs
    })
    .unwrap_or_default();
    for id in configs {
        if let Ok(d) = doc.get_dictionary_mut(id) {
            fix_config(d);
        }
    }
    if let Ok(c) = doc.get_dictionary_mut(cat) {
        files |= c.remove(b"AF").is_some();
        for k in [b"Requirements".as_slice(), b"Perms", b"Collection", b"NeedsRendering", b"Version"] {
            c.remove(k);
        }
    }
    if files {
        r.changes.push("Embedded file attachments removed".into());
    }
}

fn clean_objects(doc: &mut Document, r: &mut PdfaResult) {
    let (mut lzw, mut interp, mut transfer) = (0usize, 0usize, 0usize);
    for o in doc.objects.values_mut() {
        if let Object::Stream(s) = o {
            s.dict.remove(b"F");
            s.dict.remove(b"FFilter");
            s.dict.remove(b"FDecodeParms");
            let is_lzw = match s.dict.get(b"Filter") {
                Ok(Object::Name(n)) => n == b"LZWDecode",
                Ok(Object::Array(a)) => a.len() == 1 && a[0].as_name().ok() == Some(b"LZWDecode".as_slice()),
                _ => false,
            };
            if is_lzw {
                if let Ok(data) = s.decompressed_content() {
                    s.set_plain_content(data);
                    let _ = s.compress();
                    lzw += 1;
                }
            }
        }
        visit(o, &mut |d: &mut Dictionary| {
            match name(d, b"Subtype") {
                Some(b"Image") => {
                    if d.remove(b"Interpolate").is_some_and(|i| i.as_bool().ok() == Some(true)) {
                        interp += 1;
                    }
                    d.remove(b"Alternates");
                    d.remove(b"OPI");
                }
                Some(b"Form") => {
                    for k in [b"OPI".as_slice(), b"PS", b"Subtype2", b"Ref"] {
                        d.remove(k);
                    }
                }
                _ => {}
            }
            let soft_mask = matches!(name(d, b"S"), Some(b"Luminosity" | b"Alpha"));
            if !soft_mask && (d.has(b"TR") || d.has(b"TR2") || d.has(b"HTP")) && !d.has(b"Subtype") {
                let mut hit = d.remove(b"TR").is_some();
                hit |= d.remove(b"HTP").is_some();
                if name(d, b"TR2").is_some_and(|n| n != b"Default") || d.get(b"TR2").is_ok_and(|t| t.as_name().is_err()) {
                    d.remove(b"TR2");
                    hit = true;
                }
                if hit {
                    transfer += 1;
                }
            }
            if name(d, b"Subtype") == Some(b"CIDFontType2") && !d.has(b"CIDToGIDMap") {
                d.set("CIDToGIDMap", Object::Name(b"Identity".to_vec()));
            }
            if name(d, b"Type") == Some(b"FontDescriptor") {
                d.remove(b"CharSet");
                d.remove(b"CIDSet");
            }
            if name(d, b"Type") != Some(b"Catalog") {
                d.remove(b"Metadata");
            }
        });
    }
    if lzw > 0 {
        r.changes.push(format!("{} repacked without LZW compression", plural(lzw, "stream", "streams")));
    }
    if interp > 0 {
        r.changes.push(format!("Interpolation switched off for {}", plural(interp, "picture", "pictures")));
    }
    if transfer > 0 {
        r.changes.push(format!("{} removed", plural(transfer, "device transfer function", "device transfer functions")));
    }
}

fn clean_annots(doc: &mut Document, pages: &[ObjectId], r: &mut PdfaResult) {
    let (mut forbidden, mut hidden, mut bare, mut sigs, mut printable, mut btn) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for pid in pages {
        let list = annot_refs(doc, *pid);
        if list.is_empty() {
            continue;
        }
        let mut ids: Vec<ObjectId> = Vec::new();
        for a in list {
            match a {
                Object::Reference(id) => ids.push(id),
                Object::Dictionary(d) => ids.push(doc.add_object(Object::Dictionary(d))),
                _ => {}
            }
        }
        let mut keep: Vec<ObjectId> = Vec::new();
        for id in &ids {
            let Ok(d) = doc.get_dictionary(*id) else { continue };
            let sub = name(d, b"Subtype").unwrap_or(b"").to_vec();
            let flags = d.get(b"F").ok().and_then(|f| f.as_i64().ok());
            if !ANNOT_TYPES.contains(&sub.as_slice()) || matches!(sub.as_slice(), b"Sound" | b"Movie" | b"FileAttachment") {
                forbidden += 1;
                continue;
            }
            if flags.unwrap_or(0) & (FLAG_HIDDEN | FLAG_NO_VIEW) != 0 {
                hidden += 1;
                continue;
            }
            if sub == b"Widget" && field_type(doc, d) == Some(b"Sig") {
                if d.has(b"V") || d.get(b"Parent").ok().and_then(|p| dict_of(doc, p)).is_some_and(|p| p.has(b"V")) {
                    sigs += 1;
                }
                continue;
            }
            if needs_appearance(doc, d) {
                bare += 1;
                continue;
            }
            keep.push(*id);
        }
        // pop-up notes of removed comments go with them
        let kept: HashSet<ObjectId> = keep.iter().copied().collect();
        keep.retain(|id| {
            let Ok(d) = doc.get_dictionary(*id) else { return false };
            if name(d, b"Subtype") != Some(b"Popup") {
                return true;
            }
            match d.get(b"Parent").ok().and_then(|p| p.as_reference().ok()) {
                Some(p) => kept.contains(&p),
                None => true,
            }
        });
        let kept: HashSet<ObjectId> = keep.iter().copied().collect();
        for id in &keep {
            // a button keeps its look as the single named state "On"
            let wrap = doc.get_dictionary(*id).ok().filter(|d| button_stream(doc, d)).and_then(|d| {
                let ap = d.get(b"AP").ok()?;
                let n = dict_of(doc, ap)?.get(b"N").ok()?.as_reference().ok()?;
                Some((ap.as_reference().ok(), n))
            });
            if let Some((ap_id, n)) = wrap {
                let mut states = Dictionary::new();
                states.set("On", Object::Reference(n));
                let target = match ap_id {
                    Some(a) => doc.get_dictionary_mut(a).ok(),
                    None => doc.get_dictionary_mut(*id).ok().and_then(|d| match d.get_mut(b"AP") {
                        Ok(Object::Dictionary(a)) => Some(a),
                        _ => None,
                    }),
                };
                if let Some(a) = target {
                    a.set("N", Object::Dictionary(states));
                }
                if let Ok(d) = doc.get_dictionary_mut(*id) {
                    d.set("AS", Object::Name(b"On".to_vec()));
                }
            }
            let ap_ref = doc.get_dictionary(*id).ok().and_then(|d| d.get(b"AP").ok()).and_then(|a| a.as_reference().ok());
            if let Some(ap) = ap_ref {
                if let Ok(a) = doc.get_dictionary_mut(ap) {
                    a.remove(b"D");
                    a.remove(b"R");
                }
            }
            let Ok(d) = doc.get_dictionary_mut(*id) else { continue };
            let sub = name(d, b"Subtype").unwrap_or(b"").to_vec();
            let old = d.get(b"F").ok().and_then(|f| f.as_i64().ok());
            if sub != b"Popup" || old.is_some() {
                let mut f = old.unwrap_or(0);
                if f & FLAG_PRINT == 0 && sub != b"Popup" {
                    printable += 1;
                }
                f |= FLAG_PRINT;
                f &= !(FLAG_INVISIBLE | FLAG_HIDDEN | FLAG_NO_VIEW | FLAG_TOGGLE_NO_VIEW);
                if sub == b"Text" {
                    f |= 8 | 16;
                }
                d.set("F", Object::Integer(f));
            }
            if let Ok(Object::Dictionary(a)) = d.get_mut(b"AP") {
                a.remove(b"D");
                a.remove(b"R");
            }
            if sub == b"Widget" && d.remove(b"A").is_some() {
                btn += 1;
            }
            if d.get(b"Popup").ok().and_then(|p| p.as_reference().ok()).is_some_and(|p| !kept.contains(&p)) {
                d.remove(b"Popup");
            }
        }
        if let Ok(p) = doc.get_dictionary_mut(*pid) {
            if keep.is_empty() {
                p.remove(b"Annots");
            } else {
                p.set("Annots", Object::Array(keep.into_iter().map(Object::Reference).collect()));
            }
        }
    }
    if sigs > 0 {
        r.changes.push(format!(
            "{} removed: converting rewrites the file, so they could not stay valid. Keep the signed original and sign the PDF/A copy again if it needs a signature",
            plural(sigs, "digital signature", "digital signatures")
        ));
    }
    if forbidden > 0 {
        r.changes.push(format!("{} removed (sound, movie, file attachment, 3D …)", plural(forbidden, "annotation of a type PDF/A forbids", "annotations of a type PDF/A forbids")));
    }
    if hidden > 0 {
        r.changes.push(format!("{} removed", plural(hidden, "hidden annotation", "hidden annotations")));
    }
    if bare > 0 {
        r.changes.push(format!("{} removed because no appearance is stored for them", plural(bare, "annotation", "annotations")));
    }
    if printable > 0 {
        r.changes.push(format!("{} now also print (PDF/A requires it)", plural(printable, "annotation", "annotations")));
    }
    if btn > 0 {
        r.changes.push(format!("{} no longer do anything when clicked (PDF/A forbids actions on form fields)", plural(btn, "button", "buttons")));
    }
}

/// Drop form fields whose widgets are gone.
fn prune_fields(doc: &mut Document, cat: ObjectId, pages: &[ObjectId]) {
    let mut live: HashSet<ObjectId> = HashSet::new();
    for p in pages {
        for a in annot_refs(doc, *p) {
            if let Object::Reference(id) = a {
                live.insert(id);
            }
        }
    }
    fn keep(doc: &mut Document, id: ObjectId, live: &HashSet<ObjectId>, depth: u8) -> bool {
        if depth > 24 {
            return false;
        }
        let (kids, widget) = match doc.get_dictionary(id) {
            Ok(d) => {
                let kids: Option<Vec<ObjectId>> = match d.get(b"Kids") {
                    Ok(Object::Array(a)) => Some(a.iter().filter_map(|k| k.as_reference().ok()).collect()),
                    _ => None,
                };
                (kids, name(d, b"Subtype") == Some(b"Widget"))
            }
            Err(_) => return false,
        };
        let Some(kids) = kids else { return widget && live.contains(&id) };
        let left: Vec<ObjectId> = kids.into_iter().filter(|k| keep(doc, *k, live, depth + 1)).collect();
        let any = !left.is_empty();
        if let Ok(d) = doc.get_dictionary_mut(id) {
            d.set("Kids", Object::Array(left.into_iter().map(Object::Reference).collect()));
            d.remove(b"A");
        }
        any
    }
    let fields: Vec<ObjectId> = match doc.get_dictionary(cat).ok().and_then(|c| c.get(b"AcroForm").ok()).and_then(|a| dict_of(doc, a)).and_then(|a| a.get(b"Fields").ok()).map(|f| resolve(doc, f)) {
        Some(Object::Array(a)) => a.iter().filter_map(|k| k.as_reference().ok()).collect(),
        _ => return,
    };
    let left: Vec<Object> = fields.into_iter().filter(|f| keep(doc, *f, &live, 0)).map(Object::Reference).collect();
    if left.is_empty() {
        if let Ok(c) = doc.get_dictionary_mut(cat) {
            c.remove(b"AcroForm");
        }
    } else {
        with_sub(doc, cat, b"AcroForm", |a| a.set("Fields", Object::Array(left)));
    }
}

/// Embed the fonts that are only named. Returns the fonts that could not be embedded.
fn embed_fonts(doc: &mut Document, index: &FontIndex, r: &mut PdfaResult) -> HashSet<ObjectId> {
    let mut bad = HashSet::new();
    let ids: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, o)| matches!(o, Object::Dictionary(d) if name(d, b"Type") == Some(b"Font") && !matches!(name(d, b"Subtype"), Some(b"CIDFontType0" | b"CIDFontType2"))))
        .map(|(id, _)| *id)
        .collect();
    let mut tag = 0u32;
    for id in ids {
        let d = doc.get_dictionary(id).unwrap().clone();
        let Some(base) = font_missing(doc, &d) else { continue };
        let attempt = (|| -> Result<(crate::pdfa_fonts::Embedded, String)> {
            if name(&d, b"Subtype") == Some(b"Type0") {
                anyhow::bail!("composite font");
            }
            let flags = d.get(b"FontDescriptor").ok().and_then(|f| dict_of(doc, f)).and_then(|f| f.get(b"Flags").ok()).and_then(|f| f.as_i64().ok()).unwrap_or(0);
            let (fam, _, _) = parse_base_font(&base);
            if matches!(fam.as_str(), "symbol" | "zapfdingbats") || (flags & 4 != 0 && flags & 32 == 0 && !d.has(b"Encoding")) {
                anyhow::bail!("symbol font");
            }
            let lower = base.to_lowercase();
            let serif = flags & 2 != 0 || ["times", "serif", "roman", "georgia", "cambria", "garamond"].iter().any(|k| lower.contains(k)) && !lower.contains("sans");
            let mono = flags & 1 != 0 || lower.contains("courier") || lower.contains("mono");
            let entry = index.find(&base, false, flags & 64 != 0, serif, mono).ok_or_else(|| anyhow!("no font file"))?;
            let full = norm(base.split('+').last().unwrap_or(&base));
            let same = entry.family == fam || (!entry.ps.is_empty() && entry.ps == full);
            let twin = matches!(
                (fam.as_str(), entry.family.as_str()),
                ("arial" | "helvetica" | "arialmt" | "liberationsans" | "nimbussans", "liberationsans")
                    | ("timesnewroman" | "times" | "timesroman" | "liberationserif" | "nimbusroman", "liberationserif")
                    | ("couriernew" | "courier" | "liberationmono", "liberationmono")
                    | ("calibri" | "carlito", "carlito")
                    | ("cambria" | "caladea", "caladea")
            );
            if !same && !twin {
                anyhow::bail!("no font with the same letter widths is available");
            }
            let data = std::fs::read(&entry.path)?;
            let e = build_simple(doc, &d, &data, serif)?;
            Ok((e, entry.path.clone()))
        })();
        let (e, _path) = match attempt {
            Ok(v) => v,
            Err(_) => {
                bad.insert(id);
                continue;
            }
        };
        tag += 1;
        let mut t = tag;
        let mut prefix = String::new();
        for _ in 0..6 {
            prefix.push((b'A' + (t % 26) as u8) as char);
            t /= 26;
        }
        let ps = format!("{prefix}+{}", e.ps_name);
        let mut fd = Dictionary::new();
        let mut file = Stream::new(Dictionary::new(), e.program.clone());
        file.dict.set("Length1", Object::Integer(e.program.len() as i64));
        let _ = file.compress();
        let file_id = doc.add_object(Object::Stream(file));
        fd.set("Type", Object::Name(b"FontDescriptor".to_vec()));
        fd.set("FontName", Object::Name(ps.as_bytes().to_vec()));
        fd.set("Flags", Object::Integer(e.flags));
        fd.set("FontBBox", Object::Array(e.bbox.iter().map(|v| Object::Integer(*v)).collect()));
        fd.set("ItalicAngle", Object::Real(e.italic_angle));
        fd.set("Ascent", Object::Integer(e.ascent));
        fd.set("Descent", Object::Integer(e.descent));
        fd.set("CapHeight", Object::Integer(e.cap_height));
        fd.set("StemV", Object::Integer(if e.bold { 120 } else { 80 }));
        fd.set("FontFile2", Object::Reference(file_id));
        let fd_id = doc.add_object(Object::Dictionary(fd));
        let enc = match e.encoding {
            Object::Dictionary(d) => Object::Reference(doc.add_object(Object::Dictionary(d))),
            other => other,
        };
        if let Ok(f) = doc.get_dictionary_mut(id) {
            f.set("Subtype", Object::Name(b"TrueType".to_vec()));
            f.set("BaseFont", Object::Name(ps.as_bytes().to_vec()));
            f.set("FirstChar", Object::Integer(e.first as i64));
            f.set("LastChar", Object::Integer(e.first as i64 + e.widths.len() as i64 - 1));
            f.set("Widths", Object::Array(e.widths.iter().map(|w| Object::Integer(*w)).collect()));
            f.set("FontDescriptor", Object::Reference(fd_id));
            f.set("Encoding", enc);
        }
        let line = if norm(&e.ps_name) == norm(&base) { base.clone() } else { format!("{base} (as {})", e.ps_name) };
        if !r.fonts.contains(&line) {
            r.fonts.push(line);
        }
    }
    bad
}

fn page_box(doc: &Document, page: ObjectId) -> [f64; 4] {
    let get = |key: &[u8]| -> Option<[f64; 4]> {
        let Object::Array(a) = resolve(doc, inherited(doc, page, key)?) else { return None };
        let v: Vec<f64> = a.iter().filter_map(|o| num(resolve(doc, o))).collect();
        (v.len() == 4).then(|| [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
    };
    let media = get(b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
    match get(b"CropBox") {
        Some(c) => {
            let b = [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])];
            if b[2] > b[0] && b[3] > b[1] {
                b
            } else {
                media
            }
        }
        None => media,
    }
}

/// Replace everything a page draws by one picture of it.
fn picture_page(doc: &mut Document, page: ObjectId, img: &Rgba) -> Result<()> {
    let jpeg = encode_jpeg(img, 88)?;
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"XObject".to_vec()));
    d.set("Subtype", Object::Name(b"Image".to_vec()));
    d.set("Width", Object::Integer(img.w as i64));
    d.set("Height", Object::Integer(img.h as i64));
    d.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
    d.set("BitsPerComponent", Object::Integer(8));
    d.set("Filter", Object::Name(b"DCTDecode".to_vec()));
    let im = doc.add_object(Object::Stream(Stream::new(d, jpeg).with_compression(false)));
    let b = page_box(doc, page);
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    let rot = inherited(doc, page, b"Rotate").and_then(|r| num(resolve(doc, r))).unwrap_or(0.0) as i64;
    let m = match rot.rem_euclid(360) {
        90 => [0.0, h, -w, 0.0, b[2], b[1]],
        180 => [-w, 0.0, 0.0, -h, b[2], b[3]],
        270 => [0.0, -h, w, 0.0, b[0], b[3]],
        _ => [w, 0.0, 0.0, h, b[0], b[1]],
    };
    let content = format!("q {} {} {} {} {} {} cm /Im0 Do Q", m[0], m[1], m[2], m[3], m[4], m[5]);
    let cid = doc.add_object(Object::Stream(Stream::new(Dictionary::new(), content.into_bytes())));
    let links: Vec<Object> = annot_refs(doc, page)
        .into_iter()
        .filter(|a| dict_of(doc, a).is_some_and(|d| name(d, b"Subtype") == Some(b"Link")))
        .collect();
    let mut xo = Dictionary::new();
    xo.set("Im0", Object::Reference(im));
    let mut res = Dictionary::new();
    res.set("XObject", Object::Dictionary(xo));
    let p = doc.get_dictionary_mut(page)?;
    p.set("Contents", Object::Reference(cid));
    p.set("Resources", Object::Dictionary(res));
    p.remove(b"Group");
    if links.is_empty() {
        p.remove(b"Annots");
    } else {
        p.set("Annots", Object::Array(links));
    }
    Ok(())
}

fn metadata(doc: &mut Document, cat: ObjectId, o: &PdfaOpts) {
    let info_id = doc.trailer.get(b"Info").ok().and_then(|i| i.as_reference().ok());
    let info = info_id.and_then(|i| doc.get_dictionary(i).ok()).cloned().unwrap_or_default();
    let get = |k: &[u8]| info.get(k).ok().and_then(text_of);
    let clean = |s: &Option<String>| s.as_ref().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let title = clean(&o.title).or_else(|| get(b"Title"));
    let author = clean(&o.author).or_else(|| get(b"Author"));
    let subject = get(b"Subject");
    let keywords = get(b"Keywords");
    let creator = get(b"Creator");
    let now = chrono::Utc::now();
    let now_pdf = now.format("D:%Y%m%d%H%M%SZ").to_string();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let created = get(b"CreationDate").and_then(|d| iso_date(&d).map(|iso| (d, iso)));
    let (created_pdf, created_iso) = created.unwrap_or_else(|| (now_pdf.clone(), now_iso.clone()));

    let mut x = String::from("<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n");
    x.push_str("  <rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\">\n   <pdfaid:part>2</pdfaid:part>\n   <pdfaid:conformance>B</pdfaid:conformance>\n  </rdf:Description>\n");
    x.push_str("  <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n   <dc:format>application/pdf</dc:format>\n");
    if let Some(t) = &title {
        x.push_str(&format!("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>\n", xml(t)));
    }
    if let Some(a) = &author {
        x.push_str(&format!("   <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>\n", xml(a)));
    }
    if let Some(s) = &subject {
        x.push_str(&format!("   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>\n", xml(s)));
    }
    x.push_str("  </rdf:Description>\n  <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n");
    if let Some(c) = &creator {
        x.push_str(&format!("   <xmp:CreatorTool>{}</xmp:CreatorTool>\n", xml(c)));
    }
    x.push_str(&format!("   <xmp:CreateDate>{created_iso}</xmp:CreateDate>\n   <xmp:ModifyDate>{now_iso}</xmp:ModifyDate>\n   <xmp:MetadataDate>{now_iso}</xmp:MetadataDate>\n  </rdf:Description>\n"));
    x.push_str("  <rdf:Description rdf:about=\"\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\">\n   <pdf:Producer>ChillPDF</pdf:Producer>\n");
    if let Some(k) = &keywords {
        x.push_str(&format!("   <pdf:Keywords>{}</pdf:Keywords>\n", xml(k)));
    }
    x.push_str("  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n");
    for _ in 0..20 {
        x.push_str(&" ".repeat(99));
        x.push('\n');
    }
    x.push_str("<?xpacket end=\"w\"?>");
    let mut md = Dictionary::new();
    md.set("Type", Object::Name(b"Metadata".to_vec()));
    md.set("Subtype", Object::Name(b"XML".to_vec()));
    let md_id = doc.add_object(Object::Stream(Stream::new(md, x.into_bytes()).with_compression(false)));

    let mut ni = Dictionary::new();
    let mut put = |k: &str, v: &Option<String>| {
        if let Some(v) = v {
            ni.set(k, pdf_text(v));
        }
    };
    put("Title", &title);
    put("Author", &author);
    put("Subject", &subject);
    put("Keywords", &keywords);
    put("Creator", &creator);
    ni.set("Producer", pdf_text("ChillPDF"));
    ni.set("CreationDate", Object::string_literal(created_pdf));
    ni.set("ModDate", Object::string_literal(now_pdf));
    let ni_id = match info_id {
        Some(i) => {
            doc.objects.insert(i, Object::Dictionary(ni));
            i
        }
        None => doc.add_object(Object::Dictionary(ni)),
    };
    doc.trailer.set("Info", Object::Reference(ni_id));

    let icc = srgb_icc();
    let mut pd = Dictionary::new();
    pd.set("N", Object::Integer(3));
    let mut ps = Stream::new(pd, icc);
    let _ = ps.compress();
    let prof = doc.add_object(Object::Stream(ps));
    let mut oi = Dictionary::new();
    oi.set("Type", Object::Name(b"OutputIntent".to_vec()));
    oi.set("S", Object::Name(b"GTS_PDFA1".to_vec()));
    oi.set("OutputConditionIdentifier", Object::string_literal("sRGB IEC61966-2.1"));
    oi.set("Info", Object::string_literal("sRGB IEC61966-2.1"));
    oi.set("DestOutputProfile", Object::Reference(prof));
    let oi_id = doc.add_object(Object::Dictionary(oi));
    if let Ok(c) = doc.get_dictionary_mut(cat) {
        c.set("Metadata", Object::Reference(md_id));
        c.set("OutputIntents", Object::Array(vec![Object::Reference(oi_id)]));
    }
}

/// Convert a file (already free of encryption). `picture(i)` renders page `i` (0-based).
pub fn convert_bytes(src: &[u8], o: &PdfaOpts, index: &FontIndex, picture: &mut dyn FnMut(usize) -> Result<Rgba>) -> Result<(Vec<u8>, PdfaResult)> {
    let mut doc = Document::load_mem(src).map_err(|e| anyhow!("Unable to parse PDF: {e}"))?;
    let mut r = PdfaResult::default();
    let cat = doc.trailer.get(b"Root").and_then(|c| c.as_reference()).map_err(|_| anyhow!("PDF has no catalog"))?;
    let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    doc.trailer.remove(b"Encrypt");
    strip_actions(&mut doc, &mut r);
    clean_catalog(&mut doc, cat, &mut r);
    clean_objects(&mut doc, &mut r);
    clean_annots(&mut doc, &pages, &mut r);
    let bad = embed_fonts(&mut doc, index, &mut r);
    if o.pictures {
        for (i, pid) in pages.iter().enumerate() {
            let u = scan_page(&doc, *pid);
            let mut why: Vec<String> = Vec::new();
            let mut names: Vec<String> = u.loose_fonts.clone();
            for f in u.fonts.iter().filter(|f| bad.contains(f)) {
                if let Some(n) = doc.get_dictionary(*f).ok().and_then(|d| font_missing(&doc, d)) {
                    names.push(n);
                }
            }
            names.sort();
            names.dedup();
            if !names.is_empty() {
                why.push(format!("{} {} not in the file and no font with the same letter widths is available", if names.len() == 1 { "font" } else { "fonts" }, names.join(", ")) .replacen(" not in", if names.len() == 1 { " is not in" } else { " are not in" }, 1));
            }
            if u.cmyk {
                why.push("CMYK colours without a CMYK colour profile".into());
            }
            if !why.is_empty() {
                let img = picture(i)?;
                picture_page(&mut doc, *pid, &img)?;
                r.picture_pages.push(i + 1);
                r.picture_why.push(format!("Page {}: {}", i + 1, why.join("; ")));
            }
        }
    }
    prune_fields(&mut doc, cat, &pages);
    doc.prune_objects();
    doc.compress();
    metadata(&mut doc, cat, o);
    doc.version = "1.7".into();
    let mut h = Sha256::new();
    h.update(src);
    h.update(chrono::Utc::now().to_rfc3339().as_bytes());
    let id = h.finalize()[..16].to_vec();
    doc.trailer.set("ID", Object::Array(vec![Object::String(id.clone(), StringFormat::Hexadecimal), Object::String(id, StringFormat::Hexadecimal)]));
    let mut out = Vec::with_capacity(src.len());
    doc.save_to(&mut out)?;
    let c = analyze(&Document::load_mem(&out).map_err(|e| anyhow!("Converted file cannot be read back: {e}"))?);
    r.ok = c.ok;
    r.remaining = c.issues;
    Ok((out, r))
}

/// Pages (0-based) with annotations or fields whose appearance is not stored yet.
fn pages_without_appearance(bytes: &[u8]) -> Vec<usize> {
    let Ok(doc) = Document::load_mem(bytes) else { return Vec::new() };
    let mut v = Vec::new();
    for (i, pid) in doc.get_pages().values().enumerate() {
        let need = annot_refs(&doc, *pid).iter().any(|a| {
            dict_of(&doc, a).is_some_and(|d| {
                let hidden = d.get(b"F").ok().and_then(|f| f.as_i64().ok()).unwrap_or(0) & (FLAG_HIDDEN | FLAG_NO_VIEW) != 0;
                !hidden && needs_appearance(&doc, d)
            })
        });
        if need {
            v.push(i);
        }
    }
    v
}

impl Engine {
    /// PDF/A-2b copy of an open document. The open document itself is not changed.
    pub fn pdfa_convert(&mut self, id: u32, o: &PdfaOpts) -> Result<(Vec<u8>, PdfaResult)> {
        let b = self.b;
        let (handle, protected) = {
            let d = self.doc(id)?;
            let tail = &d.bytes()[d.bytes().len().saturating_sub(4096)..];
            (d.handle, d.password.is_some() || tail.windows(8).any(|w| w == b"/Encrypt"))
        };
        let mut bytes = save_to_vec(b, handle, FPDF_REMOVE_SECURITY)?;
        // let PDFium draw appearances that are missing (filled fields, plain comments)
        let bare = pages_without_appearance(&bytes);
        if !bare.is_empty() {
            for p in bare {
                let _ = self.render(id, p as i32, 0.2, None, RenderOpts::default());
            }
            bytes = save_to_vec(b, handle, FPDF_REMOVE_SECURITY)?;
        }
        self.fonts();
        let index = self.font_index.take().unwrap_or_default();
        let scale = (o.dpi.clamp(72.0, 600.0)) / 72.0;
        let res = convert_bytes(&bytes, o, &index, &mut |p| self.render(id, p as i32, scale, None, RenderOpts::default()));
        self.font_index = Some(index);
        let (out, mut r) = res?;
        if protected {
            r.changes.insert(0, "Password protection removed (PDF/A does not allow encryption)".into());
        }
        Ok((out, r))
    }

    /// Check the open document against the main PDF/A-2b rules.
    pub fn pdfa_check(&mut self, id: u32) -> Result<PdfaCheck> {
        let b = self.b;
        let d = self.doc(id)?;
        if !d.modified && !d.bytes().is_empty() {
            let pw = d.password.clone();
            return check(d.bytes(), pw.as_deref());
        }
        let bytes = save_to_vec(b, d.handle, FPDF_NO_INCREMENTAL)?;
        check(&bytes, None)
    }
}
