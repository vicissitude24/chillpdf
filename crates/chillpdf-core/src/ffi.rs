//! Thin helpers over the raw PDFium C API (via pdfium-render's typed bindings).
//! Author: Jorge Maravilla

#![allow(non_upper_case_globals, dead_code)]

pub use pdfium_render::prelude::{
    PdfiumLibraryBindings, FPDF_ANNOTATION, FPDF_BITMAP, FPDF_DOCUMENT, FPDF_FILEWRITE, FPDF_FONT,
    FPDF_FORMFILLINFO, FPDF_FORMHANDLE, FPDF_PAGE, FPDF_PAGEOBJECT, FPDF_TEXTPAGE, FS_MATRIX,
    FS_POINTF, FS_QUADPOINTSF, FS_RECTF,
};
use serde::{Deserialize, Serialize};
use std::os::raw::{c_int, c_ulong, c_void};

pub type Bindings = dyn PdfiumLibraryBindings;

// ---- Constants (from public PDFium headers) ----
pub const FPDF_ANNOT: c_int = 0x01;
pub const FPDF_LCD_TEXT: c_int = 0x02;
pub const FPDF_GRAYSCALE: c_int = 0x08;
pub const FPDF_REVERSE_BYTE_ORDER: c_int = 0x10;
pub const FPDF_PRINTING: c_int = 0x800;

pub const FPDFBitmap_BGRA: c_int = 4;

pub const FPDF_INCREMENTAL: u32 = 1;
pub const FPDF_NO_INCREMENTAL: u32 = 2;
pub const FPDF_REMOVE_SECURITY: u32 = 3;

pub const OBJ_TEXT: c_int = 1;
pub const OBJ_PATH: c_int = 2;
pub const OBJ_IMAGE: c_int = 3;
pub const OBJ_SHADING: c_int = 4;
pub const OBJ_FORM: c_int = 5;

pub const ANNOT_TEXT: c_int = 1;
pub const ANNOT_LINK: c_int = 2;
pub const ANNOT_FREETEXT: c_int = 3;
pub const ANNOT_LINE: c_int = 4;
pub const ANNOT_SQUARE: c_int = 5;
pub const ANNOT_CIRCLE: c_int = 6;
pub const ANNOT_HIGHLIGHT: c_int = 9;
pub const ANNOT_UNDERLINE: c_int = 10;
pub const ANNOT_SQUIGGLY: c_int = 11;
pub const ANNOT_STRIKEOUT: c_int = 12;
pub const ANNOT_STAMP: c_int = 13;
pub const ANNOT_INK: c_int = 15;
pub const ANNOT_POPUP: c_int = 16;
pub const ANNOT_WIDGET: c_int = 20;

pub const FIELD_PUSHBUTTON: c_int = 1;
pub const FIELD_CHECKBOX: c_int = 2;
pub const FIELD_RADIO: c_int = 3;
pub const FIELD_COMBO: c_int = 4;
pub const FIELD_LIST: c_int = 5;
pub const FIELD_TEXT: c_int = 6;
pub const FIELD_SIGNATURE: c_int = 7;

pub const FONT_TRUETYPE: c_int = 2;
pub const TEXT_RENDER_FILL: c_int = 0;
pub const TEXT_RENDER_INVISIBLE: c_int = 3;
pub const FILLMODE_NONE: c_int = 0;
pub const FILLMODE_WINDING: c_int = 2;

// ---- Strings ----

