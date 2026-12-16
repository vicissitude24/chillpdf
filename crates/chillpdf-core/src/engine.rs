//! Document engine: owns PDFium, open documents, page caches and undo history.
//! All calls happen on a single engine thread (see `worker.rs`).
//! Author: Jorge Maravilla

use crate::ffi::*;
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::os::raw::{c_int, c_void};
use std::path::{Path, PathBuf};
use std::pin::Pin;

pub struct Doc {
    pub handle: FPDF_DOCUMENT,
    /// PDFium reads from this buffer lazily; it must outlive `handle`.
    data: Vec<u8>,
    pub form: FPDF_FORMHANDLE,
    _form_info: Pin<Box<FPDF_FORMFILLINFO>>,
    pages: HashMap<i32, FPDF_PAGE>,
    text_pages: HashMap<i32, FPDF_TEXTPAGE>,
    pub password: Option<String>,
    pub name: String,
    pub path: Option<String>,
    pub undo: Vec<Vec<u8>>,
    pub redo: Vec<Vec<u8>>,
    pub fonts: HashMap<String, FPDF_FONT>,
    /// Bumped on every structural/content change so the UI can drop cached tiles.
    pub revision: u64,
    pub modified: bool,
    pub had_signatures: bool,
}

impl Doc {
    /// The bytes this document was loaded from (empty for new documents).
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct PageInfo {
    pub w: f64,
    pub h: f64,
    pub rot: i32,
    /// user space -> view space (points, origin top-left of displayed page)
    pub m: Mat,
}

#[derive(Serialize, Debug)]
pub struct DocInfo {
    pub id: u32,
    pub name: String,
    pub path: Option<String>,
    pub pages: Vec<PageInfo>,
    pub encrypted: bool,
    pub permissions: u32,
    pub has_form: bool,
    pub signatures: i32,
    pub version: i32,
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub modified: bool,
    pub meta: HashMap<String, String>,
}

pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub struct Engine {
    pub b: &'static Bindings,
    pub docs: HashMap<u32, Doc>,
    next_id: u32,
    pub resources_dir: PathBuf,
    pub data_dir: PathBuf,
    pub font_index: Option<crate::fonts::FontIndex>,
    /// Platform OCR engine (set by the app shell; Tesseract CLI fallback otherwise)
    pub ocr: Option<Box<dyn crate::ocr::OcrEngine>>,
    /// Keys held by the operating system (Windows certificate store, smart cards)
    pub signer: Option<Box<dyn crate::sign::ExternalSigner>>,
    /// HTTP client of the app shell (RFC 3161 timestamp requests)
    pub http: Option<Box<dyn crate::sign::HttpPost>>,
    /// Layers hidden on screen, per document
    pub(crate) layer_views: HashMap<u32, crate::layers::LayerView>,
}

const MAX_UNDO_BYTES: usize = 400 * 1024 * 1024;

impl Engine {
    /// `lib_path`: path to libpdfium.so / pdfium.dll.
    /// `resources_dir`: bundled fonts etc. `data_dir`: per-user writable app data.
    pub fn new(lib_path: &Path, resources_dir: PathBuf, data_dir: PathBuf) -> Result<Engine> {
        let bindings = pdfium_render::prelude::Pdfium::bind_to_library(lib_path)
            .map_err(|e| anyhow!("Unable to load PDFium from {}: {e:?}", lib_path.display()))?;
        let b: &'static Bindings = Box::leak(bindings);
        unsafe { b.FPDF_InitLibrary() };
        let _ = std::fs::create_dir_all(&data_dir);
        Ok(Engine { b, docs: HashMap::new(), next_id: 1, resources_dir, data_dir, font_index: None, ocr: None, signer: None, http: None, layer_views: HashMap::new() })
    }

    pub fn doc(&mut self, id: u32) -> Result<&mut Doc> {
        self.docs.get_mut(&id).ok_or_else(|| anyhow!("Document {id} is not open"))
    }

