//! File dialogs and safe saving. Desktop uses native dialogs and writes to a temp file
//! first, then moves it into place (so a failed save never corrupts the original).
//! Android uses the Storage Access Framework through the ChillPDF native plugin.
//! Author: Jorge Maravilla

use crate::{err, AppState, CmdResult, FileRef};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, Runtime};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Target {
    /// where the engine writes
    pub path: String,
    /// "move" (desktop), "uri" (Android SAF), "downloads" (Android), "none"
    pub finalize: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default)]
    pub name: String,
}

fn filters(kind: &str) -> (&'static str, Vec<&'static str>) {
    match kind {
        "pdf" => ("PDF documents", vec!["pdf"]),
        "doc" => ("PDF documents and drawings", vec!["pdf", "dwg", "dxf"]),
        "cad" => ("CAD drawings (DWG, DXF)", vec!["dwg", "dxf"]),
        "image" => ("Images", vec!["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"]),
        "office" => ("Office documents", vec!["doc", "docx", "odt", "rtf", "txt", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp"]),
        "p12" => ("Digital ID", vec!["p12", "pfx"]),
        "cert" => ("Certificates", vec!["cer", "crt", "pem", "der"]),
        "txt" => ("Text", vec!["txt"]),
        "png" => ("PNG image", vec!["png"]),
        "cer" => ("Certificate", vec!["cer"]),
        "docx" => ("Word document", vec!["docx"]),
        "odt" => ("OpenDocument text", vec!["odt"]),
        "xlsx" => ("Excel workbook", vec!["xlsx"]),
        "pptx" => ("PowerPoint presentation", vec!["pptx"]),
        _ => ("All files", vec!["*"]),
    }
}

fn unique_tmp(state: &AppState, name: &str) -> PathBuf {
    let n: u64 = rand::random();
    let dir = state.tmp.join(format!("{:x}", n));
    let _ = std::fs::create_dir_all(&dir);
    let safe: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    dir.join(if safe.is_empty() { "file".into() } else { safe })
}

#[tauri::command]
pub async fn pick_files<R: Runtime>(app: AppHandle<R>, kind: String, multiple: bool) -> CmdResult<Vec<FileRef>> {
    #[cfg(target_os = "android")]
    {
        let v: Vec<FileRef> = crate::native::call(&app, "pickFiles", json!({ "kind": kind, "multiple": multiple })).await?;
        let st = app.state::<AppState>();
        for f in &v {
            st.allow(&f.path);
        }
        return Ok(v);
    }
    #[cfg(not(target_os = "android"))]
    {
        use tauri_plugin_dialog::DialogExt;
        let (label, exts) = filters(&kind);
        let app2 = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            let mut d = app2.dialog().file().set_title("Open");
            if exts != vec!["*"] {
                d = d.add_filter(label, &exts);
            }
            if multiple {
                d.blocking_pick_files().unwrap_or_default()
            } else {
                d.blocking_pick_file().map(|f| vec![f]).unwrap_or_default()
            }
        })
        .await
        .map_err(err)?;
        let st = app.state::<AppState>();
        let mut out = Vec::new();
        for f in picked {
            if let Ok(p) = f.into_path() {
                st.allow(&p);
                out.push(FileRef { name: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), path: p.to_string_lossy().into_owned(), uri: None });
            }
        }
        Ok(out)
    }
}

#[tauri::command]
pub async fn save_target<R: Runtime>(app: AppHandle<R>, name: String, kind: String) -> CmdResult<Option<Target>> {
    let st = app.state::<AppState>();
    let tmp = unique_tmp(&st, &name);
    #[cfg(target_os = "android")]
    {
        let mime = match kind.as_str() {
            "pdf" => "application/pdf",
            "png" => "image/png",
            "txt" => "text/plain",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "odt" => "application/vnd.oasis.opendocument.text",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "p12" => "application/x-pkcs12",
            "cer" => "application/pkix-cert",
            _ => "application/octet-stream",
        };
        let r: Value = crate::native::call(&app, "createDocument", json!({ "name": name, "mime": mime })).await?;
        let Some(uri) = r.get("uri").and_then(|u| u.as_str()) else { return Ok(None) };
        let disp = r.get("name").and_then(|u| u.as_str()).unwrap_or(&name).to_string();
        return Ok(Some(Target { path: tmp.to_string_lossy().into_owned(), finalize: "uri".into(), final_path: None, uri: Some(uri.to_string()), name: disp }));
    }
    #[cfg(not(target_os = "android"))]
    {
        use tauri_plugin_dialog::DialogExt;
        let (label, exts) = filters(&kind);
        let app2 = app.clone();
        let n2 = name.clone();
        let chosen = tauri::async_runtime::spawn_blocking(move || {
            let mut d = app2.dialog().file().set_title("Save as").set_file_name(&n2);
            if exts != vec!["*"] {
                d = d.add_filter(label, &exts);
            }
            d.blocking_save_file()
        })
        .await
        .map_err(err)?;
        let Some(fp) = chosen else { return Ok(None) };
        let mut p = fp.into_path().map_err(err)?;
        if kind == "pdf" && p.extension().is_none() {
            p.set_extension("pdf");
        }
        st.allow(&p);
        Ok(Some(Target {
            path: tmp.to_string_lossy().into_owned(),
            finalize: "move".into(),
            name: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            final_path: Some(p.to_string_lossy().into_owned()),
            uri: None,
        }))
    }
}

