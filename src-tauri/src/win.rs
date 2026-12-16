//! Windows integrations: Windows.Media.Ocr, WIA 2.0 scanning and DPAPI secret storage.
//! Author: Jorge Maravilla

use anyhow::{anyhow, Result};
use chillpdf_core::engine::Rgba;
use chillpdf_core::ocr::{OcrEngine, OcrWord};
use std::path::{Path, PathBuf};
use windows::core::{BSTR, HSTRING};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine as WinOcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{HLOCAL, HWND, LocalFree};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};

/// OCR using the engine built into Windows 10/11 (languages = installed language packs).
pub struct WinOcr;

fn bcp47(lang: &str) -> &str {
    match lang {
        "eng" | "" => "en-US",
        "fil" => "fil-PH",
        "spa" => "es-ES",
        "chi_sim" => "zh-Hans",
        "jpn" => "ja-JP",
        "msa" => "ms-MY",
        other => other,
    }
}

impl OcrEngine for WinOcr {
    fn recognize(&self, img: &Rgba, lang: &str) -> Result<Vec<OcrWord>> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let engine = Language::CreateLanguage(&HSTRING::from(bcp47(lang)))
            .and_then(|l| WinOcrEngine::TryCreateFromLanguage(&l))
            .or_else(|_| WinOcrEngine::TryCreateFromUserProfileLanguages())
            .map_err(|e| anyhow!("Windows OCR is unavailable: {e}. Install an OCR language pack in Settings › Time & language."))?;
        // Respect the engine's maximum image dimension by downscaling if needed.
        let max = WinOcrEngine::MaxImageDimension().unwrap_or(4000).max(1000) as f64;
        let k = (max / img.w.max(img.h) as f64).min(1.0);
        let (w, h, bgra) = if k < 1.0 {
            let rgba = image::RgbaImage::from_raw(img.w, img.h, img.data.clone()).ok_or_else(|| anyhow!("bad image"))?;
            let nw = (img.w as f64 * k) as u32;
            let nh = (img.h as f64 * k) as u32;
            let small = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
            (nw, nh, to_bgra(small.as_raw()))
        } else {
            (img.w, img.h, to_bgra(&img.data))
        };
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let buffer = writer.DetachBuffer()?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32)?;
        let result = engine.RecognizeAsync(&bmp)?.get()?;
        let mut words = Vec::new();
        for line in result.Lines()? {
            for word in line.Words()? {
                let r = word.BoundingRect()?;
                words.push(OcrWord {
                    text: word.Text()?.to_string(),
                    x: r.X as f64 / k,
                    y: r.Y as f64 / k,
                    w: r.Width as f64 / k,
                    h: r.Height as f64 / k,
                });
            }
        }
        Ok(words)
    }
}

fn to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        v.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    v
}

/// Show the standard Windows scan dialog (flatbed or document feeder). Returns image paths.
pub fn scan(hwnd: isize, dir: &Path) -> Result<Vec<String>> {
    let dir = dir.to_path_buf();
    // WIA UI must run on an STA thread.
    std::thread::spawn(move || -> Result<Vec<String>> {
        use windows::Win32::Devices::ImageAcquisition::{IWiaDevMgr2, IWiaItem2, WiaDevMgr2};
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let res = (|| -> Result<Vec<String>> {
                let mgr: IWiaDevMgr2 = CoCreateInstance(&WiaDevMgr2, None, CLSCTX_LOCAL_SERVER).map_err(|e| anyhow!("Windows Image Acquisition is not available: {e}"))?;
                let mut count: i32 = 0;
                let mut paths: *mut BSTR = std::ptr::null_mut();
                let mut item: Option<IWiaItem2> = None;
                let folder = BSTR::from(dir.to_string_lossy().as_ref());
                let name = BSTR::from("ChillPDF scan");
                let r = mgr.GetImageDlg(0, &BSTR::new(), HWND(hwnd as *mut _), &folder, &name, &mut count, &mut paths, &mut item);
                if let Err(e) = r {
                    // 0x80210015 = WIA_S_NO_DEVICE_AVAILABLE
                    if e.code().0 as u32 == 0x80210015 {
                        return Err(anyhow!("No scanner found. Check that it is connected and installed in Windows Settings › Devices."));
                    }
                    return Err(anyhow!("Scan failed: {e}"));
                }
                let mut out = Vec::new();
                if !paths.is_null() {
                    for i in 0..count.max(0) as usize {
                        let b = std::ptr::read(paths.add(i));
                        out.push(b.to_string());
                    }
                    CoTaskMemFree(Some(paths as *const _));
                }
                Ok(out)
            })();
            CoUninitialize();
            res
        }
    })
    .join()
    .map_err(|_| anyhow!("Scanner thread failed"))?
}

