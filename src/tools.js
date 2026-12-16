// Feature dialogs & commands. Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, $$, h, esc, toast, toastErr, modal, confirmBox, formBox, menu, withBusy, fmtBytes, parseRanges, uid } from './ui.js';
import { settings, customStamps, saveStamp, applyTheme } from './store.js';
import { COLORS } from './overlay.js';

let app;
export function init(a) {
  app = a;
}

const pagesOf = (t) => t.info.pages.length;
const cur = (t) => t.viewer.cur;
const baseName = (t) => t.name.replace(/\.pdf$/i, '');

/** Open a PDF first (home-screen tools), then run fn on it. */
export async function pickThen(fn) {
  const f = await bridge.pickPdf(false);
  if (!f.length) return;
  const t = await app.openPath(f[0].path, f[0].name, { uri: f[0].uri });
  if (t) await fn(t);
}

// ------------------------------------------------------------------ view / share
export async function readAloud(t) {
  const text = await bridge.call('page_text', { doc: t.id, page: cur(t) });
  if (!text.trim()) return toast('No readable text on this page (try OCR first)');
  const r = await modal({ title: `Read aloud — page ${cur(t) + 1}`, body: `<div class="note small" style="max-height:200px;overflow:auto;white-space:pre-wrap">${esc(text.slice(0, 2000))}</div>`, buttons: [{ label: 'Stop', value: 'stop' }, { label: 'Read', kind: 'primary', value: 'read' }] });
  if (r === 'read') bridge.speak(text);
  else bridge.stopSpeaking();
}

async function exportTemp(t, opts = {}) {
  const out = await bridge.tempPath(t.name.endsWith('.pdf') ? t.name : `${t.name}.pdf`);
  await bridge.call('export', { doc: t.id, out, mark_saved: false, opts: { items: t.exportItems(), author: settings.author, keep_password: true, ...opts } });
  return out;
}
export async function print(t) {
  if (bridge.platform === 'android') {
    const out = await withBusy('Preparing to print…', () => exportTemp(t));
    return bridge.printFile(out);
  }
  // Desktop & browser: print high-resolution page images through the system print dialog.
  const r = await formBox('Print', [
    { name: 'pages', label: 'Pages (blank = all)', value: '' },
    { name: 'annots', label: 'Include comments, stamps and signatures', type: 'check', value: true },
    { name: 'dpi', label: 'Quality', type: 'select', value: '200', options: [{ value: '150', label: 'Draft (150 dpi)' }, { value: '200', label: 'Standard (200 dpi)' }, { value: '300', label: 'High (300 dpi)' }] },
  ], 'Print');
  if (!r) return;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : t.info.pages.map((_, i) => i);
  // overlay items must be part of the rendering: export a temp copy and open it as a hidden doc
  let docId = t.id;
  let tmpDoc = null;
  if (r.annots && t.items.length) {
    const out = await withBusy('Preparing…', () => exportTemp(t));
    tmpDoc = await bridge.call('open', { path: out });
    docId = tmpDoc.info.id;
  }
  const frame = document.createElement('iframe');
  frame.style.cssText = 'position:fixed;right:0;bottom:0;width:0;height:0;border:0';
  document.body.appendChild(frame);
  const scale = Number(r.dpi) / 72;
  const imgs = pages.map((i) => {
    const p = t.info.pages[i];
    return `<div class="pg" style="aspect-ratio:${p.w}/${p.h}"><img src="${bridge.renderUrl(docId, i, scale, Date.now(), null, r.annots)}"></div>`;
  });
  const doc = frame.contentDocument;
  doc.open();
  doc.write(`<!doctype html><html><head><title>${esc(t.name)}</title><style>@page{margin:0}body{margin:0}.pg{width:100%;page-break-after:always;display:flex;align-items:center;justify-content:center;height:100vh}.pg img{max-width:100%;max-height:100vh}</style></head><body>${imgs.join('')}</body></html>`);
  doc.close();
  await withBusy('Rendering pages for printing…', () => Promise.all([...doc.images].map((im) => (im.complete ? 1 : new Promise((res) => { im.onload = im.onerror = res; })))));
  frame.contentWindow.focus();
  frame.contentWindow.print();
  setTimeout(() => {
    frame.remove();
    if (tmpDoc) bridge.call('close', { doc: docId }).catch(() => {});
  }, 60000);
}
export async function shareDoc(t) {
  const out = await withBusy('Preparing…', () => exportTemp(t));
  await bridge.share(out, t.name);
}

export async function properties(t) {
  const info = await bridge.call('info', { doc: t.id });
  const m = info.meta || {};
  const perms = info.permissions;
  const permRow = (bit, label) => `<tr><td>${label}</td><td>${perms & (1 << bit) ? 'Allowed' : '<b>Not allowed</b>'}</td></tr>`;
  const body = h(`<div class="col">
    <table class="kv">
      <tr><td>File</td><td>${esc(t.path || t.name)}</td></tr>
      <tr><td>Pages</td><td>${info.pages.length} · ${Math.round(info.pages[0].w)} × ${Math.round(info.pages[0].h)} pt</td></tr>
      <tr><td>PDF version</td><td>${(info.version / 10).toFixed(1)}</td></tr>
      <tr><td>Producer</td><td>${esc(m.Producer || '—')}</td></tr>
      <tr><td>Creator app</td><td>${esc(m.Creator || '—')}</td></tr>
      <tr><td>Created</td><td>${esc(m.CreationDate || '—')}</td></tr>
      <tr><td>Modified</td><td>${esc(m.ModDate || '—')}</td></tr>
      <tr><td>Security</td><td>${info.encrypted ? 'Password protected' : 'None'}</td></tr>
      <tr><td>Digital signatures</td><td>${info.signatures}</td></tr>
      <tr><td>Form</td><td>${info.has_form ? 'Yes (fillable)' : 'No'}</td></tr>
      ${info.encrypted ? permRow(2, 'Printing') + permRow(4, 'Copying text') + permRow(3, 'Editing') + permRow(5, 'Commenting') + permRow(8, 'Form filling') : ''}
    </table>
    <h4 style="margin:6px 0 0">Description</h4>
    <label class="field"><span>Title</span><input name="Title" value="${esc(m.Title || '')}"></label>
    <label class="field"><span>Author</span><input name="Author" value="${esc(m.Author || '')}"></label>
    <label class="field"><span>Subject</span><input name="Subject" value="${esc(m.Subject || '')}"></label>
    <label class="field"><span>Keywords</span><input name="Keywords" value="${esc(m.Keywords || '')}"></label>
  </div>`);
  const r = await modal({ title: 'Document properties', body, wide: true, buttons: [{ label: 'Close', value: null }, { label: 'Save description', kind: 'primary', action: () => Object.fromEntries($$('input[name]', body).map((i) => [i.name, i.value])) }] });
  if (r) {
    t.pendingMeta = r;
    const tg = !t.isNew && t.path ? await bridge.saveInPlace(t) : await bridge.saveTarget(t.name);
    if (tg) await app.exportTo(t, tg, { meta: r });
  }
}