#[tauri::command]
pub async fn save_in_place_target<R: Runtime>(app: AppHandle<R>, path: String, uri: Option<String>) -> CmdResult<Option<Target>> {
    let st = app.state::<AppState>();
    let name = Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "document.pdf".into());
    // never overwrite our own temp/cache copies in place
    if Path::new(&path).starts_with(&st.tmp) && uri.is_none() {
        return Ok(None);
    }
    let tmp = unique_tmp(&st, &name);
    if let Some(u) = uri {
        return Ok(Some(Target { path: tmp.to_string_lossy().into_owned(), finalize: "uri".into(), final_path: None, uri: Some(u), name }));
    }
    #[cfg(target_os = "android")]
    {
        // Files opened without a writable URI cannot be overwritten on Android.
        return Ok(None);
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(Some(Target { path: tmp.to_string_lossy().into_owned(), finalize: "move".into(), final_path: Some(path), uri: None, name }))
    }
}

#[tauri::command]
pub async fn save_folder<R: Runtime>(app: AppHandle<R>, base: String) -> CmdResult<Option<Target>> {
    let st = app.state::<AppState>();
    #[cfg(target_os = "android")]
    {
        let tmp = unique_tmp(&st, &base);
        let _ = std::fs::create_dir_all(&tmp);
        return Ok(Some(Target { path: tmp.to_string_lossy().into_owned(), finalize: "downloads".into(), final_path: None, uri: None, name: base }));
    }
    #[cfg(not(target_os = "android"))]
    {
        use tauri_plugin_dialog::DialogExt;
        let app2 = app.clone();
        let chosen = tauri::async_runtime::spawn_blocking(move || app2.dialog().file().set_title("Choose a folder").blocking_pick_folder()).await.map_err(err)?;
        let Some(fp) = chosen else { return Ok(None) };
        let p = fp.into_path().map_err(err)?;
        st.allow(&p);
        Ok(Some(Target { path: p.to_string_lossy().into_owned(), finalize: "none".into(), final_path: None, uri: None, name: base }))
    }
}

fn move_into_place(src: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // different volume or target in use: copy then remove
    std::fs::copy(src, dst)?;
    let _ = std::fs::remove_file(src);
    Ok(())
}

#[tauri::command]
pub async fn finish_save<R: Runtime>(app: AppHandle<R>, target: Target, files: Option<Vec<Value>>) -> CmdResult<Value> {
    let st = app.state::<AppState>();
    match target.finalize.as_str() {
        "move" => {
            let dst = target.final_path.clone().ok_or("missing destination")?;
            move_into_place(Path::new(&target.path), Path::new(&dst)).map_err(|e| format!("Could not save to {dst}: {e}. Is the file open in another program?"))?;
            st.allow(&dst);
            Ok(json!({ "path": dst }))
        }
        "uri" => {
            let uri = target.uri.clone().ok_or("missing uri")?;
            let _: Value = crate::native::call(&app, "writeUri", json!({ "uri": uri, "path": target.path })).await?;
            Ok(json!({ "uri": uri }))
        }
        "downloads" => {
            let list: Vec<String> = match files {
                Some(f) => f.iter().filter_map(|v| v.get("path").and_then(|p| p.as_str()).map(|s| s.to_string())).collect(),
                None => vec![target.path.clone()],
            };
            let r: Value = crate::native::call(&app, "saveToDownloads", json!({ "paths": list, "folder": "ChillPDF" })).await?;
            Ok(r)
        }
        _ => Ok(json!({})),
    }
}

#[tauri::command]
pub fn temp_path(state: tauri::State<'_, AppState>, name: String) -> String {
    unique_tmp(&state, &name).to_string_lossy().into_owned()
}

#[tauri::command]
pub async fn share_file<R: Runtime>(app: AppHandle<R>, path: String, name: String) -> CmdResult<()> {
    #[cfg(target_os = "android")]
    {
        let _: Value = crate::native::call(&app, "share", json!({ "path": path, "name": name })).await?;
        return Ok(());
    }
    #[cfg(not(target_os = "android"))]
    {
        // Desktop: save a copy next to the user's documents and reveal it for e-mail/Teams/etc.
        let docs = app.path().document_dir().unwrap_or_else(|_| std::env::temp_dir()).join("ChillPDF shared");
        std::fs::create_dir_all(&docs).map_err(err)?;
        let dst = docs.join(&name);
        std::fs::copy(&path, &dst).map_err(err)?;
        use tauri_plugin_opener::OpenerExt;
        app.opener().reveal_item_in_dir(&dst).map_err(err)?;
        Ok(())
    }
}

#[tauri::command]
pub async fn open_url<R: Runtime>(app: AppHandle<R>, url: String) -> CmdResult<()> {
    if !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")) {
        return Err("Only web and e-mail links can be opened".into());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(url, None::<&str>).map_err(err)
}

#[tauri::command]
pub async fn print_file<R: Runtime>(app: AppHandle<R>, path: String) -> CmdResult<()> {
    #[cfg(target_os = "android")]
    {
        let _: Value = crate::native::call(&app, "print", json!({ "path": path })).await?;
        return Ok(());
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, path);
        Err("use_web_print".into())
    }
}
