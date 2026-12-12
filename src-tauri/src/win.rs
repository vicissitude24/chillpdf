//! Windows integrations: Windows.Media.Ocr, WIA 2.0 scanning and DPAPI secret storage.
//! Author: Jorge Maravilla

use anyhow::{anyhow, Result};
use chillpdf_core::engine::Rgba;
use chillpdf_core::ocr::{OcrEngine, OcrWord};
use std::path::Path;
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
