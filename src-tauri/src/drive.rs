//! Google Drive client (the user's personal Drive is ChillPDF's only cloud).
//! Scopes: drive.file (files ChillPDF creates/opens) + drive.appdata (hidden app folder).
//! Desktop: OAuth 2.0 installed-app flow with PKCE and a loopback redirect; the refresh
//! token is encrypted with Windows DPAPI. Android: token from Google Identity
//! AuthorizationClient via the native plugin.
//! Author: Jorge Maravilla

use crate::{err, AppState, CmdResult};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, Runtime};

const SCOPES: &str = "https://www.googleapis.com/auth/drive.file https://www.googleapis.com/auth/drive.appdata";
const API: &str = "https://www.googleapis.com/drive/v3";
const UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3";

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct DriveState {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    /// base64 of the (DPAPI-protected on Windows) refresh token
    #[serde(default)]
    pub refresh: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub folders: HashMap<String, String>,
    #[serde(skip)]
    pub access: String,
    #[serde(skip)]
    pub expires: u64,
    #[serde(skip)]
    path: PathBuf,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl DriveState {
    pub fn load(data: &Path) -> DriveState {
        let path = data.join("drive.json");
        let mut s: DriveState = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.path = path;
        if s.client_id.is_empty() {
            s.client_id = option_env!("CHILLPDF_GOOGLE_CLIENT_ID").unwrap_or("").to_string();
            s.client_secret = option_env!("CHILLPDF_GOOGLE_CLIENT_SECRET").unwrap_or("").to_string();
        }
        s
    }
    fn save(&self) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(&self.path, b);
        }
    }
    fn set_refresh(&mut self, token: &str) {
        #[cfg(windows)]
        let bytes = crate::win::protect(token.as_bytes()).unwrap_or_default();
        #[cfg(not(windows))]
        let bytes = token.as_bytes().to_vec();
        self.refresh = base64::engine::general_purpose::STANDARD.encode(bytes);
    }
    fn get_refresh(&self) -> Option<String> {
        if self.refresh.is_empty() {
            return None;
        }
        let raw = base64::engine::general_purpose::STANDARD.decode(&self.refresh).ok()?;
        #[cfg(windows)]
        let raw = crate::win::unprotect(&raw).ok()?;
        String::from_utf8(raw).ok()
    }
}

fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(300)).user_agent("ChillPDF/1.0").build().expect("http client")
}

fn check(r: reqwest::blocking::Response) -> Result<reqwest::blocking::Response> {
    if r.status().is_success() {
        return Ok(r);
    }
    let code = r.status();
    let body = r.text().unwrap_or_default();
    let msg = serde_json::from_str::<Value>(&body).ok().and_then(|v| v["error"]["message"].as_str().map(|s| s.to_string())).unwrap_or(body);
    bail!("Google Drive error {code}: {msg}")
}