    /// Raw open from bytes. Returns (handle) or an error that distinguishes password problems.
    fn load_handle(&self, data: &[u8], password: Option<&str>) -> Result<FPDF_DOCUMENT> {
        let h = unsafe { self.b.FPDF_LoadMemDocument64(data, password) };
        if h.is_null() {
            let err = unsafe { self.b.FPDF_GetLastError() };
            match err {
                4 => bail!("PASSWORD_REQUIRED"),
                2 => bail!("File not found or could not be opened"),
                3 => bail!("This file is not a valid PDF or is damaged"),
                5 => bail!("This PDF uses an unsupported security handler"),
                _ => bail!("Unable to open PDF (error {err})"),
            }
        }
        Ok(h)
    }

    fn init_form(&self, handle: FPDF_DOCUMENT) -> (FPDF_FORMHANDLE, Pin<Box<FPDF_FORMFILLINFO>>) {
        let mut info: Pin<Box<FPDF_FORMFILLINFO>> = Box::pin(unsafe { std::mem::zeroed() });
        info.version = 2;
        let form = unsafe { self.b.FPDFDOC_InitFormFillEnvironment(handle, &mut *info) };
        if !form.is_null() {
            unsafe {
                // Light blue field highlight like most desktop viewers.
                self.b.FPDF_SetFormFieldHighlightColor(form, 0, 0xFFE4DD);
                self.b.FPDF_SetFormFieldHighlightAlpha(form, 90);
                self.b.FORM_DoDocumentOpenAction(form);
            }
        }
        (form, info)
    }

    pub fn open_bytes(&mut self, data: Vec<u8>, name: &str, path: Option<String>, password: Option<String>) -> Result<DocInfo> {
        let handle = self.load_handle(&data, password.as_deref())?;
        let (form, info) = self.init_form(handle);
        let id = self.next_id;
        self.next_id += 1;
        let sigs = signed_count(self.b, handle);
        self.docs.insert(
            id,
            Doc {
                handle,
                data,
                form,
                _form_info: info,
                pages: HashMap::new(),
                text_pages: HashMap::new(),
                password,
                name: name.to_string(),
                path,
                undo: Vec::new(),
                redo: Vec::new(),
                fonts: HashMap::new(),
                revision: 1,
                modified: false,
                had_signatures: sigs > 0,
            },
        );
        // Bring ChillPDF-authored annotations back into the editable overlay
        // (they are removed from the live document so they are not drawn twice).
        crate::annots::strip_chill_annotations(self, id)?;
        self.info(id)
    }

    pub fn open_path(&mut self, path: &str, password: Option<String>) -> Result<DocInfo> {
        let data = std::fs::read(path).map_err(|e| anyhow!("Cannot read {path}: {e}"))?;
        let name = Path::new(path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "document.pdf".into());
        self.open_bytes(data, &name, Some(path.to_string()), password)
    }

    /// Creates an empty document (used by image->PDF, merge, scan, blank).
    pub fn new_document(&mut self, name: &str) -> Result<u32> {
        let h = unsafe { self.b.FPDF_CreateNewDocument() };
        if h.is_null() {
            bail!("Unable to create document");
        }
        let (form, info) = self.init_form(h);
        let id = self.next_id;
        self.next_id += 1;
        self.docs.insert(
            id,
            Doc {
                handle: h,
                data: Vec::new(),
                form,
                _form_info: info,
                pages: HashMap::new(),
                text_pages: HashMap::new(),
                password: None,
                name: name.to_string(),
                path: None,
                undo: Vec::new(),
                redo: Vec::new(),
                fonts: HashMap::new(),
                revision: 1,
                modified: true,
                had_signatures: false,
            },
        );
        Ok(id)
    }

    fn close_pages(&self, doc: &mut Doc) {
        unsafe {
            for (_, tp) in doc.text_pages.drain() {
                self.b.FPDFText_ClosePage(tp);
            }
            for (_, p) in doc.pages.drain() {
                if !doc.form.is_null() {
                    self.b.FORM_OnBeforeClosePage(p, doc.form);
                }
                self.b.FPDF_ClosePage(p);
            }
        }
    }

    fn close_handle(&self, doc: &mut Doc) {
        self.close_pages(doc);
        unsafe {
            if !doc.form.is_null() {
                self.b.FPDFDOC_ExitFormFillEnvironment(doc.form);
                doc.form = std::ptr::null_mut();
            }
            self.b.FPDF_CloseDocument(doc.handle);
        }
        doc.fonts.clear();
    }

    pub fn close(&mut self, id: u32) -> Result<()> {
        self.drop_layer_view(id);
        if let Some(mut d) = self.docs.remove(&id) {
            self.close_handle(&mut d);
        }
        Ok(())
    }