// ---------------------------------------------------------------- TWAIN
// Older scanners often ship a TWAIN driver only. A TWAIN driver is a DLL that must be
// loaded by a program of the same bitness, and a faulty one can crash its host, so the
// drivers are never loaded into ChillPDF itself: two small helper programs (64-bit and
// 32-bit) do the scan and write the pages as BMP files.

/// One TWAIN scanner; `id` is `"<bits>|<name>"` and is what `twain_scan` takes.
#[derive(serde::Serialize, Clone, Debug)]
pub struct TwainSource {
    pub id: String,
    pub name: String,
    pub bits: u8,
}

fn twain_helper(res: &Path, bits: u8) -> std::path::PathBuf {
    res.join("twain").join(format!("chillpdf-twain{bits}.exe"))
}

/// Run one helper. Returns its exit code and the lines it printed.
fn twain_run(res: &Path, bits: u8, args: &[&std::ffi::OsStr], limit: Option<std::time::Duration>) -> Result<(i32, Vec<String>, String)> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = twain_helper(res, bits);
    if !exe.exists() {
        return Err(anyhow!("The TWAIN helper is not part of this installation ({})", exe.display()));
    }
    let mut child = Command::new(&exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| anyhow!("Could not start the TWAIN helper: {e}"))?;
    // read both pipes on their own threads so a long list of pages cannot block the helper
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = so.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = se.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if let Some(l) = limit {
            if started.elapsed() > l {
                let _ = child.kill();
                let _ = child.wait();
                return Err(anyhow!("The {bits}-bit TWAIN driver did not answer"));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    };
    let out = t_out.join().unwrap_or_default();
    let errs = t_err.join().unwrap_or_default();
    let lines = String::from_utf8_lossy(&out).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    Ok((status.code().unwrap_or(1), lines, String::from_utf8_lossy(&errs).trim().to_string()))
}

/// Scanners that have a TWAIN driver, 64-bit drivers first. The flag says whether a TWAIN
/// manager was found at all.
pub fn twain_sources(res: &Path) -> (Vec<TwainSource>, bool) {
    let mut found = Vec::new();
    let mut manager = false;
    for bits in [64u8, 32u8] {
        let Ok((code, lines, _)) = twain_run(res, bits, &[std::ffi::OsStr::new("--list")], Some(std::time::Duration::from_secs(25))) else { continue };
        if code != 3 {
            manager = true;
        }
        if code == 0 {
            for name in lines {
                found.push(TwainSource { id: format!("{bits}|{name}"), name, bits });
            }
        }
    }
    (found, manager)
}

/// Scan with a TWAIN driver; the driver shows its own window. `id` comes from
/// `twain_sources` (empty: the first scanner found). An empty list means "cancelled".
pub fn twain_scan(res: &Path, dir: &Path, id: &str) -> Result<Vec<String>> {
    let (bits, name) = match id.split_once('|') {
        Some((b, n)) if b == "64" || b == "32" => (b.parse::<u8>().unwrap_or(64), n.to_string()),
        _ => {
            let (list, manager) = twain_sources(res);
            match list.into_iter().next() {
                Some(s) => (s.bits, s.name),
                None if manager => return Err(anyhow!("No TWAIN scanner found. Check that the scanner is switched on and that its driver is installed.")),
                None => return Err(anyhow!("No TWAIN scanner found. TWAIN drivers come with the scanner maker's software; install that first.")),
            }
        }
    };
    let (code, lines, msg) = twain_run(res, bits, &[std::ffi::OsStr::new("--scan"), dir.as_os_str(), std::ffi::OsStr::new(&name)], None)?;
    match code {
        0 => Ok(lines.into_iter().filter(|p| Path::new(p).exists()).collect()),
        2 => Ok(Vec::new()),
        3 => Err(anyhow!("TWAIN is not installed for {bits}-bit programs on this computer.")),
        4 => Err(anyhow!("The scanner \u{201c}{name}\u{201d} was not found. Check that it is switched on and connected.")),
        _ => Err(anyhow!("TWAIN scan failed{}", if msg.is_empty() { String::new() } else { format!(": {msg}") })),
    }
}