// ------------------------------------------------------------------ desktop OAuth (loopback + PKCE)
#[cfg(not(target_os = "android"))]
fn interactive_login<R: Runtime>(app: &AppHandle<R>, st: &mut DriveState) -> Result<()> {
    if st.client_id.is_empty() {
        bail!("NEEDS_CLIENT_ID");
    }
    let mut verifier_bytes = [0u8; 48];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut verifier_bytes);
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(verifier_bytes);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state_tok: String = format!("{:x}", rand::random::<u64>());
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let auth = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={}&code_challenge_method=S256&state={}&access_type=offline&prompt=consent",
        urlencoding::encode(&st.client_id),
        urlencoding::encode(&redirect),
        urlencoding::encode(SCOPES),
        challenge,
        state_tok
    );
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(auth, None::<&str>).map_err(|e| anyhow!("Unable to open the browser: {e}"))?;
    listener.set_nonblocking(false)?;
    // wait up to 5 minutes for the redirect
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let code = loop {
        if std::time::Instant::now() > deadline {
            bail!("Google sign-in timed out");
        }
        let (mut stream, _) = listener.accept()?;
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let line = req.lines().next().unwrap_or("");
        let path = line.split_whitespace().nth(1).unwrap_or("/");
        let q: HashMap<String, String> = url::Url::parse(&format!("http://x{path}")).map(|u| u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect()).unwrap_or_default();
        let (ok, html) = if q.get("state") != Some(&state_tok) {
            (None, "Invalid request.")
        } else if let Some(c) = q.get("code") {
            (Some(c.clone()), "ChillPDF is now connected to Google Drive. You can close this tab.")
        } else {
            (None, "Sign-in was cancelled. You can close this tab.")
        };
        let page = format!("<!doctype html><meta charset=utf-8><title>ChillPDF</title><body style=\"font-family:Segoe UI,Arial;padding:40px\"><h2>{html}</h2></body>");
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", page.len(), page);
        if q.contains_key("error") {
            bail!("Google sign-in was cancelled");
        }
        if let Some(c) = ok {
            break c;
        }
    };
    let tok: Value = check(
        http()
            .post("https://oauth2.googleapis.com/token")
            .form(&[("code", code.as_str()), ("client_id", &st.client_id), ("client_secret", &st.client_secret), ("redirect_uri", &redirect), ("grant_type", "authorization_code"), ("code_verifier", &verifier)])
            .send()?,
    )?
    .json()?;
    st.access = tok["access_token"].as_str().unwrap_or("").to_string();
    st.expires = now() + tok["expires_in"].as_u64().unwrap_or(3600) - 60;
    if let Some(r) = tok["refresh_token"].as_str() {
        st.set_refresh(r);
    }
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn refresh_access(st: &mut DriveState) -> Result<bool> {
    let Some(rt) = st.get_refresh() else { return Ok(false) };
    let r = http().post("https://oauth2.googleapis.com/token").form(&[("refresh_token", rt.as_str()), ("client_id", &st.client_id), ("client_secret", &st.client_secret), ("grant_type", "refresh_token")]).send()?;
    if !r.status().is_success() {
        st.refresh.clear();
        st.save();
        return Ok(false);
    }
    let tok: Value = r.json()?;
    st.access = tok["access_token"].as_str().unwrap_or("").to_string();
    st.expires = now() + tok["expires_in"].as_u64().unwrap_or(3600) - 60;
    Ok(true)
}

/// Returns a valid access token, signing in interactively when `interactive`.
async fn token<R: Runtime>(app: &AppHandle<R>, interactive: bool) -> CmdResult<Option<String>> {
    let st = app.state::<AppState>();
    {
        let d = st.drive.lock().unwrap();
        if !d.access.is_empty() && d.expires > now() {
            return Ok(Some(d.access.clone()));
        }
    }
    #[cfg(target_os = "android")]
    {
        let r: Value = crate::native::call(app, "googleAuthorize", json!({ "scopes": SCOPES.split(' ').collect::<Vec<_>>(), "interactive": interactive })).await?;
        let Some(t) = r.get("accessToken").and_then(|v| v.as_str()) else { return Ok(None) };
        let mut d = st.drive.lock().unwrap();
        d.access = t.to_string();
        d.expires = now() + 50 * 60;
        d.refresh = "android".into();
        d.save();
        return Ok(Some(t.to_string()));
    }
    #[cfg(not(target_os = "android"))]
    {
        let app2 = app.clone();
        let res = tauri::async_runtime::spawn_blocking(move || -> Result<Option<String>> {
            let st = app2.state::<AppState>();
            let mut d = st.drive.lock().unwrap().clone();
            let ok = refresh_access(&mut d)?;
            if !ok {
                if !interactive {
                    return Ok(None);
                }
                interactive_login(&app2, &mut d)?;
            }
            let t = d.access.clone();
            let path = st.drive.lock().unwrap().path.clone();
            d.path = path;
            d.save();
            *st.drive.lock().unwrap() = d;
            Ok(Some(t))
        })
        .await
        .map_err(err)?;
        res.map_err(err)
    }
}

// ------------------------------------------------------------------ REST helpers (blocking)
struct Api {
    tok: String,
}