    pub fn page(&mut self, id: u32, index: i32) -> Result<FPDF_PAGE> {
        let b = self.b;
        let d = self.doc(id)?;
        if let Some(p) = d.pages.get(&index) {
            return Ok(*p);
        }
        let count = unsafe { b.FPDF_GetPageCount(d.handle) };
        if index < 0 || index >= count {
            bail!("Page {} is out of range (1-{count})", index + 1);
        }
        let p = unsafe { b.FPDF_LoadPage(d.handle, index) };
        if p.is_null() {
            bail!("Unable to load page {}", index + 1);
        }
        if !d.form.is_null() {
            unsafe { b.FORM_OnAfterLoadPage(p, d.form) };
        }
        d.pages.insert(index, p);
        Ok(p)
    }

    pub fn text_page(&mut self, id: u32, index: i32) -> Result<FPDF_TEXTPAGE> {
        if let Some(tp) = self.doc(id)?.text_pages.get(&index) {
            return Ok(*tp);
        }
        let p = self.page(id, index)?;
        let tp = unsafe { self.b.FPDFText_LoadPage(p) };
        if tp.is_null() {
            bail!("Unable to read text on page {}", index + 1);
        }
        self.doc(id)?.text_pages.insert(index, tp);
        Ok(tp)
    }

    /// Drop the cached text page after content edits.
    pub fn invalidate_text(&mut self, id: u32, index: i32) {
        let b = self.b;
        if let Ok(d) = self.doc(id) {
            if let Some(tp) = d.text_pages.remove(&index) {
                unsafe { b.FPDFText_ClosePage(tp) };
            }
        }
    }

    /// After page insert/delete/move all cached page handles are stale.
    pub fn invalidate_all(&mut self, id: u32) {
        let b = self.b;
        if let Some(mut d) = self.docs.remove(&id) {
            let _ = b;
            self.close_pages(&mut d);
            self.docs.insert(id, d);
        }
    }

    pub fn page_count(&mut self, id: u32) -> Result<i32> {
        let h = self.doc(id)?.handle;
        Ok(unsafe { self.b.FPDF_GetPageCount(h) })
    }

    pub fn page_info(&mut self, id: u32, index: i32) -> Result<PageInfo> {
        let p = self.page(id, index)?;
        let b = self.b;
        let (w, h, rot) = unsafe { (b.FPDF_GetPageWidthF(p) as f64, b.FPDF_GetPageHeightF(p) as f64, b.FPDFPage_GetRotation(p)) };
        // Derive the exact user->view affine from PDFium at a large scale for precision.
        const S: f64 = 1000.0;
        let dev = |x: f64, y: f64| -> (f64, f64) {
            let (mut dx, mut dy) = (0 as c_int, 0 as c_int);
            unsafe {
                b.FPDF_PageToDevice(p, 0, 0, (w * S) as c_int, (h * S) as c_int, 0, x, y, &mut dx, &mut dy);
            }
            (dx as f64 / S, dy as f64 / S)
        };
        let o = dev(0.0, 0.0);
        let px = dev(1000.0, 0.0);
        let py = dev(0.0, 1000.0);
        let snap = |v: f64| {
            let r = v.round();
            if (v - r).abs() < 0.002 {
                r
            } else {
                v
            }
        };
        let m = Mat {
            a: snap((px.0 - o.0) / 1000.0),
            b: snap((px.1 - o.1) / 1000.0),
            c: snap((py.0 - o.0) / 1000.0),
            d: snap((py.1 - o.1) / 1000.0),
            e: o.0,
            f: o.1,
        };
        Ok(PageInfo { w, h, rot: rot * 90, m })
    }

