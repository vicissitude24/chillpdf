//! Platform services. On Android these are implemented by the Kotlin `ChillPlugin`
//! (Storage Access Framework, ML Kit document scanner & OCR, share, print, TTS, Google
//! authorisation). On Windows the scanner uses WIA; elsewhere SANE's `scanimage`.
//! Author: Jorge Maravilla

use crate::{err, AppState, CmdResult, FileRef};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{AppHandle, Manager, Runtime};

#[cfg(target_os = "android")]
pub struct Mobile<R: Runtime>(pub std::sync::Arc<tauri::plugin::PluginHandle<R>>);

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("chillnative")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            {
                let handle = _api.register_android_plugin("com.jmaravilla.chillpdf", "ChillPlugin")?;
                _app.manage(Mobile(std::sync::Arc::new(handle)));
            }
            Ok(())
        })
        .build()
}

/// Call a Kotlin plugin method (Android only).
#[allow(unused_variables)]
pub async fn call<R: Runtime, T: DeserializeOwned + Send + 'static>(app: &AppHandle<R>, method: &str, payload: Value) -> CmdResult<T> {
    #[cfg(target_os = "android")]
    {
        let h = app.state::<Mobile<R>>().0.clone();
        let m = method.to_string();
        return tauri::async_runtime::spawn_blocking(move || h.run_mobile_plugin::<T>(&m, payload)).await.map_err(err)?.map_err(|e| e.to_string());
    }
    #[cfg(not(target_os = "android"))]
    {
        Err(format!("{method} is only available on Android"))
    }
}

/// Scanners with a TWAIN driver (Windows only; an empty list elsewhere).
#[tauri::command]
pub async fn twain_sources<R: Runtime>(app: AppHandle<R>) -> CmdResult<Value> {
    #[cfg(windows)]
    {
        let res = app.path().resource_dir().map_err(err)?;
        let (list, manager) = tauri::async_runtime::spawn_blocking(move || crate::win::twain_sources(&res)).await.map_err(err)?;
        Ok(json!({ "sources": list, "manager": manager }))
    }
    #[cfg(not(windows))]
    {
        let _ = &app;
        Ok(json!({ "sources": [], "manager": false }))
    }
}

/// Is the ODA File Converter (needed for DWG drawings) available? Windows only.
#[tauri::command]
pub async fn oda_status(oda: Option<String>) -> CmdResult<Value> {
    #[cfg(windows)]
    {
        let p = tauri::async_runtime::spawn_blocking(move || crate::win::find_oda(oda.as_deref())).await.map_err(err)?;
        Ok(json!({ "supported": true, "found": p.is_some(), "path": p.map(|p| p.to_string_lossy().into_owned()) }))
    }
    #[cfg(not(windows))]
    {
        let _ = oda;
        Ok(json!({ "supported": false, "found": false, "path": null }))
    }
}

/// Convert a DWG drawing to DXF with the ODA File Converter. Windows only.
#[tauri::command]
pub async fn dwg_to_dxf<R: Runtime>(app: AppHandle<R>, path: String, oda: Option<String>) -> CmdResult<Value> {
    #[cfg(windows)]
    {
        let st = app.state::<AppState>();
        let work = st.tmp.join(format!("dwg-{:x}", rand::random::<u32>()));
        let input = std::path::PathBuf::from(&path);
        let out = tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<std::path::PathBuf> {
            let exe = crate::win::find_oda(oda.as_deref()).ok_or_else(|| anyhow::anyhow!("ODA_MISSING"))?;
            crate::win::dwg_to_dxf(&exe, &input, &work)
        })
        .await
        .map_err(err)?
        .map_err(err)?;
        st.allow(&out);
        Ok(json!({ "path": out.to_string_lossy() }))
    }
    #[cfg(not(windows))]
    {
        let _ = (&app, &path, &oda);
        Err("DWG_UNSUPPORTED".to_string())
    }
}

