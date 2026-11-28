//! Page organisation: insert, delete, reorder, rotate, duplicate, crop, extract,
//! split, merge, N-up, and image -> PDF.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, bail, Result};
use std::os::raw::{c_int, c_ulong};

impl Engine {
    pub fn insert_blank(&mut self, doc: u32, at: i32, w: f64, h: f64) -> Result<()> {
        self.checkpoint(doc)?;
        let hdl = self.doc(doc)?.handle;
        self.invalidate_all(doc);
        let p = unsafe { self.b.FPDFPage_New(hdl, at, w, h) };
        if p.is_null() {
            bail!("Unable to insert page");
        }
        unsafe { self.b.FPDF_ClosePage(p) };
        self.touch(doc);
        Ok(())
    }

    pub fn delete_pages(&mut self, doc: u32, pages: &[i32]) -> Result<()> {
        let n = self.page_count(doc)?;
        if pages.len() as i32 >= n {
            bail!("A document must keep at least one page");
        }
        self.checkpoint(doc)?;
        self.invalidate_all(doc);
        let hdl = self.doc(doc)?.handle;
        let mut v = pages.to_vec();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.dedup();
        for p in v {
            unsafe { self.b.FPDFPage_Delete(hdl, p) };
        }
        self.touch(doc);
        Ok(())
    }

    /// Move `pages` (indices) so they start at `dest` in the resulting order.
    pub fn move_pages(&mut self, doc: u32, pages: &[i32], dest: i32) -> Result<()> {
        self.checkpoint(doc)?;
        self.invalidate_all(doc);
        let hdl = self.doc(doc)?.handle;
        let ok = unsafe { self.b.FPDF_MovePages(hdl, pages.as_ptr(), pages.len() as c_ulong, dest) };
        if ok == 0 {
            bail!("Unable to move pages");
        }
        self.touch(doc);
        Ok(())
    }

    /// Apply a full new order (permutation of 0..n).
    pub fn reorder(&mut self, doc: u32, order: &[i32]) -> Result<()> {
        let n = self.page_count(doc)?;
        if order.len() as i32 != n {
            bail!("Order must list every page exactly once");
        }
        self.checkpoint(doc)?;
        self.invalidate_all(doc);
        let hdl = self.doc(doc)?.handle;
        // Move each page to its final position from left to right.
        let mut cur: Vec<i32> = (0..n).collect();
        for (target, &orig) in order.iter().enumerate() {
            let pos = cur.iter().position(|&x| x == orig).ok_or_else(|| anyhow!("Invalid order"))? as i32;
            if pos != target as i32 {
                let idx = [pos];
                unsafe { self.b.FPDF_MovePages(hdl, idx.as_ptr(), 1, target as c_int) };
                let v = cur.remove(pos as usize);
                cur.insert(target, v);
            }
        }
        self.touch(doc);
        Ok(())
    }

    pub fn rotate_pages(&mut self, doc: u32, pages: &[i32], delta: i32) -> Result<()> {
        self.checkpoint(doc)?;
        for &i in pages {
            let p = self.page(doc, i)?;
            let cur = unsafe { self.b.FPDFPage_GetRotation(p) };
            let steps = (delta / 90).rem_euclid(4);
            unsafe { self.b.FPDFPage_SetRotation(p, (cur + steps) % 4) };
        }
        self.invalidate_all(doc);
        self.touch(doc);
        Ok(())
    }

    pub fn duplicate_pages(&mut self, doc: u32, pages: &[i32]) -> Result<()> {
        self.checkpoint(doc)?;
        let bytes = self.save_bytes(doc, false)?;
        let pw = self.doc(doc)?.password.clone();
        let src = self.load_temp(&bytes, pw.as_deref())?;
        self.invalidate_all(doc);
        let hdl = self.doc(doc)?.handle;
        let mut sorted = pages.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        for p in sorted {
            let idx = [p];
            unsafe { self.b.FPDF_ImportPagesByIndex(hdl, src, idx.as_ptr(), 1, p + 1) };
        }
        self.close_temp(src);
        self.touch(doc);
        Ok(())
    }

    /// Insert pages from another PDF (all pages when `pages` is empty).
    pub fn insert_from(&mut self, doc: u32, at: i32, src_bytes: &[u8], password: Option<&str>, pages: &[i32]) -> Result<()> {
        self.checkpoint(doc)?;
        let src = self.load_temp(src_bytes, password)?;
        self.invalidate_all(doc);
        let hdl = self.doc(doc)?.handle;
        let ok = unsafe {
            if pages.is_empty() {
                self.b.FPDF_ImportPagesByIndex(hdl, src, std::ptr::null(), 0, at)
            } else {
                self.b.FPDF_ImportPagesByIndex(hdl, src, pages.as_ptr(), pages.len() as c_ulong, at)
            }
        };
        self.close_temp(src);
        if ok == 0 {
            bail!("Unable to import pages");
        }
        self.touch(doc);
        Ok(())
    }

    /// New PDF bytes containing only `pages` (in the given order).
    pub fn extract_pages(&mut self, doc: u32, pages: &[i32]) -> Result<Vec<u8>> {
        let src = self.doc(doc)?.handle;
        extract_from_handle(self.b, src, pages)
    }