    pub fn info(&mut self, id: u32) -> Result<DocInfo> {
        let n = self.page_count(id)?;
        let b = self.b;
        let h = self.doc(id)?.handle;
        // Cheap size query (no page parse) keeps opening large files fast; the exact
        // user->view matrix is fetched lazily per page with `page_info`.
        let mut pages = Vec::with_capacity(n as usize);
        for i in 0..n {
            let mut sz = pdfium_render::prelude::FS_SIZEF { width: 612.0, height: 792.0 };
            unsafe { b.FPDF_GetPageSizeByIndexF(h, i, &mut sz) };
            pages.push(PageInfo { w: sz.width as f64, h: sz.height as f64, rot: -1, m: Mat::IDENTITY });
        }
        let d = self.doc(id)?;
        let rev = unsafe { b.FPDF_GetSecurityHandlerRevision(h) };
        let perms = unsafe { b.FPDF_GetDocPermissions(h) } as u32;
        let mut ver: c_int = 0;
        unsafe { b.FPDF_GetFileVersion(h, &mut ver) };
        let sigs = signed_count(b, h);
        let mut meta = HashMap::new();
        for tag in ["Title", "Author", "Subject", "Keywords", "Creator", "Producer", "CreationDate", "ModDate"] {
            let v = read_wide(|buf, len| unsafe { b.FPDF_GetMetaText(h, tag, buf, len) });
            if !v.is_empty() {
                meta.insert(tag.to_string(), v);
            }
        }
        Ok(DocInfo {
            id,
            name: d.name.clone(),
            path: d.path.clone(),
            pages,
            encrypted: rev >= 0,
            permissions: perms,
            has_form: !d.form.is_null() && unsafe { b.FPDF_GetFormType(h) } > 0,
            signatures: sigs,
            version: ver,
            revision: d.revision,
            can_undo: !d.undo.is_empty(),
            can_redo: !d.redo.is_empty(),
            modified: d.modified,
            meta,
        })
    }

    /// Render page `index` at `scale` (device px per point). Optional clip in device px
    /// (x, y, w, h) renders only that tile of the full-page raster.
    pub fn render(&mut self, id: u32, index: i32, scale: f64, clip: Option<(i32, i32, i32, i32)>, opts: RenderOpts) -> Result<Rgba> {
        let mut p = self.page(id, index)?;
        let b = self.b;
        let mut form = self.doc(id)?.form;
        if opts.layers {
            // some layers hidden: draw from the layer view (form fields come from its annotations)
            if let Ok(Some(vp)) = self.view_page(id, index) {
                p = vp;
                form = std::ptr::null_mut();
            }
        }
        let (pw, ph) = unsafe { (b.FPDF_GetPageWidthF(p) as f64, b.FPDF_GetPageHeightF(p) as f64) };
        let full_w = (pw * scale).round().max(1.0) as i32;
        let full_h = (ph * scale).round().max(1.0) as i32;
        let (cx, cy, cw, ch) = clip.unwrap_or((0, 0, full_w, full_h));
        let cw = cw.clamp(1, 16384);
        let ch = ch.clamp(1, 16384);
        let stride = cw * 4;
        let mut data = vec![0u8; (stride * ch) as usize];
        unsafe {
            let bmp = b.FPDFBitmap_CreateEx(cw, ch, FPDFBitmap_BGRA, data.as_mut_ptr() as *mut c_void, stride);
            if bmp.is_null() {
                bail!("Out of memory rendering page");
            }
            b.FPDFBitmap_FillRect(bmp, 0, 0, cw, ch, 0xFFFFFFFF);
            let mut flags = FPDF_REVERSE_BYTE_ORDER;
            if opts.annotations {
                flags |= FPDF_ANNOT;
            }
            if opts.grayscale {
                flags |= FPDF_GRAYSCALE;
            }
            if opts.print {
                flags |= FPDF_PRINTING;
            }
            b.FPDF_RenderPageBitmap(bmp, p, -cx, -cy, full_w, full_h, 0, flags);
            if opts.forms && !form.is_null() {
                b.FPDF_FFLDraw(form, bmp, p, -cx, -cy, full_w, full_h, 0, flags);
            }
            b.FPDFBitmap_Destroy(bmp);
        }
        Ok(Rgba { w: cw as u32, h: ch as u32, data })
    }

    pub fn save_bytes(&mut self, id: u32, incremental: bool) -> Result<Vec<u8>> {
        let b = self.b;
        let d = self.doc(id)?;
        if !d.form.is_null() {
            unsafe { b.FORM_ForceToKillFocus(d.form) };
        }
        save_to_vec(b, d.handle, if incremental { FPDF_INCREMENTAL } else { FPDF_NO_INCREMENTAL })
    }