// ------------------------------------------------------------------ comment helpers
const STAMPS = [
  { label: 'APPROVED', color: '#2e7d32' },
  { label: 'NOT APPROVED', color: '#c62828' },
  { label: 'REVIEWED', color: '#1565c0' },
  { label: 'RECEIVED', color: '#6a1b9a' },
  { label: 'CONFIDENTIAL', color: '#c62828' },
  { label: 'DRAFT', color: '#ef6c00' },
  { label: 'FINAL', color: '#2e7d32' },
  { label: 'VOID', color: '#c62828' },
  { label: 'FOR COMMENT', color: '#1565c0' },
  { label: 'COMPLETED', color: '#2e7d32' },
  { label: 'PAID', color: '#2e7d32' },
  { label: 'URGENT', color: '#c62828' },
];
export async function chooseStamp(t) {
  const body = h('<div class="col"></div>');
  const grid = h('<div class="stamp-grid"></div>');
  const dyn = h('<label class="check"><input type="checkbox" checked> Add my name and date under the stamp</label>');
  const all = [...STAMPS, ...customStamps()];
  let chosen = null;
  for (const s of all) {
    const b = h(`<button class="stamp-btn" style="color:${s.color};border-color:${s.color}">${esc(s.label)}</button>`);
    b.onclick = () => {
      chosen = s;
      $$('.stamp-btn', grid).forEach((x) => (x.style.background = 'transparent'));
      b.style.background = `${s.color}18`;
    };
    grid.appendChild(b);
  }
  const custom = h(`<div class="row"><input type="text" placeholder="Custom stamp text" class="grow"><input type="color" value="#1565c0"><button class="btn sm">Add</button></div>`);
  custom.querySelector('button').onclick = () => {
    const label = custom.querySelector('input[type=text]').value.trim().toUpperCase();
    if (!label) return;
    const s = { label, color: custom.querySelector('input[type=color]').value };
    saveStamp(s);
    chosen = s;
    toast('Custom stamp saved');
  };
  body.append(grid, custom, dyn);
  const r = await modal({ title: 'Stamps', body, buttons: [{ label: 'Cancel', value: null }, { label: 'Place stamp', kind: 'primary', action: () => chosen || STAMPS[0] }] });
  if (!r) return;
  t.pendingStamp = { ...r, sub: dyn.querySelector('input').checked ? '{name} · {date}' : '' };
  app.setTool(t, 'stamp');
  toast('Click on the page to place the stamp');
}

export function toolColor(t, anchor) {
  const tool = t.tool;
  if (!t.toolProps[tool]) return toast('Choose a drawing or markup tool first');
  const pop = h('<div class="ctxbar" style="flex-wrap:wrap;width:200px;gap:6px;padding:8px;position:fixed"></div>');
  for (const c of COLORS) {
    const s = h(`<span class="swatch ${t.toolProps[tool].color === c ? 'on' : ''}" style="background:${c}"></span>`);
    s.onclick = () => {
      t.toolProps[tool].color = c;
      pop.remove();
    };
    pop.appendChild(s);
  }
  if (t.toolProps[tool].width != null) {
    const r = h(`<label class="field" style="width:100%"><span>Thickness</span><input type="range" min="0.5" max="20" step="0.5" value="${t.toolProps[tool].width}"></label>`);
    r.querySelector('input').oninput = (e) => (t.toolProps[tool].width = +e.target.value);
    pop.appendChild(r);
  }
  document.body.appendChild(pop);
  const rr = anchor.getBoundingClientRect();
  pop.style.left = `${Math.min(innerWidth - 210, rr.left)}px`;
  pop.style.top = `${rr.bottom + 6 > innerHeight - 150 ? rr.top - 160 : rr.bottom + 6}px`;
  setTimeout(() => document.addEventListener('pointerdown', function off(e) { if (!pop.contains(e.target)) { pop.remove(); document.removeEventListener('pointerdown', off, true); } }, true));
}

// ------------------------------------------------------------------ edit tab
async function readImageSize(path) {
  // Render-free size probe: load through an <img> using an object URL (web) or the file path (Tauri asset).
  return new Promise((resolve) => {
    const img = new Image();
    img.onload = () => resolve({ w: img.naturalWidth, h: img.naturalHeight });
    img.onerror = () => resolve({ w: 400, h: 300 });
    img.src = bridge.isTauri ? `${bridge.platform === 'windows' || bridge.platform === 'android' ? 'http://chillpdf.localhost' : 'chillpdf://localhost'}/file?path=${encodeURIComponent(path)}` : `/api/file?path=${encodeURIComponent(path)}`;
  });
}
export async function addImage(t) {
  const f = await bridge.pickImages(false);
  if (!f.length) return;
  const { w, h: hh } = await readImageSize(f[0].path);
  const p = t.info.pages[cur(t)];
  const maxW = p.w * 0.5;
  const s = Math.min(1, maxW / w) * (w > maxW ? 1 : 0.75);
  const rect = { x: (p.w - w * s) / 2, y: (p.h - hh * s) / 2, w: w * s, h: hh * s };
  await t.engineOp(() => bridge.call('add_image', { doc: t.id, page: cur(t), rect, path: f[0].path }), [cur(t)]);
  app.setTool(t, 'edit', true);
  toast('Image added — drag it to position, use the corner handle to resize');
}

export async function watermark(t) {
  const r = await formBox(
    'Watermark',
    [
      { name: 'text', label: 'Text', value: 'CONFIDENTIAL' },
      { type: 'row', fields: [{ name: 'size', label: 'Size', type: 'number', value: 60 }, { name: 'rotation', label: 'Angle', type: 'number', value: 45 }, { name: 'opacity', label: 'Opacity %', type: 'number', value: 25 }] },
      { type: 'row', fields: [{ name: 'color', label: 'Colour', type: 'color', value: '#9e9e9e' }] },
      { name: 'layout', label: 'Layout', type: 'select', value: 'center', options: [{ value: 'center', label: 'Single, centred' }, { value: 'tile', label: 'Tiled across page' }] },
      { name: 'behind', label: 'Place behind page content', type: 'check', value: false },
      { name: 'image', label: 'Use an image instead of text', type: 'check', value: false },
      { name: 'pages', label: 'Pages (blank = all, e.g. 1-3,5)', value: '' },
    ],
    'Apply',
  );
  if (!r) return;
  let image = null;
  if (r.image) {
    const f = await bridge.pickImages(false);
    if (!f.length) return;
    image = await fileToDataUrl(f[0].path);
  }
  const opts = { text: r.image ? null : r.text, image, size: r.size, rotation: r.rotation, opacity: r.opacity / 100, color: r.color, layout: r.layout, behind: r.behind, family: settings.defaultFont, bold: true, pages: r.pages ? parseRanges(r.pages, pagesOf(t)) : [] };
  await withBusy('Adding watermark…', () => t.engineOp(() => bridge.call('watermark', { doc: t.id, opts }), opts.pages.length ? opts.pages : null));
}

async function fileToDataUrl(path) {
  const url = bridge.isTauri ? `${bridge.platform === 'windows' || bridge.platform === 'android' ? 'http://chillpdf.localhost' : 'chillpdf://localhost'}/file?path=${encodeURIComponent(path)}` : `/api/file?path=${encodeURIComponent(path)}`;
  const b = await (await fetch(url)).blob();
  return new Promise((res) => {
    const fr = new FileReader();
    fr.onload = () => res(fr.result);
    fr.readAsDataURL(b);
  });
}

async function hfDialog(t, title, preset) {
  const r = await formBox(
    title,
    [
      { type: 'row', fields: [{ name: 'header_left', label: 'Header left', value: preset.header_left || '' }, { name: 'header_center', label: 'Header centre', value: preset.header_center || '' }, { name: 'header_right', label: 'Header right', value: preset.header_right || '' }] },
      { type: 'row', fields: [{ name: 'footer_left', label: 'Footer left', value: preset.footer_left || '' }, { name: 'footer_center', label: 'Footer centre', value: preset.footer_center || '' }, { name: 'footer_right', label: 'Footer right', value: preset.footer_right || '' }] },
      { type: 'row', fields: [{ name: 'size', label: 'Font size', type: 'number', value: 9 }, { name: 'margin', label: 'Margin (pt)', type: 'number', value: 28 }, { name: 'start', label: 'Start number', type: 'number', value: 1 }, { name: 'color', label: 'Colour', type: 'color', value: '#000000' }] },
      ...(preset.bates ? [{ type: 'row', fields: [{ name: 'bates_prefix', label: 'Bates prefix', value: 'CASE-' }, { name: 'bates_digits', label: 'Digits', type: 'number', value: 6 }, { name: 'bates_suffix', label: 'Suffix', value: '' }] }] : []),
      { name: 'pages', label: 'Pages (blank = all)', value: '' },
    ],
    'Apply',
    { wide: true, intro: 'Tokens: <b>{page}</b> <b>{pages}</b> <b>{date}</b> <b>{time}</b> <b>{filename}</b> <b>{bates}</b>' },
  );
  if (!r) return;
  const opts = { ...r, family: settings.defaultFont, filename: t.name, pages: r.pages ? parseRanges(r.pages, pagesOf(t)) : [] };
  await withBusy('Applying…', () => t.engineOp(() => bridge.call('header_footer', { doc: t.id, opts }), null));
}
export const headerFooter = (t) => hfDialog(t, 'Header & footer', { footer_right: 'Page {page} of {pages}' });
export const pageNumbers = (t) => hfDialog(t, 'Page numbers', { footer_center: '{page}' });
export const bates = (t) => hfDialog(t, 'Bates numbering', { footer_right: '{bates}', bates: true });

