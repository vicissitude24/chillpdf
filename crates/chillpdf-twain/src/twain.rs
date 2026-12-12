//! Minimal TWAIN application: native (in-memory DIB) transfer with the driver's own
//! window. Structures and constants follow twain.h 2.5 (2-byte packing on Windows,
//! PASCAL calling convention).
//! Author: Jorge Maravilla

use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};

type Handle = *mut c_void;

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
struct TwVersion {
    major: u16,
    minor: u16,
    language: u16,
    country: u16,
    info: [u8; 34],
}

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
struct TwIdentity {
    id: u32,
    version: TwVersion,
    protocol_major: u16,
    protocol_minor: u16,
    supported_groups: u32,
    manufacturer: [u8; 34],
    product_family: [u8; 34],
    product_name: [u8; 34],
}

#[repr(C, packed(2))]
struct TwUserInterface {
    show_ui: u16,
    modal_ui: u16,
    parent: Handle,
}

#[repr(C, packed(2))]
struct TwEvent {
    event: *mut c_void,
    message: u16,
}

#[repr(C, packed(2))]
struct TwPendingXfers {
    count: u16,
    eoj: u32,
}

const _: () = assert!(std::mem::size_of::<TwIdentity>() == 156);
const _: () = assert!(std::mem::size_of::<TwPendingXfers>() == 6);

type DsmEntry = unsafe extern "system" fn(*mut TwIdentity, *mut TwIdentity, u32, u16, u16, *mut c_void) -> u16;

const DG_CONTROL: u32 = 0x0001;
const DG_IMAGE: u32 = 0x0002;
const DAT_EVENT: u16 = 0x0002;
const DAT_IDENTITY: u16 = 0x0003;
const DAT_PARENT: u16 = 0x0004;
const DAT_PENDINGXFERS: u16 = 0x0005;
const DAT_USERINTERFACE: u16 = 0x0009;
const DAT_IMAGENATIVEXFER: u16 = 0x0104;
const MSG_GET: u16 = 0x0001;
const MSG_GETFIRST: u16 = 0x0004;
const MSG_GETNEXT: u16 = 0x0005;
const MSG_RESET: u16 = 0x0007;
const MSG_XFERREADY: u16 = 0x0101;
const MSG_CLOSEDSREQ: u16 = 0x0102;
const MSG_CLOSEDSOK: u16 = 0x0103;
const MSG_OPENDSM: u16 = 0x0301;
const MSG_CLOSEDSM: u16 = 0x0302;
const MSG_OPENDS: u16 = 0x0401;
const MSG_CLOSEDS: u16 = 0x0402;
const MSG_USERSELECT: u16 = 0x0403;
const MSG_DISABLEDS: u16 = 0x0501;
const MSG_ENABLEDS: u16 = 0x0502;
const MSG_PROCESSEVENT: u16 = 0x0601;
const MSG_ENDXFER: u16 = 0x0701;
const TWRC_SUCCESS: u16 = 0;
const TWRC_CANCEL: u16 = 3;
const TWRC_NOTDSEVENT: u16 = 5;
const TWRC_XFERDONE: u16 = 6;
const TWLG_USA: u16 = 13;
const TWCY_USA: u16 = 1;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
    private: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn FreeLibrary(module: Handle) -> i32;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GlobalLock(h: Handle) -> *mut c_void;
    fn GlobalUnlock(h: Handle) -> i32;
    fn GlobalFree(h: Handle) -> Handle;
    fn GlobalSize(h: Handle) -> usize;
}