/// Encrypt with the current Windows user's DPAPI key.
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, &HSTRING::from("ChillPDF"), None, None, None, 0, &mut out)?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Ok(v)
    }
}

pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut out)?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Ok(v)
    }
}

// ------------------------------------------------------------------ file-type registration
pub const PROG_ID: &str = "ChillPDF.Document";

/// Register ChillPDF (per user, no admin rights) as a PDF handler so Windows lists it under
/// "Open with" and in Settings > Default apps. Windows does not allow apps to make
/// themselves the default; the user confirms that in Settings.
pub fn register_file_handler() -> Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let exe = std::env::current_exe()?;
    let exe_s = exe.to_string_lossy().to_string();
    let exe_name = exe.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "chillpdf.exe".into());
    let open_cmd = format!("\"{exe_s}\" \"%1\"");
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let set = |path: &str, name: &str, value: &str| -> Result<()> {
        let (k, _) = hkcu.create_subkey(path)?;
        let cur: std::result::Result<String, _> = k.get_value(name);
        if cur.as_deref().ok() != Some(value) {
            k.set_value(name, &value)?;
        }
        Ok(())
    };
    let classes = "Software\\Classes";
    set(&format!("{classes}\\{PROG_ID}"), "", "PDF Document")?;
    set(&format!("{classes}\\{PROG_ID}"), "FriendlyTypeName", "PDF Document")?;
    set(&format!("{classes}\\{PROG_ID}\\DefaultIcon"), "", &format!("\"{exe_s}\",0"))?;
    set(&format!("{classes}\\{PROG_ID}\\shell\\open\\command"), "", &open_cmd)?;
    set(&format!("{classes}\\.pdf\\OpenWithProgids"), PROG_ID, "")?;
    set(&format!("{classes}\\Applications\\{exe_name}"), "FriendlyAppName", "ChillPDF")?;
    set(&format!("{classes}\\Applications\\{exe_name}\\shell\\open\\command"), "", &open_cmd)?;
    set(&format!("{classes}\\Applications\\{exe_name}\\SupportedTypes"), ".pdf", "")?;
    // CAD drawings: offered in "Open with", never made the default
    set(&format!("{classes}\\ChillPDF.Drawing"), "", "CAD drawing")?;
    set(&format!("{classes}\\ChillPDF.Drawing\\DefaultIcon"), "", &format!("\"{exe_s}\",0"))?;
    set(&format!("{classes}\\ChillPDF.Drawing\\shell\\open\\command"), "", &open_cmd)?;
    for ext in [".dwg", ".dxf"] {
        set(&format!("{classes}\\{ext}\\OpenWithProgids"), "ChillPDF.Drawing", "")?;
        set(&format!("{classes}\\Applications\\{exe_name}\\SupportedTypes"), ext, "")?;
    }
    set("Software\\ChillPDF\\Capabilities", "ApplicationName", "ChillPDF")?;
    set("Software\\ChillPDF\\Capabilities", "ApplicationDescription", "Fast PDF viewer and editor")?;
    set("Software\\ChillPDF\\Capabilities\\FileAssociations", ".pdf", PROG_ID)?;
    set("Software\\RegisteredApplications", "ChillPDF", "Software\\ChillPDF\\Capabilities")?;
    // tell Explorer that associations changed
    unsafe {
        windows::Win32::UI::Shell::SHChangeNotify(windows::Win32::UI::Shell::SHCNE_ASSOCCHANGED, windows::Win32::UI::Shell::SHCNF_IDLIST, None, None);
    }
    Ok(())
}

/// True when the user's current default app for .pdf is ChillPDF.
pub fn is_default_pdf_app() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.pdf\\UserChoice")
        .and_then(|k| k.get_value::<String, _>("ProgId"))
        .map(|p| p.eq_ignore_ascii_case(PROG_ID))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------