#[tauri::command]
pub async fn scan<R: Runtime>(app: AppHandle<R>, source: String) -> CmdResult<Vec<FileRef>> {
    let _ = &source;
    let st = app.state::<AppState>();
    let dir = st.tmp.join(format!("scan-{:x}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).map_err(err)?;
    #[cfg(target_os = "android")]
    let paths: Vec<String> = {
        let r: Value = call(&app, "scanDocument", json!({ "dir": dir.to_string_lossy() })).await?;
        r.get("paths").and_then(|p| serde_json::from_value(p.clone()).ok()).unwrap_or_default()
    };
    #[cfg(windows)]
    let paths: Vec<String> = {
        let hwnd = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize).unwrap_or(0);
        let d = dir.clone();
        if let Some(id) = source.strip_prefix("twain:") {
            // TWAIN driver, run by a helper program (see win.rs)
            let res = app.path().resource_dir().map_err(err)?;
            let id = id.to_string();
            tauri::async_runtime::spawn_blocking(move || crate::win::twain_scan(&res, &d, &id)).await.map_err(err)?.map_err(err)?
        } else {
            tauri::async_runtime::spawn_blocking(move || crate::win::scan(hwnd, &d)).await.map_err(err)?.map_err(err)?
        }
    };
    #[cfg(all(not(windows), not(target_os = "android")))]
    let paths: Vec<String> = {
        let out = dir.join("scan-001.png");
        let o = std::process::Command::new("scanimage").args(["--format=png", "--resolution=300", "-o"]).arg(&out).output();
        match o {
            Ok(r) if r.status.success() && out.exists() => vec![out.to_string_lossy().into_owned()],
            _ => return Err("No scanner found (SANE 'scanimage' is not available)".into()),
        }
    };
    let mut files = Vec::new();
    for p in paths {
        st.allow(&p);
        let name = std::path::Path::new(&p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        files.push(FileRef { path: p, name, uri: None });
    }
    Ok(files)
}

#[tauri::command]
pub async fn ocr_image<R: Runtime>(app: AppHandle<R>, path: String, lang: String) -> CmdResult<Value> {
    let r: Value = call(&app, "ocrImage", json!({ "path": path, "lang": lang })).await?;
    Ok(r.get("words").cloned().unwrap_or(json!([])))
}

#[tauri::command]
pub async fn speak<R: Runtime>(app: AppHandle<R>, text: String, rate: f64) -> CmdResult<()> {
    let _: Value = call(&app, "speak", json!({ "text": text, "rate": rate })).await?;
    Ok(())
}

#[tauri::command]
pub async fn stop_speaking<R: Runtime>(app: AppHandle<R>) -> CmdResult<()> {
    let _: Value = call(&app, "stopSpeaking", json!({})).await?;
    Ok(())
}

/// Android has no resource directory on disk: unpack the bundled fonts once.
#[cfg(target_os = "android")]
pub fn extract_android_fonts(data: &std::path::Path) -> std::path::PathBuf {
    macro_rules! fonts {
        ($($f:literal),* $(,)?) => { &[ $( ($f, include_bytes!(concat!("../resources/fonts/", $f)) as &[u8]) ),* ] };
    }
    const FONTS: &[(&str, &[u8])] = fonts!(
        "LiberationSans-Regular.ttf", "LiberationSans-Bold.ttf", "LiberationSans-Italic.ttf", "LiberationSans-BoldItalic.ttf",
        "LiberationSerif-Regular.ttf", "LiberationSerif-Bold.ttf", "LiberationSerif-Italic.ttf", "LiberationSerif-BoldItalic.ttf",
        "LiberationMono-Regular.ttf", "LiberationMono-Bold.ttf",
        "Carlito-Regular.ttf", "Carlito-Bold.ttf", "Carlito-Italic.ttf", "Carlito-BoldItalic.ttf",
        "Caladea-Regular.ttf", "Caladea-Bold.ttf",
        "Montserrat_400Regular.ttf", "Montserrat_700Bold.ttf", "Montserrat_400Regular_Italic.ttf", "Montserrat_700Bold_Italic.ttf",
    );
    let res = data.join("res");
    let dir = res.join("fonts");
    let _ = std::fs::create_dir_all(&dir);
    for (name, bytes) in FONTS {
        let p = dir.join(name);
        if std::fs::metadata(&p).map(|m| m.len() as usize != bytes.len()).unwrap_or(true) {
            let _ = std::fs::write(&p, bytes);
        }
    }
    res
}