#[link(name = "user32")]
extern "system" {
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn DestroyWindow(hwnd: Handle) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: Handle, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn str32(s: &str) -> [u8; 34] {
    let mut out = [0u8; 34];
    for (i, b) in s.bytes().take(32).enumerate() {
        out[i] = b;
    }
    out
}

fn name_of(id: &TwIdentity) -> String {
    let raw = id.product_name;
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    raw[..end].iter().map(|b| *b as char).collect::<String>().trim().to_string()
}

enum Fail {
    Cancelled,
    NoTwain,
    NoScanner,
    Other(String),
}

struct Session {
    lib: Handle,
    dsm: DsmEntry,
    app: TwIdentity,
    hwnd: Handle,
    open: bool,
}

impl Session {
    /// Load the TWAIN data source manager of this program's bitness and open it.
    unsafe fn start() -> Result<Session, Fail> {
        let mut lib = LoadLibraryW(wide("TWAINDSM.dll").as_ptr());
        if lib.is_null() && cfg!(target_pointer_width = "32") {
            // the manager that Windows itself ships (32-bit only)
            lib = LoadLibraryW(wide("TWAIN_32.DLL").as_ptr());
        }
        if lib.is_null() {
            return Err(Fail::NoTwain);
        }
        let entry = GetProcAddress(lib, b"DSM_Entry\0".as_ptr());
        if entry.is_null() {
            FreeLibrary(lib);
            return Err(Fail::NoTwain);
        }
        let dsm: DsmEntry = std::mem::transmute::<*mut c_void, DsmEntry>(entry);
        let hwnd = CreateWindowExW(0, wide("STATIC").as_ptr(), wide("ChillPDF scan").as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), GetModuleHandleW(std::ptr::null()), std::ptr::null_mut());
        if hwnd.is_null() {
            FreeLibrary(lib);
            return Err(Fail::Other("Could not create a window for the scanner driver".into()));
        }
        let app = TwIdentity {
            id: 0,
            version: TwVersion { major: 1, minor: 0, language: TWLG_USA, country: TWCY_USA, info: str32("1.0") },
            // a TWAIN 1.9 application: memory comes from GlobalAlloc and events arrive
            // through the message loop, which every driver generation supports
            protocol_major: 1,
            protocol_minor: 9,
            supported_groups: DG_IMAGE | DG_CONTROL,
            manufacturer: str32("Jorge Maravilla"),
            product_family: str32("ChillPDF"),
            product_name: str32("ChillPDF"),
        };
        let mut s = Session { lib, dsm, app, hwnd, open: false };
        let mut parent = s.hwnd;
        let rc = (s.dsm)(&mut s.app, std::ptr::null_mut(), DG_CONTROL, DAT_PARENT, MSG_OPENDSM, &mut parent as *mut Handle as *mut c_void);
        if rc != TWRC_SUCCESS {
            s.finish();
            return Err(Fail::Other("The TWAIN manager could not be opened".into()));
        }
        s.open = true;
        Ok(s)
    }

    unsafe fn sources(&mut self) -> Vec<TwIdentity> {
        let mut v = Vec::new();
        let mut id: TwIdentity = std::mem::zeroed();
        let mut rc = (self.dsm)(&mut self.app, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_GETFIRST, &mut id as *mut TwIdentity as *mut c_void);
        while rc == TWRC_SUCCESS && v.len() < 64 {
            v.push(id);
            id = std::mem::zeroed();
            rc = (self.dsm)(&mut self.app, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_GETNEXT, &mut id as *mut TwIdentity as *mut c_void);
        }
        v
    }

    unsafe fn finish(&mut self) {
        if self.open {
            let mut parent = self.hwnd;
            (self.dsm)(&mut self.app, std::ptr::null_mut(), DG_CONTROL, DAT_PARENT, MSG_CLOSEDSM, &mut parent as *mut Handle as *mut c_void);
            self.open = false;
        }
        if !self.hwnd.is_null() {
            DestroyWindow(self.hwnd);
            self.hwnd = std::ptr::null_mut();
        }
        if !self.lib.is_null() {
            FreeLibrary(self.lib);
            self.lib = std::ptr::null_mut();
        }
    }
}

/// Write a packed DIB (what TWAIN hands over) as a .bmp file.
unsafe fn save_dib(handle: Handle, path: &Path) -> Result<(), String> {
    let size = GlobalSize(handle);
    let p = GlobalLock(handle) as *const u8;
    if p.is_null() || size < 40 {
        return Err("The scanner returned an empty picture".into());
    }
    let dib = std::slice::from_raw_parts(p, size);
    let u32_at = |o: usize| u32::from_le_bytes([dib[o], dib[o + 1], dib[o + 2], dib[o + 3]]);
    let header = u32_at(0) as usize;
    let bits = u16::from_le_bytes([dib[14], dib[15]]) as usize;
    let compression = u32_at(16);
    let used = u32_at(32) as usize;
    let palette = if bits <= 8 {
        if used != 0 {
            used
        } else {
            1usize << bits
        }
    } else {
        used
    };
    let masks = if compression == 3 && header == 40 { 12 } else { 0 };
    let offset = 14 + header + masks + palette * 4;
    let result = if header < 40 || offset > 14 + size {
        Err("The scanner returned a picture in a format ChillPDF does not know".to_string())
    } else {
        let mut file = Vec::with_capacity(14 + size);
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&((14 + size) as u32).to_le_bytes());
        file.extend_from_slice(&[0, 0, 0, 0]);
        file.extend_from_slice(&(offset as u32).to_le_bytes());
        file.extend_from_slice(dib);
        std::fs::write(path, file).map_err(|e| format!("Could not save the scan: {e}"))
    };
    GlobalUnlock(handle);
    result
}

unsafe fn scan(dir: &Path, wanted: Option<&str>) -> Result<Vec<PathBuf>, Fail> {
    let mut s = Session::start()?;
    let result = scan_with(&mut s, dir, wanted);
    s.finish();
    result
}

