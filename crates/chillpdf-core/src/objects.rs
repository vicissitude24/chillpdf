//! Page-object editing ("Edit PDF" mode): faithful in-place text editing, moving,
//! resizing, recolouring and deleting text/images/paths, adding text and images.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::os::raw::{c_uint, c_void};

#[derive(Serialize, Debug, Clone)]
pub struct FontDesc {
    pub name: String,
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub serif: bool,
    pub mono: bool,
    pub embedded: bool,
}

#[derive(Serialize, Debug, Clone)]
pub struct ObjInfo {
    pub idx: i32,
    pub kind: &'static str,
    pub rect: VRect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<FontDesc>,
    /// effective font size in points (as displayed)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// rotation in view space, degrees
    pub angle: f64,
    /// text render mode 3 (the invisible layer OCR adds over a scan)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub invisible: bool,
}

/// A visual text line made of one or more adjacent text objects with the same style.
#[derive(Serialize, Debug, Clone)]
pub struct TextLine {
    pub ids: Vec<i32>,
    pub text: String,
    pub rect: VRect,
    pub font: FontDesc,
    pub size: f64,
    pub color: String,
    pub angle: f64,
    /// baseline origin of the first object, view space
    pub bx: f64,
    pub by: f64,
    /// invisible OCR text lying over a scanned image
    pub invisible: bool,
}

#[derive(Deserialize, Debug, Default, Clone)]
pub struct TextStyle {
    pub size: Option<f64>,
    pub color: Option<String>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub family: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct EditResult {
    /// true if the original embedded font was kept (pixel-faithful); false if substituted
    pub kept_font: bool,
    pub font_used: String,
}

fn kind_name(t: i32) -> &'static str {
    match t {
        OBJ_TEXT => "text",
        OBJ_PATH => "path",
        OBJ_IMAGE => "image",
        OBJ_SHADING => "shading",
        OBJ_FORM => "form",
        _ => "unknown",
    }
}

impl Engine {
    pub(crate) fn obj(&mut self, doc: u32, page: i32, idx: i32) -> Result<(FPDF_PAGE, FPDF_PAGEOBJECT)> {
        let p = self.page(doc, page)?;
        let o = unsafe { self.b.FPDFPage_GetObject(p, idx) };
        if o.is_null() {
            bail!("Object {idx} not found on page {}", page + 1);
        }
        Ok((p, o))
    }

    pub(crate) fn obj_bounds(&self, o: FPDF_PAGEOBJECT, m: &Mat) -> VRect {
        let (mut l, mut bo, mut r, mut t) = (0f32, 0f32, 0f32, 0f32);
        unsafe { self.b.FPDFPageObj_GetBounds(o, &mut l, &mut bo, &mut r, &mut t) };
        VRect::from_bounds(m.map_rect([l as f64, bo as f64, r as f64, t as f64]))
    }

    pub(crate) fn obj_matrix(&self, o: FPDF_PAGEOBJECT) -> Mat {
        let mut fm = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
        unsafe { self.b.FPDFPageObj_GetMatrix(o, &mut fm) };
        Mat::from_fs(&fm)
    }

    pub(crate) fn font_desc(&self, f: FPDF_FONT) -> FontDesc {
        let b = self.b;
        let name = bytes_to_string(read_bytes(|buf, len| unsafe { b.FPDFFont_GetBaseFontName(f, buf as *mut _, len as _) as _ }));
        let family = bytes_to_string(read_bytes(|buf, len| unsafe { b.FPDFFont_GetFamilyName(f, buf as *mut _, len as _) as _ }));
        let flags = unsafe { b.FPDFFont_GetFlags(f) };
        let weight = unsafe { b.FPDFFont_GetWeight(f) };
        let embedded = unsafe { b.FPDFFont_GetIsEmbedded(f) } == 1;
        let lname = name.to_lowercase();
        FontDesc {
            bold: weight >= 600 || lname.contains("bold") || lname.contains("black") || (flags & (1 << 18)) != 0,
            italic: (flags & (1 << 6)) != 0 || lname.contains("italic") || lname.contains("oblique"),
            serif: (flags & (1 << 1)) != 0,
            mono: (flags & 1) != 0,
            embedded,
            name,
            family,
        }
    }