// ------------------------------------------------------------------ pages
export async function insertBlank(t) {
  const p = t.info.pages[cur(t)];
  const r = await formBox('Insert blank page', [
    { name: 'where', label: 'Position', type: 'select', value: 'after', options: [{ value: 'after', label: `After page ${cur(t) + 1}` }, { value: 'before', label: `Before page ${cur(t) + 1}` }, { value: 'end', label: 'At the end' }] },
    { name: 'size', label: 'Size', type: 'select', value: 'same', options: [{ value: 'same', label: 'Same as current page' }, { value: 'a4', label: 'A4' }, { value: 'letter', label: 'Letter' }, { value: 'legal', label: 'Legal' }, { value: 'a4l', label: 'A4 landscape' }] },
  ]);
  if (!r) return;
  const sizes = { a4: [595.28, 841.89], letter: [612, 792], legal: [612, 1008], a4l: [841.89, 595.28], same: [p.w, p.h] };
  const [w, hh] = sizes[r.size];
  const at = r.where === 'after' ? cur(t) + 1 : r.where === 'before' ? cur(t) : pagesOf(t);
  await t.engineOp(() => bridge.call('insert_blank', { doc: t.id, at, w, h: hh }), 'structure', { remap: (i) => (i >= at ? i + 1 : i) });
  t.viewer.goto(at);
}
export async function insertFile(t) {
  const f = await bridge.pickPdf(false);
  if (!f.length) return;
  const r = await formBox('Insert pages from file', [
    { name: 'where', label: 'Position', type: 'select', value: 'after', options: [{ value: 'after', label: `After page ${cur(t) + 1}` }, { value: 'before', label: `Before page ${cur(t) + 1}` }, { value: 'start', label: 'At the beginning' }, { value: 'end', label: 'At the end' }] },
    { name: 'pages', label: 'Pages from that file (blank = all)', value: '' },
    { name: 'password', label: 'Password (if protected)', type: 'password', value: '' },
  ]);
  if (!r) return;
  const at = { after: cur(t) + 1, before: cur(t), start: 0, end: pagesOf(t) }[r.where];
  const before = pagesOf(t);
  await withBusy('Inserting…', () =>
    t.engineOp(async () => {
      const src = r.pages ? parseRanges(r.pages, 100000) : [];
      return bridge.call('insert_file', { doc: t.id, at, path: f[0].path, password: r.password || null, pages: src });
    }, 'structure'),
  );
  const added = pagesOf(t) - before;
  t.overlay.remap((i) => (i >= at ? i + added : i));
  t.overlay.renderAll();
}
export async function rotateCurrent(t) {
  const r = await menuPromise([
    { label: 'Rotate current page right', v: ['cur', 90] },
    { label: 'Rotate current page left', v: ['cur', -90] },
    { label: 'Rotate all pages right', v: ['all', 90] },
    { label: 'Rotate all pages left', v: ['all', -90] },
  ]);
  if (!r) return;
  const pages = r[0] === 'cur' ? [cur(t)] : t.info.pages.map((_, i) => i);
  await rotatePages(t, pages, r[1]);
}
export async function rotatePages(t, pages, delta) {
  // keep overlay items aligned with rotated pages
  const before = Object.fromEntries(pages.map((i) => [i, { ...t.info.pages[i] }]));
  await t.engineOp(() => bridge.call('rotate_pages', { doc: t.id, pages, delta }), 'structure');
  for (const it of t.items) {
    if (!pages.includes(it.page)) continue;
    const p = before[it.page];
    rotateItem(it, p.w, p.h, delta);
  }
  t.overlay.renderAll();
}
function rotateItem(it, w, hh, delta) {
  const cw = (delta / 90 + 4) % 4; // clockwise quarter turns
  const rot = ([x, y]) => {
    let p = [x, y];
    let W = w;
    let H = hh;
    for (let k = 0; k < cw; k++) {
      p = [H - p[1], p[0]];
      [W, H] = [H, W];
    }
    return p;
  };
  const rotRect = (r) => {
    const a = rot([r.x, r.y]);
    const b = rot([r.x + r.w, r.y + r.h]);
    return { x: Math.min(a[0], b[0]), y: Math.min(a[1], b[1]), w: Math.abs(a[0] - b[0]), h: Math.abs(a[1] - b[1]) };
  };
  if (it.rect) it.rect = rotRect(it.rect);
  if (it.quads) it.quads = it.quads.map(rotRect);
  if (it.paths) it.paths = it.paths.map((p) => p.map(rot));
  if (it.points) it.points = it.points.map(rot);
}
export async function deleteCurrent(t) {
  if (pagesOf(t) < 2) return toast('A document needs at least one page');
  const r = await formBox('Delete pages', [{ name: 'pages', label: 'Pages to delete', value: String(cur(t) + 1) }], 'Delete');
  if (!r) return;
  const pages = parseRanges(r.pages, pagesOf(t));
  if (!pages.length) return;
  await deletePages(t, pages);
}
export async function deletePages(t, pages) {
  const set = new Set(pages);
  const map = (i) => (set.has(i) ? null : i - pages.filter((p) => p < i).length);
  await t.engineOp(() => bridge.call('delete_pages', { doc: t.id, pages }), 'structure', { remap: map });
}
export async function extract(t) {
  const r = await formBox('Extract pages', [
    { name: 'pages', label: 'Pages', value: `${cur(t) + 1}` },
    { name: 'remove', label: 'Delete extracted pages from this document', type: 'check', value: false },
  ], 'Extract');
  if (!r) return;
  const pages = parseRanges(r.pages, pagesOf(t));
  if (!pages.length) return;
  const tg = await bridge.saveTarget(`${baseName(t)} (pages ${r.pages.replace(/\s/g, '')}).pdf`);
  if (!tg) return;
  await withBusy('Extracting…', () => bridge.call('extract_pages', { doc: t.id, pages, out: tg.path }));
  await bridge.finishSave(tg);
  toast('Pages extracted', 'ok');
  if (r.remove && pages.length < pagesOf(t)) await deletePages(t, pages);
}
export async function split(t) {
  const n = pagesOf(t);
  const r = await formBox('Split PDF', [
    { name: 'mode', label: 'Split by', type: 'select', value: 'every', options: [{ value: 'every', label: 'Every N pages' }, { value: 'ranges', label: 'Custom ranges' }, { value: 'half', label: 'Into two halves' }] },
    { name: 'n', label: 'N (pages per file)', type: 'number', value: 1 },
    { name: 'ranges', label: 'Ranges (e.g. 1-3, 4-6, 7-)', value: '' },
  ], 'Split');
  if (!r) return;
  let ranges = [];
  if (r.mode === 'every') for (let i = 0; i < n; i += Math.max(1, r.n)) ranges.push([i, Math.min(n - 1, i + Math.max(1, r.n) - 1)]);
  else if (r.mode === 'half') ranges = [[0, Math.ceil(n / 2) - 1], [Math.ceil(n / 2), n - 1]].filter((x) => x[0] <= x[1]);
  else
    ranges = r.ranges
      .split(/[,;]+/)
      .map((s) => s.trim())
      .filter(Boolean)
      .map((s) => {
        const ps = parseRanges(s, n);
        return [ps[0], ps[ps.length - 1]];
      })
      .filter((x) => x[0] != null);
  if (!ranges.length) return toast('No valid ranges');
  const folder = await bridge.saveFolder(baseName(t));
  if (!folder) return;
  const files = await withBusy(`Creating ${ranges.length} files…`, () => bridge.call('split', { doc: t.id, ranges, out_dir: folder.path, base: baseName(t) }));
  await bridge.finishSave(folder, files);
  toast(`Split into ${files.length} files`, 'ok');
}
export async function mergeInto(t) {
  const files = await bridge.pickPdf(true);
  if (!files.length) return;
  let at = pagesOf(t);
  for (const f of files) {
    const before = pagesOf(t);
    await withBusy(`Adding ${f.name}…`, () => t.engineOp(() => bridge.call('insert_file', { doc: t.id, at, path: f.path }), 'structure'));
    at += pagesOf(t) - before;
  }
  toast(`${files.length} file(s) appended`, 'ok');
}
export async function mergeFiles() {
  const files = await bridge.pickPdf(true);
  if (files.length < 2) return files.length && toast('Choose two or more PDF files to merge');
  const list = h('<div class="col"></div>');
  const order = [...files];
  const draw = () => {
    list.innerHTML = '';
    order.forEach((f, i) => {
      const row = h(`<div class="list-item row" style="margin:0"><span class="grow ellipsis small">${i + 1}. ${esc(f.name)}</span><button class="iconbtn" data-a="up">${icon('chevu')}</button><button class="iconbtn" data-a="down">${icon('chevd')}</button></div>`);
      row.onclick = (e) => {
        const a = e.target.closest('[data-a]')?.dataset.a;
        if (a === 'up' && i > 0) [order[i - 1], order[i]] = [order[i], order[i - 1]];
        if (a === 'down' && i < order.length - 1) [order[i + 1], order[i]] = [order[i], order[i + 1]];
        draw();
      };
      list.appendChild(row);
    });
  };
  draw();
  const ok = await modal({ title: 'Merge PDFs — set the order', body: list, buttons: [{ label: 'Cancel', value: false }, { label: 'Merge', kind: 'primary', value: true }] });
  if (!ok) return;
  const out = await bridge.tempPath('Merged.pdf');
  await withBusy('Merging…', () => bridge.call('merge', { inputs: order.map((f) => ({ path: f.path })), out }));
  const t = await app.openPath(out, 'Merged.pdf');
  if (t) {
    t.isNew = true;
    t.setDirty(true);
  }
}
export async function crop(t) {
  const p = t.info.pages[cur(t)];
  const r = await formBox('Crop pages (margins in points, 72 pt = 1 inch)', [
    { type: 'row', fields: [{ name: 'l', label: 'Left', type: 'number', value: 36 }, { name: 'r', label: 'Right', type: 'number', value: 36 }, { name: 't', label: 'Top', type: 'number', value: 36 }, { name: 'b', label: 'Bottom', type: 'number', value: 36 }] },
    { name: 'pages', label: 'Pages (blank = all)', value: '' },
  ], 'Crop');
  if (!r) return;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : t.info.pages.map((_, i) => i);
  const rect = { x: r.l, y: r.t, w: p.w - r.l - r.r, h: p.h - r.t - r.b };
  if (rect.w < 20 || rect.h < 20) return toast('Margins too large');
  await t.engineOp(() => bridge.call('crop', { doc: t.id, pages, rect }), 'structure');
  for (const it of t.items) if (pages.includes(it.page)) app.activeTab().overlay.translate(it, -r.l, -r.t);
  t.overlay.renderAll();
}
export async function nUp(t) {
  const r = await formBox('N-up (several pages per sheet)', [
    { name: 'layout', label: 'Layout', type: 'select', value: '2x1', options: [{ value: '2x1', label: '2 per sheet (landscape)' }, { value: '2x2', label: '4 per sheet' }, { value: '3x3', label: '9 per sheet' }] },
  ], 'Create');
  if (!r) return;
  const [nx, ny] = r.layout.split('x').map(Number);
  const [w, hh] = r.layout === '2x1' ? [841.89, 595.28] : [595.28, 841.89];
  const tg = await bridge.saveTarget(`${baseName(t)} (${r.layout}).pdf`);
  if (!tg) return;
  await withBusy('Creating…', () => bridge.call('n_up', { doc: t.id, w, h: hh, nx, ny, out: tg.path }));
  await bridge.finishSave(tg);
  toast('N-up document saved', 'ok');
}

