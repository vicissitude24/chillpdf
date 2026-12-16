//! True redaction: content under redaction marks is removed from the file, not covered.
//!  * text objects are split at character level; redacted glyphs are deleted
//!  * image pixels under the mark are overwritten
//!  * vector paths fully inside a mark are deleted
//!  * annotations / form widgets touching a mark are deleted
//!  * pages with content we cannot safely split (nested form XObjects) are
//!    rasterised as a whole so nothing recoverable remains
//! Author: Jorge Maravilla

use crate::engine::{Engine, RenderOpts};
use crate::ffi::*;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::os::raw::c_double;

#[derive(Deserialize, Debug, Clone)]
pub struct Mark {
    pub page: i32,
    pub rect: VRect,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct RedactOpts {
    /// fill colour of the box drawn over removed content (default black)
    pub fill: Option<String>,
    /// optional label printed in the box, e.g. "REDACTED"
    pub label: Option<String>,
    /// rasterise every affected page (maximum assurance, loses selectable text there)
    #[serde(default)]
    pub rasterize: bool,
}

#[derive(Serialize, Debug, Default)]
pub struct RedactReport {
    pub pages: Vec<i32>,
    pub chars_removed: usize,
    pub text_objects_rewritten: usize,
    pub images_scrubbed: usize,
    pub paths_removed: usize,
    pub annotations_removed: usize,
    pub rasterized_pages: Vec<i32>,
}

fn overlap_ratio(a: &VRect, b: &VRect) -> f64 {
    let ix = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let iy = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if ix <= 0.0 || iy <= 0.0 {
        return 0.0;
    }
    (ix * iy) / (a.w * a.h).max(1e-6)
}

impl Engine {
    pub fn apply_redactions(&mut self, doc: u32, marks: &[Mark], opts: &RedactOpts) -> Result<RedactReport> {
        self.checkpoint(doc)?;
        let mut report = RedactReport::default();
        let mut by_page: BTreeMap<i32, Vec<VRect>> = BTreeMap::new();
        for m in marks {
            by_page.entry(m.page).or_default().push(m.rect);
        }
        for (page, boxes) in by_page {
            report.pages.push(page);
            let needs_raster = opts.rasterize || self.redact_page(doc, page, &boxes, &mut report)?;
            if needs_raster {
                self.rasterize_page(doc, page, &boxes, opts.fill.as_deref().unwrap_or("#000000"))?;
                report.rasterized_pages.push(page);
            } else {
                for r in &boxes {
                    self.add_rect(doc, page, *r, Some(opts.fill.as_deref().unwrap_or("#000000")), None)?;
                    if let Some(lbl) = opts.label.as_deref().filter(|l| !l.is_empty()) {
                        let size = (r.h * 0.6).min(12.0).max(4.0);
                        let _ = self.add_text(doc, page, r.x + 2.0, r.y + (r.h - size) / 2.0 - size * 0.1, lbl, "Liberation Sans", size, "#ffffff", true, false, false);
                    }
                }
                self.commit_page(doc, page)?;
            }
        }
        self.touch(doc);
        Ok(report)
    }

