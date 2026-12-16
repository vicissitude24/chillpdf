//! ChillPDF app shell (Tauri 2): engine bridge, page-image protocol, file handling,
//! platform services (scanner, OCR, share, print, TTS) and Google Drive.
//! Author: Jorge Maravilla

mod drive;
mod files;
mod native;
#[cfg(windows)]
mod win;

use chillpdf_core::worker::Worker;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{Emitter, Manager};

pub struct AppState {
    pub worker: Worker,
    pub tmp: PathBuf,
    pub data: PathBuf,
    pub launch: Mutex<Vec<FileRef>>,
    /// Paths the webview may read through chillpdf://localhost/file (picked files & temp outputs)
    pub allowed: Mutex<HashSet<PathBuf>>,
    pub drive: Mutex<drive::DriveState>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FileRef {
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

type CmdResult<T> = Result<T, String>;
fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl AppState {
    pub fn allow(&self, p: impl Into<PathBuf>) {
        let p: PathBuf = p.into();
        if let Ok(mut a) = self.allowed.lock() {
            if let Ok(c) = p.canonicalize() {
                a.insert(c);
            }
            a.insert(p);
        }
    }
    fn is_allowed(&self, p: &std::path::Path) -> bool {
        let canon = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        if canon.starts_with(self.tmp.canonicalize().unwrap_or_else(|_| self.tmp.clone())) {
            return true;
        }
        self.allowed.lock().map(|a| a.contains(&canon) || a.contains(p)).unwrap_or(false)
    }
}

// ------------------------------------------------------------------ engine command
#[tauri::command]
async fn engine(state: tauri::State<'_, AppState>, cmd: String, args: Value) -> CmdResult<Value> {
    // Remember files the engine opens so the UI may load previews from them.
    if let Some(p) = args.get("path").and_then(|v| v.as_str()) {
        state.allow(p);
    }
    let w = state.worker.clone();
    let res = tauri::async_runtime::spawn_blocking(move || w.run(move |e| chillpdf_core::api::call(e, &cmd, &args))).await.map_err(err)?;
    let out = res.map_err(err)?.map_err(err)?;
    if let Some(p) = out.get("path").and_then(|v| v.as_str()) {
        state.allow(p);
    }
    Ok(out)
}

#[tauri::command]
fn app_info(state: tauri::State<'_, AppState>) -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "dataDir": state.data.to_string_lossy(),
    })
}

#[tauri::command]
async fn launch_files<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> CmdResult<Vec<FileRef>> {
    let state = app.state::<AppState>();
    #[allow(unused_mut)]
    let mut v = std::mem::take(&mut *state.launch.lock().unwrap());
    #[cfg(target_os = "android")]
    {
        let more: Vec<FileRef> = native::call(&app, "takePendingFiles", json!({})).await.unwrap_or_default();
        v.extend(more);
    }
    for f in &v {
        state.allow(&f.path);
    }
    Ok(v)
}

/// Windows default-app helper. action: "status" | "open"
#[tauri::command]
async fn default_pdf_app<R: tauri::Runtime>(app: tauri::AppHandle<R>, action: String) -> CmdResult<Value> {
    #[cfg(windows)]
    {
        if action == "open" {
            let _ = win::register_file_handler();
            use tauri_plugin_opener::OpenerExt;
            // Windows 11 opens ChillPDF's own page; Windows 10 opens the Default apps list.
            if app.opener().open_url("ms-settings:defaultapps?registeredAppUser=ChillPDF", None::<&str>).is_err() {
                app.opener().open_url("ms-settings:defaultapps", None::<&str>).map_err(err)?;
            }
        }
        return Ok(json!({ "supported": true, "isDefault": win::is_default_pdf_app() }));
    }
    #[cfg(not(windows))]
    {
        let _ = (app, action);
        Ok(json!({ "supported": false, "isDefault": false }))
    }
}

// ------------------------------------------------------------------ page image protocol
fn bmp_from_rgba(img: &chillpdf_core::engine::Rgba) -> Vec<u8> {
    let (w, h) = (img.w as usize, img.h as usize);
    let data_len = w * h * 4;
    let mut out = Vec::with_capacity(54 + data_len);
    let file_len = (54 + data_len) as u32;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_len.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes()); // top-down
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for px in img.data.chunks_exact(4) {
        out.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    out
}

fn query(uri: &str) -> std::collections::HashMap<String, String> {
    url::Url::parse(uri).map(|u| u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect()).unwrap_or_default()
}