// ------------------------------------------------------------------ protect
export async function protect(t) {
  const r = await formBox(
    'Password protection (AES-256)',
    [
      { name: 'user_password', label: 'Password to open (leave blank to only restrict permissions)', type: 'password' },
      { name: 'confirm', label: 'Confirm password', type: 'password' },
      { name: 'owner_password', label: 'Permissions password (owner) — needed to change restrictions', type: 'password', hint: 'Leave blank to generate a strong random owner password.' },
      { type: 'html', html: '<b class="small">Allow</b>' },
      { name: 'allow_print', label: 'Printing', type: 'check', value: true },
      { name: 'allow_copy', label: 'Copying text and images', type: 'check', value: true },
      { name: 'allow_modify', label: 'Editing content', type: 'check', value: true },
      { name: 'allow_annotate', label: 'Comments', type: 'check', value: true },
      { name: 'allow_fill_forms', label: 'Filling forms & signing', type: 'check', value: true },
      { name: 'allow_assemble', label: 'Inserting/removing/rotating pages', type: 'check', value: true },
    ],
    'Protect & save',
    { intro: 'Uses the PDF 2.0 standard security handler (AES-256, revision 6). Keep the password safe — it cannot be recovered.' },
  );
  if (!r) return;
  if (r.user_password !== r.confirm) return toast('Passwords do not match', 'err');
  const encrypt = { user_password: r.user_password, owner_password: r.owner_password, allow_print: r.allow_print, allow_print_hq: r.allow_print, allow_copy: r.allow_copy, allow_modify: r.allow_modify, allow_annotate: r.allow_annotate, allow_fill_forms: r.allow_fill_forms, allow_assemble: r.allow_assemble, allow_accessibility: true, encrypt_metadata: true };
  const tg = await bridge.saveTarget(`${baseName(t)} (protected).pdf`);
  if (!tg) return;
  await app.exportTo(t, tg, { encrypt, markSaved: false });
}
export async function removeSecurity(t) {
  if (!t.info.encrypted) return toast('This document is not password protected');
  if (!(await confirmBox('Remove security', 'Save an unprotected copy of this document? Anyone with the file will be able to open and edit it.', 'Save unprotected copy'))) return;
  const tg = await bridge.saveTarget(`${baseName(t)} (unlocked).pdf`);
  if (!tg) return;
  await app.exportTo(t, tg, { keepPassword: false, markSaved: false });
}

