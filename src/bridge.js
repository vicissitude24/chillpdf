// Platform bridge: one API for Windows/desktop (Tauri), Android (Tauri) and the
// browser development bridge. Author: Jorge Maravilla

const T = window.__TAURI_INTERNALS__;
export const isTauri = !!T;
const ua = navigator.userAgent;
export const platform = isTauri ? (/Android/i.test(ua) ? 'android' : /Windows/i.test(ua) ? 'windows' : /Mac/i.test(ua) ? 'mac' : 'linux') : 'web';
export const isMobile = platform === 'android' || (platform === 'web' && matchMedia('(max-width: 760px)').matches);

async function invoke(cmd, args = {}) {
  return T.invoke(cmd, args);
}

/** Call a ChillPDF engine command. Throws Error(message) on failure. */
export async function call(cmd, args = {}) {
  if (isTauri) {
    try {
      return await invoke('engine', { cmd, args });
    } catch (e) {
      throw new Error(typeof e === 'string' ? e : e?.message || String(e));
    }
  }
  const r = await fetch('/api/call', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ cmd, args }) });
  const j = await r.json();
  if (!j.ok) throw new Error(j.error);
  return j.result;
}

// Custom protocol host differs per OS (Windows/Android use http://<scheme>.localhost).
const protoBase = isTauri ? (platform === 'windows' || platform === 'android' ? 'http://chillpdf.localhost' : 'chillpdf://localhost') : '/api';

/** URL of a rendered page image (scale = device px per PDF point). */
export function renderUrl(doc, page, scale, rev, clip, annots = true) {
  let q = `doc=${doc}&page=${page}&scale=${scale.toFixed(4)}&rev=${rev}&annots=${annots ? 1 : 0}`;
  if (clip) q += `&x=${Math.round(clip.x)}&y=${Math.round(clip.y)}&w=${Math.round(clip.w)}&h=${Math.round(clip.h)}`;
  return `${protoBase}/render?${q}`;
}

// ---------------------------------------------------------------- files (web fallback helpers)
function webPick(accept, multiple, capture) {
  return new Promise((resolve) => {
    const inp = document.createElement('input');
    inp.type = 'file';
    inp.accept = accept;
    inp.multiple = !!multiple;
    if (capture) inp.capture = 'environment';
    inp.onchange = () => resolve([...inp.files]);
    inp.oncancel = () => resolve([]);
    inp.click();
  });
}
async function webUpload(file) {
  const r = await fetch(`/api/upload?name=${encodeURIComponent(file.name)}`, { method: 'POST', body: file });
  const j = await r.json();
  if (!j.ok) throw new Error(j.error);
  return { path: j.path, name: file.name, size: file.size };
}
let _tmp;
async function webTmp() {
  if (!_tmp) _tmp = (await (await fetch('/api/tmp')).json()).tmp;
  return _tmp;
}
export async function uploadFile(file) {
  if (isTauri) throw new Error('uploadFile is web-only');
  return webUpload(file);
}

/** Pick files. Returns [{path, name, uri?}] with readable local paths. */
export async function pickFiles({ accept = '.pdf,application/pdf', multiple = false, kind = 'pdf' } = {}) {
  if (isTauri) return invoke('pick_files', { kind, multiple });
  const files = await webPick(accept, multiple);
  return Promise.all(files.map(webUpload));
}
export const pickPdf = (multiple = false) => pickFiles({ multiple, kind: 'pdf' });
/** PDFs and, on computers, CAD drawings (the phone has its own drawing picker). */
export const pickDocs = (multiple = false) => (platform === 'android' ? pickPdf(multiple) : pickFiles({ multiple, kind: 'doc', accept: '.pdf,.dxf,.dwg,application/pdf' }));
export const pickImages = (multiple = true) => pickFiles({ accept: 'image/*', multiple, kind: 'image' });

