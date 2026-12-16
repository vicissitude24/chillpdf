// View features: read mode, presentation, reader (text reflow) view, page layouts,
// rulers & grid, measurement scale. Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, $$, h, esc, toast, menu, formBox } from './ui.js';
import { settings } from './store.js';

let app;
export function init(a) {
  app = a;
  document.addEventListener('fullscreenchange', () => {
    if (!document.fullscreenElement && document.body.classList.contains('reading') && !bridge.isTauri) exitRead();
  });
  document.addEventListener('keydown', (e) => {
    if (!document.body.classList.contains('reading')) return;
    const t = app.activeTab();
    if (!t) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      exitRead();
    }
    if (document.body.classList.contains('presenting') || t.viewer.paged) {
      if (['ArrowRight', 'ArrowDown', 'PageDown', ' '].includes(e.key)) {
        e.preventDefault();
        t.viewer.next();
      }
      if (['ArrowLeft', 'ArrowUp', 'PageUp', 'Backspace'].includes(e.key)) {
        e.preventDefault();
        t.viewer.prev();
      }
    }
  });
}

// ------------------------------------------------------------------ read mode & presentation
let readState = null;

async function fullscreen(on) {
  try {
    if (bridge.isTauri) {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      await getCurrentWindow().setFullscreen(on);
    } else if (on) await document.documentElement.requestFullscreen?.();
    else if (document.fullscreenElement) await document.exitFullscreen();
  } catch {
    /* fullscreen not permitted: the distraction-free layout still applies */
  }
}

export function readMode(t, presenting = false) {
  if (document.body.classList.contains('reading')) return exitRead();
  readState = { t, mode: t.viewer.mode, cover: t.viewer.cover, fit: t.viewer.fitMode, zoom: t.viewer.zoom, presenting, sidebar: settings.showSidebar };
  document.body.classList.add('reading');
  document.body.classList.toggle('presenting', presenting);
  document.querySelectorAll('.ctxbar').forEach((e) => e.remove());
  if (presenting) {
    t.viewer.setMode('single');
    app.setTool(t, 'hand', true);
  }
  fullscreen(true);
  const bar = h(`<div class="read-bar">
    <button class="iconbtn" data-r="prev" title="Previous (←)">${icon('chevl')}</button>
    <span class="rb-pg"></span>
    <button class="iconbtn" data-r="next" title="Next (→)">${icon('chevr')}</button>
    <span class="sb-sep"></span>
    <button class="iconbtn" data-r="out" title="Zoom out">${icon('zoomout')}</button>
    <button class="iconbtn" data-r="in" title="Zoom in">${icon('zoomin')}</button>
    ${presenting ? '' : `<button class="iconbtn" data-r="reader" title="Reader view">${icon('book')}</button>`}
    <span class="sb-sep"></span>
    <button class="btn sm" data-r="exit">${icon('close')} Exit</button></div>`);
  document.body.appendChild(bar);
  const upd = () => ($('.rb-pg', bar).textContent = `${t.viewer.cur + 1} / ${t.info.pages.length}`);
  upd();
  t.viewer.on('page', upd);
  bar.onclick = (e) => {
    const r = e.target.closest('[data-r]')?.dataset.r;
    if (r === 'prev') t.viewer.prev();
    if (r === 'next') t.viewer.next();
    if (r === 'in') t.viewer.zoomBy(1.2);
    if (r === 'out') t.viewer.zoomBy(1 / 1.2);
    if (r === 'reader') {
      exitRead();
      readerView(t);
    }
    if (r === 'exit') exitRead();
  };
  // auto-hide the bar while reading
  let timer;
  const wake = () => {
    bar.classList.add('show');
    clearTimeout(timer);
    timer = setTimeout(() => bar.classList.remove('show'), 2200);
  };
  readState.wake = wake;
  document.addEventListener('pointermove', wake);
  wake();
  if (presenting) {
    readState.click = (e) => {
      if (e.target.closest('.read-bar') || e.button !== 0) return;
      const x = e.clientX / innerWidth;
      if (x < 0.25) t.viewer.prev();
      else t.viewer.next();
    };
    t.viewer.el.addEventListener('click', readState.click);
  }
  setTimeout(() => t.viewer.applyFit(presenting ? 'page' : 'width'), 250);
  if (!presenting) toast('Read mode — press Esc to exit', '', 1800);
}

export function exitRead() {
  if (!readState) return;
  const { t, mode, cover, fit, zoom, presenting } = readState;
  document.body.classList.remove('reading', 'presenting');
  document.removeEventListener('pointermove', readState.wake);
  if (readState.click) t.viewer.el.removeEventListener('click', readState.click);
  $('.read-bar')?.remove();
  fullscreen(false);
  readState = null;
  setTimeout(() => {
    if (presenting) t.viewer.setMode(mode, cover);
    if (fit) t.viewer.applyFit(fit);
    else {
      t.viewer.layout();
      t.viewer.setZoom(zoom);
    }
  }, 250);
}