    pub(crate) fn text_of(&mut self, doc: u32, page: i32, o: FPDF_PAGEOBJECT) -> Result<String> {
        let tp = self.text_page(doc, page)?;
        let b = self.b;
        Ok(read_wide(|buf, len| unsafe { b.FPDFTextObj_GetText(o, tp, buf as *mut _, len) }))
    }

    pub(crate) fn fill_hex(&self, o: FPDF_PAGEOBJECT) -> String {
        let (mut r, mut g, mut bl, mut a) = (0 as c_uint, 0 as c_uint, 0 as c_uint, 0 as c_uint);
        unsafe { self.b.FPDFPageObj_GetFillColor(o, &mut r, &mut g, &mut bl, &mut a) };
        color_to_hex(r, g, bl)
    }

    pub fn list_objects(&mut self, doc: u32, page: i32) -> Result<Vec<ObjInfo>> {
        let info = self.page_info(doc, page)?;
        let p = self.page(doc, page)?;
        let n = unsafe { self.b.FPDFPage_CountObjects(p) };
        let mut out = Vec::with_capacity(n.max(0) as usize);
        for idx in 0..n {
            let o = unsafe { self.b.FPDFPage_GetObject(p, idx) };
            let t = unsafe { self.b.FPDFPageObj_GetType(o) };
            let rect = self.obj_bounds(o, &info.m);
            let om = self.obj_matrix(o).then(&info.m);
            let angle = om.b.atan2(om.a).to_degrees();
            let mut oi = ObjInfo { idx, kind: kind_name(t), rect, text: None, font: None, size: None, color: None, angle, invisible: false };
            if t == OBJ_TEXT {
                let f = unsafe { self.b.FPDFTextObj_GetFont(o) };
                let mut fs = 0f32;
                unsafe { self.b.FPDFTextObj_GetFontSize(o, &mut fs) };
                let scale = (om.c * om.c + om.d * om.d).sqrt();
                oi.font = Some(self.font_desc(f));
                oi.size = Some(fs as f64 * scale);
                oi.color = Some(self.fill_hex(o));
                oi.text = Some(self.text_of(doc, page, o)?);
                oi.invisible = unsafe { self.b.FPDFTextObj_GetTextRenderMode(o) } == TEXT_RENDER_INVISIBLE;
            }
            out.push(oi);
        }
        Ok(out)
    }