/** Ask where to save. Returns {path, finalize} or null when cancelled. */
export async function saveTarget(defaultName, kind = 'pdf') {
  if (isTauri) return invoke('save_target', { name: defaultName, kind });
  const dir = await webTmp();
  return { path: `${dir}/out-${Date.now()}/${defaultName}`, finalize: 'download', name: defaultName };
}
/** Directory for multi-file outputs (split, export images). */
export async function saveFolder(base) {
  if (isTauri) return invoke('save_folder', { base });
  const dir = await webTmp();
  return { path: `${dir}/out-${Date.now()}`, finalize: 'download-each' };
}
/** After a command wrote `target.path`, complete delivery (download / copy to content URI). */
export async function finishSave(target, files) {
  if (isTauri) return invoke('finish_save', { target, files: files || null });
  const list = files && files.length ? files.map((f) => f.path) : [target.path];
  for (const p of list) {
    const a = document.createElement('a');
    a.href = `/api/file?path=${encodeURIComponent(p)}`;
    a.download = p.split('/').pop();
    document.body.appendChild(a);
    a.click();
    a.remove();
    await new Promise((r) => setTimeout(r, 300));
  }
}
/** A temp file path (for intermediate outputs). */
export async function tempPath(name) {
  if (isTauri) return invoke('temp_path', { name });
  return `${await webTmp()}/t-${Date.now()}-${Math.random().toString(36).slice(2, 7)}/${name}`;
}
/** Overwrite the original file safely (desktop: atomic replace; Android: content URI). */
export async function saveInPlace(doc) {
  if (!isTauri || !doc.path) return null;
  return invoke('save_in_place_target', { path: doc.path, uri: doc.uri || null });
}

export async function share(path, name) {
  if (isTauri) return invoke('share_file', { path, name });
  return finishSave({ path });
}
export async function openExternal(url) {
  if (!/^https?:|^mailto:/i.test(url)) return;
  if (isTauri) return invoke('open_url', { url });
  window.open(url, '_blank', 'noopener');
}
export async function printFile(path) {
  if (isTauri) return invoke('print_file', { path });
  const w = window.open(`/api/file?path=${encodeURIComponent(path)}`);
  return w;
}
/** Scanner (Windows WIA, or 'twain:<id>' for a TWAIN driver) or camera document scanner (Android ML Kit). Returns image paths. */
export async function scan(source = 'auto') {
  if (isTauri) return invoke('scan', { source });
  const files = await webPick('image/*', true, true);
  return Promise.all(files.map(webUpload));
}
/** Scanners that have a TWAIN driver (Windows desktop only). -> { sources: [{id,name,bits}], manager } */
/** ODA File Converter (DWG support) on Windows: {supported, found, path}. */
export async function odaStatus(oda) {
  if (isTauri && platform === 'windows') return invoke('oda_status', { oda: oda || null });
  return { supported: false, found: false, path: null };
}
/** Convert a DWG drawing to DXF (Windows with the ODA File Converter). */
export async function dwgToDxf(path, oda) {
  if (!isTauri) throw new Error('DWG_UNSUPPORTED');
  try {
    return await invoke('dwg_to_dxf', { path, oda: oda || null });
  } catch (e) {
    throw new Error(typeof e === 'string' ? e : e?.message || String(e));
  }
}
export async function twainSources() {
  if (isTauri && platform === 'windows') return invoke('twain_sources');
  return { sources: [], manager: false };
}
/** Native OCR (Windows.Media.Ocr / ML Kit) on an image file -> words. null = use engine default. */
export async function nativeOcr(imagePath, lang) {
  if (isTauri && platform === 'android') return invoke('ocr_image', { path: imagePath, lang: lang || '' });
  return null;
}
export async function speak(text, rate = 1) {
  if (isTauri && platform === 'android') return invoke('speak', { text, rate });
  if ('speechSynthesis' in window) {
    speechSynthesis.cancel();
    const u = new SpeechSynthesisUtterance(text);
    u.rate = rate;
    speechSynthesis.speak(u);
  }
}
export async function stopSpeaking() {
  if (isTauri && platform === 'android') return invoke('stop_speaking');
  if ('speechSynthesis' in window) speechSynthesis.cancel();
}
/** Files passed by the OS (double-click / "Open with" / share). */
export async function launchFiles() {
  if (isTauri) return invoke('launch_files');
  return [];
}
export function onOpenRequest(cb) {
  if (!isTauri) return;
  T.transformCallback; // ensure internals loaded
  import('./tauri-events.js').then((m) => m.listen('open-files', (e) => cb(e.payload)));
}
/** Windows: is ChillPDF the default PDF app? action 'open' shows the Windows default-apps page. */
export async function defaultPdfApp(action = 'status') {
  if (isTauri && platform === 'windows') return invoke('default_pdf_app', { action }).catch(() => ({ supported: false, isDefault: false }));
  return { supported: false, isDefault: false };
}
export async function appInfo() {
  if (isTauri) return invoke('app_info');
  return { version: '1.0.0', platform, dataDir: '(browser)' };
}

// ---------------------------------------------------------------- Google Drive
export async function driveCall(cmd, args = {}) {
  if (isTauri) {
    try {
      return await invoke('drive', { cmd, args });
    } catch (e) {
      throw new Error(typeof e === 'string' ? e : e?.message || String(e));
    }
  }
  throw new Error('Google Drive is available in the installed ChillPDF app (Windows / Android).');
}
