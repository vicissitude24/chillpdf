//! Bookmarks (outline), links, attachments and document properties.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{bail, Result};
use serde::Serialize;
use std::os::raw::c_ulong;

#[derive(Serialize, Debug)]
pub struct Bookmark {
    pub title: String,
    pub page: i32,
    pub children: Vec<Bookmark>,
}

#[derive(Serialize, Debug)]
pub struct Link {
    pub rect: VRect,
    pub uri: Option<String>,
    pub page: Option<i32>,
}

#[derive(Serialize, Debug)]
pub struct Attachment {
    pub index: i32,
    pub name: String,
    pub size: usize,
}

impl Engine {
    pub fn outline(&mut self, doc: u32) -> Result<Vec<Bookmark>> {
        let h = self.doc(doc)?.handle;
        let b = self.b;
        fn walk(b: &Bindings, h: FPDF_DOCUMENT, parent: pdfium_render::prelude::FPDF_BOOKMARK, depth: u32, budget: &mut u32) -> Vec<Bookmark> {
            let mut out = Vec::new();
            if depth > 16 {
                return out;
            }
            let mut cur = unsafe { b.FPDFBookmark_GetFirstChild(h, parent) };
            while !cur.is_null() && *budget > 0 {
                *budget -= 1;
                let title = read_wide(|buf, len| unsafe { b.FPDFBookmark_GetTitle(cur, buf, len) });
                let dest = unsafe { b.FPDFBookmark_GetDest(h, cur) };
                let mut page = if dest.is_null() { -1 } else { unsafe { b.FPDFDest_GetDestPageIndex(h, dest) } };
                if page < 0 {
                    let act = unsafe { b.FPDFBookmark_GetAction(cur) };
                    if !act.is_null() {
                        let d2 = unsafe { b.FPDFAction_GetDest(h, act) };
                        if !d2.is_null() {
                            page = unsafe { b.FPDFDest_GetDestPageIndex(h, d2) };
                        }
                    }
                }
                let children = walk(b, h, cur, depth + 1, budget);
                out.push(Bookmark { title, page, children });
                cur = unsafe { b.FPDFBookmark_GetNextSibling(h, cur) };
            }
            out
        }
        let mut budget = 5000;
        Ok(walk(b, h, std::ptr::null_mut(), 0, &mut budget))
    }

    pub fn links(&mut self, doc: u32, page: i32) -> Result<Vec<Link>> {
        let info = self.page_info(doc, page)?;
        let p = self.page(doc, page)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let mut out = Vec::new();
        let mut pos = 0;
        let mut link = std::ptr::null_mut();
        while unsafe { b.FPDFLink_Enumerate(p, &mut pos, &mut link) } != 0 {
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            unsafe { b.FPDFLink_GetAnnotRect(link, &mut r) };
            let rect = VRect::from_bounds(info.m.map_rect([r.left as f64, r.bottom as f64, r.right as f64, r.top as f64]));
            let mut uri = None;
            let mut target = None;
            let dest = unsafe { b.FPDFLink_GetDest(h, link) };
            if !dest.is_null() {
                target = Some(unsafe { b.FPDFDest_GetDestPageIndex(h, dest) });
            } else {
                let act = unsafe { b.FPDFLink_GetAction(link) };
                if !act.is_null() {
                    let t = unsafe { b.FPDFAction_GetType(act) };
                    if t == 3 {
                        let raw = read_bytes(|buf, len| unsafe { b.FPDFAction_GetURIPath(h, act, buf, len) });
                        uri = Some(bytes_to_string(raw));
                    } else if t == 1 {
                        let d = unsafe { b.FPDFAction_GetDest(h, act) };
                        if !d.is_null() {
                            target = Some(unsafe { b.FPDFDest_GetDestPageIndex(h, d) });
                        }
                    }
                }
            }
            out.push(Link { rect, uri, page: target });
        }
        // Also detect plain-text URLs (web links not annotated)
        let tp = self.text_page(doc, page)?;
        unsafe {
            let wl = b.FPDFLink_LoadWebLinks(tp);
            if !wl.is_null() {
                let n = b.FPDFLink_CountWebLinks(wl);
                for i in 0..n {
                    let url = read_wide(|buf, len| b.FPDFLink_GetURL(wl, i, buf as *mut _, (len / 2) as i32) as c_ulong * 2);
                    let rc = b.FPDFLink_CountRects(wl, i);
                    for k in 0..rc {
                        let (mut l, mut t, mut r, mut bo) = (0.0, 0.0, 0.0, 0.0);
                        b.FPDFLink_GetRect(wl, i, k, &mut l, &mut t, &mut r, &mut bo);
                        let rect = VRect::from_bounds(info.m.map_rect([l, bo, r, t]));
                        out.push(Link { rect, uri: Some(url.clone()), page: None });
                    }
                }
                b.FPDFLink_CloseWebLinks(wl);
            }
        }
        Ok(out)
    }

    pub fn attachments(&mut self, doc: u32) -> Result<Vec<Attachment>> {
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let n = unsafe { b.FPDFDoc_GetAttachmentCount(h) };
        let mut out = Vec::new();
        for i in 0..n {
            let a = unsafe { b.FPDFDoc_GetAttachment(h, i) };
            if a.is_null() {
                continue;
            }
            let name = read_wide(|buf, len| unsafe { b.FPDFAttachment_GetName(a, buf as *mut _, len) });
            let mut size: c_ulong = 0;
            unsafe { b.FPDFAttachment_GetFile(a, std::ptr::null_mut(), 0, &mut size) };
            out.push(Attachment { index: i, name, size: size as usize });
        }
        Ok(out)
    }

    pub fn attachment_bytes(&mut self, doc: u32, index: i32) -> Result<Vec<u8>> {
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let a = unsafe { b.FPDFDoc_GetAttachment(h, index) };
        if a.is_null() {
            bail!("Attachment not found");
        }
        let mut size: c_ulong = 0;
        unsafe { b.FPDFAttachment_GetFile(a, std::ptr::null_mut(), 0, &mut size) };
        let mut buf = vec![0u8; size as usize];
        unsafe { b.FPDFAttachment_GetFile(a, buf.as_mut_ptr() as *mut _, size, &mut size) };
        Ok(buf)
    }

    pub fn add_attachment(&mut self, doc: u32, name: &str, data: &[u8]) -> Result<()> {
        self.checkpoint(doc)?;
        let h = self.doc(doc)?.handle;
        let b = self.b;
        let w = wide(name);
        let a = unsafe { b.FPDFDoc_AddAttachment(h, w.as_ptr()) };
        if a.is_null() {
            bail!("An attachment with this name already exists");
        }
        if unsafe { b.FPDFAttachment_SetFile(a, h, data.as_ptr() as *const _, data.len() as c_ulong) } == 0 {
            bail!("Unable to embed file");
        }
        self.touch(doc);
        Ok(())
    }

    pub fn delete_attachment(&mut self, doc: u32, index: i32) -> Result<()> {
        self.checkpoint(doc)?;
        let h = self.doc(doc)?.handle;
        unsafe { self.b.FPDFDoc_DeleteAttachment(h, index) };
        self.touch(doc);
        Ok(())
    }
}