impl Api {
    fn get(&self, url: &str) -> Result<Value> {
        Ok(check(http().get(url).bearer_auth(&self.tok).send()?)?.json()?)
    }
    fn about(&self) -> Result<String> {
        let v = self.get(&format!("{API}/about?fields=user(emailAddress,displayName)"))?;
        Ok(v["user"]["emailAddress"].as_str().unwrap_or("").to_string())
    }
    fn find(&self, q: &str, spaces: &str) -> Result<Vec<Value>> {
        let url = format!("{API}/files?q={}&spaces={spaces}&fields=files(id,name,size,modifiedTime,mimeType,webViewLink)&orderBy=modifiedTime%20desc&pageSize=200", urlencoding::encode(q));
        Ok(self.get(&url)?["files"].as_array().cloned().unwrap_or_default())
    }
    fn ensure_folder(&self, cache: &mut HashMap<String, String>, path: &str) -> Result<String> {
        if let Some(id) = cache.get(path) {
            // verify it still exists
            if self.get(&format!("{API}/files/{id}?fields=id,trashed")).map(|v| !v["trashed"].as_bool().unwrap_or(false)).unwrap_or(false) {
                return Ok(id.clone());
            }
        }
        let mut parent = "root".to_string();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let q = format!("name = '{}' and mimeType = 'application/vnd.google-apps.folder' and '{}' in parents and trashed = false", part.replace('\'', "\\'"), parent);
            let found = self.find(&q, "drive")?;
            parent = match found.first().and_then(|f| f["id"].as_str()) {
                Some(id) => id.to_string(),
                None => {
                    let v: Value = check(http().post(format!("{API}/files?fields=id")).bearer_auth(&self.tok).json(&json!({ "name": part, "mimeType": "application/vnd.google-apps.folder", "parents": [parent] })).send()?)?.json()?;
                    v["id"].as_str().ok_or_else(|| anyhow!("folder create failed"))?.to_string()
                }
            };
        }
        cache.insert(path.to_string(), parent.clone());
        Ok(parent)
    }
    /// Resumable upload (works for any size). `meta` holds name/parents/mimeType; `id` updates in place.
    fn upload(&self, bytes: Vec<u8>, content_type: &str, meta: Value, id: Option<&str>, extra_query: &str) -> Result<Value> {
        let init = match id {
            Some(id) => http().patch(format!("{UPLOAD}/files/{id}?uploadType=resumable&fields=id,name,webViewLink{extra_query}")),
            None => http().post(format!("{UPLOAD}/files?uploadType=resumable&fields=id,name,webViewLink{extra_query}")),
        };
        let r = check(init.bearer_auth(&self.tok).header("X-Upload-Content-Type", content_type).json(&meta).send()?)?;
        let loc = r.headers().get("location").and_then(|v| v.to_str().ok()).ok_or_else(|| anyhow!("upload session not created"))?.to_string();
        Ok(check(http().put(loc).header("Content-Type", content_type).body(bytes).send()?)?.json()?)
    }
    fn download(&self, id: &str) -> Result<Vec<u8>> {
        Ok(check(http().get(format!("{API}/files/{id}?alt=media")).bearer_auth(&self.tok).send()?)?.bytes()?.to_vec())
    }
    fn export(&self, id: &str, mime: &str) -> Result<Vec<u8>> {
        Ok(check(http().get(format!("{API}/files/{id}/export?mimeType={}", urlencoding::encode(mime))).bearer_auth(&self.tok).send()?)?.bytes()?.to_vec())
    }
    fn delete(&self, id: &str) {
        let _ = http().delete(format!("{API}/files/{id}")).bearer_auth(&self.tok).send();
    }
}

fn arg(a: &Value, k: &str) -> Result<String> {
    a.get(k).and_then(|v| v.as_str()).map(|s| s.to_string()).ok_or_else(|| anyhow!("missing {k}"))
}

fn google_type_for(name: &str) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?.to_lowercase();
    Some(match ext.as_str() {
        "doc" | "docx" | "odt" | "rtf" | "txt" => "application/vnd.google-apps.document",
        "xls" | "xlsx" | "ods" | "csv" => "application/vnd.google-apps.spreadsheet",
        "ppt" | "pptx" | "odp" => "application/vnd.google-apps.presentation",
        _ => return None,
    })
}