export const presentation = (t) => readMode(t, true);

// ------------------------------------------------------------------ page layout
export function setLayout(t, mode) {
  t.viewer.setMode(mode, t.viewer.cover);
  app.refreshChrome();
}
export function toggleCover(t) {
  const cover = !t.viewer.cover;
  t.viewer.setMode(t.viewer.twoUp ? t.viewer.mode : 'two-cont', cover);
  toast(cover ? 'Cover page shown on its own' : 'Cover page off');
  app.refreshChrome();
}

// ------------------------------------------------------------------ rulers & grid
const UNITS = ['in', 'cm', 'mm', 'pt'];
export function rulersMenu(t, anchor) {
  const cur = t.viewer.rulers?.unit;
  menu(anchor, [
    { label: `${!cur ? '✓ ' : ''}Off`, action: () => setRulers(t, null) },
    '-',
    { label: `${cur === 'in' ? '✓ ' : ''}Inches`, action: () => setRulers(t, 'in') },
    { label: `${cur === 'cm' ? '✓ ' : ''}Centimetres`, action: () => setRulers(t, 'cm') },
    { label: `${cur === 'mm' ? '✓ ' : ''}Millimetres`, action: () => setRulers(t, 'mm') },
    { label: `${cur === 'pt' ? '✓ ' : ''}Points`, action: () => setRulers(t, 'pt') },
  ]);
}
export function setRulers(t, unit) {
  settings.rulerUnit = unit || '';
  t.viewer.setRulers(unit);
  if (!t._rulerHook) {
    t._rulerHook = true;
    t.viewer.on('rulerunit', () => setRulers(t, UNITS[(UNITS.indexOf(t.viewer.rulers.unit) + 1) % UNITS.length]));
  }
  app.refreshChrome();
}
export function gridMenu(t, anchor) {
  const g = t.viewer.grid;
  const opts = [
    ['Off', 0],
    ['5 mm', 14.173],
    ['1 cm', 28.3465],
    ['¼ inch', 18],
    ['½ inch', 36],
    ['1 inch', 72],
  ];
  menu(
    anchor,
    opts.map(([label, v]) => ({ label: `${Math.abs(g - v) < 0.01 ? '✓ ' : ''}${label}`, action: () => (t.viewer.setGrid(v), app.refreshChrome()) })),
  );
}

// ------------------------------------------------------------------ measurement
export const MEASURE_UNITS = { in: 72, cm: 28.3465, mm: 2.83465, pt: 1 };
export const REAL_UNITS = ['mm', 'cm', 'm', 'km', 'in', 'ft', 'yd', 'mi', 'pt'];
export function measureScale() {
  // drawings carry their own scale (from the CAD file's units)
  return app?.activeTab?.()?.measureScale || settings.measureScale || { page: 1, pageUnit: 'cm', real: 1, realUnit: 'cm', precision: 2 };
}
/** Convert a length in points to the real-world unit of the scale. */
export function toReal(pts, sc = measureScale()) {
  return (pts / MEASURE_UNITS[sc.pageUnit] / sc.page) * sc.real;
}
export function measureLabel(it, sc = measureScale()) {
  const pts = it.points || [];
  const d = (a, b) => Math.hypot(b[0] - a[0], b[1] - a[1]);
  const p = sc.precision ?? 2;
  if (it.kind === 'area') {
    let a = 0;
    for (let i = 0; i < pts.length; i++) {
      const [x1, y1] = pts[i];
      const [x2, y2] = pts[(i + 1) % pts.length];
      a += x1 * y2 - x2 * y1;
    }
    const k = toReal(1, sc);
    return `${(Math.abs(a / 2) * k * k).toFixed(p)} ${sc.realUnit}²`;
  }
  let len = 0;
  for (let i = 1; i < pts.length; i++) len += d(pts[i - 1], pts[i]);
  return `${toReal(len, sc).toFixed(p)} ${sc.realUnit}`;
}
export async function scaleDialog() {
  const sc = measureScale();
  const r = await formBox(
    'Measurement scale',
    [
      { type: 'row', fields: [{ name: 'page', label: 'On the page', type: 'number', value: sc.page, attrs: 'step="any" min="0"' }, { name: 'real', label: 'equals in reality', type: 'number', value: sc.real, attrs: 'step="any" min="0"' }] },
      { name: 'pageUnit', label: 'Page unit', type: 'select', value: sc.pageUnit, options: Object.keys(MEASURE_UNITS) },
      { name: 'realUnit', label: 'Real unit', type: 'select', value: sc.realUnit, options: REAL_UNITS },
      { name: 'precision', label: 'Decimal places', type: 'select', value: String(sc.precision ?? 2), options: ['0', '1', '2', '3'] },
    ],
    'Save scale',
    { intro: 'Example for a floor plan: <b>1 cm</b> on the page equals <b>1 m</b> in reality. For actual paper size, use 1 = 1 with the same unit.' },
  );
  if (!r) return;
  if (!(r.page > 0) || !(r.real > 0)) return toast('Enter values greater than zero', 'err');
  const nsc = { page: r.page, pageUnit: r.pageUnit, real: r.real, realUnit: r.realUnit, precision: Number(r.precision) };
  const at = app.activeTab();
  if (at?.measureScale) at.measureScale = nsc;
  else settings.measureScale = nsc;
  for (const t of app.tabs) {
    // refresh labels of unsaved measurements
    if (t.measureScale && t !== at) continue;
    t.overlay.change(() => t.items.filter((i) => i.type === 'measure').forEach((i) => (i.label = measureLabel(i, t.measureScale || settings.measureScale || undefined))));
  }
  toast(`Scale: ${r.page} ${r.pageUnit} = ${r.real} ${r.realUnit}`, 'ok');
}

