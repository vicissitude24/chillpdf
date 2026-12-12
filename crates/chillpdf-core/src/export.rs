//! Save pipeline: live document + overlay items -> final PDF bytes.
//!  1. PDFium save of the live document (incremental when it already has signatures,
//!     decrypted when it was opened with a password)
//!  2. flatten "content" items (added text, images, signatures, whiteout, symbols)
//!  3. append annotation items as an incremental update (+ metadata)
//!  4. optional flatten of all annotations/forms, sanitising, encryption
//! Author: Jorge Maravilla

use crate::annots::{self, bo, f, is_annotation_kind, rect, s};
use crate::engine::Engine;
use crate::ffi::*;
use crate::security::{EncryptOpts, SanitizeOpts};
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Deserialize, Debug, Default, Clone)]
pub struct ExportOpts {
    #[serde(default)]
    pub items: Vec<Value>,
    /// burn annotations and form fields into page content
    #[serde(default)]
    pub flatten: bool,
    pub encrypt: Option<EncryptOpts>,
    pub sanitize: Option<SanitizeOpts>,
    #[serde(default)]
    pub meta: HashMap<String, String>,
    #[serde(default)]
    pub author: String,
    /// replacement bookmark tree [{title, page, children}] (None = keep existing)
    pub outline: Option<Vec<Value>>,
    /// when the document was opened with a password, re-apply it (default true)
    pub keep_password: Option<bool>,
}

pub fn is_content_kind(kind: &str) -> bool {
    matches!(kind, "text" | "image" | "signature" | "initials" | "whiteout" | "symbol" | "date" | "shape")
}

fn decode_data_url(d: &str) -> Result<Vec<u8>> {
    let b64 = d.split(',').next_back().unwrap_or(d);
    Ok(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.trim())?)
}

impl Engine {
    /// Write content items into a registered document (used on scratch copies).
    pub fn flatten_items(&mut self, doc: u32, items: &[Value]) -> Result<()> {
        let mut touched = std::collections::BTreeSet::new();
        for it in items {
            let kind = s(it, "type").unwrap_or_default();
            if !is_content_kind(&kind) {
                continue;
            }
            let page = it.get("page").and_then(|p| p.as_i64()).unwrap_or(0) as i32;
            let Some(r) = rect(it, "rect") else { continue };
            match kind.as_str() {
                "text" | "date" => {
                    let text = s(it, "text").unwrap_or_default();
                    let fam = s(it, "family").unwrap_or_else(|| "Montserrat".into());
                    let size = f(it, "size", 12.0);
                    let color = s(it, "color").unwrap_or_else(|| "#000000".into());
                    self.add_text(doc, page, r.x, r.y, &text, &fam, size, &color, bo(it, "bold"), bo(it, "italic"), false)?;
                }
                "image" | "signature" | "initials" => {
                    if let Some(img) = s(it, "image") {
                        let bytes = decode_data_url(&img)?;
                        self.add_image(doc, page, r, &bytes, false)?;
                    }
                }
                "whiteout" => {
                    let fill = s(it, "fill").unwrap_or_else(|| "#ffffff".into());
                    self.add_rect(doc, page, r, Some(&fill), None)?;
                }
                "shape" => {
                    let stroke = s(it, "color").unwrap_or_else(|| "#000000".into());
                    let fill = s(it, "fill").filter(|x| !x.is_empty() && x != "none");
                    self.add_rect(doc, page, r, fill.as_deref(), Some((&stroke, f(it, "width", 1.0))))?;
                }
                "symbol" => {
                    let color = s(it, "color").unwrap_or_else(|| "#000000".into());
                    let w = (r.w.min(r.h) / 8.0).max(0.8);
                    match s(it, "symbol").as_deref().unwrap_or("check") {
                        "check" => self.add_polyline(doc, page, &[(r.x + r.w * 0.12, r.y + r.h * 0.55), (r.x + r.w * 0.4, r.y + r.h * 0.85), (r.x + r.w * 0.9, r.y + r.h * 0.15)], &color, w, false, false)?,
                        "cross" => {
                            self.add_polyline(doc, page, &[(r.x + r.w * 0.15, r.y + r.h * 0.15), (r.x + r.w * 0.85, r.y + r.h * 0.85)], &color, w, false, false)?;
                            self.add_polyline(doc, page, &[(r.x + r.w * 0.85, r.y + r.h * 0.15), (r.x + r.w * 0.15, r.y + r.h * 0.85)], &color, w, false, false)?;
                        }
                        "dot" => {
                            let pts: Vec<(f64, f64)> = (0..24).map(|k| { let a = k as f64 / 24.0 * std::f64::consts::TAU; (r.x + r.w / 2.0 + a.cos() * r.w * 0.25, r.y + r.h / 2.0 + a.sin() * r.h * 0.25) }).collect();
                            self.add_polyline(doc, page, &pts, &color, 0.5, true, true)?;
                        }
                        "circle" => {
                            let pts: Vec<(f64, f64)> = (0..48).map(|k| { let a = k as f64 / 48.0 * std::f64::consts::TAU; (r.x + r.w / 2.0 + a.cos() * r.w * 0.45, r.y + r.h / 2.0 + a.sin() * r.h * 0.45) }).collect();
                            self.add_polyline(doc, page, &pts, &color, w, true, false)?;
                        }
                        _ => self.add_polyline(doc, page, &[(r.x, r.y + r.h / 2.0), (r.x + r.w, r.y + r.h / 2.0)], &color, w, false, false)?,
                    }
                }
                _ => {}
            }
            touched.insert(page);
        }
        for p in touched {
            self.commit_page(doc, p)?;
        }
        Ok(())
    }