    /// Group text objects into editable visual lines.
    pub fn text_lines(&mut self, doc: u32, page: i32) -> Result<Vec<TextLine>> {
        let info = self.page_info(doc, page)?;
        let objs = self.list_objects(doc, page)?;
        let p = self.page(doc, page)?;
        let mut lines: Vec<TextLine> = Vec::new();
        for oi in objs.into_iter().filter(|o| o.kind == "text") {
            let text = oi.text.clone().unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }
            let o = unsafe { self.b.FPDFPage_GetObject(p, oi.idx) };
            let om = self.obj_matrix(o);
            let (bx, by) = info.m.apply(om.e, om.f);
            let font = oi.font.clone().unwrap();
            let size = oi.size.unwrap_or(12.0);
            let color = oi.color.clone().unwrap_or_else(|| "#000000".into());
            if let Some(last) = lines.last_mut().filter(|l| l.invisible && oi.invisible) {
                // OCR words: every word has its own box height, so join by vertical overlap.
                let overlap = (last.rect.y + last.rect.h).min(oi.rect.y + oi.rect.h) - last.rect.y.max(oi.rect.y);
                let gap = oi.rect.x - (last.rect.x + last.rect.w);
                let hh = last.rect.h.max(oi.rect.h);
                if overlap > 0.4 * last.rect.h.min(oi.rect.h) && gap > -0.3 * hh && gap < 1.6 * hh {
                    let keep = last.text.trim_end().len();
                    last.text.truncate(keep);
                    last.text.push(' ');
                    last.text.push_str(text.trim());
                    last.ids.push(oi.idx);
                    let b0 = last.rect.bounds();
                    let b1 = oi.rect.bounds();
                    last.rect = VRect::from_bounds([b0[0].min(b1[0]), b0[1].min(b1[1]), b0[2].max(b1[2]), b0[3].max(b1[3])]);
                    last.size = last.size.max(size);
                    continue;
                }
            } else if let Some(last) = lines.last_mut().filter(|l| l.invisible == oi.invisible) {
                let same_style = last.font.name == font.name && (last.size - size).abs() < 0.3 && last.color == color && (last.angle - oi.angle).abs() < 0.5;
                let same_base = (last.by - by).abs() < size * 0.2;
                let gap = oi.rect.x - (last.rect.x + last.rect.w);
                if same_style && same_base && oi.angle.abs() < 0.5 && gap > -size * 0.3 && gap < size * 1.2 {
                    if gap > size * 0.18 && !last.text.ends_with(' ') && !text.starts_with(' ') {
                        last.text.push(' ');
                    }
                    last.text.push_str(&text);
                    last.ids.push(oi.idx);
                    let b0 = last.rect.bounds();
                    let b1 = oi.rect.bounds();
                    last.rect = VRect::from_bounds([b0[0].min(b1[0]), b0[1].min(b1[1]), b0[2].max(b1[2]), b0[3].max(b1[3])]);
                    continue;
                }
            }
            lines.push(TextLine { ids: vec![oi.idx], text, rect: oi.rect, font, size, color, angle: oi.angle, bx, by, invisible: oi.invisible });
        }
        Ok(lines)
    }

    /// Whether every visible char of `text` has a real glyph in `font`.
    pub fn font_covers(&self, font: FPDF_FONT, text: &str) -> bool {
        for ch in text.chars() {
            if ch.is_whitespace() {
                continue;
            }
            let gp = unsafe { self.b.FPDFFont_GetGlyphPath(font, ch as u32, 12.0) };
            if gp.is_null() {
                return false;
            }
            let segs = unsafe { self.b.FPDFGlyphPath_CountGlyphSegments(gp) };
            if segs <= 0 {
                return false;
            }
        }
        true
    }

    /// Replace the text of a visual line, keeping font, size, colour and position.
    pub fn edit_text_line(&mut self, doc: u32, page: i32, ids: &[i32], new_text: &str, style: &TextStyle) -> Result<EditResult> {
        if ids.is_empty() {
            bail!("Nothing selected");
        }
        self.checkpoint(doc)?;
        let (p, first) = self.obj(doc, page, ids[0])?;
        let b = self.b;
        if unsafe { b.FPDFPageObj_GetType(first) } != OBJ_TEXT {
            bail!("Selected object is not text");
        }
        let orig_font = unsafe { b.FPDFTextObj_GetFont(first) };
        let desc = self.font_desc(orig_font);
        let want_bold = style.bold.unwrap_or(desc.bold);
        let want_italic = style.italic.unwrap_or(desc.italic);
        let style_changed = want_bold != desc.bold || want_italic != desc.italic || style.family.is_some();
        let mut fsize = 0f32;
        unsafe { b.FPDFTextObj_GetFontSize(first, &mut fsize) };
        let m = self.obj_matrix(first);
        let color = self.fill_hex(first);
        let render_mode = unsafe { b.FPDFTextObj_GetTextRenderMode(first) };

        // Collect objects to drop (all but the first), highest index first.
        let mut others: Vec<FPDF_PAGEOBJECT> = Vec::new();
        for &i in ids.iter().skip(1) {
            let o = unsafe { b.FPDFPage_GetObject(p, i) };
            if !o.is_null() {
                others.push(o);
            }
        }

        let mut result = EditResult { kept_font: true, font_used: desc.name.clone() };
        let target: FPDF_PAGEOBJECT;
        if !style_changed && self.font_covers(orig_font, new_text) {
            // Pixel-faithful path: same font program, same matrix, only the string changes.
            let w = wide(new_text);
            if unsafe { b.FPDFText_SetText(first, w.as_ptr()) } == 0 {
                bail!("PDFium rejected the edited text");
            }
            target = first;
        } else {
            // Substitute: same family from the system if available, else a metric-compatible font.
            let entry = {
                let fam_override = style.family.clone();
                let idx = self.fonts();
                let e = match fam_override {
                    Some(f) => idx.find(&f, want_bold, want_italic, desc.serif, desc.mono),
                    None => idx.find(&desc.name, want_bold, want_italic, desc.serif, desc.mono),
                };
                e.cloned().ok_or_else(|| anyhow!("No substitute font available"))?
            };
            let font = self.load_font_file(doc, &entry.path)?;
            let h = self.doc(doc)?.handle;
            let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, font, fsize) };
            if obj.is_null() {
                bail!("Unable to create text object");
            }
            let w = wide(new_text);
            unsafe {
                b.FPDFText_SetText(obj, w.as_ptr());
                b.FPDFPageObj_SetMatrix(obj, &m.to_fs());
                b.FPDFTextObj_SetTextRenderMode(obj, render_mode);
            }
            // insert right after the original to preserve z-order, then remove original
            unsafe {
                b.FPDFPage_InsertObjectAtIndex(p, obj, (ids[0] + 1) as usize);
                b.FPDFPage_RemoveObject(p, first);
                b.FPDFPageObj_Destroy(first);
            }
            result.kept_font = false;
            result.font_used = std::path::Path::new(&entry.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            target = obj;
        }
        let (r, g, bl) = hex_to_rgb(style.color.as_deref().unwrap_or(&color));
        unsafe { b.FPDFPageObj_SetFillColor(target, r as u32, g as u32, bl as u32, 255) };
        if let Some(sz) = style.size {
            // scale around the baseline origin
            let cur = { let om = self.obj_matrix(target); (om.c * om.c + om.d * om.d).sqrt() * fsize as f64 };
            if cur > 0.0 && (sz - cur).abs() > 0.01 {
                let k = sz / cur;
                let om = self.obj_matrix(target);
                unsafe { b.FPDFPageObj_Transform(target, k, 0.0, 0.0, k, om.e - k * om.e, om.f - k * om.f) };
            }
        }
        for o in others {
            unsafe {
                b.FPDFPage_RemoveObject(p, o);
                b.FPDFPageObj_Destroy(o);
            }
        }
        self.commit_page(doc, page)?;
        Ok(result)
    }

    /// Regenerate the content stream and refresh caches after editing objects.
    pub fn commit_page(&mut self, doc: u32, page: i32) -> Result<()> {
        let p = self.page(doc, page)?;
        if unsafe { self.b.FPDFPage_GenerateContent(p) } == 0 {
            bail!("Unable to write page content");
        }
        self.invalidate_text(doc, page);
        self.touch(doc);
        Ok(())
    }

    /// Text direction matrix so new content appears upright in the viewer.
    pub(crate) fn upright(&mut self, doc: u32, page: i32, vx: f64, vy: f64) -> Result<Mat> {
        let info = self.page_info(doc, page)?;
        let inv = info.m.invert();
        let (ax, ay) = inv.apply_vec(1.0, 0.0);
        let (cx, cy) = inv.apply_vec(0.0, -1.0);
        let (ex, ey) = inv.apply(vx, vy);
        Ok(Mat { a: ax, b: ay, c: cx, d: cy, e: ex, f: ey })
    }

    /// Add text at a view-space point (top-left of the first line).
    pub fn add_text(&mut self, doc: u32, page: i32, x: f64, y: f64, text: &str, family: &str, size: f64, color: &str, bold: bool, italic: bool, checkpoint: bool) -> Result<()> {
        if checkpoint {
            self.checkpoint(doc)?;
        }
        let font = self.font_for_family(doc, family, bold, italic)?;
        let p = self.page(doc, page)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let (r, g, bl) = hex_to_rgb(color);
        let ascent = size * 0.8;
        for (k, line) in text.split('\n').enumerate() {
            if line.is_empty() {
                continue;
            }
            let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, font, size as f32) };
            if obj.is_null() {
                bail!("Unable to create text object");
            }
            let w = wide(line);
            let m = self.upright(doc, page, x, y + ascent + k as f64 * size * 1.25)?;
            unsafe {
                b.FPDFText_SetText(obj, w.as_ptr());
                b.FPDFPageObj_SetMatrix(obj, &m.to_fs());
                b.FPDFPageObj_SetFillColor(obj, r as u32, g as u32, bl as u32, 255);
                b.FPDFPage_InsertObject(p, obj);
            }
        }
        self.commit_page(doc, page)
    }

    /// Invisible text (OCR layer) fitted to a view-space box.
    pub fn add_invisible_text(&mut self, doc: u32, page: i32, rect: VRect, text: &str, font_path: &str) -> Result<()> {
        let font = self.load_font_file(doc, font_path)?;
        let size = (rect.h * 0.9).max(1.0);
        let natural = self.measure(font_path, text, size).max(0.1);
        let hscale = rect.w / natural;
        let p = self.page(doc, page)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, font, size as f32) };
        if obj.is_null() {
            bail!("Unable to create text object");
        }
        let w = wide(text);
        let base = self.upright(doc, page, rect.x, rect.y + rect.h * 0.8)?;
        let m = Mat { a: base.a * hscale, b: base.b * hscale, ..base };
        unsafe {
            b.FPDFText_SetText(obj, w.as_ptr());
            b.FPDFPageObj_SetMatrix(obj, &m.to_fs());
            b.FPDFTextObj_SetTextRenderMode(obj, TEXT_RENDER_INVISIBLE);
            b.FPDFPage_InsertObject(p, obj);
        }
        Ok(())
    }

    pub fn move_objects(&mut self, doc: u32, page: i32, ids: &[i32], dx: f64, dy: f64) -> Result<()> {
        self.checkpoint(doc)?;
        let info = self.page_info(doc, page)?;
        let (ux, uy) = info.m.invert().apply_vec(dx, dy);
        for &i in ids {
            let (_, o) = self.obj(doc, page, i)?;
            unsafe { self.b.FPDFPageObj_Transform(o, 1.0, 0.0, 0.0, 1.0, ux, uy) };
        }
        self.commit_page(doc, page)
    }

    /// Resize objects so their union box becomes `to` (view space).
    pub fn resize_objects(&mut self, doc: u32, page: i32, ids: &[i32], from: VRect, to: VRect) -> Result<()> {
        self.checkpoint(doc)?;
        let info = self.page_info(doc, page)?;
        let sx = if from.w.abs() > 1e-6 { to.w / from.w } else { 1.0 };
        let sy = if from.h.abs() > 1e-6 { to.h / from.h } else { 1.0 };
        // view-space transform: translate(-from.xy) scale translate(to.xy)
        let v = Mat { a: sx, b: 0.0, c: 0.0, d: sy, e: to.x - from.x * sx, f: to.y - from.y * sy };
        let u = info.m.then(&v).then(&info.m.invert());
        for &i in ids {
            let (_, o) = self.obj(doc, page, i)?;
            unsafe { self.b.FPDFPageObj_Transform(o, u.a, u.b, u.c, u.d, u.e, u.f) };
        }
        self.commit_page(doc, page)
    }

    pub fn delete_objects(&mut self, doc: u32, page: i32, ids: &[i32]) -> Result<()> {
        self.checkpoint(doc)?;
        let p = self.page(doc, page)?;
        let mut sorted = ids.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        let objs: Vec<FPDF_PAGEOBJECT> = sorted.iter().map(|&i| unsafe { self.b.FPDFPage_GetObject(p, i) }).collect();
        for o in objs.into_iter().filter(|o| !o.is_null()) {
            unsafe {
                self.b.FPDFPage_RemoveObject(p, o);
                self.b.FPDFPageObj_Destroy(o);
            }
        }
        self.commit_page(doc, page)
    }

    pub fn recolor_objects(&mut self, doc: u32, page: i32, ids: &[i32], color: &str, stroke: bool) -> Result<()> {
        self.checkpoint(doc)?;
        let (r, g, bl) = hex_to_rgb(color);
        for &i in ids {
            let (_, o) = self.obj(doc, page, i)?;
            unsafe {
                self.b.FPDFPageObj_SetFillColor(o, r as u32, g as u32, bl as u32, 255);
                if stroke {
                    self.b.FPDFPageObj_SetStrokeColor(o, r as u32, g as u32, bl as u32, 255);
                }
            }
        }
        self.commit_page(doc, page)
    }

    /// Decode any common image format to a PDFium BGRA bitmap and place it.
    pub fn add_image(&mut self, doc: u32, page: i32, rect: VRect, bytes: &[u8], checkpoint: bool) -> Result<()> {
        if checkpoint {
            self.checkpoint(doc)?;
        }
        let p = self.page(doc, page)?;
        let h = self.doc(doc)?.handle;
        let obj = unsafe { self.b.FPDFPageObj_NewImageObj(h) };
        if obj.is_null() {
            bail!("Unable to create image object");
        }
        self.set_image_auto(p, obj, bytes)?;
        // unit square -> view rect, mapped to user space
        let info = self.page_info(doc, page)?;
        let inv = info.m.invert();
        let (blx, bly) = inv.apply(rect.x, rect.y + rect.h);
        let (ax, ay) = inv.apply_vec(rect.w, 0.0);
        let (cx, cy) = inv.apply_vec(0.0, -rect.h);
        let m = Mat { a: ax, b: ay, c: cx, d: cy, e: blx, f: bly };
        unsafe {
            self.b.FPDFPageObj_SetMatrix(obj, &m.to_fs());
            self.b.FPDFPage_InsertObject(p, obj);
        }
        self.commit_page(doc, page)
    }

    /// Write RGBA pixels into an image object (alpha is pre-composited on white
    /// unless the image actually uses transparency, in which case BGRA is kept).
    pub fn set_image_pixels(&self, p: FPDF_PAGE, obj: FPDF_PAGEOBJECT, img: &image::RgbaImage) -> Result<()> {
        let (w, h) = img.dimensions();
        let mut bgra: Vec<u8> = Vec::with_capacity((w * h * 4) as usize);
        for px in img.pixels() {
            bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        unsafe {
            let bmp = self.b.FPDFBitmap_CreateEx(w as i32, h as i32, FPDFBitmap_BGRA, bgra.as_mut_ptr() as *mut c_void, (w * 4) as i32);
            if bmp.is_null() {
                bail!("Image too large");
            }
            let mut pages = [p];
            let ok = self.b.FPDFImageObj_SetBitmap(pages.as_mut_ptr(), 1, obj, bmp);
            self.b.FPDFBitmap_Destroy(bmp);
            if ok == 0 {
                bail!("Unable to set image data");
            }
        }
        Ok(())
    }

    pub fn replace_image(&mut self, doc: u32, page: i32, idx: i32, bytes: &[u8]) -> Result<()> {
        self.checkpoint(doc)?;
        let (p, o) = self.obj(doc, page, idx)?;
        if unsafe { self.b.FPDFPageObj_GetType(o) } != OBJ_IMAGE {
            bail!("Selected object is not an image");
        }
        self.set_image_auto(p, o, bytes)?;
        self.commit_page(doc, page)
    }

    /// Store an image efficiently: JPEGs are embedded as-is (DCT), large opaque photos are
    /// re-encoded as JPEG, and images with transparency keep their alpha channel.
    pub fn set_image_auto(&self, p: FPDF_PAGE, obj: FPDF_PAGEOBJECT, bytes: &[u8]) -> Result<()> {
        use image::ImageDecoder;
        let is_jpeg = bytes.len() > 3 && bytes[0] == 0xFF && bytes[1] == 0xD8;
        if is_jpeg {
            let needs_rotation = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(bytes))
                .ok()
                .and_then(|mut d| d.orientation().ok())
                .map(|o| o != image::metadata::Orientation::NoTransforms)
                .unwrap_or(false);
            if !needs_rotation {
                return self.set_image_jpeg(p, obj, bytes);
            }
        }
        let mut dec = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?.into_decoder()?;
        let orientation = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img = image::DynamicImage::from_decoder(dec)?;
        img.apply_orientation(orientation);
        let has_alpha = img.color().has_alpha() && img.to_rgba8().pixels().any(|px| px[3] < 250);
        if !has_alpha && (img.width() as u64 * img.height() as u64) > 250_000 {
            let rgb = img.to_rgb8();
            let mut out = Vec::new();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
            enc.encode(&rgb, rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)?;
            return self.set_image_jpeg(p, obj, &out);
        }
        self.set_image_pixels(p, obj, &img.to_rgba8())
    }

    pub fn set_image_jpeg(&self, p: FPDF_PAGE, obj: FPDF_PAGEOBJECT, jpeg: &[u8]) -> Result<()> {
        unsafe extern "C" fn get_block(param: *mut c_void, pos: std::os::raw::c_ulong, buf: *mut u8, size: std::os::raw::c_ulong) -> std::os::raw::c_int {
            let data = &*(param as *const Vec<u8>);
            let (pos, size) = (pos as usize, size as usize);
            if pos + size > data.len() {
                return 0;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buf, size);
            1
        }
        let data: Vec<u8> = jpeg.to_vec();
        let mut fa = pdfium_render::prelude::FPDF_FILEACCESS {
            m_FileLen: data.len() as _,
            m_GetBlock: Some(get_block),
            m_Param: &data as *const Vec<u8> as *mut c_void,
        };
        let mut pages = [p];
        let ok = unsafe { self.b.FPDFImageObj_LoadJpegFileInline(pages.as_mut_ptr(), 1, obj, &mut fa) };
        if ok == 0 {
            bail!("Unable to embed JPEG image");
        }
        Ok(())
    }

    /// Filled/stroked rectangle as page content (whiteout, boxes, redaction marks).
    pub fn add_rect(&mut self, doc: u32, page: i32, rect: VRect, fill: Option<&str>, stroke: Option<(&str, f64)>) -> Result<()> {
        let info = self.page_info(doc, page)?;
        let ub = info.m.invert().map_rect(rect.bounds());
        let p = self.page(doc, page)?;
        let b = self.b;
        unsafe {
            let o = b.FPDFPageObj_CreateNewRect(ub[0] as f32, ub[1] as f32, (ub[2] - ub[0]) as f32, (ub[3] - ub[1]) as f32);
            if let Some(f) = fill {
                let (r, g, bl) = hex_to_rgb(f);
                b.FPDFPageObj_SetFillColor(o, r as u32, g as u32, bl as u32, 255);
            }
            if let Some((s, wdt)) = stroke {
                let (r, g, bl) = hex_to_rgb(s);
                b.FPDFPageObj_SetStrokeColor(o, r as u32, g as u32, bl as u32, 255);
                b.FPDFPageObj_SetStrokeWidth(o, wdt as f32);
            }
            b.FPDFPath_SetDrawMode(o, if fill.is_some() { FILLMODE_WINDING } else { FILLMODE_NONE }, stroke.is_some() as i32);
            b.FPDFPage_InsertObject(p, o);
        }
        Ok(())
    }

    /// Vector path from view-space polylines (used to flatten drawn check marks etc.).
    pub fn add_polyline(&mut self, doc: u32, page: i32, pts: &[(f64, f64)], color: &str, width: f64, closed: bool, fill: bool) -> Result<()> {
        if pts.len() < 2 {
            return Ok(());
        }
        let info = self.page_info(doc, page)?;
        let inv = info.m.invert();
        let p = self.page(doc, page)?;
        let b = self.b;
        let (r, g, bl) = hex_to_rgb(color);
        unsafe {
            let (x0, y0) = inv.apply(pts[0].0, pts[0].1);
            let o = b.FPDFPageObj_CreateNewPath(x0 as f32, y0 as f32);
            for &(x, y) in &pts[1..] {
                let (ux, uy) = inv.apply(x, y);
                b.FPDFPath_LineTo(o, ux as f32, uy as f32);
            }
            if closed {
                b.FPDFPath_Close(o);
            }
            b.FPDFPageObj_SetStrokeColor(o, r as u32, g as u32, bl as u32, 255);
            b.FPDFPageObj_SetFillColor(o, r as u32, g as u32, bl as u32, 255);
            b.FPDFPageObj_SetStrokeWidth(o, width as f32);
            b.FPDFPageObj_SetLineCap(o, 1);
            b.FPDFPageObj_SetLineJoin(o, 1);
            b.FPDFPath_SetDrawMode(o, if fill { FILLMODE_WINDING } else { FILLMODE_NONE }, 1);
            b.FPDFPage_InsertObject(p, o);
        }
        Ok(())
    }

    /// Export an image object's pixels as PNG.
    pub fn extract_image(&mut self, doc: u32, page: i32, idx: i32) -> Result<Vec<u8>> {
        crate::engine::encode_png(&self.extract_image_rgba(doc, page, idx)?)
    }

    /// The pixels of an image object as it is drawn (masks and colour applied).
    pub fn extract_image_rgba(&mut self, doc: u32, page: i32, idx: i32) -> Result<crate::engine::Rgba> {
        let (p, o) = self.obj(doc, page, idx)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        unsafe {
            let mut bmp = b.FPDFImageObj_GetRenderedBitmap(h, p, o);
            if bmp.is_null() {
                bmp = b.FPDFImageObj_GetBitmap(o);
            }
            if bmp.is_null() {
                bail!("Unable to read image");
            }
            let w = b.FPDFBitmap_GetWidth(bmp) as u32;
            let hh = b.FPDFBitmap_GetHeight(bmp) as u32;
            let stride = b.FPDFBitmap_GetStride(bmp) as usize;
            let fmt = b.FPDFBitmap_GetFormat(bmp);
            let buf = b.FPDFBitmap_GetBuffer(bmp) as *const u8;
            let bpp = match fmt { 1 => 1, 2 => 3, _ => 4 };
            let mut rgba = Vec::with_capacity((w * hh * 4) as usize);
            for y in 0..hh as usize {
                let row = std::slice::from_raw_parts(buf.add(y * stride), w as usize * bpp);
                for px in row.chunks_exact(bpp) {
                    match bpp {
                        1 => rgba.extend_from_slice(&[px[0], px[0], px[0], 255]),
                        3 => rgba.extend_from_slice(&[px[2], px[1], px[0], 255]),
                        _ => rgba.extend_from_slice(&[px[2], px[1], px[0], if fmt == 4 { px[3] } else { 255 }]),
                    }
                }
            }
            b.FPDFBitmap_Destroy(bmp);
            Ok(crate::engine::Rgba { w, h: hh, data: rgba })
        }
    }
}