// Signing with certificates from the Windows certificate store (smart cards, USB tokens and
// certificates installed for the current user). The private key never leaves Windows or the
// token: ChillPDF hands over a SHA-256 hash and receives the signature back.
// ---------------------------------------------------------------------------------------------

use chillpdf_core::sign::{describe_der, ecdsa_raw_to_der, DigitalId, ExternalSigner};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{NTE_BAD_KEYSET, NTE_NO_KEY, SCARD_W_CANCELLED_BY_USER};
use windows::Win32::Security::Cryptography::{
    CertCloseStore, CertDuplicateCertificateContext, CertEnumCertificatesInStore, CertFreeCertificateChain, CertFreeCertificateContext, CertGetCertificateChain,
    CertGetCertificateContextProperty, CertOpenSystemStoreW, CertVerifyTimeValidity, CryptAcquireCertificatePrivateKey, NCryptFreeObject, NCryptSetProperty, NCryptSignHash,
    BCRYPT_PKCS1_PADDING_INFO, BCRYPT_SHA256_ALGORITHM, CERT_CHAIN_CONTEXT, CERT_CHAIN_PARA, CERT_CONTEXT, CERT_KEY_PROV_INFO_PROP_ID, CERT_KEY_SPEC, CERT_NCRYPT_KEY_SPEC,
    CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG, HCERTSTORE, HCRYPTPROV_OR_NCRYPT_KEY_HANDLE, NCRYPT_FLAGS, NCRYPT_HANDLE, NCRYPT_KEY_HANDLE, NCRYPT_PAD_PKCS1_FLAG, NCRYPT_WINDOW_HANDLE_PROPERTY,
};

/// Main window handle, so that the smart-card PIN prompt opens in front of ChillPDF.
static SIGN_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_sign_window(hwnd: isize) {
    SIGN_HWND.store(hwnd, Ordering::Relaxed);
}

const OID_RSA: &str = "1.2.840.113549.1.1.1";
const OID_EC: &str = "1.2.840.10045.2.1";

pub struct WinCertStore;

struct Store(HCERTSTORE);
impl Drop for Store {
    fn drop(&mut self) {
        unsafe {
            let _ = CertCloseStore(Some(self.0), 0);
        }
    }
}

struct Cert(*const CERT_CONTEXT);
impl Drop for Cert {
    fn drop(&mut self) {
        unsafe {
            let _ = CertFreeCertificateContext(Some(self.0));
        }
    }
}

fn open_my() -> Result<Store> {
    unsafe { CertOpenSystemStoreW(None, w!("MY")) }.map(Store).map_err(|e| anyhow!("The Windows certificate store could not be opened: {e}"))
}

unsafe fn der_of(ctx: *const CERT_CONTEXT) -> Vec<u8> {
    std::slice::from_raw_parts((*ctx).pbCertEncoded, (*ctx).cbCertEncoded as usize).to_vec()
}

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

/// Public-key algorithm OID of a certificate ("" when unreadable).
unsafe fn key_alg(ctx: *const CERT_CONTEXT) -> String {
    let info = (*ctx).pCertInfo;
    if info.is_null() {
        return String::new();
    }
    let alg = (*info).SubjectPublicKeyInfo.Algorithm.pszObjId;
    if alg.is_null() {
        String::new()
    } else {
        alg.to_string().unwrap_or_default()
    }
}

/// A certificate is offered for signing when Windows knows a private key for it, the key is RSA
/// or elliptic-curve and the certificate is inside its validity period.
unsafe fn usable(ctx: *const CERT_CONTEXT) -> bool {
    let mut len = 0u32;
    if CertGetCertificateContextProperty(ctx, CERT_KEY_PROV_INFO_PROP_ID, None, &mut len).is_err() {
        return false;
    }
    let info = (*ctx).pCertInfo;
    if info.is_null() {
        return false;
    }
    let alg = key_alg(ctx);
    if alg != OID_RSA && alg != OID_EC {
        return false;
    }
    CertVerifyTimeValidity(None, info) == 0
}