const PATTERNS = [
  ['email', 'Email addresses'],
  ['phone', 'Phone numbers'],
  ['ph_tin', 'PH TIN (000-000-000-000)'],
  ['ph_sss', 'PH SSS number'],
  ['ph_philsys', 'PhilSys / National ID'],
  ['sg_nric', 'SG NRIC / FIN'],
  ['credit_card', 'Card numbers'],
  ['iban', 'IBAN / bank accounts'],
  ['date', 'Dates (dd/mm/yyyy)'],
  ['ipv4', 'IP addresses'],
  ['url', 'Web addresses'],
];
export async function searchRedact(t) {
  const body = h(`<div class="col">
    <label class="field"><span>Words or phrases (one per line)</span><textarea rows="3" name="words" placeholder="e.g. Juan Dela Cruz"></textarea></label>
    <label class="check"><input type="checkbox" name="case"> Match case</label>
    <div class="small" style="font-weight:600;margin-top:4px">Personal data patterns (DPA / PDPA / GDPR)</div>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:6px">${PATTERNS.map(([k, l]) => `<label class="check small"><input type="checkbox" name="p_${k}"> ${l}</label>`).join('')}</div>
    <label class="field"><span>Custom regular expression (advanced)</span><input type="text" name="regex" placeholder="e.g. \\bEMP-\\d{5}\\b"></label>
    <div class="note">Matches are <b>marked</b> first so you can review them. Nothing is removed until you choose <b>Apply redactions</b>.</div></div>`);
  const r = await modal({ title: 'Search & redact', body, wide: true, buttons: [{ label: 'Cancel', value: null }, { label: 'Find & mark', kind: 'primary', action: () => Object.fromEntries($$('[name]', body).map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value])) }] });
  if (!r) return;
  const hits = [];
  await withBusy('Searching…', async (b) => {
    for (const w of r.words.split('\n').map((s) => s.trim()).filter(Boolean)) hits.push(...(await bridge.call('search', { doc: t.id, q: w, case: r.case })));
    for (const [k] of PATTERNS) if (r[`p_${k}`]) hits.push(...(await bridge.call('find_pattern', { doc: t.id, pattern: k })));
    if (r.regex) hits.push(...(await bridge.call('find_pattern', { doc: t.id, regex: r.regex, ci: !r.case })));
    b.update(`${hits.length} found`);
  });
  if (!hits.length) return toast('No matches found');
  t.overlay.change(() => {
    for (const m of hits) t.items.push({ id: uid(), type: 'redact', page: m.page, quads: m.rects, text: m.text });
  });
  const pages = [...new Set(hits.map((m) => m.page + 1))];
  toast(`${hits.length} match(es) marked on page(s) ${pages.slice(0, 10).join(', ')}${pages.length > 10 ? '…' : ''}. Review, then Apply redactions.`, '', 5000);
  t.viewer.goto(hits[0].page);
}
export async function applyRedactions(t, silent = false) {
  const marks = t.items.filter((i) => i.type === 'redact');
  if (!marks.length) return silent || toast('Nothing marked. Use “Mark area”, “Mark text” or “Search & redact” first.');
  let opts = { fill: '#000000', label: '', rasterize: false };
  if (!silent) {
    const r = await formBox(
      `Apply ${marks.length} redaction(s)`,
      [
        { name: 'fill', label: 'Box colour', type: 'color', value: '#000000' },
        { name: 'label', label: 'Overlay text (optional)', value: '' },
        { name: 'rasterize', label: 'Maximum assurance: convert affected pages to images', type: 'check', value: false, hint: 'Text under the boxes is always removed. Rasterising additionally flattens everything on those pages (no selectable text left there).' },
      ],
      'Redact permanently',
      { intro: '<b>This permanently removes</b> the marked text, image pixels and graphics from the document. It cannot be undone after you save.' },
    );
    if (!r) return;
    opts = r;
  }
  const list = marks.flatMap((m) => (m.quads?.length ? m.quads.map((q) => ({ page: m.page, rect: { x: q.x - 0.5, y: q.y - 0.5, w: q.w + 1, h: q.h + 1 } })) : [{ page: m.page, rect: m.rect }]));
  const rep = await withBusy('Redacting…', () =>
    t.engineOp(async () => {
      const res = await bridge.call('redact', { doc: t.id, marks: list, opts });
      t.items = t.items.filter((i) => i.type !== 'redact');
      return res;
    }, [...new Set(list.map((m) => m.page))]),
  );
  t.overlay.renderAll();
  toast(`Redacted: ${rep.chars_removed} characters, ${rep.images_scrubbed} image area(s), ${rep.annotations_removed} annotation(s)${rep.rasterized_pages.length ? `, ${rep.rasterized_pages.length} page(s) rasterised` : ''}. Save to finalise.`, 'ok', 6000);
  if (!silent) {
    const s = await confirmBox('Also remove hidden data?', 'Redacted files often still leak information through metadata, attachments or scripts. Run <b>Sanitize</b> now?', 'Sanitize…');
    if (s) await sanitize(t);
  }
}
export async function sanitize(t) {
  const r = await formBox(
    'Sanitize document',
    [
      { name: 'metadata', label: 'Metadata (author, title, software, XMP, timestamps)', type: 'check', value: true },
      { name: 'javascript', label: 'JavaScript and automatic actions', type: 'check', value: true },
      { name: 'attachments', label: 'Embedded file attachments', type: 'check', value: true },
      { name: 'comments', label: 'Comments and markup', type: 'check', value: false },
      { name: 'links', label: 'Links', type: 'check', value: false },
      { name: 'thumbnails', label: 'Embedded thumbnails', type: 'check', value: true },
      { name: 'private_data', label: 'Private application data', type: 'check', value: true },
    ],
    'Sanitize & save copy',
    { intro: 'Saves a cleaned copy suitable for external sharing.' },
  );
  if (!r) return;
  const tg = await bridge.saveTarget(`${baseName(t)} (sanitized).pdf`);
  if (!tg) return;
  await app.exportTo(t, tg, { sanitize: r, markSaved: false });
}
export async function flatten(t) {
  if (!(await confirmBox('Flatten', 'Save a copy where comments, stamps and form fields are merged into the page content (they can no longer be edited).', 'Save flattened copy'))) return;
  const tg = await bridge.saveTarget(`${baseName(t)} (flattened).pdf`);
  if (!tg) return;
  await app.exportTo(t, tg, { flatten: true, markSaved: false });
}

// ------------------------------------------------------------------ convert
/** Run OCR on an engine document (any platform). Returns the number of recognised words. */
export async function ocrDoc(doc, pages, lang, skip, progress) {
  if (bridge.platform !== 'android') return (await bridge.call('ocr', { doc, pages, lang, skip_text: skip })).words;
  let words = 0;
  for (const [k, p] of pages.entries()) {
    progress?.(`Page ${k + 1} of ${pages.length}…`);
    if (skip) {
      const txt = await bridge.call('page_text', { doc, page: p });
      if (txt.replace(/\W/g, '').length > 20) continue;
    }
    const img = await bridge.tempPath(`ocr-${p}.jpg`);
    const rr = await bridge.call('render_to_file', { doc, page: p, scale: 300 / 72, out: img, format: 'jpg', annotations: false });
    const ws = await bridge.nativeOcr(rr.path, lang);
    words += (await bridge.call('ocr_words', { doc, page: p, words: ws, scale: 300 / 72 })).words;
  }
  return words;
}
export async function ocr(t) {
  const r = await formBox(
    'Recognise text (OCR)',
    [
      { name: 'pages', label: 'Pages (blank = all)', value: '' },
      { name: 'lang', label: 'Language', type: 'select', value: settings.ocrLang, options: [{ value: 'eng', label: 'English' }, { value: 'fil', label: 'Filipino' }, { value: 'spa', label: 'Spanish' }, { value: 'chi_sim', label: 'Chinese (Simplified)' }, { value: 'jpn', label: 'Japanese' }, { value: 'msa', label: 'Malay' }] },
      { name: 'skip', label: 'Skip pages that already contain text', type: 'check', value: true },
      { name: 'mode', label: 'Result', type: 'select', value: settings.ocrMode || 'searchable', options: [{ value: 'searchable', label: 'Searchable — keep the scan exactly as it is, add hidden text' }, { value: 'editable', label: 'Editable — replace the scanned words with real text' }] },
      { name: 'font', label: 'Font for editable text', type: 'select', value: settings.ocrFont || 'Liberation Sans', options: [{ value: 'Liberation Sans', label: 'Sans-serif (Arial-like)' }, { value: 'Liberation Serif', label: 'Serif (Times-like)' }, { value: 'Liberation Mono', label: 'Monospace (Courier-like)' }, { value: 'Montserrat', label: 'Montserrat' }, { value: 'Carlito', label: 'Carlito (Calibri-like)' }] },
    ],
    'Run OCR',
    { intro: bridge.platform === 'android' ? 'Runs on-device with Google ML Kit. Nothing is uploaded.' : bridge.platform === 'windows' ? 'Runs on-device with the Windows OCR engine. Nothing is uploaded.' : 'Runs on this computer. Nothing is uploaded.' },
  );
  if (!r) return;
  settings.ocrLang = r.lang;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : t.info.pages.map((_, i) => i);
  settings.ocrMode = r.mode;
  settings.ocrFont = r.font;
  let words = 0;
  await withBusy('Recognising text…', (b) => t.engineOp(async () => (words = await ocrDoc(t.id, pages, r.lang, r.skip, (m) => b.update(m))), pages));
  if (r.mode === 'editable') {
    // a second undo step: Undo once brings the untouched scan (with hidden text) back
    const res = await withBusy('Turning scanned text into editable text…', () => t.engineOp(() => bridge.call('ocr_editable', { doc: t.id, pages, family: r.font }), pages));
    return toast(res.lines ? `${res.lines} lines are now real, editable text. Compare with the original before sharing — recognition is never perfect. Undo brings the scan back.` : 'No scanned text found to convert', res.lines ? 'ok' : '', 8000);
  }
  toast(words ? `Recognised ${words} words — text is now searchable and selectable. Click any line in Edit mode to change it.` : 'No new text found (pages may already contain text)', words ? 'ok' : '', 5000);
}
export async function compress(t) {
  const r = await formBox(
    'Compress PDF',
    [
      { name: 'preset', label: 'Quality', type: 'select', value: 'medium', options: [{ value: 'high', label: 'High quality (200 dpi images)' }, { value: 'medium', label: 'Balanced (150 dpi)' }, { value: 'low', label: 'Smallest file (96 dpi)' }, { value: 'lossless', label: 'Lossless only (structure optimisation)' }] },
      { name: 'gray', label: 'Convert images to greyscale', type: 'check', value: false },
    ],
    'Compress & save copy',
  );
  if (!r) return;
  const p = { high: [200, 85], medium: [150, 75], low: [96, 60] }[r.preset];
  const tg = await bridge.saveTarget(`${baseName(t)} (compressed).pdf`);
  if (!tg) return;
  if (p) await withBusy('Compressing images…', () => t.engineOp(() => bridge.call('compress', { doc: t.id, dpi: p[0], quality: p[1], grayscale: r.gray }), null));
  const ok = await app.exportTo(t, tg, { optimize: true, markSaved: false });
  if (ok && p) toast('Compressed copy saved. Use Undo to restore full-quality images in this window.', 'ok', 5000);
}
export async function toImages(t) {
  const r = await formBox('Export pages as images', [
    { name: 'pages', label: 'Pages (blank = all)', value: '' },
    { name: 'format', label: 'Format', type: 'select', value: 'png', options: ['png', 'jpg'] },
    { name: 'dpi', label: 'Resolution (dpi)', type: 'number', value: 150 },
  ], 'Export');
  if (!r) return;
  const folder = await bridge.saveFolder(`${baseName(t)} images`);
  if (!folder) return;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : null;
  const files = await withBusy('Exporting images…', () => bridge.call('export_images', { doc: t.id, pages, format: r.format, dpi: r.dpi, out_dir: folder.path, base: baseName(t) }));
  await bridge.finishSave(folder, files);
  toast(`${files.length} image(s) saved`, 'ok');
}
export async function toText(t) {
  const tg = await bridge.saveTarget(`${baseName(t)}.txt`, 'txt');
  if (!tg) return;
  await withBusy('Extracting text…', () => bridge.call('doc_text', { doc: t.id, out: tg.path }));
  await bridge.finishSave(tg);
  toast('Text exported', 'ok');
}
/**
 * Run a conversion on the document as it would be saved: markup, typed text and
 * signatures that only exist as overlay items are written into a scratch copy first.
 */
