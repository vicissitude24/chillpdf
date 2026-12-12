//! Font embedding for PDF/A: turns a simple font that is only named in the file
//! (Helvetica, Arial, Times …) into an embedded TrueType subset taken from a
//! metric-compatible or identical font file.
//! Author: Jorge Maravilla

use anyhow::{anyhow, bail, Result};
use lopdf::{Dictionary, Document, Object};
use std::collections::BTreeSet;

const ASCII: [&str; 95] = [
    "space", "exclam", "quotedbl", "numbersign", "dollar", "percent", "ampersand", "quotesingle", "parenleft", "parenright", "asterisk", "plus",
    "comma", "hyphen", "period", "slash", "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "colon", "semicolon",
    "less", "equal", "greater", "question", "at", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z", "bracketleft", "backslash", "bracketright", "asciicircum", "underscore", "grave", "a", "b", "c", "d", "e",
    "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "braceleft", "bar", "braceright",
    "asciitilde",
];

/// U+00A1 … U+00FF
const LATIN1: [&str; 95] = [
    "exclamdown", "cent", "sterling", "currency", "yen", "brokenbar", "section", "dieresis", "copyright", "ordfeminine", "guillemotleft",
    "logicalnot", "sfthyphen", "registered", "macron", "degree", "plusminus", "twosuperior", "threesuperior", "acute", "mu", "paragraph",
    "periodcentered", "cedilla", "onesuperior", "ordmasculine", "guillemotright", "onequarter", "onehalf", "threequarters", "questiondown",
    "Agrave", "Aacute", "Acircumflex", "Atilde", "Adieresis", "Aring", "AE", "Ccedilla", "Egrave", "Eacute", "Ecircumflex", "Edieresis",
    "Igrave", "Iacute", "Icircumflex", "Idieresis", "Eth", "Ntilde", "Ograve", "Oacute", "Ocircumflex", "Otilde", "Odieresis", "multiply",
    "Oslash", "Ugrave", "Uacute", "Ucircumflex", "Udieresis", "Yacute", "Thorn", "germandbls", "agrave", "aacute", "acircumflex", "atilde",
    "adieresis", "aring", "ae", "ccedilla", "egrave", "eacute", "ecircumflex", "edieresis", "igrave", "iacute", "icircumflex", "idieresis",
    "eth", "ntilde", "ograve", "oacute", "ocircumflex", "otilde", "odieresis", "divide", "oslash", "ugrave", "uacute", "ucircumflex",
    "udieresis", "yacute", "thorn", "ydieresis",
];

