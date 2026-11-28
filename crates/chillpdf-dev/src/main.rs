//! ChillPDF development bridge: serves the built UI and exposes the engine over HTTP
//! so the exact same front-end can be exercised in a desktop browser.
//! Author: Jorge Maravilla

use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chillpdf_core::worker::Worker;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Clone)]
struct App {
    w: Worker,
    tmp: PathBuf,
}

#[derive(Deserialize)]
struct Call {
    cmd: String,
    #[serde(default)]
    args: Value,
}

async fn call(State(app): State<App>, Json(c): Json<Call>) -> Json<Value> {
    let w = app.w.clone();
    let r = tokio::task::spawn_blocking(move || w.run(move |e| chillpdf_core::api::call(e, &c.cmd, &c.args))).await;
    Json(match r {
        Ok(Ok(Ok(v))) => json!({ "ok": true, "result": v }),
        Ok(Ok(Err(e))) => json!({ "ok": false, "error": e.to_string() }),
        Ok(Err(e)) => json!({ "ok": false, "error": e.to_string() }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    })
}

#[derive(Deserialize)]
struct RenderQ {
    doc: u32,
    page: i32,
    scale: f64,
    x: Option<i32>,
    y: Option<i32>,
    w: Option<i32>,
    h: Option<i32>,
    annots: Option<u8>,
}

async fn render(State(app): State<App>, Query(q): Query<RenderQ>) -> Response {
    let w = app.w.clone();
    let r = tokio::task::spawn_blocking(move || {
        w.run(move |e| {
            let clip = match (q.x, q.y, q.w, q.h) {
                (Some(x), Some(y), Some(w), Some(h)) => Some((x, y, w, h)),
                _ => None,
            };
            chillpdf_core::api::render(e, q.doc, q.page, q.scale, clip, q.annots.unwrap_or(1) == 1).and_then(|img| chillpdf_core::engine::encode_png(&img))
        })
    })
    .await;
    match r {
        Ok(Ok(Ok(png))) => ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response(),
        Ok(Ok(Err(e))) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "render failed").into_response(),
    }
}

#[derive(Deserialize)]
struct UploadQ {
    name: String,
}

async fn upload(State(app): State<App>, Query(q): Query<UploadQ>, body: Bytes) -> Json<Value> {
    let safe: String = q.name.chars().map(|c| if c.is_alphanumeric() || ".-_ ()".contains(c) { c } else { '_' }).collect();
    let dir = app.tmp.join(format!("u{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join(if safe.is_empty() { "file".into() } else { safe });
    match std::fs::write(&p, &body) {
        Ok(_) => Json(json!({ "ok": true, "path": p.to_string_lossy() })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

#[derive(Deserialize)]
struct FileQ {
    path: String,
}

async fn file(State(app): State<App>, Query(q): Query<FileQ>) -> Response {
    let p = PathBuf::from(&q.path);
    // Only serve files inside the bridge's temp folder.
    let ok = p.canonicalize().map(|c| c.starts_with(app.tmp.canonicalize().unwrap_or_default())).unwrap_or(false);
    if !ok {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    match std::fs::read(&p) {
        Ok(b) => {
            let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            ([(header::CONTENT_TYPE, "application/octet-stream".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))], b).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn tmpdir(State(app): State<App>) -> Json<Value> {
    Json(json!({ "tmp": app.tmp.to_string_lossy() }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lib = std::env::var("PDFIUM_LIB").map(PathBuf::from).unwrap_or_else(|_| root.join("vendor/pdfium/linux-x64/lib/libpdfium.so"));
    let res = root.join("src-tauri/resources");
    let data = std::env::var("CHILLPDF_DATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("chillpdf-dev-data"));
    let tmp = std::env::temp_dir().join("chillpdf-dev-files");
    std::fs::create_dir_all(&tmp)?;
    let w = Worker::start(move || chillpdf_core::Engine::new(&lib, res, data))?;
    let dist = root.join("dist");
    let app = Router::new()
        .route("/api/call", post(call))
        .route("/api/render", get(render))
        .route("/api/upload", post(upload))
        .route("/api/file", get(file))
        .route("/api/tmp", get(tmpdir))
        .fallback_service(tower_http::services::ServeDir::new(dist))
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024))
        .with_state(App { w, tmp });
    let port = std::env::var("PORT").unwrap_or_else(|_| "8787".into());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    println!("ChillPDF dev bridge on http://127.0.0.1:{port}");
    axum::serve(listener, app).await?;
    Ok(())
}