async function withConvertSource(t, fn) {
  if (!t.items.length) return fn(t.id);
  const tmp = await bridge.tempPath('convert-source.pdf');
  await bridge.call('export', { doc: t.id, out: tmp, mark_saved: false, opts: { items: t.exportItems(), author: settings.author, flatten: false, keep_password: false } });
  const res = await bridge.call('open', { path: tmp });
  try {
    return await fn(res.info.id);
  } finally {
    await bridge.call('close', { doc: res.info.id }).catch(() => {});
  }
}
export async function toExcel(t) {
  const r = await formBox(
    'Convert to Excel',
    [
      { name: 'pages', label: 'Pages (blank = all)', value: '' },
      { name: 'layout', label: 'Sheets', type: 'select', value: 'pages', options: [{ value: 'pages', label: 'One sheet per page' }, { value: 'single', label: 'Everything on one sheet' }] },
    ],
    'Convert',
    { intro: 'Made on this device — nothing is uploaded. Tables are rebuilt from the way the text lines up in columns; numbers become real numbers you can add up. Scanned pages need OCR first.' },
  );
  if (!r) return;
  const tg = await bridge.saveTarget(`${baseName(t)}.xlsx`, 'xlsx');
  if (!tg) return;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : null;
  const res = await withBusy('Building the workbook…', () => withConvertSource(t, (doc) => bridge.call('export_xlsx', { doc, pages, out: tg.path, opts: { single_sheet: r.layout === 'single', font: settings.defaultFont, author: settings.author, title: baseName(t) } })));
  await bridge.finishSave(tg);
  const bits = [`${res.rows} rows on ${res.sheets} sheet${res.sheets > 1 ? 's' : ''}`, res.tables ? `${res.tables} table${res.tables > 1 ? 's' : ''} recognised` : 'no table layout found — text is listed line by line'];
  if (res.empty_pages.length) bits.push(`${res.empty_pages.length} page${res.empty_pages.length > 1 ? 's' : ''} had no text (run OCR for scans)`);
  toast(`Excel file saved: ${bits.join(' · ')}. Check totals against the PDF before relying on them.`, 'ok', 7000);
}
export async function toWord(t) {
  const r = await formBox(
    'Convert to Word',
    [
      { name: 'pages', label: 'Pages (blank = all)', value: '' },
      { name: 'mode', label: 'Result', type: 'select', value: 'text', options: [{ value: 'text', label: 'Editable text, tables and pictures' }, { value: 'pictures', label: 'Exact picture of each page (not editable)' }] },
    ],
    'Convert',
    { intro: 'Made on this device — nothing is uploaded. Text becomes real paragraphs you can edit, with its fonts, sizes and colours; tables are rebuilt from the way the text lines up. The layout is close, not identical: line drawings and charts are left out, and text in two columns is placed one column after the other. Scanned pages need OCR first.' },
  );
  if (!r) return;
  const tg = await bridge.saveTarget(`${baseName(t)}.docx`, 'docx');
  if (!tg) return;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : null;
  const res = await withBusy('Building the Word document…', () => withConvertSource(t, (doc) => bridge.call('export_docx', { doc, pages, out: tg.path, opts: { pictures: r.mode === 'pictures', dpi: 150, font: settings.defaultFont, author: settings.author, title: baseName(t) } })));
  await bridge.finishSave(tg);
  const n = (v, w) => `${v} ${w}${v === 1 ? '' : 's'}`;
  const bits = [];
  if (r.mode === 'pictures') bits.push(`${n(res.pages, 'page')} as pictures`);
  else {
    bits.push(`${n(res.paragraphs, 'paragraph')}, ${n(res.tables, 'table')}, ${n(res.images, 'picture')}`);
    if (res.ocr_pages.length) bits.push(`${n(res.ocr_pages.length, 'scanned page')} used the OCR text`);
    if (res.picture_pages.length) bits.push(`${n(res.picture_pages.length, 'page')} had no text and stayed a picture (run OCR first)`);
    if (res.column_pages.length) bits.push(`columns on ${n(res.column_pages.length, 'page')} were joined into one`);
    if (res.drawings_left_out.length) bits.push(`drawings on ${n(res.drawings_left_out.length, 'page')} were left out`);
  }
  toast(`Word file saved: ${bits.join(' · ')}. Compare it with the PDF before sending it on.`, 'ok', 8000);
}
function pdfaList(items) {
  return `<ul class="pdfa-list">${items.map((i) => `<li>${i}</li>`).join('')}</ul>`;
}
function pdfaIssue(i) {
  const where = i.pages.length ? ` <span class="muted">— page${i.pages.length > 1 ? 's' : ''} ${esc(i.pages.slice(0, 12).join(', '))}${i.pages.length > 12 ? ' …' : ''}</span>` : '';
  return `${esc(i.text)}${where}`;
}
const PDFA_SCOPE = 'ChillPDF checks the PDF/A-2b rules that fail most often (fonts, colour, metadata, scripts, attachments, annotations). It is not a formal ISO 19005 certification — if an archive or authority asks for proof, also validate the file with veraPDF, which is free.';
export async function toPdfA(t) {
  const m = t.info?.meta || {};
  const signed = (t.info?.signatures || 0) > 0;
  const r = await formBox(
    'Convert to PDF/A',
    [
      { name: 'title', label: 'Title', value: m.Title || baseName(t) },
      { name: 'author', label: 'Author', value: m.Author || settings.author || '' },
      { name: 'pictures', type: 'check', value: true, label: 'Turn pages that cannot be repaired into pictures (their text can then no longer be selected)' },
    ],
    'Convert',
    {
      intro:
        'PDF/A is the format for long-term archiving: everything needed to show the pages later is stored inside the file. ChillPDF saves a <b>PDF/A-2b copy</b> and leaves this document as it is. Fonts are embedded, a colour profile and archive metadata are added, and scripts, attachments, passwords and hidden notes are removed.' +
        (signed ? '<br><br><b>This document is signed.</b> Converting rewrites the file, so the copy cannot keep the signatures — keep the signed original, and sign the PDF/A copy again if it needs a signature.' : ''),
    },
  );
  if (!r) return;
  const tg = await bridge.saveTarget(`${baseName(t)}_PDFA.pdf`, 'pdf');
  if (!tg) return;
  const res = await withBusy('Converting to PDF/A…', () => withConvertSource(t, (doc) => bridge.call('pdfa_convert', { doc, out: tg.path, opts: { title: r.title, author: r.author, pictures: r.pictures, dpi: 200 } })));
  await bridge.finishSave(tg);
  let html = res.ok
    ? `<div class="note ok"><b>PDF/A-2b copy saved</b> (${fmtBytes(res.size)}). It passes ChillPDF’s check.</div>`
    : `<div class="note warn"><b>The copy was saved, but it is not PDF/A yet.</b> What is still in the way:${pdfaList(res.remaining.map(pdfaIssue))}${r.pictures ? '' : 'Converting again with “Turn pages that cannot be repaired into pictures” switched on usually solves font and colour problems.'}</div>`;
  const done = [...res.changes.map(esc)];
  if (res.fonts.length) done.push(`Fonts embedded: ${esc(res.fonts.join(', '))}`);
  done.push('Archive metadata, an sRGB colour profile and a file identifier added');
  html += `<h4>What was changed</h4>${pdfaList(done)}`;
  if (res.picture_why.length) html += `<h4>Pages that became pictures</h4>${pdfaList(res.picture_why.map(esc))}<div class="muted small">They look the same, but their text can no longer be selected or searched. Run OCR on the copy if you need that.</div>`;
  html += `<div class="note" style="margin-top:12px">${PDFA_SCOPE}<br><br>Editing the PDF/A copy afterwards can break the format, so convert as the last step. Signing it in ChillPDF keeps it PDF/A.</div>`;
  await modal({ title: res.ok ? 'PDF/A copy saved' : 'Saved — not PDF/A yet', body: h(`<div class="pdfa-report">${html}</div>`), wide: true });
}
export async function checkPdfA(t) {
  const res = await withBusy('Checking against PDF/A…', () => withConvertSource(t, (doc) => bridge.call('pdfa_check', { doc })));
  const claim = res.claim ? `The file says it is <b>${esc(res.claim)}</b>.` : 'The file does not say it is PDF/A.';
  let html;
  if (res.ok) html = `<div class="note ok">${claim} <b>No problems found.</b></div>`;
  else html = `<div class="note warn">${claim} <b>${res.issues.length} problem${res.issues.length > 1 ? 's' : ''} found:</b>${pdfaList(res.issues.map(pdfaIssue))}</div>`;
  html += `<div class="note" style="margin-top:12px">${PDFA_SCOPE}</div>`;
  const go = await modal({
    title: 'PDF/A check',
    body: h(`<div class="pdfa-report">${html}</div>`),
    wide: true,
    buttons: res.ok ? [{ label: 'Close', value: null }] : [{ label: 'Close', value: null }, { label: 'Convert to PDF/A…', kind: 'primary', value: 'convert' }],
  });
  if (go === 'convert') await toPdfA(t);
}
export async function toPowerPoint(t) {
  const r = await formBox(
    'Convert to PowerPoint',
    [
      { name: 'pages', label: 'Pages (blank = all)', value: '' },
      { name: 'mode', label: 'Slides', type: 'select', value: 'editable', options: [{ value: 'editable', label: 'Editable text over a picture of the graphics' }, { value: 'image', label: 'Exact picture of each page (not editable)' }] },
      { name: 'dpi', label: 'Picture quality', type: 'select', value: '150', options: [{ value: '110', label: 'Smaller file (110 dpi)' }, { value: '150', label: 'Balanced (150 dpi)' }, { value: '220', label: 'Sharp (220 dpi)' }] },
    ],
    'Convert',
    { intro: 'Made on this device — nothing is uploaded. Each page becomes one slide in the page’s own size.' },
  );
  if (!r) return;
  const tg = await bridge.saveTarget(`${baseName(t)}.pptx`, 'pptx');
  if (!tg) return;
  const pages = r.pages ? parseRanges(r.pages, pagesOf(t)) : null;
  const res = await withBusy('Building the slides…', () => withConvertSource(t, (doc) => bridge.call('export_pptx', { doc, pages, out: tg.path, opts: { editable: r.mode === 'editable', dpi: +r.dpi, author: settings.author, title: baseName(t) } })));
  await bridge.finishSave(tg);
  const bits = [`${res.slides} slide${res.slides > 1 ? 's' : ''}`];
  if (r.mode === 'editable') bits.push(`${res.text_boxes} editable text boxes`);
  if (res.picture_only.length) bits.push(`${res.picture_only.length} page${res.picture_only.length > 1 ? 's' : ''} had no editable text and stayed pictures`);
  toast(`PowerPoint file saved: ${bits.join(' · ')}. Fonts not installed on the other computer will be substituted there.`, 'ok', 7000);
}
/** Text of an error from the native side (Tauri rejects with a plain string). */
function errText(e) {
  return typeof e === 'string' ? e : e?.message || String(e);
}
/**
 * Get pages from the scanner. On Windows the normal route is WIA; scanners that only
 * have a TWAIN driver are reached through the TWAIN helper, either because Settings
 * says so or, after asking, when Windows reports that it has no scanner.
 */