/// Null-terminated UTF-16LE for FPDF_WIDESTRING parameters.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Calls a PDFium "fill a UTF-16 buffer" style function twice (size query, then fill).
/// `f(buffer_ptr, buffer_len_in_bytes) -> required_len_in_bytes`.
pub fn read_wide(mut f: impl FnMut(*mut c_void, c_ulong) -> c_ulong) -> String {
    let needed = f(std::ptr::null_mut(), 0) as usize;
    if needed <= 2 {
        return String::new();
    }
    let mut buf: Vec<u16> = vec![0; needed / 2 + 1];
    f(buf.as_mut_ptr() as *mut c_void, (buf.len() * 2) as c_ulong);
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Same as `read_wide` but for byte (ASCII / UTF-8) outputs.
pub fn read_bytes(mut f: impl FnMut(*mut c_void, c_ulong) -> c_ulong) -> Vec<u8> {
    let needed = f(std::ptr::null_mut(), 0) as usize;
    if needed == 0 {
        return Vec::new();
    }
    let mut buf: Vec<u8> = vec![0; needed];
    f(buf.as_mut_ptr() as *mut c_void, needed as c_ulong);
    buf
}

pub fn bytes_to_string(mut b: Vec<u8>) -> String {
    if let Some(p) = b.iter().position(|&c| c == 0) {
        b.truncate(p);
    }
    String::from_utf8_lossy(&b).into_owned()
}

// ---- File writer ----

#[repr(C)]
struct Writer {
    fw: FPDF_FILEWRITE,
    buf: Vec<u8>,
}

unsafe extern "C" fn write_block(this: *mut FPDF_FILEWRITE, data: *const c_void, size: c_ulong) -> c_int {
    let w = this as *mut Writer;
    let slice = std::slice::from_raw_parts(data as *const u8, size as usize);
    (*w).buf.extend_from_slice(slice);
    1
}

/// Save a PDFium document to memory.
pub fn save_to_vec(b: &Bindings, doc: FPDF_DOCUMENT, flags: u32) -> anyhow::Result<Vec<u8>> {
    let mut w = Box::new(Writer {
        fw: FPDF_FILEWRITE { version: 1, WriteBlock: Some(write_block) },
        buf: Vec::with_capacity(1 << 20),
    });
    let ok = unsafe { b.FPDF_SaveAsCopy(doc, &mut w.fw as *mut FPDF_FILEWRITE, flags as _) };
    if ok == 0 {
        anyhow::bail!("PDFium failed to save the document");
    }
    Ok(std::mem::take(&mut w.buf))
}

// ---- Geometry ----

/// Affine matrix [a b c d e f] mapping (x,y) -> (a*x + c*y + e, b*x + d*y + f).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Mat {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Mat {
    pub const IDENTITY: Mat = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }
    /// Apply only the linear part (for direction vectors).
    pub fn apply_vec(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y, self.b * x + self.d * y)
    }
    pub fn invert(&self) -> Mat {
        let det = self.a * self.d - self.b * self.c;
        let det = if det.abs() < 1e-12 { 1e-12 } else { det };
        let a = self.d / det;
        let b = -self.b / det;
        let c = -self.c / det;
        let d = self.a / det;
        let e = -(a * self.e + c * self.f);
        let f = -(b * self.e + d * self.f);
        Mat { a, b, c, d, e, f }
    }
    /// self then other (apply self first).
    pub fn then(&self, o: &Mat) -> Mat {
        Mat {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            e: self.e * o.a + self.f * o.c + o.e,
            f: self.e * o.b + self.f * o.d + o.f,
        }
    }
    pub fn from_fs(m: &FS_MATRIX) -> Mat {
        Mat { a: m.a as f64, b: m.b as f64, c: m.c as f64, d: m.d as f64, e: m.e as f64, f: m.f as f64 }
    }
    pub fn to_fs(&self) -> FS_MATRIX {
        FS_MATRIX { a: self.a as f32, b: self.b as f32, c: self.c as f32, d: self.d as f32, e: self.e as f32, f: self.f as f32 }
    }
    /// Map an axis-aligned rect [x0,y0,x1,y1] and return the axis-aligned bounds of the result.
    pub fn map_rect(&self, r: [f64; 4]) -> [f64; 4] {
        let pts = [
            self.apply(r[0], r[1]),
            self.apply(r[2], r[1]),
            self.apply(r[0], r[3]),
            self.apply(r[2], r[3]),
        ];
        let mut out = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for (x, y) in pts {
            out[0] = out[0].min(x);
            out[1] = out[1].min(y);
            out[2] = out[2].max(x);
            out[3] = out[3].max(y);
        }
        out
    }
}

/// Rect in "view space": points, origin top-left of the displayed (rotated) page.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct VRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl VRect {
    pub fn from_bounds(b: [f64; 4]) -> VRect {
        VRect { x: b[0], y: b[1], w: b[2] - b[0], h: b[3] - b[1] }
    }
    pub fn bounds(&self) -> [f64; 4] {
        [self.x, self.y, self.x + self.w, self.y + self.h]
    }
    pub fn intersects(&self, o: &VRect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    pub fn contains_pt(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
    pub fn contains(&self, o: &VRect) -> bool {
        o.x >= self.x - 0.01 && o.y >= self.y - 0.01 && o.x + o.w <= self.x + self.w + 0.01 && o.y + o.h <= self.y + self.h + 0.01
    }
}

pub fn color_to_hex(r: u32, g: u32, b: u32) -> String {
    format!("#{:02x}{:02x}{:02x}", r.min(255), g.min(255), b.min(255))
}

pub fn hex_to_rgb(hex: &str) -> (u8, u8, u8) {
    let h = hex.trim_start_matches('#');
    if h.len() >= 6 {
        let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
        (p(0), p(2), p(4))
    } else if h.len() == 3 {
        let p = |i: usize| u8::from_str_radix(&h[i..i + 1].repeat(2), 16).unwrap_or(0);
        (p(0), p(1), p(2))
    } else {
        (0, 0, 0)
    }
}