/// Find the certificate with the given SHA-256 fingerprint in the user's personal store.
fn find(store: &Store, id: &str) -> Result<Cert> {
    unsafe {
        let mut prev: *const CERT_CONTEXT = std::ptr::null();
        loop {
            let ctx = CertEnumCertificatesInStore(store.0, if prev.is_null() { None } else { Some(prev) });
            if ctx.is_null() {
                break;
            }
            if fingerprint(&der_of(ctx)) == id {
                let dup = CertDuplicateCertificateContext(Some(ctx as *const _));
                let _ = CertFreeCertificateContext(Some(ctx as *const _));
                return Ok(Cert(dup));
            }
            prev = ctx;
        }
    }
    Err(anyhow!("That certificate is no longer in the Windows certificate store. If it is on a smart card or USB token, plug it in and try again."))
}

impl ExternalSigner for WinCertStore {
    fn list(&self) -> Result<Vec<DigitalId>> {
        let store = open_my()?;
        let mut out = Vec::new();
        unsafe {
            let mut prev: *const CERT_CONTEXT = std::ptr::null();
            loop {
                let ctx = CertEnumCertificatesInStore(store.0, if prev.is_null() { None } else { Some(prev) });
                if ctx.is_null() {
                    break;
                }
                if usable(ctx) {
                    let der = der_of(ctx);
                    if let Ok(d) = describe_der(&fingerprint(&der), &der) {
                        out.push(d);
                    }
                }
                prev = ctx;
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(out)
    }

    fn chain(&self, id: &str) -> Result<Vec<Vec<u8>>> {
        let store = open_my()?;
        let cert = find(&store, id)?;
        let mut out = vec![unsafe { der_of(cert.0) }];
        unsafe {
            // Let Windows collect the issuing certificates (no revocation check; short network wait).
            let para = CERT_CHAIN_PARA { cbSize: std::mem::size_of::<CERT_CHAIN_PARA>() as u32, dwUrlRetrievalTimeout: 5000, ..Default::default() };
            let mut chain: *mut CERT_CHAIN_CONTEXT = std::ptr::null_mut();
            if CertGetCertificateChain(None, cert.0, None, None, &para, 0, None, &mut chain).is_ok() && !chain.is_null() {
                if (*chain).cChain > 0 && !(*chain).rgpChain.is_null() {
                    let simple = *(*chain).rgpChain;
                    if !simple.is_null() {
                        for i in 1..(*simple).cElement as usize {
                            let el = *(*simple).rgpElement.add(i);
                            if !el.is_null() && !(*el).pCertContext.is_null() {
                                out.push(der_of((*el).pCertContext));
                            }
                        }
                    }
                }
                CertFreeCertificateChain(chain);
            }
        }
        Ok(out)
    }

    fn sign(&self, id: &str, data: &[u8]) -> Result<Vec<u8>> {
        let store = open_my()?;
        let cert = find(&store, id)?;
        let hash = Sha256::digest(data);
        unsafe {
            let mut handle = HCRYPTPROV_OR_NCRYPT_KEY_HANDLE::default();
            let mut spec = CERT_KEY_SPEC::default();
            let mut must_free = windows::core::BOOL(0);
            CryptAcquireCertificatePrivateKey(cert.0, CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG, None, &mut handle, Some(&mut spec), Some(&mut must_free)).map_err(|e| {
                if e.code() == NTE_BAD_KEYSET || e.code() == NTE_NO_KEY {
                    anyhow!("Windows cannot reach the private key of this certificate. If it is on a smart card or USB token, plug it in and try again.")
                } else {
                    anyhow!("Windows could not open the private key of this certificate: {e}")
                }
            })?;
            if spec != CERT_NCRYPT_KEY_SPEC {
                return Err(anyhow!("This certificate uses an older type of key store that ChillPDF cannot sign with."));
            }
            let key = NCRYPT_KEY_HANDLE(handle.0);
            let hwnd = SIGN_HWND.load(Ordering::Relaxed);
            if hwnd != 0 {
                let _ = NCryptSetProperty(NCRYPT_HANDLE(handle.0), NCRYPT_WINDOW_HANDLE_PROPERTY, &hwnd.to_ne_bytes(), NCRYPT_FLAGS(0));
            }
            let ec = key_alg(cert.0) == OID_EC;
            let pad = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM };
            // One call with a buffer large enough for any RSA key up to 8192 bits, so a
            // smart card asks for its PIN only once.
            let mut sig = vec![0u8; 1024];
            let mut len = 0u32;
            let r = if ec {
                // ECDSA: no padding; the result is r‖s
                NCryptSignHash(key, None, &hash, Some(&mut sig), &mut len, NCRYPT_FLAGS(0))
            } else {
                NCryptSignHash(key, Some(&pad as *const _ as *const core::ffi::c_void), &hash, Some(&mut sig), &mut len, NCRYPT_PAD_PKCS1_FLAG)
            };
            if must_free.as_bool() {
                let _ = NCryptFreeObject(NCRYPT_HANDLE(handle.0));
            }
            r.map_err(|e| {
                if e.code() == SCARD_W_CANCELLED_BY_USER {
                    anyhow!("Signing was cancelled.")
                } else {
                    anyhow!("Windows could not sign with this certificate: {e}")
                }
            })?;
            sig.truncate(len as usize);
            if ec {
                return ecdsa_raw_to_der(&sig);
            }
            Ok(sig)
        }
    }
}

// ------------------------------------------------------------------ DWG drawings
// DWG is AutoCAD's closed format. ChillPDF converts it to DXF with the free ODA File
// Converter (Open Design Alliance), which the user installs separately.

fn is_oda_exe(p: &Path) -> bool {
    p.is_file() && p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("ODAFileConverter.exe")).unwrap_or(false)
}