// ------------------------------------------------------------------ reader view (text reflow)
function paragraphs(runs) {
  // runs -> lines (break at nl) -> paragraphs (by spacing, size change, short lines)
  const lines = [];
  let cur = null;
  for (const r of runs) {
    if (!cur) cur = { text: '', x: r.x, y: r.y, h: r.h, r: r.x + r.w };
    cur.text += (cur.text ? ' ' : '') + r.t;
    cur.x = Math.min(cur.x, r.x);
    cur.y = Math.min(cur.y, r.y);
    cur.h = Math.max(cur.h, r.h);
    cur.r = Math.max(cur.r, r.x + r.w);
    if (r.nl) {
      lines.push(cur);
      cur = null;
    }
  }
  if (cur) lines.push(cur);
  if (!lines.length) return [];
  const hs = lines.map((l) => l.h).sort((a, b) => a - b);
  const med = hs[Math.floor(hs.length / 2)] || 10;
  const maxW = Math.max(...lines.map((l) => l.r - l.x));
  const out = [];
  let p = null;
  for (const [i, l] of lines.entries()) {
    const prev = lines[i - 1];
    const heading = l.h > med * 1.25;
    let brk = !p;
    if (prev && p) {
      const gap = l.y - (prev.y + prev.h);
      if (gap > prev.h * 0.75 || gap < -prev.h * 2) brk = true;
      if (Math.abs(l.h - prev.h) > prev.h * 0.22) brk = true;
      if (prev.r - prev.x < maxW * 0.7 && /[.!?:;]$/.test(prev.text)) brk = true;
      if (/^([•▪●◦\-–—*]|\d+[.)]\s)/.test(l.text)) brk = true;
    }
    if (brk) {
      p = { heading, text: l.text };
      out.push(p);
    } else if (/[A-Za-z]-$/.test(p.text)) p.text = p.text.slice(0, -1) + l.text;
    else p.text += ` ${l.text}`;
  }
  return out;
}