fn source_mime(name: &str) -> &'static str {
    let l = name.to_lowercase();
    match l.rsplit('.').next().unwrap_or("") {
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" => "application/vnd.oasis.opendocument.text",
        "rtf" => "application/rtf",
        "txt" => "text/plain",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "csv" => "text/csv",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

#[tauri::command]
pub async fn drive<R: Runtime>(app: AppHandle<R>, cmd: String, args: Value) -> CmdResult<Value> {
    let st = app.state::<AppState>();
    match cmd.as_str() {
        "status" => {
            let d = st.drive.lock().unwrap();
            return Ok(json!({ "connected": !d.refresh.is_empty() || (!d.access.is_empty() && d.expires > now()), "email": d.email, "configured": cfg!(target_os = "android") || !d.client_id.is_empty() }));
        }
        "configure" => {
            let mut d = st.drive.lock().unwrap();
            d.client_id = args.get("client_id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            d.client_secret = args.get("client_secret").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            d.save();
            return Ok(json!({ "ok": true }));
        }
        "disconnect" => {
            let rt = {
                let d = st.drive.lock().unwrap();
                d.get_refresh().filter(|r| r != "android").or_else(|| Some(d.access.clone())).filter(|s| !s.is_empty())
            };
            if let Some(t) = rt {
                let _ = tauri::async_runtime::spawn_blocking(move || http().post("https://oauth2.googleapis.com/revoke").form(&[("token", t)]).send()).await;
            }
            #[cfg(target_os = "android")]
            {
                let _: Result<Value, String> = crate::native::call(&app, "googleSignOut", json!({})).await;
            }
            let mut d = st.drive.lock().unwrap();
            d.refresh.clear();
            d.access.clear();
            d.email.clear();
            d.folders.clear();
            d.save();
            return Ok(json!({ "ok": true }));
        }
        _ => {}
    }
    let interactive = cmd == "connect";
    let tok = token(&app, true).await?.ok_or_else(|| "Google sign-in was cancelled".to_string())?;
    let _ = interactive;
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<Value> {
        let st = app2.state::<AppState>();
        let api = Api { tok };
        let mut folders = st.drive.lock().unwrap().folders.clone();
        let out = match cmd.as_str() {
            "connect" => {
                let email = api.about()?;
                let folder = args.get("folder").and_then(|v| v.as_str()).unwrap_or("ChillPDF").to_string();
                api.ensure_folder(&mut folders, &folder)?;
                st.drive.lock().unwrap().email = email.clone();
                json!({ "email": email })
            }
            "list" => {
                let fid = api.ensure_folder(&mut folders, &arg(&args, "folder")?)?;
                json!(api.find(&format!("'{fid}' in parents and trashed = false and mimeType = 'application/pdf'"), "drive")?)
            }
            "download" => {
                let id = arg(&args, "id")?;
                let name = arg(&args, "name").unwrap_or_else(|_| "document.pdf".into());
                let bytes = api.download(&id)?;
                let dir = st.tmp.join(format!("drive-{}", &id[..id.len().min(12)]));
                std::fs::create_dir_all(&dir)?;
                let p = dir.join(name.replace(['/', '\\'], "_"));
                std::fs::write(&p, bytes)?;
                st.allow(&p);
                json!(p.to_string_lossy())
            }
            "upload" => {
                let path = arg(&args, "path")?;
                let name = arg(&args, "name")?;
                let bytes = std::fs::read(&path).context("read file")?;
                let id = args.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
                let r = if let Some(id) = id.as_deref() {
                    api.upload(bytes.clone(), "application/pdf", json!({}), Some(id), "").or_else(|_| {
                        let fid = api.ensure_folder(&mut folders, &arg(&args, "folder")?)?;
                        api.upload(bytes, "application/pdf", json!({ "name": name, "parents": [fid] }), None, "")
                    })?
                } else {
                    let fid = api.ensure_folder(&mut folders, &arg(&args, "folder")?)?;
                    api.upload(bytes, "application/pdf", json!({ "name": name, "parents": [fid] }), None, "")?
                };
                r
            }
            "office_to_pdf" => {
                let path = arg(&args, "path")?;
                let name = arg(&args, "name")?;
                let gtype = google_type_for(&name).ok_or_else(|| anyhow!("Unsupported file type"))?;
                let r = api.upload(std::fs::read(&path)?, source_mime(&name), json!({ "name": format!("ChillPDF temp - {name}"), "mimeType": gtype }), None, "")?;
                let id = r["id"].as_str().unwrap_or("").to_string();
                let pdf = api.export(&id, "application/pdf");
                api.delete(&id);
                let pdf = pdf?;
                let p = st.tmp.join(format!("conv-{:x}", rand::random::<u32>())).join(Path::new(&name).with_extension("pdf").file_name().unwrap());
                std::fs::create_dir_all(p.parent().unwrap())?;
                std::fs::write(&p, pdf)?;
                st.allow(&p);
                json!(p.to_string_lossy())
            }
            "pdf_to_doc" => {
                let path = arg(&args, "path")?;
                let name = arg(&args, "name")?;
                let out = arg(&args, "out")?;
                let fmt = arg(&args, "format").unwrap_or_else(|_| "docx".into());
                let mime = match fmt.as_str() {
                    "odt" => "application/vnd.oasis.opendocument.text",
                    "txt" => "text/plain",
                    _ => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                };
                let r = api.upload(std::fs::read(&path)?, "application/pdf", json!({ "name": format!("ChillPDF temp - {name}"), "mimeType": "application/vnd.google-apps.document" }), None, "&ocrLanguage=en")?;
                let id = r["id"].as_str().unwrap_or("").to_string();
                let doc = api.export(&id, mime);
                api.delete(&id);
                std::fs::write(&out, doc?)?;
                json!({ "path": out })
            }
            "share_for_signature" => {
                let path = arg(&args, "path")?;
                let name = arg(&args, "name")?;
                let email = arg(&args, "email")?;
                let role = arg(&args, "role").unwrap_or_else(|_| "writer".into());
                let message = arg(&args, "message").unwrap_or_default();
                let fid = api.ensure_folder(&mut folders, &arg(&args, "folder")?)?;
                let f = api.upload(std::fs::read(&path)?, "application/pdf", json!({ "name": name, "parents": [fid] }), None, "")?;
                let id = f["id"].as_str().unwrap_or("").to_string();
                check(
                    http()
                        .post(format!("{API}/files/{id}/permissions?sendNotificationEmail=true&emailMessage={}", urlencoding::encode(&message)))
                        .bearer_auth(&api.tok)
                        .json(&json!({ "type": "user", "role": if role == "commenter" { "commenter" } else { "writer" }, "emailAddress": email }))
                        .send()?,
                )?;
                json!({ "id": id, "link": f["webViewLink"] })
            }
            "appdata_get" => {
                let name = arg(&args, "name")?;
                let found = api.find(&format!("name = '{}'", name.replace('\'', "\\'")), "appDataFolder")?;
                match found.first().and_then(|f| f["id"].as_str()) {
                    Some(id) => json!(String::from_utf8_lossy(&api.download(id)?).into_owned()),
                    None => Value::Null,
                }
            }
            "appdata_put" => {
                let name = arg(&args, "name")?;
                let content = arg(&args, "content")?;
                let found = api.find(&format!("name = '{}'", name.replace('\'', "\\'")), "appDataFolder")?;
                match found.first().and_then(|f| f["id"].as_str()) {
                    Some(id) => api.upload(content.into_bytes(), "application/json", json!({}), Some(id), "")?,
                    None => api.upload(content.into_bytes(), "application/json", json!({ "name": name, "parents": ["appDataFolder"] }), None, "")?,
                }
            }
            other => bail!("Unknown Drive command {other}"),
        };
        let mut d = st.drive.lock().unwrap();
        d.folders = folders;
        d.save();
        Ok(out)
    })
    .await
    .map_err(err)?
    .map_err(err)
}