fn mime_for(path: &str) -> &'static str {
    let l = path.to_lowercase();
    if l.ends_with(".png") {
        "image/png"
    } else if l.ends_with(".jpg") || l.ends_with(".jpeg") {
        "image/jpeg"
    } else if l.ends_with(".gif") {
        "image/gif"
    } else if l.ends_with(".webp") {
        "image/webp"
    } else if l.ends_with(".bmp") {
        "image/bmp"
    } else if l.ends_with(".pdf") {
        "application/pdf"
    } else {
        "application/octet-stream"
    }
}

fn respond(status: u16, mime: &str, body: Vec<u8>) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "no-store")
        .body(body)
        .unwrap()
}

fn protocol<R: tauri::Runtime>(app: &tauri::AppHandle<R>, req: tauri::http::Request<Vec<u8>>, responder: tauri::UriSchemeResponder) {
    let uri = req.uri().to_string();
    let q = query(&uri);
    let path = req.uri().path().to_string();
    let state = app.state::<AppState>();
    if path.ends_with("/render") {
        let num = |k: &str| q.get(k).and_then(|v| v.parse::<f64>().ok());
        let (Some(doc), Some(page), Some(scale)) = (num("doc"), num("page"), num("scale")) else {
            return responder.respond(respond(400, "text/plain", b"bad request".to_vec()));
        };
        let clip = match (num("x"), num("y"), num("w"), num("h")) {
            (Some(x), Some(y), Some(w), Some(h)) => Some((x as i32, y as i32, w as i32, h as i32)),
            _ => None,
        };
        let annots = q.get("annots").map(|v| v != "0").unwrap_or(true);
        let w = state.worker.clone();
        std::thread::spawn(move || {
            let r = w.run(move |e| chillpdf_core::api::render(e, doc as u32, page as i32, scale, clip, annots));
            match r {
                Ok(Ok(img)) => {
                    // Desktop: uncompressed BMP (zero encode cost). Android: JPEG keeps the
                    // WebView bridge transfer small.
                    if cfg!(target_os = "android") {
                        match chillpdf_core::engine::encode_jpeg(&img, 92) {
                            Ok(j) => responder.respond(respond(200, "image/jpeg", j)),
                            Err(e) => responder.respond(respond(500, "text/plain", e.to_string().into_bytes())),
                        }
                    } else {
                        responder.respond(respond(200, "image/bmp", bmp_from_rgba(&img)))
                    }
                }
                Ok(Err(e)) => responder.respond(respond(404, "text/plain", e.to_string().into_bytes())),
                Err(e) => responder.respond(respond(500, "text/plain", e.to_string().into_bytes())),
            }
        });
        return;
    }
    if path.ends_with("/file") {
        let Some(p) = q.get("path").cloned() else {
            return responder.respond(respond(400, "text/plain", b"missing path".to_vec()));
        };
        let pb = PathBuf::from(&p);
        if !state.is_allowed(&pb) {
            return responder.respond(respond(403, "text/plain", b"forbidden".to_vec()));
        }
        match std::fs::read(&pb) {
            Ok(b) => responder.respond(respond(200, mime_for(&p), b)),
            Err(_) => responder.respond(respond(404, "text/plain", b"not found".to_vec())),
        }
        return;
    }
    responder.respond(respond(404, "text/plain", b"not found".to_vec()));
}

// ------------------------------------------------------------------ startup
fn pdfium_path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> PathBuf {
    if let Ok(p) = std::env::var("PDFIUM_LIB") {
        return PathBuf::from(p);
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        return PathBuf::from("libpdfium.so");
    }
    #[cfg(not(target_os = "android"))]
    {
        let res = app.path().resource_dir().unwrap_or_default().join("pdfium");
        let name = if cfg!(windows) { "pdfium.dll" } else if cfg!(target_os = "macos") { "libpdfium.dylib" } else { "libpdfium.so" };
        let p = res.join(name);
        if p.exists() {
            return p;
        }
        // development fallback: run from the repository
        let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/pdfium").join(name);
        if dev.exists() {
            return dev;
        }
        p
    }
}

fn resources_dir<R: tauri::Runtime>(app: &tauri::AppHandle<R>, data: &std::path::Path) -> PathBuf {
    #[cfg(target_os = "android")]
    {
        let _ = app;
        native::extract_android_fonts(data)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = data;
        let r = app.path().resource_dir().unwrap_or_default();
        if r.join("fonts").exists() {
            r
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources")
        }
    }
}

fn pdf_args(args: &[String]) -> Vec<FileRef> {
    args.iter()
        .skip(1)
        .filter(|a| {
            let l = a.to_lowercase();
            (l.ends_with(".pdf") || l.ends_with(".dxf") || l.ends_with(".dwg")) && std::path::Path::new(a).exists()
        })
        .map(|a| FileRef { path: a.clone(), name: std::path::Path::new(a).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), uri: None })
        .collect()
}