    /// Returns true if the page must be rasterised for a safe result.
    fn redact_page(&mut self, doc: u32, page: i32, boxes: &[VRect], rep: &mut RedactReport) -> Result<bool> {
        let info = self.page_info(doc, page)?;
        let b = self.b;
        let p = self.page(doc, page)?;
        let tp = self.text_page(doc, page)?;

        // --- annotations (comments, links, form fields) touching a mark
        let n_annots = unsafe { b.FPDFPage_GetAnnotCount(p) };
        let mut kill = Vec::new();
        for i in 0..n_annots {
            let a = unsafe { b.FPDFPage_GetAnnot(p, i) };
            if a.is_null() {
                continue;
            }
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            unsafe { b.FPDFAnnot_GetRect(a, &mut r) };
            let vr = VRect::from_bounds(info.m.map_rect([r.left as f64, r.bottom as f64, r.right as f64, r.top as f64]));
            if boxes.iter().any(|bx| bx.intersects(&vr)) {
                kill.push(i);
            }
            unsafe { b.FPDFPage_CloseAnnot(a) };
        }
        for i in kill.into_iter().rev() {
            unsafe { b.FPDFPage_RemoveAnnot(p, i) };
            rep.annotations_removed += 1;
        }

        // --- map chars to their text objects
        struct Ch {
            ch: char,
            rect: Option<VRect>,
            ox: f64,
            oy: f64,
        }
        let mut per_obj: HashMap<usize, Vec<Ch>> = HashMap::new();
        let nchars = unsafe { b.FPDFText_CountChars(tp) };
        for i in 0..nchars {
            let o = unsafe { b.FPDFText_GetTextObject(tp, i) };
            if o.is_null() {
                continue;
            }
            let u = unsafe { b.FPDFText_GetUnicode(tp, i) };
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            let ok = unsafe { b.FPDFText_GetLooseCharBox(tp, i, &mut r) } != 0;
            let rect = if ok { Some(VRect::from_bounds(info.m.map_rect([r.left as f64, r.bottom as f64, r.right as f64, r.top as f64]))) } else { None };
            let (mut ox, mut oy) = (0.0 as c_double, 0.0 as c_double);
            unsafe { b.FPDFText_GetCharOrigin(tp, i, &mut ox, &mut oy) };
            per_obj.entry(o as usize).or_default().push(Ch { ch: char::from_u32(u).unwrap_or(' '), rect, ox, oy });
        }

        // --- walk top-level objects
        let mut must_raster = false;
        let count = unsafe { b.FPDFPage_CountObjects(p) };
        let mut objs = Vec::with_capacity(count as usize);
        for i in 0..count {
            objs.push(unsafe { b.FPDFPage_GetObject(p, i) });
        }
        let mut to_remove: Vec<FPDF_PAGEOBJECT> = Vec::new();
        let mut to_insert: Vec<(usize, FPDF_PAGEOBJECT)> = Vec::new();
        let hdoc = self.doc(doc)?.handle;
        for (idx, &o) in objs.iter().enumerate() {
            let t = unsafe { b.FPDFPageObj_GetType(o) };
            let (mut l, mut bo, mut r, mut tt) = (0f32, 0f32, 0f32, 0f32);
            unsafe { b.FPDFPageObj_GetBounds(o, &mut l, &mut bo, &mut r, &mut tt) };
            let vb = VRect::from_bounds(info.m.map_rect([l as f64, bo as f64, r as f64, tt as f64]));
            if !boxes.iter().any(|bx| bx.intersects(&vb)) {
                continue;
            }
            match t {
                OBJ_TEXT => {
                    let Some(chars) = per_obj.get(&(o as usize)) else { continue };
                    let removed: Vec<bool> = chars
                        .iter()
                        .map(|c| c.rect.map(|cr| boxes.iter().any(|bx| overlap_ratio(&cr, bx) > 0.25)).unwrap_or(false))
                        .collect();
                    if !removed.iter().any(|&x| x) {
                        continue;
                    }
                    rep.chars_removed += removed.iter().filter(|&&x| x).count();
                    rep.text_objects_rewritten += 1;
                    to_remove.push(o);
                    // Rebuild surviving runs with the same font, size, colour and matrix.
                    let font = unsafe { b.FPDFTextObj_GetFont(o) };
                    let mut fsize = 0f32;
                    unsafe { b.FPDFTextObj_GetFontSize(o, &mut fsize) };
                    let mut fm = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
                    unsafe { b.FPDFPageObj_GetMatrix(o, &mut fm) };
                    let (mut cr, mut cg, mut cb, mut ca) = (0u32, 0u32, 0u32, 255u32);
                    unsafe { b.FPDFPageObj_GetFillColor(o, &mut cr, &mut cg, &mut cb, &mut ca) };
                    let mode = unsafe { b.FPDFTextObj_GetTextRenderMode(o) };
                    let mut k = 0;
                    while k < chars.len() {
                        if removed[k] {
                            k += 1;
                            continue;
                        }
                        let start = k;
                        let mut run = String::new();
                        while k < chars.len() && !removed[k] {
                            run.push(chars[k].ch);
                            k += 1;
                        }
                        if run.trim().is_empty() {
                            continue;
                        }
                        let use_font = if self.font_covers(font, &run) {
                            font
                        } else {
                            // fall back to a similar font rather than leak or garble glyphs
                            let path = self.fonts().find("Liberation Sans", false, false, false, false).map(|e| e.path.clone());
                            match path {
                                Some(pth) => self.load_font_file(doc, &pth)?,
                                None => font,
                            }
                        };
                        let no = unsafe { b.FPDFPageObj_CreateTextObj(hdoc, use_font, fsize) };
                        if no.is_null() {
                            continue;
                        }
                        let w = wide(&run);
                        let m = FS_MATRIX { e: chars[start].ox as f32, f: chars[start].oy as f32, ..fm };
                        unsafe {
                            b.FPDFText_SetText(no, w.as_ptr());
                            b.FPDFPageObj_SetMatrix(no, &m);
                            b.FPDFPageObj_SetFillColor(no, cr, cg, cb, ca);
                            b.FPDFTextObj_SetTextRenderMode(no, mode);
                        }
                        to_insert.push((idx, no));
                    }
                }
                OBJ_IMAGE => {
                    if self.scrub_image(p, o, boxes, &info.m)? {
                        rep.images_scrubbed += 1;
                    }
                }
                OBJ_PATH => {
                    if boxes.iter().any(|bx| bx.contains(&vb)) {
                        to_remove.push(o);
                        rep.paths_removed += 1;
                    }
                }
                OBJ_FORM => {
                    // Nested content cannot be split safely: rasterise this page.
                    must_raster = true;
                }
                _ => {}
            }
        }
        // Insert replacements (from the highest index so earlier positions stay valid).
        to_insert.sort_by(|a, b| b.0.cmp(&a.0));
        for (idx, no) in to_insert {
            unsafe { b.FPDFPage_InsertObjectAtIndex(p, no, idx + 1) };
        }
        for o in to_remove {
            unsafe {
                b.FPDFPage_RemoveObject(p, o);
                b.FPDFPageObj_Destroy(o);
            }
        }
        unsafe { b.FPDFPage_GenerateContent(p) };
        self.invalidate_text(doc, page);
        Ok(must_raster)
    }