async function acquire() {
  if (bridge.platform !== 'windows') return bridge.scan('auto');
  if (settings.scanDriver === 'twain') return twainScan(null);
  try {
    return await bridge.scan('auto');
  } catch (e) {
    if (!/no scanner found/i.test(errText(e))) throw e;
    const tw = await withBusy('Looking for TWAIN scanners…', () => bridge.twainSources()).catch(() => null);
    if (!tw?.sources?.length) throw e;
    const names = tw.sources.map((x) => esc(x.name)).join(', ');
    const ok = await confirmBox(
      'Use the TWAIN driver?',
      `Windows has no scanner of its own kind (WIA), but a TWAIN driver was found: <b>${names}</b>.<br><br>Scan with it? The scanner's own window will open. <span class="small">TWAIN scanning is new in ChillPDF and has not been tried with every scanner.</span>`,
      'Scan with TWAIN',
    );
    if (!ok) return [];
    return twainScan(tw);
  }
}
async function twainScan(found) {
  const tw = found || (await withBusy('Looking for TWAIN scanners…', () => bridge.twainSources()));
  const list = tw?.sources || [];
  if (!list.length) {
    throw new Error(
      tw?.manager
        ? 'No TWAIN scanner found. Check that the scanner is switched on and that its driver is installed. (Settings › Scanner driver switches back to the Windows driver.)'
        : 'No TWAIN scanner found. TWAIN drivers come with the scanner maker\'s software; install that first. (Settings › Scanner driver switches back to the Windows driver.)',
    );
  }
  let src = list.find((x) => x.id === settings.twainSource) || list[0];
  if (list.length > 1) {
    const many = list.some((x) => list.filter((y) => y.name === x.name).length > 1);
    const id = await menuPromise(list.map((x) => ({ label: many ? `${x.name} (${x.bits}-bit driver)` : x.name, v: x.id })));
    if (!id) return [];
    src = list.find((x) => x.id === id);
    settings.twainSource = id;
  }
  return withBusy(`Scanning with ${src.name}. Use the scanner's window…`, () => bridge.scan(`twain:${src.id}`));
}
export async function scanInto(t) {
  const imgs = await acquire();
  if (!imgs?.length) return;
  await appendImages(t, imgs.map((f) => f.path));
}
export async function imagesInto(t) {
  const imgs = await bridge.pickImages(true);
  if (!imgs.length) return;
  await appendImages(t, imgs.map((f) => f.path));
}
async function appendImages(t, paths) {
  const tmp = await bridge.tempPath('images.pdf');
  await withBusy('Adding pages…', async () => {
    const res = await bridge.call('images_to_pdf', { paths, dpi: 200 });
    await bridge.call('export', { doc: res.info.id, out: tmp, mark_saved: false, opts: {} });
    await bridge.call('close', { doc: res.info.id });
    await t.engineOp(() => bridge.call('insert_file', { doc: t.id, at: pagesOf(t), path: tmp }), 'structure');
  });
  t.viewer.goto(pagesOf(t) - paths.length);
  toast(`${paths.length} page(s) added`, 'ok');
}
export async function imagesToPdf() {
  const imgs = await bridge.pickImages(true);
  if (!imgs.length) return;
  const r = await formBox('Images → PDF', [{ name: 'size', label: 'Page size', type: 'select', value: 'a4', options: [{ value: 'a4', label: 'A4 (fit image)' }, { value: 'letter', label: 'Letter (fit image)' }, { value: 'image', label: 'Same as image' }] }, { name: 'margin', label: 'Margin (pt)', type: 'number', value: 18 }], 'Create');
  if (!r) return;
  const page_size = r.size === 'a4' ? [595.28, 841.89] : r.size === 'letter' ? [612, 792] : null;
  const res = await withBusy('Creating PDF…', () => bridge.call('images_to_pdf', { paths: imgs.map((f) => f.path), page_size, dpi: 200, margin: page_size ? r.margin : 0, name: 'Images.pdf' }));
  const t = app.addTab(res, { name: 'Images.pdf', isNew: true });
  t.setDirty(true);
}
export async function scanNew() {
  const imgs = await acquire();
  if (!imgs?.length) return;
  const res = await withBusy('Creating PDF…', () => bridge.call('images_to_pdf', { paths: imgs.map((f) => f.path), page_size: null, dpi: 200, name: `Scan ${new Date().toISOString().slice(0, 10)}.pdf` }));
  const t = app.addTab(res, { name: `Scan ${new Date().toISOString().slice(0, 10)}.pdf`, isNew: true });
  t.setDirty(true);
  if (await confirmBox('Make it searchable?', 'Run OCR now so the scanned text can be searched, selected and copied?', 'Run OCR')) await ocr(t);
}
export function createMenu(anchor) {
  menu(anchor, [
    { label: 'Blank document (A4)', icon: 'page', action: () => newBlank(595.28, 841.89) },
    { label: 'Blank document (Letter)', icon: 'page', action: () => newBlank(612, 792) },
    { label: 'From images', icon: 'image', action: () => imagesToPdf() },
    { label: 'From scanner / camera', icon: 'scanner', action: () => scanNew() },
    { label: 'From Word / Excel / PowerPoint (via Google Drive)', icon: 'convert', action: () => import('./drive.js').then((d) => d.officeToPdf()) },
    { label: 'Merge several PDFs', icon: 'merge', action: () => mergeFiles() },
  ]);
}
async function newBlank(w, hh) {
  const res = await bridge.call('new_blank', { w, h: hh, name: 'Untitled.pdf' });
  const t = app.addTab(res, { name: 'Untitled.pdf', isNew: true });
  t.setDirty(true);
}