const EXTRA: [(&str, u32); 96] = [
    ("Euro", 0x20AC), ("quotesinglbase", 0x201A), ("florin", 0x0192), ("quotedblbase", 0x201E), ("ellipsis", 0x2026), ("dagger", 0x2020),
    ("daggerdbl", 0x2021), ("circumflex", 0x02C6), ("perthousand", 0x2030), ("Scaron", 0x0160), ("guilsinglleft", 0x2039), ("OE", 0x0152),
    ("Zcaron", 0x017D), ("quoteleft", 0x2018), ("quoteright", 0x2019), ("quotedblleft", 0x201C), ("quotedblright", 0x201D), ("bullet", 0x2022),
    ("endash", 0x2013), ("emdash", 0x2014), ("tilde", 0x02DC), ("trademark", 0x2122), ("scaron", 0x0161), ("guilsinglright", 0x203A),
    ("oe", 0x0153), ("zcaron", 0x017E), ("Ydieresis", 0x0178), ("fraction", 0x2044), ("fi", 0xFB01), ("fl", 0xFB02), ("dotlessi", 0x0131),
    ("Lslash", 0x0141), ("lslash", 0x0142), ("breve", 0x02D8), ("dotaccent", 0x02D9), ("ring", 0x02DA), ("hungarumlaut", 0x02DD),
    ("ogonek", 0x02DB), ("caron", 0x02C7), ("minus", 0x2212), ("nbspace", 0x00A0), ("Abreve", 0x0102), ("abreve", 0x0103), ("Aogonek", 0x0104),
    ("aogonek", 0x0105), ("Cacute", 0x0106), ("cacute", 0x0107), ("Ccaron", 0x010C), ("ccaron", 0x010D), ("Dcaron", 0x010E), ("dcaron", 0x010F),
    ("Dcroat", 0x0110), ("dcroat", 0x0111), ("Ecaron", 0x011A), ("ecaron", 0x011B), ("Eogonek", 0x0118), ("eogonek", 0x0119), ("Gbreve", 0x011E),
    ("gbreve", 0x011F), ("Idotaccent", 0x0130), ("Lacute", 0x0139), ("lacute", 0x013A), ("Lcaron", 0x013D), ("lcaron", 0x013E), ("Nacute", 0x0143),
    ("nacute", 0x0144), ("Ncaron", 0x0147), ("ncaron", 0x0148), ("Ohungarumlaut", 0x0150), ("ohungarumlaut", 0x0151), ("Racute", 0x0154),
    ("racute", 0x0155), ("Rcaron", 0x0158), ("rcaron", 0x0159), ("Sacute", 0x015A), ("sacute", 0x015B), ("Scedilla", 0x015E), ("scedilla", 0x015F),
    ("Tcaron", 0x0164), ("tcaron", 0x0165), ("Uring", 0x016E), ("uring", 0x016F), ("Uhungarumlaut", 0x0170), ("uhungarumlaut", 0x0171),
    ("Zacute", 0x0179), ("zacute", 0x017A), ("Zdotaccent", 0x017B), ("zdotaccent", 0x017C), ("notequal", 0x2260), ("infinity", 0x221E),
    ("lessequal", 0x2264), ("greaterequal", 0x2265), ("partialdiff", 0x2202), ("summation", 0x2211), ("pi", 0x03C0), ("approxequal", 0x2248),
];

fn name_to_char(name: &str) -> Option<char> {
    if let Some(i) = ASCII.iter().position(|n| *n == name) {
        return char::from_u32(0x20 + i as u32);
    }
    if let Some(i) = LATIN1.iter().position(|n| *n == name) {
        return char::from_u32(0xA1 + i as u32);
    }
    if let Some((_, u)) = EXTRA.iter().find(|(n, _)| *n == name) {
        return char::from_u32(*u);
    }
    match name {
        "space" | "nbspace" => Some(' '),
        "hyphenminus" => Some('-'),
        "mu1" => Some('\u{B5}'),
        _ => None,
    }
}

fn char_to_name(c: char) -> Option<&'static str> {
    let u = c as u32;
    if (0x20..=0x7E).contains(&u) {
        return Some(ASCII[(u - 0x20) as usize]);
    }
    if (0xA1..=0xFF).contains(&u) {
        return Some(LATIN1[(u - 0xA1) as usize]);
    }
    EXTRA.iter().find(|(_, v)| *v == u).map(|(n, _)| *n)
}

type Table = [Option<char>; 256];

fn ascii_table() -> Table {
    let mut t: Table = [None; 256];
    for c in 0x20u32..=0x7E {
        t[c as usize] = char::from_u32(c);
    }
    t
}

fn win_ansi() -> Table {
    let mut t = ascii_table();
    const HI: [u32; 32] = [
        0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019, 0x201C,
        0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
    ];
    for (i, u) in HI.iter().enumerate() {
        if *u != 0 {
            t[0x80 + i] = char::from_u32(*u);
        }
    }
    for c in 0xA0u32..=0xFF {
        t[c as usize] = char::from_u32(c);
    }
    // ISO 32000-1 table D.2: unused codes show the bullet, 240 is a space, 255 a hyphen
    for c in [0x7F, 0x81, 0x8D, 0x8F, 0x90, 0x9D] {
        t[c] = Some('\u{2022}');
    }
    t[0xA0] = Some(' ');
    t[0xAD] = Some('-');
    t
}