    /// Overwrite pixels of an image object under the marks. Returns true if changed.
    fn scrub_image(&self, p: FPDF_PAGE, o: FPDF_PAGEOBJECT, boxes: &[VRect], m: &Mat) -> Result<bool> {
        let b = self.b;
        let mut fm = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
        unsafe { b.FPDFPageObj_GetMatrix(o, &mut fm) };
        // unit square -> user -> view
        let to_view = Mat::from_fs(&fm).then(m);
        let inv = to_view.invert();
        let bmp = unsafe { b.FPDFImageObj_GetBitmap(o) };
        if bmp.is_null() {
            return Ok(false);
        }
        let (w, h, stride, fmt, buf) = unsafe {
            (
                b.FPDFBitmap_GetWidth(bmp) as usize,
                b.FPDFBitmap_GetHeight(bmp) as usize,
                b.FPDFBitmap_GetStride(bmp) as usize,
                b.FPDFBitmap_GetFormat(bmp),
                b.FPDFBitmap_GetBuffer(bmp) as *const u8,
            )
        };
        let bpp = match fmt { 1 => 1, 2 => 3, _ => 4 };
        let mut img = image::RgbaImage::new(w as u32, h as u32);
        for y in 0..h {
            let row = unsafe { std::slice::from_raw_parts(buf.add(y * stride), w * bpp) };
            for x in 0..w {
                let px = &row[x * bpp..x * bpp + bpp];
                let rgba = match bpp {
                    1 => [px[0], px[0], px[0], 255],
                    3 => [px[2], px[1], px[0], 255],
                    _ => [px[2], px[1], px[0], if fmt == 4 { px[3] } else { 255 }],
                };
                img.put_pixel(x as u32, y as u32, image::Rgba(rgba));
            }
        }
        unsafe { b.FPDFBitmap_Destroy(bmp) };
        let mut changed = false;
        for bx in boxes {
            let ub = inv.map_rect(bx.bounds()); // unit-square coords
            let x0 = ((ub[0].clamp(0.0, 1.0)) * w as f64).floor() as u32;
            let x1 = ((ub[2].clamp(0.0, 1.0)) * w as f64).ceil() as u32;
            // unit v=1 is the top row of the image
            let y0 = (((1.0 - ub[3]).clamp(0.0, 1.0)) * h as f64).floor() as u32;
            let y1 = (((1.0 - ub[1]).clamp(0.0, 1.0)) * h as f64).ceil() as u32;
            for y in y0..y1.min(h as u32) {
                for x in x0..x1.min(w as u32) {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                    changed = true;
                }
            }
        }
        if changed {
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
            self.set_image_auto(p, o, &png)?;
        }
        Ok(changed)
    }