/// Where the ODA File Converter is installed (the user's choice first, then the
/// standard install folders, newest version first).
pub fn find_oda(custom: Option<&str>) -> Option<PathBuf> {
    if let Some(c) = custom.map(str::trim).filter(|c| !c.is_empty()) {
        let p = PathBuf::from(c);
        if is_oda_exe(&p) {
            return Some(p);
        }
        let inner = p.join("ODAFileConverter.exe");
        if is_oda_exe(&inner) {
            return Some(inner);
        }
    }
    let mut roots = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(v) = std::env::var_os(var) {
            roots.push(PathBuf::from(&v).join("ODA"));
            roots.push(PathBuf::from(v).join("Programs").join("ODA"));
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for r in roots {
        let Ok(rd) = std::fs::read_dir(&r) else { continue };
        for e in rd.flatten() {
            let exe = e.path().join("ODAFileConverter.exe");
            if is_oda_exe(&exe) {
                found.push(exe);
            }
        }
    }
    // folder names carry the version ("ODAFileConverter 25.12.0"): highest last after sorting
    found.sort_by_key(|p| {
        let name = p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        name.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>()
    });
    found.pop()
}

/// Convert one DWG file to DXF in `work` (an empty folder of our own). Returns the DXF path.
pub fn dwg_to_dxf(oda: &Path, input: &Path, work: &Path) -> Result<PathBuf> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let src = work.join("in");
    let dst = work.join("out");
    std::fs::create_dir_all(&src)?;
    std::fs::create_dir_all(&dst)?;
    // a plain file name, so the converter's file filter matches exactly this drawing
    let local = src.join("drawing.dwg");
    std::fs::copy(input, &local).map_err(|e| anyhow!("Could not read the drawing: {e}"))?;
    let mut child = Command::new(oda)
        .arg(&src)
        .arg(&dst)
        .arg("ACAD2018")
        .arg("DXF")
        .arg("0")
        .arg("1")
        .arg("drawing.dwg")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| anyhow!("Could not start the ODA File Converter: {e}"))?;
    let started = std::time::Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > std::time::Duration::from_secs(300) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!("The ODA File Converter took longer than 5 minutes and was stopped"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let out = dst.join("drawing.dxf");
    if out.is_file() && std::fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(out);
    }
    // the converter leaves a .err report next to failed files
    let report = std::fs::read_to_string(dst.join("drawing.dwg.err")).or_else(|_| std::fs::read_to_string(dst.join("drawing.err"))).unwrap_or_default();
    let report: String = report.lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>().join(" ");
    Err(anyhow!("The ODA File Converter could not convert this drawing{}", if report.is_empty() { String::new() } else { format!(": {report}") }))
}