export async function readerView(t) {
  const host = t.viewer.el.parentElement;
  if ($('.reader', host)) return;
  const prefs = settings.reader || { size: 18, theme: 'light', font: 'serif', width: 720 };
  const panel = h(`<div class="reader theme-${prefs.theme}">
    <div class="reader-bar">
      <button class="btn sm ghost" data-a="close">${icon('chevl')} Back to page view</button>
      <span class="grow ellipsis small muted reader-title">${esc(t.name)}</span>
      <button class="iconbtn" data-a="smaller" title="Smaller text">A−</button>
      <button class="iconbtn" data-a="bigger" title="Larger text">A+</button>
      <div class="seg"><button data-t="light">Light</button><button data-t="sepia">Sepia</button><button data-t="dark">Dark</button></div>
      <div class="seg"><button data-f="serif">Serif</button><button data-f="sans">Sans</button></div>
      <button class="iconbtn" data-a="speak" title="Read aloud">${icon('speak')}</button>
    </div>
    <div class="reader-scroll"><article class="reader-article"></article></div></div>`);
  host.appendChild(panel);
  const art = $('.reader-article', panel);
  const apply = () => {
    panel.className = `reader theme-${prefs.theme}`;
    art.style.fontSize = `${prefs.size}px`;
    art.style.maxWidth = `${prefs.width}px`;
    art.style.fontFamily = prefs.font === 'serif' ? "Georgia, 'Liberation Serif', 'Times New Roman', serif" : 'Montserrat, system-ui, sans-serif';
    $$('[data-t]', panel).forEach((b) => b.classList.toggle('on', b.dataset.t === prefs.theme));
    $$('[data-f]', panel).forEach((b) => b.classList.toggle('on', b.dataset.f === prefs.font));
    settings.reader = prefs;
  };
  apply();
  const n = t.info.pages.length;
  const scroller = $('.reader-scroll', panel);
  let loaded = 0;
  let loading = false;
  let closed = false;
  let emptyRun = null; // consecutive pages without text are grouped into one note
  const sentinel = h('<div class="reader-more small muted">Loading…</div>');
  art.appendChild(sentinel);
  const pageParas = async (i) => {
    const runs = await bridge.call('runs', { doc: t.id, page: i }).catch(() => []);
    let paras = paragraphs(runs);
    if (!paras.length) {
      // fallback: plain text extraction
      const txt = await bridge.call('page_text', { doc: t.id, page: i }).catch(() => '');
      paras = txt
        .split(/\r?\n\s*\r?\n|\r\n|\n/)
        .map((x) => x.replace(/\s+/g, ' ').trim())
        .filter((x) => x.replace(/\W/g, '').length > 1)
        .map((x) => ({ heading: false, text: x }));
    }
    return paras;
  };
  const addPage = (i, paras) => {
    if (!paras.length) {
      if (emptyRun && emptyRun.last === i - 1) {
        emptyRun.last = i;
        emptyRun.label.textContent = `Pages ${emptyRun.first + 1}–${i + 1}`;
        return;
      }
      const sec = h(`<section data-page="${i}"><div class="reader-page"><span>Page ${i + 1}</span></div><p class="reader-empty">No readable text — this page is an image or drawing. Use <b>Convert → OCR</b> if it contains printed text.</p></section>`);
      emptyRun = { first: i, last: i, label: sec.querySelector('.reader-page span') };
      art.insertBefore(sec, sentinel);
      return;
    }
    emptyRun = null;
    const sec = h(`<section data-page="${i}"><div class="reader-page">Page ${i + 1}</div></section>`);
    for (const p of paras) {
      const el = document.createElement(p.heading ? 'h3' : 'p');
      el.textContent = p.text;
      sec.appendChild(el);
    }
    art.insertBefore(sec, sentinel);
  };
  // Keep loading until the column is filled past the visible area (or the document ends).
  const pump = async (minPage = 0) => {
    if (loading) return;
    loading = true;
    try {
      while (!closed && loaded < n) {
        const needMore = loaded <= minPage || sentinel.getBoundingClientRect().top < scroller.getBoundingClientRect().bottom + 1200;
        if (!needMore) break;
        const i = loaded++;
        addPage(i, await pageParas(i));
        sentinel.textContent = `Loading… (${loaded} of ${n} pages)`;
      }
    } finally {
      loading = false;
    }
    if (loaded >= n) sentinel.textContent = art.querySelector('section p:not(.reader-empty)') ? '— End of document —' : 'This document has no readable text. Scanned pages need OCR (Convert → OCR) first.';
  };
  await pump(t.viewer.cur + 1);
  const start = art.querySelector(`section[data-page="${t.viewer.cur}"]`);
  if (start && t.viewer.cur > 0) start.scrollIntoView();
  scroller.addEventListener('scroll', () => pump());
  new ResizeObserver(() => pump()).observe(scroller);
  panel.onclick = (e) => {
    const a = e.target.closest('[data-a]')?.dataset.a;
    const th = e.target.closest('[data-t]')?.dataset.t;
    const f = e.target.closest('[data-f]')?.dataset.f;
    if (th) prefs.theme = th;
    if (f) prefs.font = f;
    if (a === 'smaller') prefs.size = Math.max(12, prefs.size - 1);
    if (a === 'bigger') prefs.size = Math.min(32, prefs.size + 1);
    if (a === 'speak') {
      // read from the first section in view
      const secs = [...art.querySelectorAll('section')];
      const top = scroller.getBoundingClientRect().top;
      const s0 = secs.find((s) => s.getBoundingClientRect().bottom > top + 40) || secs[0];
      bridge.speak([...(s0?.querySelectorAll('p,h3') || [])].map((x) => x.textContent).join('\n'));
    }
    if (a === 'close') {
      closed = true;
      bridge.stopSpeaking();
      const secs = [...art.querySelectorAll('section')];
      const top = scroller.getBoundingClientRect().top;
      const s0 = secs.find((s) => s.getBoundingClientRect().bottom > top + 40);
      panel.remove();
      if (s0) t.viewer.goto(+s0.dataset.page);
      return;
    }
    apply();
  };
}
