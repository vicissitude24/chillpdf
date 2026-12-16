//! OCR: turn recognised words into an invisible, searchable/selectable text layer.
//! Recognition itself is platform-native (Windows.Media.Ocr on Windows, ML Kit on
//! Android, Tesseract CLI on Linux) and plugged in via `OcrEngine`.
//! Author: Jorge Maravilla

use crate::engine::{Engine, RenderOpts, Rgba};
use crate::ffi::VRect;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct OcrWord {
    pub text: String,
    /// box in pixels of the image that was recognised
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub trait OcrEngine {
    fn recognize(&self, img: &Rgba, lang: &str) -> Result<Vec<OcrWord>>;
}

pub const OCR_SCALE: f64 = 300.0 / 72.0;

impl Engine {
    /// Add OCR words (pixel boxes at `scale` px/pt) as invisible text on `page`.
    pub fn apply_ocr_words(&mut self, doc: u32, page: i32, words: &[OcrWord], scale: f64) -> Result<usize> {
        let path = self.font_path("Liberation Sans", false, false)?;
        // A fresh recognition replaces the hidden text layer of an earlier one — two layers
        // would double every search hit and every copied word.
        if words.iter().any(|w| !w.text.trim().is_empty()) {
            let pg = self.page(doc, page)?;
            let b = self.b;
            let stale: Vec<_> = unsafe {
                (0..b.FPDFPage_CountObjects(pg))
                    .map(|i| b.FPDFPage_GetObject(pg, i))
                    .filter(|&o| !o.is_null() && b.FPDFPageObj_GetType(o) == 1 && b.FPDFTextObj_GetTextRenderMode(o) == crate::ffi::TEXT_RENDER_INVISIBLE)
                    .collect()
            };
            for o in stale {
                unsafe {
                    b.FPDFPage_RemoveObject(pg, o);
                    b.FPDFPageObj_Destroy(o);
                }
            }
        }
        let mut n = 0;
        for w in words {
            let t = w.text.trim();
            if t.is_empty() || w.w <= 0.0 || w.h <= 0.0 {
                continue;
            }
            let r = VRect { x: w.x / scale, y: w.y / scale, w: w.w / scale, h: w.h / scale };
            self.add_invisible_text(doc, page, r, t, &path)?;
            n += 1;
        }
        if n > 0 {
            self.commit_page(doc, page)?;
        }
        Ok(n)
    }

    /// Does the page already have real text? (skip OCR on born-digital pages)
    pub fn page_has_text(&mut self, doc: u32, page: i32) -> Result<bool> {
        let t = crate::text::page_text(self, doc, page)?;
        Ok(t.chars().filter(|c| c.is_alphanumeric()).count() > 20)
    }

    pub fn ocr_pages(&mut self, doc: u32, pages: &[i32], engine: &dyn OcrEngine, lang: &str, skip_text_pages: bool) -> Result<usize> {
        self.checkpoint(doc)?;
        let mut total = 0;
        for &p in pages {
            if skip_text_pages && self.page_has_text(doc, p)? {
                continue;
            }
            let img = self.render(doc, p, OCR_SCALE, None, RenderOpts { annotations: false, forms: false, grayscale: false, print: true, layers: false })?;
            let words = engine.recognize(&img, lang)?;
            total += self.apply_ocr_words(doc, p, &words, OCR_SCALE)?;
        }
        Ok(total)
    }
}

/// Tesseract command-line engine (Linux/desktop fallback).
pub struct TesseractCli;

impl OcrEngine for TesseractCli {
    fn recognize(&self, img: &Rgba, lang: &str) -> Result<Vec<OcrWord>> {
        let dir = std::env::temp_dir().join(format!("chillpdf-ocr-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let png = dir.join("page.png");
        std::fs::write(&png, crate::engine::encode_png(img)?)?;
        let out = std::process::Command::new("tesseract").arg(&png).arg("stdout").arg("-l").arg(if lang.is_empty() { "eng" } else { lang }).arg("tsv").output();
        let _ = std::fs::remove_dir_all(&dir);
        let out = match out {
            Ok(o) => o,
            Err(_) => bail!("Tesseract is not installed"),
        };
        let tsv = String::from_utf8_lossy(&out.stdout);
        let mut words = Vec::new();
        for line in tsv.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            if c.len() >= 12 && c[0] == "5" {
                let conf: f64 = c[10].parse().unwrap_or(-1.0);
                if conf < 30.0 {
                    continue;
                }
                let n = |i: usize| c[i].parse::<f64>().unwrap_or(0.0);
                words.push(OcrWord { text: c[11].to_string(), x: n(6), y: n(7), w: n(8), h: n(9) });
            }
        }
        Ok(words)
    }
}