/// HTTP client the engine uses to reach timestamp servers (RFC 3161) and certificate
/// revocation services (OCSP, CRL). Only hashes and certificate serial numbers are sent;
/// the document never leaves the device.
struct TsaHttp;

impl TsaHttp {
    fn run(req: impl FnOnce(&reqwest::blocking::Client) -> reqwest::blocking::RequestBuilder) -> anyhow::Result<Vec<u8>> {
        let client = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(30)).user_agent("ChillPDF/1.0").build()?;
        let r = req(&client).send().map_err(|e| {
            if e.is_timeout() {
                anyhow::anyhow!("the server did not answer in time")
            } else if e.is_connect() {
                anyhow::anyhow!("could not connect (check the address and your internet connection)")
            } else {
                anyhow::anyhow!("{e}")
            }
        })?;
        if !r.status().is_success() {
            anyhow::bail!("the server answered HTTP {}", r.status().as_u16());
        }
        Ok(r.bytes()?.to_vec())
    }
}

impl chillpdf_core::sign::HttpPost for TsaHttp {
    fn post(&self, url: &str, content_type: &str, body: &[u8]) -> anyhow::Result<Vec<u8>> {
        Self::run(|c| c.post(url).header("Content-Type", content_type).body(body.to_vec()))
    }
    fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        Self::run(|c| c.get(url))
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let files = pdf_args(&argv);
            if let Some(st) = app.try_state::<AppState>() {
                for f in &files {
                    st.allow(&f.path);
                }
            }
            if !files.is_empty() {
                let _ = app.emit("open-files", files);
            }
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }));
    }
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(native::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let data = app.path().app_data_dir().unwrap_or_else(|_| std::env::temp_dir().join("ChillPDF"));
            let tmp = app.path().app_cache_dir().unwrap_or_else(|_| std::env::temp_dir()).join("work");
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp)?;
            std::fs::create_dir_all(&data)?;
            let lib = pdfium_path(&handle);
            let res = resources_dir(&handle, &data);
            let data2 = data.clone();
            let worker = Worker::start(move || {
                let mut e = chillpdf_core::Engine::new(&lib, res, data2)?;
                #[cfg(windows)]
                {
                    e.ocr = Some(Box::new(win::WinOcr));
                    e.signer = Some(Box::new(win::WinCertStore));
                }
                e.http = Some(Box::new(TsaHttp));
                Ok(e)
            })
            .map_err(|e| format!("ChillPDF engine failed to start: {e}"))?;
            #[cfg(windows)]
            if let Some(h) = app.get_webview_window("main").and_then(|w| w.hwnd().ok()) {
                win::set_sign_window(h.0 as isize);
            }
            #[cfg(windows)]
            std::thread::spawn(|| {
                if let Err(e) = win::register_file_handler() {
                    eprintln!("chillpdf: file-type registration failed: {e}");
                }
            });
            let launch = pdf_args(&std::env::args().collect::<Vec<_>>());
            app.manage(AppState {
                worker,
                tmp: tmp.clone(),
                data: data.clone(),
                launch: Mutex::new(launch),
                allowed: Mutex::new(HashSet::new()),
                drive: Mutex::new(drive::DriveState::load(&data)),
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                let files: Vec<FileRef> = paths
                    .iter()
                    .filter(|p| p.extension().map(|e| ["pdf", "dxf", "dwg"].iter().any(|x| e.eq_ignore_ascii_case(x))).unwrap_or(false))
                    .map(|p| FileRef { path: p.to_string_lossy().into_owned(), name: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), uri: None })
                    .collect();
                if let Some(st) = window.app_handle().try_state::<AppState>() {
                    for f in &files {
                        st.allow(&f.path);
                    }
                }
                if !files.is_empty() {
                    let _ = window.emit("open-files", files);
                }
            }
        })
        .register_asynchronous_uri_scheme_protocol("chillpdf", |ctx, req, responder| protocol(ctx.app_handle(), req, responder))
        .invoke_handler(tauri::generate_handler![
            engine,
            app_info,
            launch_files,
            default_pdf_app,
            files::pick_files,
            files::save_target,
            files::save_folder,
            files::finish_save,
            files::temp_path,
            files::save_in_place_target,
            files::share_file,
            files::open_url,
            files::print_file,
            native::scan,
            native::twain_sources,
            native::oda_status,
            native::dwg_to_dxf,
            native::ocr_image,
            native::speak,
            native::stop_speaking,
            drive::drive,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ChillPDF");
}