    pub fn export(&mut self, doc: u32, o: &ExportOpts) -> Result<Vec<u8>> {
        let (was_encrypted, password, had_sigs) = {
            let d = self.doc(doc)?;
            (d.password.is_some(), d.password.clone(), d.had_signatures)
        };
        if !self.doc(doc)?.form.is_null() {
            unsafe { self.b.FORM_ForceToKillFocus(self.doc(doc)?.form) };
        }
        let h = self.doc(doc)?.handle;
        let incremental = had_sigs && !was_encrypted && o.encrypt.is_none() && !o.flatten && o.sanitize.is_none();
        let flags = if was_encrypted { FPDF_REMOVE_SECURITY } else if incremental { FPDF_INCREMENTAL } else { FPDF_NO_INCREMENTAL };
        let mut bytes = save_to_vec(self.b, h, flags)?;

        let content: Vec<Value> = o.items.iter().filter(|i| is_content_kind(&s(i, "type").unwrap_or_default())).cloned().collect();
        let annotations: Vec<Value> = o.items.iter().filter(|i| is_annotation_kind(&s(i, "type").unwrap_or_default())).cloned().collect();

        // 2. content items on a scratch copy
        if !content.is_empty() {
            let scratch = self.open_bytes(bytes.clone(), "scratch.pdf", None, None)?.id;
            let r = self.flatten_items(scratch, &content).and_then(|_| self.save_bytes(scratch, incremental));
            let _ = self.close(scratch);
            bytes = r?;
        }

        // 3. annotations + metadata (incremental append)
        let mut meta = o.meta.clone();
        if !o.author.is_empty() {
            let info_author = self.info(doc)?.meta.get("Author").cloned().unwrap_or_default();
            if info_author.is_empty() && !meta.contains_key("Author") {
                meta.insert("Author".into(), o.author.clone());
            }
        }
        if !annotations.is_empty() || !meta.is_empty() || o.outline.is_some() {
            let mut mats: HashMap<i32, Mat> = HashMap::new();
            for it in &annotations {
                let p = it.get("page").and_then(|p| p.as_i64()).unwrap_or(0) as i32;
                if let std::collections::hash_map::Entry::Vacant(v) = mats.entry(p) {
                    v.insert(self.page_info(doc, p)?.m);
                }
            }
            bytes = annots::write_annotations(bytes, &annotations, &mats, if o.author.is_empty() { "ChillPDF user" } else { &o.author }, &meta, o.outline.as_deref())?;
        }

        // 4a. flatten everything
        if o.flatten {
            let scratch = self.open_bytes(bytes.clone(), "scratch.pdf", None, None)?.id;
            let res = (|| -> Result<Vec<u8>> {
                let n = self.page_count(scratch)?;
                for p in 0..n {
                    let pg = self.page(scratch, p)?;
                    unsafe { self.b.FPDFPage_Flatten(pg, 1) };
                }
                self.invalidate_all(scratch);
                self.save_bytes(scratch, false)
            })();
            let _ = self.close(scratch);
            bytes = res?;
        }
        // 4b. sanitize
        if let Some(so) = &o.sanitize {
            bytes = crate::security::sanitize(&bytes, so)?.0;
        }
        // 4c. encryption
        if let Some(eo) = &o.encrypt {
            bytes = crate::security::encrypt(&bytes, eo)?;
        } else if was_encrypted && o.keep_password.unwrap_or(true) {
            let pw = password.unwrap_or_default();
            bytes = crate::security::encrypt(
                &bytes,
                &EncryptOpts {
                    user_password: pw,
                    owner_password: String::new(),
                    allow_print: true,
                    allow_print_hq: true,
                    allow_copy: true,
                    allow_modify: true,
                    allow_annotate: true,
                    allow_fill_forms: true,
                    allow_assemble: true,
                    allow_accessibility: true,
                    encrypt_metadata: true,
                },
            )?;
        }
        Ok(bytes)
    }