fn mac_roman() -> Table {
    let mut t = ascii_table();
    const HI: [u32; 128] = [
        0xC4, 0xC5, 0xC7, 0xC9, 0xD1, 0xD6, 0xDC, 0xE1, 0xE0, 0xE2, 0xE4, 0xE3, 0xE5, 0xE7, 0xE9, 0xE8, 0xEA, 0xEB, 0xED, 0xEC, 0xEE, 0xEF, 0xF1,
        0xF3, 0xF2, 0xF4, 0xF6, 0xF5, 0xFA, 0xF9, 0xFB, 0xFC, 0x2020, 0xB0, 0xA2, 0xA3, 0xA7, 0x2022, 0xB6, 0xDF, 0xAE, 0xA9, 0x2122, 0xB4, 0xA8,
        0, 0xC6, 0xD8, 0, 0xB1, 0, 0, 0xA5, 0xB5, 0, 0, 0, 0, 0, 0xAA, 0xBA, 0, 0xE6, 0xF8, 0xBF, 0xA1, 0xAC, 0, 0x0192, 0, 0, 0xAB, 0xBB, 0x2026,
        0x20, 0xC0, 0xC3, 0xD5, 0x0152, 0x0153, 0x2013, 0x2014, 0x201C, 0x201D, 0x2018, 0x2019, 0xF7, 0, 0xFF, 0x0178, 0x2044, 0xA4, 0x2039, 0x203A,
        0xFB01, 0xFB02, 0x2021, 0xB7, 0x201A, 0x201E, 0x2030, 0xC2, 0xCA, 0xC1, 0xCB, 0xC8, 0xCD, 0xCE, 0xCF, 0xCC, 0xD3, 0xD4, 0, 0xD2, 0xDA, 0xDB,
        0xD9, 0x0131, 0x02C6, 0x02DC, 0xAF, 0x02D8, 0x02D9, 0x02DA, 0xB8, 0x02DD, 0x02DB, 0x02C7,
    ];
    for (i, u) in HI.iter().enumerate() {
        if *u != 0 {
            t[0x80 + i] = char::from_u32(*u);
        }
    }
    t
}

fn standard() -> Table {
    let mut t = ascii_table();
    t[0x27] = Some('\u{2019}');
    t[0x60] = Some('\u{2018}');
    const HI: [(u8, u32); 55] = [
        (0xA1, 0xA1), (0xA2, 0xA2), (0xA3, 0xA3), (0xA4, 0x2044), (0xA5, 0xA5), (0xA6, 0x0192), (0xA7, 0xA7), (0xA8, 0xA4), (0xA9, 0x27),
        (0xAA, 0x201C), (0xAB, 0xAB), (0xAC, 0x2039), (0xAD, 0x203A), (0xAE, 0xFB01), (0xAF, 0xFB02), (0xB1, 0x2013), (0xB2, 0x2020), (0xB3, 0x2021),
        (0xB4, 0xB7), (0xB6, 0xB6), (0xB7, 0x2022), (0xB8, 0x201A), (0xB9, 0x201E), (0xBA, 0x201D), (0xBB, 0xBB), (0xBC, 0x2026), (0xBD, 0x2030),
        (0xBF, 0xBF), (0xC1, 0x60), (0xC2, 0xB4), (0xC3, 0x02C6), (0xC4, 0x02DC), (0xC5, 0xAF), (0xC6, 0x02D8), (0xC7, 0x02D9), (0xC8, 0xA8),
        (0xCA, 0x02DA), (0xCB, 0xB8), (0xCD, 0x02DD), (0xCE, 0x02DB), (0xCF, 0x02C7), (0xD0, 0x2014), (0xE1, 0xC6), (0xE3, 0xAA), (0xE8, 0x0141),
        (0xE9, 0xD8), (0xEA, 0x0152), (0xEB, 0xBA), (0xF1, 0xE6), (0xF5, 0x0131), (0xF8, 0x0142), (0xF9, 0xF8), (0xFA, 0x0153), (0xFB, 0xDF),
        (0xB5, 0xB5),
    ];
    for (c, u) in HI {
        if c != 0xB5 {
            t[c as usize] = char::from_u32(u);
        }
    }
    t
}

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

