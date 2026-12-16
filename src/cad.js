// CAD drawings (DWG/DXF floor plans) and the Layers panel for any PDF with layers.
// DXF is converted inside ChillPDF; DWG first goes through the free ODA File
// Converter on Windows. Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { h, esc, toast, toastErr, modal, withBusy } from './ui.js';
import { settings, addRecent } from './store.js';

let app;
export function init(a) {
  app = a;
}

export const DRAWING_RE = /\.(dxf|dwg)$/i;
export const isDrawing = (name) => DRAWING_RE.test(name || '');

/** File picker for drawings only. */
export async function openDrawingDialog() {
  const files = await bridge.pickFiles({ accept: '.dxf,.dwg', kind: 'cad', multiple: true }).catch((e) => (toastErr(e), []));
  for (const f of files) await openDrawing(f.path, f.name, { uri: f.uri });
}

/** Guide shown when a DWG cannot be converted on this device. */
export async function odaGuide(reason) {
  const android = bridge.platform === 'android';
  const body = android
    ? `<p>DWG is AutoCAD's own file format and needs a converter that only runs on Windows.</p>
       <p><b>What you can do:</b></p>
       <ol class="steps">
         <li>Ask the sender for a <b>DXF</b> or <b>PDF</b> copy of the plan. ChillPDF opens DXF files on this phone.</li>
         <li>Or open the DWG in ChillPDF on your Windows PC, then save it as PDF and send it to the phone (for example with Google Drive).</li>
       </ol>`
    : `<p>DWG is AutoCAD's own file format. ChillPDF reads it with the free <b>ODA File Converter</b> from the Open Design Alliance. Install it once:</p>
       <ol class="steps">
         <li>Open <b>opendesign.com/guestfiles/oda_file_converter</b> in your browser.</li>
         <li>Download the <b>Windows 64-bit</b> installer (the .msi file) and run it. Accept the defaults.</li>
         <li>Come back here and open the DWG file again. ChillPDF finds the converter by itself.</li>
       </ol>
       <p class="small muted">If you installed it in a different folder, set its location in <b>Settings › DWG converter</b>.</p>
       ${reason ? `<p class="small muted">Details: ${esc(reason)}</p>` : ''}`;
  await modal({ title: 'Opening DWG drawings', body, buttons: [{ label: 'OK', value: true, kind: 'primary' }] });
}

function sameScale(cad) {
  const s = cad?.scale;
  if (!s || !(s.real_per_mm > 0)) return null;
  // 1 mm on the page = s.real_per_mm drawing units, rounded to 4 significant digits
  const real = Number(s.real_per_mm.toPrecision(4));
  return { page: 1, pageUnit: 'mm', real, realUnit: s.unit, precision: s.unit === 'mm' ? 0 : 2 };
}

/** Open a DWG or DXF drawing as a vector PDF in a new tab. */
export async function openDrawing(path, name, extra = {}) {
  name = name || path.split(/[\\/]/).pop();
  const existing = app.tabs.find((t) => t.drawingSource === path);
  if (existing) return app.activate(existing);
  let dxf = path;
  if (/\.dwg$/i.test(name)) {
    if (bridge.platform !== 'windows') {
      if (bridge.platform === 'web') return toast('DWG drawings need the Windows app (ODA File Converter). DXF works here.', 'err', 6000);
      return odaGuide();
    }
    try {
      const r = await withBusy('Converting DWG drawing…', () => bridge.dwgToDxf(path, settings.odaPath || null));
      dxf = r.path;
    } catch (e) {
      const m = String(e?.message || e);
      if (m.includes('ODA_MISSING')) return odaGuide();
      return toastErr(e);
    }
  }
  let res;
  try {
    res = await withBusy('Opening drawing…', () => bridge.call('cad_open', { path: dxf, name, author: settings.author }));
  } catch (e) {
    const m = String(e?.message || e);
    if (m.includes('DWG_FILE')) {
      // a DWG with a .dxf name
      if (bridge.platform === 'windows') return openDrawing(path, name.replace(/\.dxf$/i, '.dwg'), extra);
      return odaGuide();
    }
    return toastErr(e);
  }
  const t = app.addTab(res, { name: res.info.name, isNew: true });
  t.drawingSource = path;
  // a converted drawing only needs saving when the user changes it
  t.setDirty(false);
  addRecent({ path, name, uri: extra.uri || null, pages: res.info.pages.length });
  t.cad = res.cad;
  t.measureScale = sameScale(res.cad);
  t.layerColors = Object.fromEntries((res.cad.layers || []).map((l) => [l.name, l.color]));
  app.refreshChrome?.();
  const w = res.cad.warnings || [];
  const sc = t.measureScale;
  toast(`${res.cad.version} · ${res.cad.layers.length} layers${sc ? ` · measurements in ${sc.realUnit}` : ''}`, 'ok', 4000);
  if (w.length) toast(`Good to know: ${w.join('; ')}`, '', 10000);
  app.showSidebarTab('layers', t);
  // the whole plan in view
  setTimeout(() => t.viewer.applyFit?.('page'), 50);
  return t;
}