    /// Split into chunks. `ranges`: list of [start, end] inclusive 0-based.
    pub fn split(&mut self, doc: u32, ranges: &[(i32, i32)]) -> Result<Vec<Vec<u8>>> {
        let src = self.doc(doc)?.handle;
        let mut out = Vec::new();
        for &(a, z) in ranges {
            let pages: Vec<i32> = (a..=z).collect();
            out.push(extract_from_handle(self.b, src, &pages)?);
        }
        Ok(out)
    }

    pub fn crop_pages(&mut self, doc: u32, pages: &[i32], rect: VRect) -> Result<()> {
        self.checkpoint(doc)?;
        for &i in pages {
            let info = self.page_info(doc, i)?;
            let ub = info.m.invert().map_rect(rect.bounds());
            let p = self.page(doc, i)?;
            unsafe { self.b.FPDFPage_SetCropBox(p, ub[0] as f32, ub[1] as f32, ub[2] as f32, ub[3] as f32) };
        }
        self.invalidate_all(doc);
        self.touch(doc);
        Ok(())
    }

    /// N-up: place `nx` x `ny` pages on each sheet of size w x h.
    pub fn n_up(&mut self, doc: u32, w: f64, h: f64, nx: usize, ny: usize) -> Result<Vec<u8>> {
        let src = self.doc(doc)?.handle;
        let out = unsafe { self.b.FPDF_ImportNPagesToOne(src, w as f32, h as f32, nx as _, ny as _) };
        if out.is_null() {
            bail!("Unable to create N-up document");
        }
        let bytes = save_to_vec(self.b, out, FPDF_NO_INCREMENTAL);
        unsafe { self.b.FPDF_CloseDocument(out) };
        bytes
    }

    /// Merge several PDFs (bytes, optional password) into one new document's bytes.
    pub fn merge(&mut self, inputs: &[(Vec<u8>, Option<String>)]) -> Result<Vec<u8>> {
        let b = self.b;
        let dest = unsafe { b.FPDF_CreateNewDocument() };
        let mut at = 0;
        for (bytes, pw) in inputs {
            let src = self.load_temp(bytes, pw.as_deref())?;
            let n = unsafe { b.FPDF_GetPageCount(src) };
            let ok = unsafe { b.FPDF_ImportPagesByIndex(dest, src, std::ptr::null(), 0, at) };
            if at == 0 {
                unsafe { b.FPDF_CopyViewerPreferences(dest, src) };
            }
            self.close_temp(src);
            if ok == 0 {
                unsafe { b.FPDF_CloseDocument(dest) };
                bail!("Unable to merge one of the files");
            }
            at += n;
        }
        let out = save_to_vec(b, dest, FPDF_NO_INCREMENTAL);
        unsafe { b.FPDF_CloseDocument(dest) };
        out
    }

    /// Build a PDF from images (scans/photos). `page_size`: None = image size at `dpi`,
    /// Some((w,h)) = fit each image into that page with margin.
    pub fn images_to_pdf(&mut self, images: &[Vec<u8>], page_size: Option<(f64, f64)>, dpi: f64, margin: f64) -> Result<u32> {
        let id = self.new_document("Scanned document.pdf")?;
        for (k, bytes) in images.iter().enumerate() {
            let img = image::load_from_memory(bytes).map_err(|e| anyhow!("Image {}: {e}", k + 1))?;
            let (iw, ih) = (img.width() as f64, img.height() as f64);
            let (pw, ph) = page_size.unwrap_or((iw * 72.0 / dpi, ih * 72.0 / dpi));
            let hdl = self.doc(id)?.handle;
            let p = unsafe { self.b.FPDFPage_New(hdl, k as c_int, pw, ph) };
            unsafe { self.b.FPDF_ClosePage(p) };
            self.invalidate_all(id);
            let avail_w = pw - 2.0 * margin;
            let avail_h = ph - 2.0 * margin;
            let s = (avail_w / iw).min(avail_h / ih);
            let (w, h) = if page_size.is_some() { (iw * s, ih * s) } else { (pw, ph) };
            let rect = VRect { x: (pw - w) / 2.0, y: (ph - h) / 2.0, w, h };
            self.add_image(id, k as i32, rect, bytes, false)?;
        }
        Ok(id)
    }
}

pub fn extract_from_handle(b: &Bindings, src: FPDF_DOCUMENT, pages: &[i32]) -> Result<Vec<u8>> {
    let dest = unsafe { b.FPDF_CreateNewDocument() };
    let ok = unsafe { b.FPDF_ImportPagesByIndex(dest, src, pages.as_ptr(), pages.len() as c_ulong, 0) };
    if ok == 0 {
        unsafe { b.FPDF_CloseDocument(dest) };
        bail!("Unable to extract pages");
    }
    unsafe { b.FPDF_CopyViewerPreferences(dest, src) };
    let out = save_to_vec(b, dest, FPDF_NO_INCREMENTAL);
    unsafe { b.FPDF_CloseDocument(dest) };
    out
}
