//! Page decorations: watermark (text/image), header & footer, page numbers, Bates numbering.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, bail, Result};
use serde::Deserialize;

#[derive(Deserialize, Debug, Clone)]
pub struct WatermarkOpts {
    pub text: Option<String>,
    /// data URL / base64 image for image watermarks
    pub image: Option<String>,
    #[serde(default = "d_family")]
    pub family: String,
    #[serde(default = "d_size")]
    pub size: f64,
    #[serde(default = "d_color")]
    pub color: String,
    #[serde(default = "d_opacity")]
    pub opacity: f64,
    /// degrees counter-clockwise as seen on screen
    #[serde(default = "d_rot")]
    pub rotation: f64,
    #[serde(default)]
    pub bold: bool,
    /// "center" | "tile"
    #[serde(default = "d_center")]
    pub layout: String,
    /// place behind page content
    #[serde(default)]
    pub behind: bool,
    /// image width as fraction of page width
    #[serde(default = "d_scale")]
    pub scale: f64,
    /// empty = all pages
    #[serde(default)]
    pub pages: Vec<i32>,
}
fn d_family() -> String {
    "Montserrat".into()
}
fn d_size() -> f64 {
    60.0
}
fn d_color() -> String {
    "#9e9e9e".into()
}
fn d_opacity() -> f64 {
    0.3
}
fn d_rot() -> f64 {
    45.0
}
fn d_center() -> String {
    "center".into()
}
fn d_scale() -> f64 {
    0.5
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct HeaderFooterOpts {
    #[serde(default)]
    pub header_left: String,
    #[serde(default)]
    pub header_center: String,
    #[serde(default)]
    pub header_right: String,
    #[serde(default)]
    pub footer_left: String,
    #[serde(default)]
    pub footer_center: String,
    #[serde(default)]
    pub footer_right: String,
    #[serde(default = "d_hf_size")]
    pub size: f64,
    #[serde(default = "d_family")]
    pub family: String,
    #[serde(default = "d_black")]
    pub color: String,
    #[serde(default = "d_margin")]
    pub margin: f64,
    /// first number used for {page}
    #[serde(default = "d_one")]
    pub start: i64,
    /// Bates: zero padding width for {bates}
    #[serde(default = "d_pad")]
    pub bates_digits: usize,
    #[serde(default)]
    pub bates_prefix: String,
    #[serde(default)]
    pub bates_suffix: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub pages: Vec<i32>,
}
fn d_hf_size() -> f64 {
    9.0
}
fn d_black() -> String {
    "#000000".into()
}
fn d_margin() -> f64 {
    28.0
}
fn d_one() -> i64 {
    1
}
fn d_pad() -> usize {
    6
}

impl Engine {
    fn target_pages(&mut self, doc: u32, pages: &[i32]) -> Result<Vec<i32>> {
        let n = self.page_count(doc)?;
        Ok(if pages.is_empty() { (0..n).collect() } else { pages.iter().copied().filter(|p| *p >= 0 && *p < n).collect() })
    }

    pub fn font_path(&mut self, family: &str, bold: bool, italic: bool) -> Result<String> {
        let fam = crate::fonts::norm(family);
        let idx = self.fonts();
        idx.entries
            .iter()
            .filter(|e| e.family == fam)
            .min_by_key(|e| (e.bold != bold) as u8 * 2 + (e.italic != italic) as u8)
            .or_else(|| idx.entries.iter().find(|e| e.family == "montserrat"))
            .or_else(|| idx.entries.first())
            .map(|e| e.path.clone())
            .ok_or_else(|| anyhow!("No fonts available"))
    }

    /// Place one text line with an arbitrary on-screen rotation around its centre.
    fn place_text(&mut self, doc: u32, page: i32, cx: f64, cy: f64, text: &str, path: &str, size: f64, color: &str, alpha: u8, rot_deg: f64, behind: bool) -> Result<()> {
        let font = self.load_font_file(doc, path)?;
        let width = self.measure(path, text, size);
        let info = self.page_info(doc, page)?;
        let inv = info.m.invert();
        let p = self.page(doc, page)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let obj = unsafe { b.FPDFPageObj_CreateTextObj(h, font, size as f32) };
        if obj.is_null() {
            bail!("Unable to create text object");
        }
        let w = wide(text);
        // view-space: text direction rotated CCW by rot on screen (screen y points down)
        let t = rot_deg.to_radians();
        let (dx, dy) = (t.cos(), -t.sin());
        let (ux, uy) = (t.sin(), t.cos()); // view "down" for text
        // baseline origin so the text is centred at (cx, cy)
        let ox = cx - dx * width / 2.0 + ux * size * 0.35;
        let oy = cy - dy * width / 2.0 + uy * size * 0.35;
        let (a, bb) = inv.apply_vec(dx, dy);
        let (c, d) = inv.apply_vec(-ux, -uy);
        let (e, f) = inv.apply(ox, oy);
        let (r, g, bl) = hex_to_rgb(color);
        unsafe {
            b.FPDFText_SetText(obj, w.as_ptr());
            b.FPDFPageObj_SetMatrix(obj, &Mat { a, b: bb, c, d, e, f }.to_fs());
            b.FPDFPageObj_SetFillColor(obj, r as u32, g as u32, bl as u32, alpha as u32);
            if behind {
                b.FPDFPage_InsertObjectAtIndex(p, obj, 0);
            } else {
                b.FPDFPage_InsertObject(p, obj);
            }
        }
        Ok(())
    }

    pub fn watermark(&mut self, doc: u32, o: &WatermarkOpts) -> Result<()> {
        self.checkpoint(doc)?;
        let pages = self.target_pages(doc, &o.pages)?;
        let alpha = (o.opacity.clamp(0.02, 1.0) * 255.0).round() as u8;
        let path = self.font_path(&o.family, o.bold, false)?;
        let img_bytes = match &o.image {
            Some(im) => {
                let b64 = im.split(',').next_back().unwrap_or(im);
                let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.trim())?;
                // bake opacity into the alpha channel
                let mut rgba = image::load_from_memory(&raw)?.to_rgba8();
                for px in rgba.pixels_mut() {
                    px[3] = ((px[3] as f64) * o.opacity.clamp(0.02, 1.0)) as u8;
                }
                let mut png = Vec::new();
                image::DynamicImage::ImageRgba8(rgba).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
                Some(png)
            }
            None => None,
        };
        for page in pages {
            let info = self.page_info(doc, page)?;
            let (w, h) = (info.w, info.h);
            if let Some(png) = &img_bytes {
                let im = image::load_from_memory(png)?;
                let iw = w * o.scale.clamp(0.05, 1.0);
                let ih = iw * im.height() as f64 / im.width().max(1) as f64;
                let rect = VRect { x: (w - iw) / 2.0, y: (h - ih) / 2.0, w: iw, h: ih };
                let p = self.page(doc, page)?;
                let hdl = self.doc(doc)?.handle;
                let obj = unsafe { self.b.FPDFPageObj_NewImageObj(hdl) };
                self.set_image_pixels(p, obj, &im.to_rgba8())?;
                let inv = info.m.invert();
                let (blx, bly) = inv.apply(rect.x, rect.y + rect.h);
                let (ax, ay) = inv.apply_vec(rect.w, 0.0);
                let (cx, cy) = inv.apply_vec(0.0, -rect.h);
                unsafe {
                    self.b.FPDFPageObj_SetMatrix(obj, &Mat { a: ax, b: ay, c: cx, d: cy, e: blx, f: bly }.to_fs());
                    if o.behind {
                        self.b.FPDFPage_InsertObjectAtIndex(p, obj, 0);
                    } else {
                        self.b.FPDFPage_InsertObject(p, obj);
                    }
                }
            }
            if let Some(text) = o.text.as_ref().filter(|t| !t.is_empty()) {
                if o.layout == "tile" {
                    let step_x = (self.measure(&path, text, o.size) + o.size * 2.0).max(120.0);
                    let step_y = o.size * 4.0;
                    let mut y = step_y / 2.0;
                    let mut row = 0;
                    while y < h + step_y {
                        let mut x = if row % 2 == 0 { step_x / 2.0 } else { 0.0 };
                        while x < w + step_x {
                            self.place_text(doc, page, x, y, text, &path, o.size, &o.color, alpha, o.rotation, o.behind)?;
                            x += step_x;
                        }
                        y += step_y;
                        row += 1;
                    }
                } else {
                    self.place_text(doc, page, w / 2.0, h / 2.0, text, &path, o.size, &o.color, alpha, o.rotation, o.behind)?;
                }
            }
            self.commit_page(doc, page)?;
        }
        Ok(())
    }

    /// Header/footer with tokens: {page} {pages} {date} {time} {filename} {bates}
    pub fn header_footer(&mut self, doc: u32, o: &HeaderFooterOpts) -> Result<()> {
        self.checkpoint(doc)?;
        let pages = self.target_pages(doc, &o.pages)?;
        let total = self.page_count(doc)?;
        let path = self.font_path(&o.family, false, false)?;
        let now = chrono::Local::now();
        for (k, page) in pages.iter().enumerate() {
            let info = self.page_info(doc, *page)?;
            let number = o.start + k as i64;
            let fill = |s: &str| -> String {
                s.replace("{page}", &number.to_string())
                    .replace("{pages}", &(total as i64 + o.start - 1).to_string())
                    .replace("{date}", &now.format("%d %b %Y").to_string())
                    .replace("{time}", &now.format("%H:%M").to_string())
                    .replace("{filename}", &o.filename)
                    .replace("{bates}", &format!("{}{:0width$}{}", o.bates_prefix, number, o.bates_suffix, width = o.bates_digits))
            };
            let slots = [
                (&o.header_left, 0, true),
                (&o.header_center, 1, true),
                (&o.header_right, 2, true),
                (&o.footer_left, 0, false),
                (&o.footer_center, 1, false),
                (&o.footer_right, 2, false),
            ];
            for (tpl, col, top) in slots {
                if tpl.is_empty() {
                    continue;
                }
                let text = fill(tpl);
                let tw = self.measure(&path, &text, o.size);
                let cx = match col {
                    0 => o.margin + tw / 2.0,
                    1 => info.w / 2.0,
                    _ => info.w - o.margin - tw / 2.0,
                };
                let cy = if top { o.margin } else { info.h - o.margin };
                self.place_text(doc, *page, cx, cy, &text, &path, o.size, &o.color, 255, 0.0, false)?;
            }
            self.commit_page(doc, *page)?;
        }
        Ok(())
    }
}