    /// Record an undo point before a mutation of the live document.
    pub fn checkpoint(&mut self, id: u32) -> Result<()> {
        let incremental = self.doc(id)?.had_signatures;
        let bytes = self.save_bytes(id, incremental)?;
        let d = self.doc(id)?;
        d.undo.push(bytes);
        d.redo.clear();
        let mut total: usize = d.undo.iter().map(|v| v.len()).sum();
        while total > MAX_UNDO_BYTES && d.undo.len() > 1 {
            total -= d.undo.remove(0).len();
        }
        Ok(())
    }

    /// Mark the document as changed after a mutation.
    pub fn touch(&mut self, id: u32) {
        if let Ok(d) = self.doc(id) {
            d.revision += 1;
            d.modified = true;
        }
    }

    /// Replace the live document with new bytes (undo/redo, or after a pipeline op).
    pub fn replace_bytes(&mut self, id: u32, data: Vec<u8>) -> Result<()> {
        let pw = self.doc(id)?.password.clone();
        let handle = match self.load_handle(&data, pw.as_deref()) {
            Ok(h) => h,
            // A pipeline may have removed encryption.
            Err(_) => self.load_handle(&data, None)?,
        };
        let (form, info) = self.init_form(handle);
        let mut d = self.docs.remove(&id).ok_or_else(|| anyhow!("Document {id} is not open"))?;
        self.close_handle(&mut d);
        d.handle = handle;
        d.data = data;
        d.form = form;
        d._form_info = info;
        d.revision += 1;
        self.docs.insert(id, d);
        crate::annots::strip_chill_annotations_quiet(self, id);
        Ok(())
    }

    pub fn undo(&mut self, id: u32) -> Result<bool> {
        let Some(prev) = self.doc(id)?.undo.pop() else { return Ok(false) };
        let incremental = self.doc(id)?.had_signatures;
        let cur = self.save_bytes(id, incremental)?;
        self.doc(id)?.redo.push(cur);
        self.replace_bytes(id, prev)?;
        self.touch(id);
        Ok(true)
    }

    pub fn redo(&mut self, id: u32) -> Result<bool> {
        let Some(next) = self.doc(id)?.redo.pop() else { return Ok(false) };
        let incremental = self.doc(id)?.had_signatures;
        let cur = self.save_bytes(id, incremental)?;
        self.doc(id)?.undo.push(cur);
        self.replace_bytes(id, next)?;
        self.touch(id);
        Ok(true)
    }

    /// Load bytes as a scratch document (not registered for the UI).
    pub fn load_temp(&self, data: &[u8], password: Option<&str>) -> Result<FPDF_DOCUMENT> {
        self.load_handle(data, password)
    }

    pub fn close_temp(&self, h: FPDF_DOCUMENT) {
        unsafe { self.b.FPDF_CloseDocument(h) };
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderOpts {
    pub annotations: bool,
    pub forms: bool,
    pub grayscale: bool,
    pub print: bool,
    /// honour the layers hidden on screen (display and printing only)
    pub layers: bool,
}

impl Default for RenderOpts {
    fn default() -> Self {
        RenderOpts { annotations: true, forms: true, grayscale: false, print: false, layers: false }
    }
}

/// Encode RGBA to PNG quickly (for the HTTP dev bridge and exports).
pub fn encode_png(img: &Rgba) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::FilterType::Sub);
        let mut w = enc.write_header()?;
        w.write_image_data(&img.data)?;
    }
    Ok(out)
}

pub fn encode_jpeg(img: &Rgba, quality: u8) -> Result<Vec<u8>> {
    let rgb: Vec<u8> = img.data.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode(&rgb, img.w, img.h, image::ExtendedColorType::Rgb8)?;
    Ok(out)
}

/// Number of signature fields that actually carry a signature. PDFium also counts
/// empty signature fields (placeholders waiting to be signed), which must not make
/// the document look signed.
fn signed_count(b: &'static Bindings, h: pdfium_render::prelude::FPDF_DOCUMENT) -> c_int {
    unsafe {
        let n = b.FPDF_GetSignatureCount(h);
        let mut signed = 0;
        for i in 0..n.max(0) {
            let s = b.FPDF_GetSignatureObject(h, i);
            if !s.is_null() && b.FPDFSignatureObj_GetContents(s, std::ptr::null_mut(), 0) > 0 {
                signed += 1;
            }
        }
        signed
    }
}
