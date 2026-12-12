//! Font discovery and matching for faithful (1:1) text editing.
//! When an embedded subset font lacks glyphs for edited text, we look for the same
//! family installed on the system, then fall back to metric-compatible open fonts
//! (Liberation = Arial/Times/Courier, Carlito = Calibri, Caladea = Cambria).
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FontEntry {
    pub path: String,
    pub family: String,
    pub sub: String,
    pub ps: String,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub bundled: bool,
}

#[derive(Default)]
pub struct FontIndex {
    pub entries: Vec<FontEntry>,
}

pub fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// "ABCDEF+Calibri-BoldItalic" -> ("calibri", bold, italic)
pub fn parse_base_font(name: &str) -> (String, bool, bool) {
    let mut n = name;
    if n.len() > 7 && n.as_bytes()[6] == b'+' && n[..6].chars().all(|c| c.is_ascii_uppercase()) {
        n = &n[7..];
    }
    let lower = n.to_lowercase();
    let bold = ["bold", "black", "heavy", "semibold", "demibold", "extrabold"].iter().any(|k| lower.contains(k));
    let italic = lower.contains("italic") || lower.contains("oblique");
    let family = n.split(|c| c == '-' || c == ',').next().unwrap_or(n);
    let mut f = norm(family);
    for suffix in ["psmt", "mt", "ps"] {
        if f.len() > suffix.len() + 2 && f.ends_with(suffix) {
            f.truncate(f.len() - suffix.len());
            break;
        }
    }
    for kw in ["bolditalic", "bold", "italic", "regular"] {
        if f.len() > kw.len() + 2 && f.ends_with(kw) {
            f.truncate(f.len() - kw.len());
        }
    }
    (f, bold, italic)
}

fn system_font_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        v.push(PathBuf::from(windir).join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            v.push(PathBuf::from(local).join("Microsoft\\Windows\\Fonts"));
        }
    }
    #[cfg(target_os = "android")]
    {
        v.push(PathBuf::from("/system/fonts"));
        v.push(PathBuf::from("/product/fonts"));
    }
    #[cfg(target_os = "macos")]
    {
        v.push(PathBuf::from("/Library/Fonts"));
        v.push(PathBuf::from("/System/Library/Fonts"));
    }
    #[cfg(all(unix, not(target_os = "android"), not(target_os = "macos")))]
    {
        v.push(PathBuf::from("/usr/share/fonts"));
        v.push(PathBuf::from("/usr/local/share/fonts"));
    }
    v
}

fn scan_dir(dir: &Path, bundled: bool, out: &mut Vec<FontEntry>, depth: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            if depth < 4 {
                scan_dir(&p, bundled, out, depth + 1);
            }
            continue;
        }
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        if ext != "ttf" && ext != "otf" {
            continue;
        }
        let Ok(data) = std::fs::read(&p) else { continue };
        let Ok(face) = ttf_parser::Face::parse(&data, 0) else { continue };
        let name = |ids: &[u16]| -> String {
            for id in ids {
                for n in face.names() {
                    if n.name_id == *id && n.is_unicode() {
                        if let Some(s) = n.to_string() {
                            return s;
                        }
                    }
                }
            }
            String::new()
        };
        let family = name(&[16, 1]);
        let sub = name(&[17, 2]);
        let ps = name(&[6]);
        let subl = sub.to_lowercase();
        out.push(FontEntry {
            path: p.to_string_lossy().into_owned(),
            family: norm(&family),
            sub: subl.clone(),
            ps: norm(&ps),
            bold: face.is_bold() || subl.contains("bold") || face.weight().to_number() >= 600,
            italic: face.is_italic() || subl.contains("italic") || subl.contains("oblique"),
            mono: face.is_monospaced(),
            bundled,
        });
    }
}

impl FontIndex {
    pub fn build(resources_dir: &Path, cache: &Path) -> FontIndex {
        if let Ok(s) = std::fs::read_to_string(cache) {
            if let Ok(entries) = serde_json::from_str::<Vec<FontEntry>>(&s) {
                if !entries.is_empty() && entries.iter().all(|e| Path::new(&e.path).exists()) {
                    return FontIndex { entries };
                }
            }
        }
        let mut entries = Vec::new();
        scan_dir(&resources_dir.join("fonts"), true, &mut entries, 0);
        for d in system_font_dirs() {
            scan_dir(&d, false, &mut entries, 0);
        }
        if let Ok(s) = serde_json::to_string(&entries) {
            let _ = std::fs::write(cache, s);
        }
        FontIndex { entries }
    }