// ------------------------------------------------------------------ layers panel
/** Look for layers after a document opens; shows the Layers tab button when there are some. */
export async function detectLayers(t) {
  try {
    const r = await bridge.call('layers_list', { doc: t.id });
    t.layerInfo = r;
    t.hiddenLayers = new Set(r.layers.filter((l) => !l.visible).map((l) => l.idx));
  } catch {
    t.layerInfo = { layers: [], tree: [] };
  }
  const btn = t.sidebar?.querySelector('[data-st="layers"]');
  if (btn) btn.hidden = !t.layerInfo.layers.length;
  app.refreshChrome?.();
  return t.layerInfo.layers.length > 0;
}

async function apply(t) {
  await bridge.call('layers_set', { doc: t.id, hidden: [...t.hiddenLayers].sort((a, b) => a - b) });
  t.lrev = (t.lrev || 0) + 1;
  t.viewer.invalidate();
  for (const img of t.sidebar?.querySelectorAll('.thumb img') || []) img.src = img.src.replace(/rev=[^&]*/, `rev=${t.vrev}`);
}

export async function renderLayers(t, body) {
  if (!t.layerInfo) await detectLayers(t);
  const info = t.layerInfo;
  if (!info.layers.length) {
    body.appendChild(h('<div class="empty small">This document has no layers. Layers come with CAD drawings and some designed PDFs.</div>'));
    return;
  }
  t.hiddenLayers ||= new Set();
  const byIdx = new Map(info.layers.map((l) => [l.idx, l]));
  const wrap = h(`<div class="layers-panel">
    <input class="input layer-search" type="search" data-nofocus placeholder="Find a layer" aria-label="Find a layer">
    <div class="row layer-bulk"><button class="btn sm" data-l="all">Show all</button><button class="btn sm" data-l="none">Hide all</button><button class="btn sm ghost" data-l="reset" title="The layers as the file opens">Reset</button></div>
    <div class="layer-list" role="list"></div>
    <div class="tiny muted layer-note">Hiding layers changes what you see and print. The file itself is not changed.</div>
  </div>`);
  const list = wrap.querySelector('.layer-list');
  const ids = (n) => [...(n.idx != null ? [n.idx] : []), ...n.children.flatMap(ids)];
  const row = (n, depth) => {
    const l = n.idx != null ? byIdx.get(n.idx) : null;
    const name = l ? l.name : n.label || 'Group';
    const all = ids(n);
    const on = all.some((i) => !t.hiddenLayers.has(i));
    const color = l && t.layerColors?.[l.name];
    const count = l && t.cad ? (t.cad.layers.find((c) => c.name === l.name)?.objects ?? null) : null;
    const e = h(`<label class="layer-row" role="listitem" style="padding-left:${8 + depth * 16}px" data-name="${esc(name.toLowerCase())}">
      <input type="checkbox" ${on ? 'checked' : ''} ${l?.locked ? 'disabled title="Locked by the document"' : ''}>
      ${color ? `<span class="layer-swatch" style="background:${esc(color)}"></span>` : `<span class="layer-ic">${icon('layers')}</span>`}
      <span class="grow ellipsis ${n.idx == null ? 'layer-group' : ''}" title="${esc(name)}">${esc(name)}</span>
      ${count != null ? `<span class="tiny muted">${count}</span>` : ''}
    </label>`);
    e.querySelector('input').onchange = async (ev) => {
      for (const i of all) ev.target.checked ? t.hiddenLayers.delete(i) : t.hiddenLayers.add(i);
      await apply(t).catch(toastErr);
      if (n.children.length) refresh();
    };
    list.appendChild(e);
    for (const c of n.children) row(c, depth + 1);
  };
  const refresh = () => {
    list.innerHTML = '';
    for (const n of info.tree) row(n, 0);
    filter();
  };
  const search = wrap.querySelector('.layer-search');
  const filter = () => {
    const q = search.value.trim().toLowerCase();
    for (const r of list.children) r.hidden = !!q && !r.dataset.name.includes(q);
  };
  search.oninput = filter;
  wrap.querySelector('.layer-bulk').onclick = async (e) => {
    const a = e.target.closest('[data-l]')?.dataset.l;
    if (!a) return;
    const shown = [...list.children].filter((r) => !r.hidden);
    const filtered = search.value.trim() && shown.length !== list.children.length;
    // with a search, the buttons act on the layers that match
    const targets = filtered ? info.layers.filter((l) => l.name.toLowerCase().includes(search.value.trim().toLowerCase())) : info.layers;
    if (a === 'all') targets.forEach((l) => t.hiddenLayers.delete(l.idx));
    if (a === 'none') targets.filter((l) => !l.locked).forEach((l) => t.hiddenLayers.add(l.idx));
    if (a === 'reset') t.hiddenLayers = new Set(info.layers.filter((l) => !l.default_on).map((l) => l.idx));
    await apply(t).catch(toastErr);
    refresh();
  };
  refresh();
  body.appendChild(wrap);
}