    /// Replace a page by a 200-dpi image of itself with the marks burned in.
    pub fn rasterize_page(&mut self, doc: u32, page: i32, boxes: &[VRect], fill: &str) -> Result<()> {
        let scale = 200.0 / 72.0;
        let mut img = self.render(doc, page, scale, None, RenderOpts { annotations: true, forms: true, grayscale: false, print: true, layers: false })?;
        let (fr, fg, fb) = hex_to_rgb(fill);
        for bx in boxes {
            let x0 = (bx.x * scale).max(0.0) as u32;
            let y0 = (bx.y * scale).max(0.0) as u32;
            let x1 = (((bx.x + bx.w) * scale).ceil() as u32).min(img.w);
            let y1 = (((bx.y + bx.h) * scale).ceil() as u32).min(img.h);
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * img.w + x) * 4) as usize;
                    img.data[i..i + 4].copy_from_slice(&[fr, fg, fb, 255]);
                }
            }
        }
        let jpeg = crate::engine::encode_jpeg(&img, 90)?;
        let info = self.page_info(doc, page)?;
        let p = self.page(doc, page)?;
        let b = self.b;
        // remove every object and annotation
        unsafe {
            let n = b.FPDFPage_CountObjects(p);
            for i in (0..n).rev() {
                let o = b.FPDFPage_GetObject(p, i);
                b.FPDFPage_RemoveObject(p, o);
                b.FPDFPageObj_Destroy(o);
            }
            let na = b.FPDFPage_GetAnnotCount(p);
            for i in (0..na).rev() {
                b.FPDFPage_RemoveAnnot(p, i);
            }
        }
        let hdoc = self.doc(doc)?.handle;
        let obj = unsafe { b.FPDFPageObj_NewImageObj(hdoc) };
        self.set_image_jpeg(p, obj, &jpeg)?;
        let inv = info.m.invert();
        let (blx, bly) = inv.apply(0.0, info.h_view());
        let (ax, ay) = inv.apply_vec(info.w_view(), 0.0);
        let (cx, cy) = inv.apply_vec(0.0, -info.h_view());
        let mm = Mat { a: ax, b: ay, c: cx, d: cy, e: blx, f: bly };
        unsafe {
            b.FPDFPageObj_SetMatrix(obj, &mm.to_fs());
            b.FPDFPage_InsertObject(p, obj);
        }
        self.commit_page(doc, page)
    }
}

impl crate::engine::PageInfo {
    /// Displayed width/height (PDFium already reports rotated dimensions).
    pub fn w_view(&self) -> f64 {
        self.w
    }
    pub fn h_view(&self) -> f64 {
        self.h
    }
}