unsafe fn scan_with(s: &mut Session, dir: &Path, wanted: Option<&str>) -> Result<Vec<PathBuf>, Fail> {
    let dsm = s.dsm;
    let mut src: TwIdentity = match wanted {
        Some(name) => {
            let all = s.sources();
            if all.is_empty() {
                return Err(Fail::NoScanner);
            }
            match all.into_iter().find(|i| name_of(i) == name) {
                Some(i) => i,
                None => return Err(Fail::Other(format!("The scanner \"{name}\" is no longer listed by TWAIN"))),
            }
        }
        None => {
            let mut id: TwIdentity = std::mem::zeroed();
            let rc = dsm(&mut s.app, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_USERSELECT, &mut id as *mut TwIdentity as *mut c_void);
            if rc == TWRC_CANCEL {
                return Err(Fail::Cancelled);
            }
            if rc != TWRC_SUCCESS {
                return Err(Fail::NoScanner);
            }
            id
        }
    };
    let rc = dsm(&mut s.app, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_OPENDS, &mut src as *mut TwIdentity as *mut c_void);
    if rc != TWRC_SUCCESS {
        return Err(Fail::Other("The scanner driver could not be opened. Check that the scanner is switched on and connected.".into()));
    }
    let mut ui = TwUserInterface { show_ui: 1, modal_ui: 1, parent: s.hwnd };
    let rc = dsm(&mut s.app, &mut src, DG_CONTROL, DAT_USERINTERFACE, MSG_ENABLEDS, &mut ui as *mut TwUserInterface as *mut c_void);
    let mut files: Vec<PathBuf> = Vec::new();
    let mut failure: Option<Fail> = None;
    if rc == TWRC_CANCEL {
        failure = Some(Fail::Cancelled);
    } else if rc != TWRC_SUCCESS {
        failure = Some(Fail::Other("The scanner driver did not start. Check that the scanner is switched on and not in use by another program.".into()));
    } else {
        let mut msg: Msg = std::mem::zeroed();
        let mut done = false;
        while !done && GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            let mut ev = TwEvent { event: &mut msg as *mut Msg as *mut c_void, message: 0 };
            let rc = dsm(&mut s.app, &mut src, DG_CONTROL, DAT_EVENT, MSG_PROCESSEVENT, &mut ev as *mut TwEvent as *mut c_void);
            let what = ev.message;
            match what {
                MSG_XFERREADY => {
                    loop {
                        let mut handle: Handle = std::ptr::null_mut();
                        let rc = dsm(&mut s.app, &mut src, DG_IMAGE, DAT_IMAGENATIVEXFER, MSG_GET, &mut handle as *mut Handle as *mut c_void);
                        let mut stop = false;
                        if rc == TWRC_XFERDONE && !handle.is_null() {
                            let path = dir.join(format!("scan-{:03}.bmp", files.len() + 1));
                            match save_dib(handle, &path) {
                                Ok(()) => files.push(path),
                                Err(e) => {
                                    failure = Some(Fail::Other(e));
                                    stop = true;
                                }
                            }
                            GlobalFree(handle);
                        } else {
                            if rc != TWRC_CANCEL {
                                failure = Some(Fail::Other("The scanner stopped before the page was complete".into()));
                            }
                            stop = true;
                        }
                        let mut pending = TwPendingXfers { count: 0, eoj: 0 };
                        dsm(&mut s.app, &mut src, DG_CONTROL, DAT_PENDINGXFERS, MSG_ENDXFER, &mut pending as *mut TwPendingXfers as *mut c_void);
                        let left = pending.count;
                        if stop && left != 0 {
                            dsm(&mut s.app, &mut src, DG_CONTROL, DAT_PENDINGXFERS, MSG_RESET, &mut pending as *mut TwPendingXfers as *mut c_void);
                        }
                        if stop || left == 0 || files.len() >= 999 {
                            break;
                        }
                    }
                    done = true;
                }
                MSG_CLOSEDSREQ | MSG_CLOSEDSOK => done = true,
                _ => {}
            }
            if rc == TWRC_NOTDSEVENT {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        dsm(&mut s.app, &mut src, DG_CONTROL, DAT_USERINTERFACE, MSG_DISABLEDS, &mut ui as *mut TwUserInterface as *mut c_void);
    }
    dsm(&mut s.app, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_CLOSEDS, &mut src as *mut TwIdentity as *mut c_void);
    if !files.is_empty() {
        // pages that arrived are kept even when the driver reported a problem later
        return Ok(files);
    }
    Err(failure.unwrap_or(Fail::Cancelled))
}

pub fn run(args: Vec<String>) -> i32 {
    let out = |lines: Vec<String>| {
        let mut o = std::io::stdout();
        for l in lines {
            let _ = writeln!(o, "{l}");
        }
        let _ = o.flush();
    };
    let result: Result<Vec<String>, Fail> = match args.first().map(|s| s.as_str()) {
        Some("--list") => unsafe {
            Session::start().and_then(|mut s| {
                let names: Vec<String> = s.sources().iter().map(name_of).filter(|n| !n.is_empty()).collect();
                s.finish();
                if names.is_empty() {
                    Err(Fail::NoScanner)
                } else {
                    Ok(names)
                }
            })
        },
        Some("--scan") if args.len() >= 2 => unsafe { scan(Path::new(&args[1]), args.get(2).map(|s| s.as_str())).map(|v| v.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()) },
        _ => Err(Fail::Other("usage: chillpdf-twain --list | --scan <folder> [source name]".into())),
    };
    match result {
        Ok(lines) => {
            out(lines);
            0
        }
        Err(Fail::Cancelled) => 2,
        Err(Fail::NoTwain) => 3,
        Err(Fail::NoScanner) => 4,
        Err(Fail::Other(m)) => {
            eprintln!("{m}");
            1
        }
    }
}