    /// Lossy size reduction: downsample images above `dpi` and re-encode as JPEG.
    pub fn compress_images(&mut self, doc: u32, dpi: f64, quality: u8, grayscale: bool) -> Result<(usize, usize)> {
        self.checkpoint(doc)?;
        let n = self.page_count(doc)?;
        let mut changed = 0;
        let mut seen = 0;
        for page in 0..n {
            let p = self.page(doc, page)?;
            let cnt = unsafe { self.b.FPDFPage_CountObjects(p) };
            let mut dirty = false;
            for i in 0..cnt {
                let o = unsafe { self.b.FPDFPage_GetObject(p, i) };
                if unsafe { self.b.FPDFPageObj_GetType(o) } != OBJ_IMAGE {
                    continue;
                }
                seen += 1;
                let (mut pw, mut ph) = (0u32, 0u32);
                unsafe { self.b.FPDFImageObj_GetImagePixelSize(o, &mut pw, &mut ph) };
                let (mut l, mut bo, mut r, mut t) = (0f32, 0f32, 0f32, 0f32);
                unsafe { self.b.FPDFPageObj_GetBounds(o, &mut l, &mut bo, &mut r, &mut t) };
                let shown_w = ((r - l).abs() as f64).max(1.0);
                let eff = pw as f64 / (shown_w / 72.0);
                if eff < dpi * 1.15 && !grayscale {
                    continue;
                }
                let png = match self.extract_image(doc, page, i) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let mut img = image::load_from_memory(&png)?;
                let has_alpha = img.to_rgba8().pixels().any(|px| px[3] < 250);
                if has_alpha {
                    continue; // keep transparency-bearing images (logos, signatures) intact
                }
                if eff > dpi * 1.15 {
                    let k = dpi / eff;
                    let nw = ((pw as f64) * k).max(1.0) as u32;
                    let nh = ((ph as f64) * k).max(1.0) as u32;
                    img = img.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
                }
                if grayscale {
                    img = image::DynamicImage::ImageLuma8(img.to_luma8());
                }
                let rgb = img.to_rgb8();
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality).encode(&rgb, rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)?;
                if self.set_image_jpeg(p, o, &jpeg).is_ok() {
                    changed += 1;
                    dirty = true;
                }
            }
            if dirty {
                self.commit_page(doc, page)?;
            }
        }
        Ok((changed, seen))
    }
}

/// Lossless structural optimisation: compress streams, drop unused objects, object streams.
pub fn optimize(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut doc = lopdf::Document::load_mem(bytes)?;
    if doc.is_encrypted() {
        return Ok(bytes.to_vec());
    }
    doc.prune_objects();
    doc.delete_zero_length_streams();
    doc.compress();
    let mut out = Vec::new();
    let opts = lopdf::SaveOptions::builder().use_object_streams(true).use_xref_streams(true).build();
    doc.save_with_options(&mut out, opts)?;
    if out.len() < bytes.len() {
        Ok(out)
    } else {
        Ok(bytes.to_vec())
    }
}