// ------------------------------------------------------------------ settings
/** Open the Windows page where ChillPDF can be chosen as the default PDF app. */
export async function makeDefault() {
  await bridge.defaultPdfApp('open');
  toast('Windows Settings opened — next to “.pdf”, click the current app and choose ChillPDF, then “Set default”.', 'ok', 9000);
}
document.addEventListener('click', (e) => {
  if (e.target.closest?.('[data-default-app]')) makeDefault().catch(toastErr);
});

export async function settingsDialog() {
  const info = await bridge.appInfo().catch(() => ({}));
  const def = await bridge.defaultPdfApp('status');
  const oda = await bridge.odaStatus(settings.odaPath).catch(() => ({}));
  const r = await formBox(
    'Settings',
    [
      { name: 'author', label: 'Your name (used as comment author and document author)', value: settings.author },
      { name: 'defaultFont', label: 'Default font for added text', type: 'select', value: settings.defaultFont, options: ['Montserrat', 'Liberation Sans', 'Liberation Serif', 'Carlito', 'Caladea', 'Liberation Mono'] },
      { name: 'theme', label: 'Appearance', type: 'select', value: settings.theme, options: [{ value: 'system', label: 'Match system' }, { value: 'light', label: 'Light' }, { value: 'dark', label: 'Dark' }] },
      { name: 'renderQuality', label: 'Rendering sharpness', type: 'select', value: String(settings.renderQuality), options: [{ value: '0.75', label: 'Fast (saves memory)' }, { value: '1', label: 'Standard' }, { value: '1.5', label: 'Extra sharp' }] },
      { name: 'ocrLang', label: 'Default OCR language', type: 'select', value: settings.ocrLang, options: ['eng', 'fil', 'spa', 'chi_sim', 'jpn', 'msa'] },
      ...(bridge.platform === 'windows'
        ? [{ name: 'scanDriver', label: 'Scanner driver', type: 'select', value: settings.scanDriver, options: [{ value: 'wia', label: 'Windows (WIA), recommended' }, { value: 'twain', label: 'TWAIN, for older scanners (experimental)' }] }]
        : []),
      ...(bridge.platform === 'windows'
        ? [{ name: 'odaPath', label: 'DWG converter (ODA File Converter) location: leave empty to find it automatically', value: settings.odaPath || '', placeholder: oda.found ? `Found: ${oda.path}` : 'Not installed yet: open a DWG file for the steps' }]
        : []),
      ...(def.supported ? [{ type: 'html', html: def.isDefault ? '<div class="small"><b>Default PDF app:</b> ChillPDF opens your PDF files. ✓</div>' : '<div class="row" style="flex-wrap:wrap"><span class="small grow">ChillPDF is not your default PDF app.</span><button type="button" class="btn sm" data-default-app>Make ChillPDF my default PDF app</button></div>' }] : []),
      { type: 'html', html: `<div class="note small">ChillPDF ${esc(info.version || '')} · ${esc(info.platform || bridge.platform)}<br>Your files stay on this device. Google Drive is only contacted when you use a Drive feature.${info.dataDir ? `<br>App data: ${esc(info.dataDir)}` : ''}</div>` },
    ],
    'Save',
  );
  if (!r) return;
  settings.author = r.author.trim() || 'Jorge Maravilla';
  settings.defaultFont = r.defaultFont;
  settings.theme = r.theme;
  settings.renderQuality = Number(r.renderQuality);
  settings.ocrLang = r.ocrLang;
  if (r.scanDriver) settings.scanDriver = r.scanDriver;
  if (r.odaPath != null) settings.odaPath = r.odaPath.trim().replace(/^"|"$/g, '');
  applyTheme();
  for (const t of app.tabs) {
    t.quality = settings.renderQuality;
    t.viewer.invalidate();
  }
  toast('Settings saved', 'ok');
}

function menuPromise(items) {
  return new Promise((resolve) => {
    const body = h('<div class="col"></div>');
    let done = false;
    for (const it of items) {
      const b = h(`<button class="btn" style="justify-content:flex-start">${esc(it.label)}</button>`);
      b.onclick = () => {
        done = true;
        resolve(it.v);
        document.querySelector('.backdrop .x')?.click();
      };
      body.appendChild(b);
    }
    modal({ title: 'Choose', body, buttons: [] }).then(() => !done && resolve(null));
  });
}