    pub(crate) fn pick(&self, family: &str, bold: bool, italic: bool) -> Option<&FontEntry> {
        let cands: Vec<&FontEntry> = self.entries.iter().filter(|e| e.family == family).collect();
        if cands.is_empty() {
            return None;
        }
        cands
            .iter()
            .min_by_key(|e| (e.bold != bold) as u8 * 2 + (e.italic != italic) as u8 + (!e.bundled) as u8 * 0)
            .copied()
    }

    /// Best substitute for a PDF font. `serif`/`mono` come from the PDF font descriptor flags.
    pub fn find(&self, base_name: &str, bold: bool, italic: bool, serif: bool, mono: bool) -> Option<&FontEntry> {
        let (fam, b2, i2) = parse_base_font(base_name);
        let bold = bold || b2;
        let italic = italic || i2;
        let full = norm(base_name.split('+').last().unwrap_or(base_name));
        // 1) exact PostScript name (e.g. "Calibri-Bold")
        if let Some(e) = self.entries.iter().find(|e| !e.ps.is_empty() && e.ps == full) {
            return Some(e);
        }
        // 2) same family, closest style
        if let Some(e) = self.pick(&fam, bold, italic) {
            return Some(e);
        }
        // 3) metric-compatible open alternatives
        let alias = match fam.as_str() {
            "arial" | "helvetica" | "arialmt" | "helveticaneue" | "liberationsans" | "nimbussans" => "liberationsans",
            "timesnewroman" | "times" | "timesroman" | "liberationserif" | "nimbusroman" | "georgia" => "liberationserif",
            "couriernew" | "courier" | "liberationmono" | "consolas" => "liberationmono",
            "calibri" | "carlito" | "segoeui" | "aptos" => "carlito",
            "cambria" | "caladea" => "caladea",
            "montserrat" => "montserrat",
            _ if mono => "liberationmono",
            _ if serif => "liberationserif",
            _ => "liberationsans",
        };
        self.pick(alias, bold, italic).or_else(|| self.pick("liberationsans", bold, italic))
    }

    /// Fonts offered in the "Add text" font picker.
    pub fn families(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for e in &self.entries {
            let fam = e.family.clone();
            if !v.contains(&fam) {
                v.push(fam);
            }
        }
        v.sort();
        v
    }
}

impl Engine {
    pub fn fonts(&mut self) -> &FontIndex {
        if self.font_index.is_none() {
            let cache = self.data_dir.join("font-index.json");
            self.font_index = Some(FontIndex::build(&self.resources_dir, &cache));
        }
        self.font_index.as_ref().unwrap()
    }

    /// Load (and cache per document) a TrueType font file into a PDFium document.
    pub fn load_font_file(&mut self, doc: u32, path: &str) -> Result<FPDF_FONT> {
        if let Some(f) = self.doc(doc)?.fonts.get(path) {
            return Ok(*f);
        }
        let data = std::fs::read(path).map_err(|e| anyhow!("Font {path}: {e}"))?;
        let h = self.doc(doc)?.handle;
        let f = unsafe { self.b.FPDFText_LoadFont(h, data.as_ptr(), data.len() as _, FONT_TRUETYPE, 1) };
        if f.is_null() {
            return Err(anyhow!("PDFium could not load font {path}"));
        }
        self.doc(doc)?.fonts.insert(path.to_string(), f);
        Ok(f)
    }

    /// Font for newly added text by family name (bundled Montserrat by default).
    pub fn font_for_family(&mut self, doc: u32, family: &str, bold: bool, italic: bool) -> Result<FPDF_FONT> {
        let fam = norm(family);
        let path = {
            let idx = self.fonts();
            idx.pick(&fam, bold, italic)
                .or_else(|| idx.pick("montserrat", bold, italic))
                .or_else(|| idx.pick("liberationsans", bold, italic))
                .map(|e| e.path.clone())
                .ok_or_else(|| anyhow!("No usable fonts found (bundled fonts missing?)"))?
        };
        self.load_font_file(doc, &path)
    }

    /// Text advance width in font units/1000 * size, measured with the font file.
    pub fn measure(&mut self, path: &str, text: &str, size: f64) -> f64 {
        let Ok(data) = std::fs::read(path) else { return text.chars().count() as f64 * size * 0.5 };
        let Ok(face) = ttf_parser::Face::parse(&data, 0) else { return text.chars().count() as f64 * size * 0.5 };
        let upem = face.units_per_em() as f64;
        text.chars()
            .map(|c| face.glyph_index(c).and_then(|g| face.glyph_hor_advance(g)).unwrap_or((upem * 0.5) as u16) as f64)
            .sum::<f64>()
            / upem
            * size
    }
}