/// What each of the 256 codes of a simple font stands for.
fn code_map(doc: &Document, font: &Dictionary) -> Result<(Table, bool)> {
    let true_type = font.get(b"Subtype").ok().and_then(|s| s.as_name().ok()) == Some(b"TrueType".as_slice());
    let by_name = |n: &[u8]| -> Result<(Table, bool)> {
        Ok(match n {
            b"WinAnsiEncoding" => (win_ansi(), false),
            b"MacRomanEncoding" => (mac_roman(), true),
            b"StandardEncoding" => (standard(), false),
            other => bail!("encoding {} is not supported", String::from_utf8_lossy(other)),
        })
    };
    let default = || if true_type { (win_ansi(), false) } else { (standard(), false) };
    let Ok(enc) = font.get(b"Encoding") else { return Ok(default()) };
    match resolve(doc, enc) {
        Object::Name(n) => by_name(n),
        Object::Dictionary(d) => {
            let (mut t, mac) = match d.get(b"BaseEncoding").ok().and_then(|b| b.as_name().ok()) {
                Some(n) => by_name(n)?,
                None => default(),
            };
            if let Ok(Object::Array(diff)) = d.get(b"Differences").map(|o| resolve(doc, o)) {
                let mut code = 0usize;
                for it in diff {
                    match it {
                        Object::Integer(i) => code = (*i).clamp(0, 255) as usize,
                        Object::Name(n) => {
                            let name = String::from_utf8_lossy(n);
                            if name != ".notdef" {
                                let ch = name_to_char(&name)
                                    .or_else(|| name.strip_prefix("uni").filter(|h| h.len() == 4).and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32))
                                    .ok_or_else(|| anyhow!("glyph name {name} is not known"))?;
                                if code < 256 {
                                    t[code] = Some(ch);
                                }
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
            }
            Ok((t, mac))
        }
        _ => Ok(default()),
    }
}

/// Encoding entry PDF/A accepts for a non-symbolic TrueType font: WinAnsi or MacRoman,
/// plus differences that all carry Adobe Glyph List names.
fn encoding_object(map: &Table, mac: bool) -> Result<Object> {
    let base = if mac { mac_roman() } else { win_ansi() };
    let base_name = if mac { "MacRomanEncoding" } else { "WinAnsiEncoding" };
    let mut diff: Vec<Object> = Vec::new();
    let mut prev: i64 = -2;
    for code in 0..256usize {
        let (Some(want), have) = (map[code], base[code]) else { continue };
        if Some(want) == have {
            continue;
        }
        let name = char_to_name(want).ok_or_else(|| anyhow!("no standard glyph name for U+{:04X}", want as u32))?;
        if code as i64 != prev + 1 {
            diff.push(Object::Integer(code as i64));
        }
        diff.push(Object::Name(name.as_bytes().to_vec()));
        prev = code as i64;
    }
    if diff.is_empty() {
        return Ok(Object::Name(base_name.as_bytes().to_vec()));
    }
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"Encoding".to_vec()));
    d.set("BaseEncoding", Object::Name(base_name.as_bytes().to_vec()));
    d.set("Differences", Object::Array(diff));
    Ok(Object::Dictionary(d))
}

pub(crate) struct Embedded {
    pub program: Vec<u8>,
    pub ps_name: String,
    pub first: u8,
    pub widths: Vec<i64>,
    pub encoding: Object,
    pub bbox: [i64; 4],
    pub ascent: i64,
    pub descent: i64,
    pub cap_height: i64,
    pub italic_angle: f32,
    pub flags: i64,
    pub bold: bool,
}

/// Build the embedded replacement for the simple font `font` from the TrueType file `data`.
pub(crate) fn build_simple(doc: &Document, font: &Dictionary, data: &[u8], serif: bool) -> Result<Embedded> {
    let (map, mac) = code_map(doc, font)?;
    let face = ttf_parser::Face::parse(data, 0).map_err(|e| anyhow!("font file: {e}"))?;
    if face.raw_face().table(ttf_parser::Tag::from_bytes(b"glyf")).is_none() {
        bail!("font file has no TrueType outlines");
    }
    if !has_unicode_cmap(&face) {
        bail!("font file has no Unicode character map");
    }
    let upem = face.units_per_em() as f64;
    let scale = |v: f64| (v * 1000.0 / upem).round() as i64;
    let mut keep: BTreeSet<u16> = BTreeSet::new();
    keep.insert(0);
    let codes: Vec<usize> = (0..256).filter(|c| map[*c].is_some()).collect();
    let (Some(&first), Some(&last)) = (codes.first(), codes.last()) else { bail!("font has an empty encoding") };
    let mut widths = vec![0i64; last - first + 1];
    for code in codes {
        let ch = map[code].unwrap();
        if let Some(g) = face.glyph_index(ch) {
            keep.insert(g.0);
            widths[code - first] = scale(face.glyph_hor_advance(g).unwrap_or(0) as f64);
        }
    }
    let program = subset_ttf(data, &keep).ok_or_else(|| anyhow!("font file could not be subset"))?;
    let mut ps = String::new();
    for n in face.names() {
        if n.name_id == 6 {
            if let Some(s) = n.to_string() {
                ps = s;
                break;
            }
        }
    }
    let ps: String = ps.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let bb = face.global_bounding_box();
    let mut flags = 32;
    if face.is_monospaced() {
        flags |= 1;
    }
    if serif {
        flags |= 2;
    }
    if face.is_italic() {
        flags |= 64;
    }
    Ok(Embedded {
        program,
        ps_name: if ps.is_empty() { "Embedded".into() } else { ps },
        first: first as u8,
        widths,
        encoding: encoding_object(&map, mac)?,
        bbox: [scale(bb.x_min as f64), scale(bb.y_min as f64), scale(bb.x_max as f64), scale(bb.y_max as f64)],
        ascent: scale(face.ascender() as f64),
        descent: scale(face.descender() as f64),
        cap_height: scale(face.capital_height().unwrap_or(face.ascender()) as f64),
        italic_angle: face.italic_angle(),
        flags,
        bold: face.is_bold(),
    })
}

fn has_unicode_cmap(face: &ttf_parser::Face) -> bool {
    let Some(cmap) = face.raw_face().table(ttf_parser::Tag::from_bytes(b"cmap")) else { return false };
    if cmap.len() < 4 {
        return false;
    }
    let n = u16::from_be_bytes([cmap[2], cmap[3]]) as usize;
    (0..n).any(|i| {
        let o = 4 + i * 8;
        cmap.len() >= o + 4 && u16::from_be_bytes([cmap[o], cmap[o + 1]]) == 3 && u16::from_be_bytes([cmap[o + 2], cmap[o + 3]]) == 1
    })
}

fn be16(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn checksum(d: &[u8]) -> u32 {
    let mut sum = 0u32;
    for ch in d.chunks(4) {
        let mut w = [0u8; 4];
        w[..ch.len()].copy_from_slice(ch);
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    sum
}

/// TrueType subset that keeps glyph numbers: glyphs that are not needed lose their
/// outlines, tables a PDF viewer never reads are dropped.
pub(crate) fn subset_ttf(data: &[u8], keep: &BTreeSet<u16>) -> Option<Vec<u8>> {
    let version = be32(data, 0)?;
    if version != 0x0001_0000 && version != 0x7472_7565 {
        return None;
    }
    let count = be16(data, 4)? as usize;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let table = |tag: &[u8; 4]| -> Option<&[u8]> {
        for i in 0..count {
            let o = 12 + i * 16;
            if data.get(o..o + 4)? == tag {
                let off = be32(data, o + 8)? as usize;
                let len = be32(data, o + 12)? as usize;
                return data.get(off..off.checked_add(len)?);
            }
        }
        None
    };
    let head = table(b"head")?;
    let maxp = table(b"maxp")?;
    let loca = table(b"loca")?;
    let glyf = table(b"glyf")?;
    let n = be16(maxp, 4)? as usize;
    let long = be16(head, 50)? == 1;
    let range = |g: usize| -> Option<(usize, usize)> {
        let (a, b) = if long { (be32(loca, g * 4)? as usize, be32(loca, g * 4 + 4)? as usize) } else { (be16(loca, g * 2)? as usize * 2, be16(loca, g * 2 + 2)? as usize * 2) };
        (a <= b && b <= glyf.len()).then_some((a, b))
    };
    // glyphs used as parts of kept composite glyphs
    let mut all: BTreeSet<u16> = keep.iter().copied().filter(|g| (*g as usize) < n).collect();
    let mut todo: Vec<u16> = all.iter().copied().collect();
    while let Some(g) = todo.pop() {
        let (a, b) = range(g as usize)?;
        let gd = &glyf[a..b];
        if gd.len() < 10 || (be16(gd, 0)? as i16) >= 0 {
            continue;
        }
        let mut p = 10;
        loop {
            let flags = be16(gd, p)?;
            let part = be16(gd, p + 2)?;
            if (part as usize) < n && all.insert(part) {
                todo.push(part);
            }
            p += 4 + if flags & 1 != 0 { 4 } else { 2 };
            if flags & 8 != 0 {
                p += 2;
            } else if flags & 0x40 != 0 {
                p += 4;
            } else if flags & 0x80 != 0 {
                p += 8;
            }
            if flags & 0x20 == 0 {
                break;
            }
        }
    }
    let mut new_glyf: Vec<u8> = Vec::new();
    let mut new_loca: Vec<u8> = Vec::with_capacity((n + 1) * 4);
    for g in 0..n {
        new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
        if all.contains(&(g as u16)) {
            let (a, b) = range(g)?;
            new_glyf.extend_from_slice(&glyf[a..b]);
            while new_glyf.len() % 4 != 0 {
                new_glyf.push(0);
            }
        }
    }
    new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
    let mut new_head = head.to_vec();
    new_head[8..12].copy_from_slice(&[0; 4]);
    new_head[50..52].copy_from_slice(&1u16.to_be_bytes());
    for tag in [b"OS/2", b"cmap", b"cvt ", b"fpgm", b"hhea", b"hmtx", b"maxp", b"name", b"prep"] {
        if let Some(t) = table(tag) {
            tables.push((*tag, t.to_vec()));
        }
    }
    if let Some(post) = table(b"post") {
        if post.len() >= 32 {
            let mut p = post[..32].to_vec();
            p[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
            tables.push((*b"post", p));
        }
    }
    tables.push((*b"head", new_head));
    tables.push((*b"loca", new_loca));
    tables.push((*b"glyf", new_glyf));
    tables.sort_by(|a, b| a.0.cmp(&b.0));
    let nt = tables.len() as u16;
    let mut pow = 1u16;
    let mut sel = 0u16;
    while pow * 2 <= nt {
        pow *= 2;
        sel += 1;
    }
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&nt.to_be_bytes());
    out.extend_from_slice(&(pow * 16).to_be_bytes());
    out.extend_from_slice(&sel.to_be_bytes());
    out.extend_from_slice(&(nt * 16 - pow * 16).to_be_bytes());
    let mut offset = 12 + tables.len() * 16;
    let mut head_at = 0;
    for (tag, t) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum(t).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(t.len() as u32).to_be_bytes());
        if tag == b"head" {
            head_at = offset;
        }
        offset += (t.len() + 3) & !3;
    }
    for (_, t) in &tables {
        out.extend_from_slice(t);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    let adjust = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
    out[head_at + 8..head_at + 12].copy_from_slice(&adjust.to_be_bytes());
    Some(out)
}
