// Overlay layer: comments/markup/shapes/ink/stamps/fill&sign items drawn as SVG in
// page space (points). Items become real PDF annotations or page content on save.
// Author: Jorge Maravilla
import { h, esc, uid, modal, toast } from './ui.js';
import { icon } from './icons.js';
import { settings } from './store.js';
import { measureLabel } from './view.js';

const SVGNS = 'http://www.w3.org/2000/svg';
export const COLORS = ['#ffeb3b', '#ff9800', '#f44336', '#e91e63', '#9c27b0', '#3f51b5', '#2196f3', '#00bcd4', '#4caf50', '#8bc34a', '#000000', '#607d8b', '#ffffff'];
export const TOOL_DEFAULTS = {
  highlight: { color: '#ffeb3b', opacity: 0.5 },
  underline: { color: '#e53935', opacity: 1 },
  strikeout: { color: '#e53935', opacity: 1 },
  squiggly: { color: '#43a047', opacity: 1 },
  pen: { color: '#1e40af', width: 2, opacity: 1 },
  marker: { color: '#facc15', width: 12, opacity: 0.4 },
  rect: { color: '#e53935', width: 2, opacity: 1, fill: '' },
  ellipse: { color: '#1e88e5', width: 2, opacity: 1, fill: '' },
  line: { color: '#e53935', width: 2, opacity: 1 },
  arrow: { color: '#e53935', width: 2, opacity: 1 },
  freetext: { color: '#111111', size: 12, fill: '#fffde7', border: '#f9a825' },
  note: { color: '#ffd54f' },
  text: { color: '#000000', size: 11, family: 'Montserrat' },
  date: { color: '#000000', size: 11, family: 'Montserrat' },
  symbol: { color: '#111111' },
  whiteout: { fill: '#ffffff' },
  redact: {},
  'measure-distance': { color: '#e11d48', width: 1.2 },
  'measure-perimeter': { color: '#7c3aed', width: 1.2 },
  'measure-area': { color: '#0284c7', width: 1.2 },
  'redact-text': {},
};
const MARKUP = new Set(['highlight', 'underline', 'strikeout', 'squiggly', 'redact-text']);
const DRAG_SHAPES = new Set(['rect', 'ellipse', 'line', 'arrow', 'whiteout', 'redact', 'measure-distance', 'link', 'field-text', 'field-checkbox', 'field-radio', 'field-dropdown', 'field-listbox', 'field-button', 'field-signature']);
const FIELD_SIZE = { text: [180, 22], checkbox: [16, 16], radio: [16, 16], dropdown: [160, 22], listbox: [160, 70], button: [110, 26], signature: [200, 50] };
export const FIELD_LABEL = { text: 'Text', checkbox: 'Checkbox', radio: 'Option', dropdown: 'Dropdown', listbox: 'List', button: 'Button', signature: 'Signature' };
const POLY_TOOLS = new Set(['measure-perimeter', 'measure-area']);
const CSS_FONT = (fam) => {
  const f = (fam || '').toLowerCase();
  if (f.includes('times') || f.includes('serif') && !f.includes('sans')) return "'Times New Roman', 'Liberation Serif', serif";
  if (f.includes('courier') || f.includes('mono')) return "'Courier New', 'Liberation Mono', monospace";
  if (f.includes('montserrat')) return "'Montserrat', sans-serif";
  return `'${fam}', Arial, Helvetica, sans-serif`;
};

function el(tag, attrs = {}, parent) {
  const e = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs)) if (v != null) e.setAttribute(k, v);
  parent?.appendChild(e);
  return e;
}

function smoothPath(pts) {
  if (!pts.length) return '';
  if (pts.length < 3) return `M${pts[0][0]} ${pts[0][1]} ` + pts.map((p) => `L${p[0]} ${p[1]}`).join(' ') + (pts.length === 1 ? ` l0.01 0` : '');
  let d = `M${pts[0][0]} ${pts[0][1]}`;
  for (let i = 1; i < pts.length - 1; i++) {
    const mx = (pts[i][0] + pts[i + 1][0]) / 2;
    const my = (pts[i][1] + pts[i + 1][1]) / 2;
    d += ` Q${pts[i][0]} ${pts[i][1]} ${mx} ${my}`;
  }
  const l = pts[pts.length - 1];
  return d + ` L${l[0]} ${l[1]}`;
}

/** Bounding rect of any item (points). */
export function bbox(it) {
  if (it.rect) return it.rect;
  if (it.quads?.length) {
    const xs = it.quads.flatMap((q) => [q.x, q.x + q.w]);
    const ys = it.quads.flatMap((q) => [q.y, q.y + q.h]);
    return { x: Math.min(...xs), y: Math.min(...ys), w: Math.max(...xs) - Math.min(...xs), h: Math.max(...ys) - Math.min(...ys) };
  }
  const pts = it.paths ? it.paths.flat() : it.points || [];
  if (!pts.length) return { x: 0, y: 0, w: 0, h: 0 };
  const xs = pts.map((p) => p[0]);
  const ys = pts.map((p) => p[1]);
  const pad = (it.width || 2) / 2;
  return { x: Math.min(...xs) - pad, y: Math.min(...ys) - pad, w: Math.max(...xs) - Math.min(...xs) + 2 * pad, h: Math.max(...ys) - Math.min(...ys) + 2 * pad };
}

/** Wrap text into lines for a given width using canvas metrics. */
const mctx = document.createElement('canvas').getContext('2d');
export function wrapLines(text, size, family, maxW, bold) {
  mctx.font = `${bold ? '700 ' : ''}${size}px ${CSS_FONT(family)}`;
  const out = [];
  for (const para of String(text).split('\n')) {
    let cur = '';
    for (const w of para.split(' ')) {
      const t = cur ? `${cur} ${w}` : w;
      if (!cur || mctx.measureText(t).width <= maxW) cur = t;
      else {
        out.push(cur);
        cur = w;
      }
    }
    out.push(cur);
  }
  return out;
}
export function measureText(text, size, family, bold) {
  mctx.font = `${bold ? '700 ' : ''}${size}px ${CSS_FONT(family)}`;
  return Math.max(...String(text).split('\n').map((l) => mctx.measureText(l).width), 4);
}

export class Overlay {
  constructor(tab, viewer, app) {
    this.tab = tab;
    this.viewer = viewer;
    this.app = app;
    this.sel = null;
    this.ctx = null;
    viewer.on('pagevisible', (p) => this.ensureSvg(p));
    viewer.on('rebuilt', () => this.renderAll());
    viewer.on('zoom', () => this.positionCtx());
    viewer.el.addEventListener('scroll', () => this.positionCtx(), { passive: true });
    this.installPointer();
    document.addEventListener('selectionchange', () => this.onNativeSelection());
  }

  get items() {
    return this.tab.items;
  }
  set items(v) {
    this.tab.items = v;
  }
  get tool() {
    return this.tab.tool;
  }

  // ---------------------------------------------------------------- history
  snapshot() {
    return JSON.stringify(this.items);
  }
  change(fn, label) {
    const before = this.snapshot();
    fn();
    const after = this.snapshot();
    if (before !== after) {
      this.tab.pushHistory({ type: 'overlay', before, after, label });
      this.tab.setDirty(true);
    }
    this.renderAll();
  }
  restore(json) {
    this.items = JSON.parse(json);
    this.deselect();
    this.renderAll();
  }

  // ---------------------------------------------------------------- rendering
  ensureSvg(p) {
    let svg = p.layers.querySelector('svg.overlay');
    if (!svg) {
      svg = el('svg', { class: 'overlay', viewBox: `0 0 ${p.w} ${p.h}`, preserveAspectRatio: 'none' });
      svg.style.width = `${p.w}px`;
      svg.style.height = `${p.h}px`;
      p.layers.appendChild(svg);
      this.renderPage(p.i);
    }
    svg.classList.toggle('drawing', this.isDrawingTool());
    return svg;
  }

  isDrawingTool() {
    const t = this.tool;
    return !!t && !['hand', 'select', 'edit', 'fill', 'textselect'].includes(t);
  }

  renderAll() {
    for (const p of this.viewer.pages) if (p.layers.querySelector('svg.overlay')) this.renderPage(p.i);
    this.app.onItemsChanged?.(this.tab);
  }

  renderPage(i) {
    const p = this.viewer.pages[i];
    if (!p) return;
    const svg = p.layers.querySelector('svg.overlay');
    if (!svg) return;
    svg.innerHTML = '';
    svg.classList.toggle('drawing', this.isDrawingTool());
    for (const it of this.items) if (it.page === i && !it._editing) this.drawItem(svg, it);
    if (this.sel && this.sel.page === i) this.drawSelection(svg, this.sel);
  }

  drawItem(svg, it, preview = false) {
    const g = el('g', { class: preview ? '' : 'it', 'data-id': it.id }, svg);
    const op = it.opacity ?? 1;
    const c = it.color || '#000';
    switch (it.type) {
      case 'highlight':
        for (const q of it.quads) el('rect', { x: q.x, y: q.y, width: q.w, height: q.h, fill: c, 'fill-opacity': op, style: 'mix-blend-mode:multiply' }, g);
        break;
      case 'underline':
      case 'strikeout':
        for (const q of it.quads) {
          const y = q.y + q.h * (it.type === 'underline' ? 0.92 : 0.55);
          el('rect', { x: q.x, y: q.y, width: q.w, height: q.h, fill: 'transparent' }, g);
          el('line', { x1: q.x, y1: y, x2: q.x + q.w, y2: y, stroke: c, 'stroke-width': Math.max(0.6, q.h / 14), 'stroke-opacity': op }, g);
        }
        break;
      case 'squiggly':
        for (const q of it.quads) {
          el('rect', { x: q.x, y: q.y, width: q.w, height: q.h, fill: 'transparent' }, g);
          const amp = q.h * 0.06;
          const step = Math.max(1.5, q.h * 0.18);
          const base = q.y + q.h * 0.93;
          let d = `M${q.x} ${base}`;
          let up = true;
          for (let x = q.x; x < q.x + q.w; ) {
            x = Math.min(x + step, q.x + q.w);
            d += ` L${x} ${up ? base - amp : base + amp}`;
            up = !up;
          }
          el('path', { d, fill: 'none', stroke: c, 'stroke-width': Math.max(0.6, q.h / 14), 'stroke-opacity': op }, g);
        }
        break;
      case 'redact':
        if (it.quads?.length) for (const q of it.quads) el('rect', { x: q.x, y: q.y, width: q.w, height: q.h, fill: 'rgba(220,38,38,.18)', stroke: '#dc2626', 'stroke-width': 0.8, 'stroke-dasharray': '3 2' }, g);
        else el('rect', { x: it.rect.x, y: it.rect.y, width: it.rect.w, height: it.rect.h, fill: 'rgba(220,38,38,.18)', stroke: '#dc2626', 'stroke-width': 1, 'stroke-dasharray': '4 2' }, g);
        break;
      case 'ink':
        for (const path of it.paths) {
          el('path', { d: smoothPath(path), fill: 'none', stroke: 'transparent', 'stroke-width': Math.max(10, it.width * 3), 'stroke-linecap': 'round' }, g);
          el('path', { d: smoothPath(path), fill: 'none', stroke: c, 'stroke-width': it.width, 'stroke-opacity': op, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }, g);
        }
        break;
      case 'rect':
      case 'shape': {
        const r = it.rect;
        const w = it.width ?? 2;
        el('rect', { x: r.x + w / 2, y: r.y + w / 2, width: Math.max(0, r.w - w), height: Math.max(0, r.h - w), fill: it.fill || 'transparent', stroke: c, 'stroke-width': w, opacity: op }, g);
        break;
      }
      case 'ellipse': {
        const r = it.rect;
        const w = it.width ?? 2;
        el('ellipse', { cx: r.x + r.w / 2, cy: r.y + r.h / 2, rx: Math.max(0, r.w / 2 - w / 2), ry: Math.max(0, r.h / 2 - w / 2), fill: it.fill || 'transparent', stroke: c, 'stroke-width': w, opacity: op }, g);
        break;
      }
      case 'line':
      case 'arrow': {
        const [a, b] = it.points;
        el('line', { x1: a[0], y1: a[1], x2: b[0], y2: b[1], stroke: 'transparent', 'stroke-width': 12 }, g);
        el('line', { x1: a[0], y1: a[1], x2: b[0], y2: b[1], stroke: c, 'stroke-width': it.width, 'stroke-linecap': 'round', opacity: op }, g);
        if (it.type === 'arrow') {
          const ang = Math.atan2(b[1] - a[1], b[0] - a[0]);
          const len = Math.max(8, it.width * 4);
          const p1 = [b[0] - len * Math.cos(ang - 0.45), b[1] - len * Math.sin(ang - 0.45)];
          const p2 = [b[0] - len * Math.cos(ang + 0.45), b[1] - len * Math.sin(ang + 0.45)];
          el('path', { d: `M${p1[0]} ${p1[1]} L${b[0]} ${b[1]} L${p2[0]} ${p2[1]}`, fill: 'none', stroke: c, 'stroke-width': it.width, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', opacity: op }, g);
        }
        break;
      }
      case 'measure': {
        const pts = it.points || [];
        if (pts.length < 2) break;
        const w = it.width || 1.2;
        const area = it.kind === 'area';
        const d = pts.map((q, k) => `${k ? 'L' : 'M'}${q[0]} ${q[1]}`).join(' ') + (area ? ' Z' : '');
        el('path', { d, fill: area ? c : 'none', 'fill-opacity': area ? 0.06 : 0, stroke: 'transparent', 'stroke-width': 10 }, g);
        el('path', { d, fill: area ? c : 'none', 'fill-opacity': area ? 0.12 : 0, stroke: c, 'stroke-width': w, 'stroke-linejoin': 'round', 'stroke-linecap': 'round' }, g);
        if (it.kind === 'distance') {
          const [a, b] = pts;
          const ang = Math.atan2(b[1] - a[1], b[0] - a[0]) + Math.PI / 2;
          for (const q of [a, b]) el('line', { x1: q[0] - 5 * Math.cos(ang), y1: q[1] - 5 * Math.sin(ang), x2: q[0] + 5 * Math.cos(ang), y2: q[1] + 5 * Math.sin(ang), stroke: c, 'stroke-width': w }, g);
        } else for (const q of pts) el('circle', { cx: q[0], cy: q[1], r: 1.6, fill: c }, g);
        const lbl = it.label || measureLabel(it);
        let lx;
        let ly;
        if (area) {
          lx = pts.reduce((s, q) => s + q[0], 0) / pts.length;
          ly = pts.reduce((s, q) => s + q[1], 0) / pts.length;
        } else {
          const k = Math.floor((pts.length - 1) / 2);
          lx = (pts[k][0] + pts[k + 1][0]) / 2;
          ly = (pts[k][1] + pts[k + 1][1]) / 2 - 8;
        }
        const fs = 8;
        const tw = measureText(lbl, fs, 'Helvetica', true) + 8;
        el('rect', { x: lx - tw / 2, y: ly - fs * 0.85, width: tw, height: fs * 1.55, rx: 2.5, fill: '#ffffff', stroke: c, 'stroke-width': 0.8 }, g);
        const tx = el('text', { x: lx, y: ly + fs * 0.32, fill: c, 'font-family': 'Helvetica, Arial, sans-serif', 'font-weight': 700, 'font-size': fs, 'text-anchor': 'middle' }, g);
        tx.textContent = lbl;
        break;
      }
      case 'freetext':
      case 'text':
      case 'date': {
        const r = it.rect;
        if (it.type === 'freetext') el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, fill: it.fill || 'transparent', stroke: it.border || 'none', 'stroke-width': 1 }, g);
        else el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, fill: 'transparent' }, g);
        const fo = el('foreignObject', { x: r.x, y: r.y, width: Math.max(r.w, 4), height: Math.max(r.h, 4) }, g);
        const div = document.createElement('div');
        const fam = it.type === 'freetext' ? 'Helvetica' : it.family || 'Montserrat';
        div.style.cssText = `font-size:${it.size || 12}px;line-height:${it.type === 'freetext' ? 1.2 : 1.25};color:${c};font-family:${CSS_FONT(fam)};font-weight:${it.bold ? 700 : 400};font-style:${it.italic ? 'italic' : 'normal'};white-space:${it.type === 'freetext' ? 'pre-wrap' : 'pre'};padding:${it.type === 'freetext' ? '2px' : '0'};overflow-wrap:anywhere;pointer-events:none`;
        div.textContent = it.text || '';
        fo.appendChild(div);
        break;
      }
      case 'note': {
        const r = it.rect;
        const s = r.w / 20;
        const gg = el('g', { transform: `translate(${r.x} ${r.y}) scale(${s})` }, g);
        el('path', { d: 'M1 2 L19 2 L19 16 L9 16 L5 19.5 L6 16 L1 16 Z', fill: c, stroke: '#333', 'stroke-width': 0.8 }, gg);
        el('path', { d: 'M4 6 H16 M4 9.5 H16 M4 13 H12', stroke: '#fff', 'stroke-width': 1.2 }, gg);
        break;
      }
      case 'stamp': {
        const r = it.rect;
        const lw = Math.max(1, r.h * 0.06);
        el('rect', { x: r.x + lw / 2, y: r.y + lw / 2, width: r.w - lw, height: r.h - lw, rx: r.h * 0.18, fill: 'transparent', stroke: c, 'stroke-width': lw, opacity: op }, g);
        const main = it.sub ? r.h * 0.42 : r.h * 0.55;
        const t = el('text', { x: r.x + r.w / 2, y: it.sub ? r.y + r.h * 0.55 : r.y + r.h / 2 + main * 0.36, fill: c, 'font-family': 'Helvetica, Arial, sans-serif', 'font-weight': 700, 'font-size': main, 'text-anchor': 'middle', textLength: Math.min(r.w - 4 * lw, measureText(it.label, main, 'Helvetica', true)), lengthAdjust: 'spacingAndGlyphs', opacity: op }, g);
        t.textContent = it.label;
        if (it.sub) {
          const st = el('text', { x: r.x + r.w / 2, y: r.y + r.h * 0.84, fill: c, 'font-family': 'Helvetica, Arial, sans-serif', 'font-weight': 700, 'font-size': r.h * 0.2, 'text-anchor': 'middle', opacity: op }, g);
          st.textContent = it.sub;
        }
        break;
      }
      case 'image':
      case 'signature':
      case 'initials': {
        const r = it.rect;
        el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, fill: 'transparent' }, g);
        el('image', { x: r.x, y: r.y, width: r.w, height: r.h, href: it.image, preserveAspectRatio: 'none' }, g);
        break;
      }
      case 'field': {
        const r = it.rect;
        const round = it.kind === 'radio';
        el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, rx: round ? Math.min(r.w, r.h) / 2 : 1.5, fill: 'rgba(37,99,235,.12)', stroke: '#2563eb', 'stroke-width': 0.9, 'stroke-dasharray': it.kind === 'signature' ? '4 2' : null }, g);
        if (it.kind === 'checkbox' || it.kind === 'radio') {
          if (it.checked) {
            if (round) el('circle', { cx: r.x + r.w / 2, cy: r.y + r.h / 2, r: Math.min(r.w, r.h) * 0.25, fill: '#1d4ed8' }, g);
            else el('path', { d: `M${r.x + r.w * 0.2} ${r.y + r.h * 0.5} L${r.x + r.w * 0.42} ${r.y + r.h * 0.74} L${r.x + r.w * 0.8} ${r.y + r.h * 0.24}`, fill: 'none', stroke: '#1d4ed8', 'stroke-width': Math.max(1, r.w / 9) }, g);
          }
          const t = el('text', { x: r.x + r.w + 3, y: r.y + r.h * 0.72, fill: '#1d4ed8', 'font-family': 'Helvetica, Arial, sans-serif', 'font-size': 7 }, g);
          t.textContent = it.kind === 'radio' ? `${it.name} · ${it.export || ''}` : it.name;
        } else if (it.kind === 'button') {
          const fs = Math.min(10, Math.max(6, r.h * 0.45));
          const t = el('text', { x: r.x + r.w / 2, y: r.y + r.h / 2 + fs * 0.35, fill: '#1d4ed8', 'text-anchor': 'middle', 'font-family': 'Helvetica, Arial, sans-serif', 'font-size': fs, 'font-weight': 700 }, g);
          t.textContent = it.caption || 'Button';
        } else {
          const fs = Math.min(9, Math.max(6, r.h * 0.5));
          const t = el('text', { x: r.x + 4, y: r.y + Math.min(r.h / 2 + fs * 0.35, fs + 3), fill: '#1d4ed8', 'font-family': 'Helvetica, Arial, sans-serif', 'font-size': fs, 'font-weight': 700 }, g);
          const calc = it.kind === 'text' && it.calc && it.calc !== 'none';
          t.textContent = `${it.name}${it.required ? ' *' : ''}${it.kind === 'dropdown' ? '  ▾' : it.kind === 'listbox' ? '  ☰' : it.kind === 'signature' ? '  ✍' : calc ? '  Σ' : ''}`;
        }
        break;
      }
      case 'link': {
        const r = it.rect;
        const quiet = this.tool === 'hand';
        el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, rx: 1.5, fill: quiet ? 'rgba(37,99,235,.04)' : 'rgba(37,99,235,.10)', stroke: '#2563eb', 'stroke-width': quiet ? 0.4 : 0.8, 'stroke-dasharray': '3 2' }, g);
        g.appendChild(Object.assign(document.createElementNS(SVGNS, 'title'), { textContent: it.url || `Go to page ${(it.target ?? 0) + 1}` }));
        break;
      }
      case 'whiteout':
        el('rect', { x: it.rect.x, y: it.rect.y, width: it.rect.w, height: it.rect.h, fill: it.fill || '#fff', stroke: preview ? '#94a3b8' : 'none', 'stroke-dasharray': '3 2' }, g);
        break;
      case 'symbol': {
        const r = it.rect;
        const w = Math.max(0.8, Math.min(r.w, r.h) / 8);
        el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, fill: 'transparent' }, g);
        const st = { fill: 'none', stroke: c, 'stroke-width': w, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' };
        if (it.symbol === 'check') el('path', { d: `M${r.x + r.w * 0.12} ${r.y + r.h * 0.55} L${r.x + r.w * 0.4} ${r.y + r.h * 0.85} L${r.x + r.w * 0.9} ${r.y + r.h * 0.15}`, ...st }, g);
        else if (it.symbol === 'cross') el('path', { d: `M${r.x + r.w * 0.15} ${r.y + r.h * 0.15} L${r.x + r.w * 0.85} ${r.y + r.h * 0.85} M${r.x + r.w * 0.85} ${r.y + r.h * 0.15} L${r.x + r.w * 0.15} ${r.y + r.h * 0.85}`, ...st }, g);
        else if (it.symbol === 'dot') el('circle', { cx: r.x + r.w / 2, cy: r.y + r.h / 2, r: Math.min(r.w, r.h) * 0.25, fill: c }, g);
        else if (it.symbol === 'circle') el('ellipse', { cx: r.x + r.w / 2, cy: r.y + r.h / 2, rx: r.w * 0.45, ry: r.h * 0.45, ...st }, g);
        else el('line', { x1: r.x, y1: r.y + r.h / 2, x2: r.x + r.w, y2: r.y + r.h / 2, ...st }, g);
        break;
      }
    }
    if (it.contents && MARKUP.has(it.type)) {
      const b = bbox(it);
      el('circle', { cx: b.x + b.w + 3, cy: b.y - 1, r: 3, fill: '#f59e0b', stroke: '#fff', 'stroke-width': 0.8 }, g);
    }
    return g;
  }

  drawSelection(svg, it) {
    const b = bbox(it);
    const z = this.viewer.zoom;
    const g = el('g', { class: 'sel' }, svg);
    el('rect', { x: b.x - 2 / z, y: b.y - 2 / z, width: b.w + 4 / z, height: b.h + 4 / z, fill: 'none', stroke: '#2563eb', 'stroke-width': 1.5 / z, 'stroke-dasharray': `${4 / z} ${3 / z}`, 'pointer-events': 'none' }, g);
    if (this.resizable(it)) {
      const r = 6 / z;
      for (const [hx, hy, name] of [
        [b.x, b.y, 'nw'],
        [b.x + b.w, b.y, 'ne'],
        [b.x, b.y + b.h, 'sw'],
        [b.x + b.w, b.y + b.h, 'se'],
      ])
        el('circle', { cx: hx, cy: hy, r, fill: '#fff', stroke: '#2563eb', 'stroke-width': 2 / z, class: 'it hd', 'data-handle': name, style: 'cursor:nwse-resize' }, g);
    }
    if (it.type === 'line' || it.type === 'arrow' || it.type === 'measure') {
      const r = 6 / z;
      it.points.forEach((pt, k) => el('circle', { cx: pt[0], cy: pt[1], r, fill: '#fff', stroke: '#2563eb', 'stroke-width': 2 / z, class: 'it hd', 'data-handle': `p${k}`, style: 'cursor:move' }, g));
    }
  }

  resizable(it) {
    return !!it.rect || it.type === 'ink';
  }

  // ---------------------------------------------------------------- selection & context bar
  select(it) {
    this.sel = it;
    this.renderAll();
    this.showCtx();
    this.app.onSelect?.(this.tab, it);
  }
  deselect() {
    if (!this.sel && !this.ctx) return;
    this.sel = null;
    this.ctx?.remove();
    this.ctx = null;
    this.renderAll();
    this.app.onSelect?.(this.tab, null);
  }

  showCtx() {
    this.ctx?.remove();
    const it = this.sel;
    if (!it) return;
    const bar = h('<div class="ctxbar"></div>');
    const add = (ic, title, fn) => {
      const b = h(`<button class="iconbtn" title="${esc(title)}">${icon(ic)}</button>`);
      b.onclick = (e) => {
        e.stopPropagation();
        fn(b);
      };
      bar.appendChild(b);
      return b;
    };
    if (!['image', 'signature', 'initials', 'whiteout', 'redact', 'field', 'link'].includes(it.type)) {
      const sw = h(`<button class="iconbtn" title="Colour"><span class="swatch" style="width:18px;height:18px;background:${esc(it.color || '#000')}"></span></button>`);
      sw.onclick = (e) => {
        e.stopPropagation();
        this.colorPopover(sw, it);
      };
      bar.appendChild(sw);
    }
    if (['freetext', 'text', 'date'].includes(it.type)) add('edit', 'Edit text', () => this.editText(it));
    if (it.type === 'field') add('settings', 'Field properties', () => this.app.fieldProps?.(this.tab, it));
    if (it.type === 'link') {
      add('edit', 'Edit link', () => this.app.linkProps?.(this.tab, it));
      add('share', 'Open link', () => this.app.followLink?.(this.tab, it));
    }
    if (it.type === 'note' || MARKUP.has(it.type) || ['rect', 'ellipse', 'ink', 'line', 'arrow', 'stamp'].includes(it.type)) add('comment', 'Comment', () => this.editComment(it));
    if (['ink', 'rect', 'ellipse', 'line', 'arrow', 'freetext', 'text', 'date', 'highlight'].includes(it.type)) add('settings', 'Style', (b) => this.stylePopover(b, it));
    add('copy', 'Duplicate', () => this.duplicate(it));
    add('trash', 'Delete', () => this.remove(it));
    document.body.appendChild(bar);
    this.ctx = bar;
    this.positionCtx();
  }

  positionCtx() {
    if (!this.ctx || !this.sel) return;
    const p = this.viewer.pages[this.sel.page];
    if (!p) return;
    const b = bbox(this.sel);
    const pr = p.el.getBoundingClientRect();
    const z = this.viewer.zoom;
    const bw = this.ctx.offsetWidth;
    let x = pr.left + (b.x + b.w / 2) * z - bw / 2;
    let y = pr.top + b.y * z - this.ctx.offsetHeight - 12;
    if (y < 60) y = pr.top + (b.y + b.h) * z + 12;
    x = Math.max(8, Math.min(innerWidth - bw - 8, x));
    this.ctx.style.left = `${x}px`;
    this.ctx.style.top = `${y}px`;
  }

  colorPopover(anchor, it) {
    const pop = h('<div class="ctxbar" style="flex-wrap:wrap;width:196px;gap:6px;padding:8px"></div>');
    for (const c of COLORS) {
      const s = h(`<span class="swatch ${c === it.color ? 'on' : ''}" style="background:${c}"></span>`);
      s.onclick = () => {
        this.change(() => (it.color = c));
        pop.remove();
        this.showCtx();
      };
      pop.appendChild(s);
    }
    const custom = h(`<input type="color" value="${it.color && it.color.length === 7 ? it.color : '#000000'}">`);
    custom.oninput = () => this.change(() => (it.color = custom.value));
    pop.appendChild(custom);
    if (it.type === 'rect' || it.type === 'ellipse' || it.type === 'freetext') {
      const fl = h(`<label class="tiny row" style="width:100%">Fill <input type="color" value="${it.fill || '#ffffff'}"> <button class="btn sm ghost">None</button></label>`);
      fl.querySelector('input').oninput = (e) => this.change(() => (it.fill = e.target.value));
      fl.querySelector('button').onclick = () => this.change(() => (it.fill = ''));
      pop.appendChild(fl);
    }
    this.popAt(anchor, pop);
  }

  stylePopover(anchor, it) {
    const pop = h('<div class="ctxbar col" style="width:220px;padding:10px;gap:10px;align-items:stretch"></div>');
    const slider = (label, key, min, max, step, val) => {
      const r = h(`<label class="field"><span>${label}: <b>${val}</b></span><input type="range" min="${min}" max="${max}" step="${step}" value="${val}"></label>`);
      const inp = r.querySelector('input');
      inp.oninput = () => {
        r.querySelector('b').textContent = inp.value;
        it[key] = Number(inp.value);
        this.renderAll();
      };
      inp.onchange = () => this.change(() => (it[key] = Number(inp.value)));
      pop.appendChild(r);
    };
    if (it.width != null) slider('Thickness', 'width', 0.5, 24, 0.5, it.width);
    if (it.size != null) slider('Font size', 'size', 6, 72, 1, it.size);
    slider('Opacity', 'opacity', 0.1, 1, 0.05, it.opacity ?? 1);
    if (it.type === 'text' || it.type === 'date') {
      const sel = h(`<label class="field"><span>Font</span><select>${['Montserrat', 'Liberation Sans', 'Liberation Serif', 'Liberation Mono', 'Carlito', 'Caladea'].map((f) => `<option ${f === it.family ? 'selected' : ''}>${f}</option>`).join('')}</select></label>`);
      sel.querySelector('select').onchange = (e) => this.change(() => (it.family = e.target.value));
      pop.appendChild(sel);
      const bi = h(`<div class="row"><label class="check"><input type="checkbox" ${it.bold ? 'checked' : ''}> Bold</label><label class="check"><input type="checkbox" ${it.italic ? 'checked' : ''}> Italic</label></div>`);
      const [b1, b2] = bi.querySelectorAll('input');
      b1.onchange = () => this.change(() => (it.bold = b1.checked));
      b2.onchange = () => this.change(() => (it.italic = b2.checked));
      pop.appendChild(bi);
    }
    this.popAt(anchor, pop);
  }

  popAt(anchor, pop) {
    document.querySelectorAll('.ctxbar.pop').forEach((e) => e.remove());
    pop.classList.add('pop');
    document.body.appendChild(pop);
    const r = anchor.getBoundingClientRect();
    pop.style.left = `${Math.max(8, Math.min(innerWidth - pop.offsetWidth - 8, r.left))}px`;
    pop.style.top = `${r.bottom + 6}px`;
    setTimeout(() => {
      const off = (e) => {
        if (!pop.contains(e.target)) {
          pop.remove();
          document.removeEventListener('pointerdown', off, true);
        }
      };
      document.addEventListener('pointerdown', off, true);
    });
  }

  async editComment(it) {
    const body = h(`<div class="col"><textarea rows="5" placeholder="Write a comment…">${esc(it.contents || '')}</textarea><div class="tiny muted">Author: ${esc(it.author || settings.author)}</div></div>`);
    const r = await modal({ title: it.type === 'note' ? 'Sticky note' : 'Comment', body, buttons: [{ label: 'Cancel', value: null }, { label: 'Save', kind: 'primary', action: () => body.querySelector('textarea').value }] });
    if (r != null) this.change(() => (it.contents = r));
  }

  duplicate(it) {
    const c = JSON.parse(JSON.stringify(it));
    c.id = uid();
    this.translate(c, 12, 12);
    this.change(() => this.items.push(c));
    this.select(c);
  }

  remove(it) {
    this.change(() => (this.items = this.items.filter((x) => x.id !== it.id)));
    this.deselect();
  }

  translate(it, dx, dy) {
    if (it.rect) it.rect = { ...it.rect, x: it.rect.x + dx, y: it.rect.y + dy };
    if (it.quads) it.quads = it.quads.map((q) => ({ ...q, x: q.x + dx, y: q.y + dy }));
    if (it.paths) it.paths = it.paths.map((p) => p.map(([x, y]) => [x + dx, y + dy]));
    if (it.points) it.points = it.points.map(([x, y]) => [x + dx, y + dy]);
  }

  resizeTo(it, from, to) {
    const sx = from.w ? to.w / from.w : 1;
    const sy = from.h ? to.h / from.h : 1;
    const map = ([x, y]) => [to.x + (x - from.x) * sx, to.y + (y - from.y) * sy];
    if (it.rect) it.rect = { ...to };
    if (it.paths) it.paths = it.paths.map((p) => p.map(map));
  }

  // ---------------------------------------------------------------- inline text editing
  editText(it, isNew = false) {
    const p = this.viewer.pages[it.page];
    if (!p) return;
    this.ctx?.remove();
    const before = isNew ? null : this.snapshot();
    const ta = document.createElement('textarea');
    const fam = it.type === 'freetext' ? 'Helvetica' : it.family;
    ta.value = it.text || '';
    ta.className = 'inline-editor';
    ta.style.cssText = `left:${it.rect.x}px;top:${it.rect.y}px;width:${Math.max(it.rect.w, 40)}px;height:${Math.max(it.rect.h, (it.size || 12) * 1.4)}px;font-size:${it.size || 12}px;font-family:${CSS_FONT(fam)};font-weight:${it.bold ? 700 : 400};color:${it.color};background:${it.fill || 'rgba(255,255,255,.85)'};resize:none;border:0;white-space:${it.type === 'freetext' ? 'pre-wrap' : 'pre'};overflow:hidden;padding:${it.type === 'freetext' ? '2px' : '0'}`;
    p.layers.appendChild(ta);
    const hidden = this.items.find((x) => x.id === it.id);
    if (hidden) hidden._editing = true;
    this.renderPage(it.page);
    const fit = () => {
      if (it.type !== 'freetext') {
        const w = measureText(ta.value || ' ', it.size, it.family, it.bold) + 4;
        const lines = (ta.value || ' ').split('\n').length;
        ta.style.width = `${w}px`;
        ta.style.height = `${lines * it.size * 1.25 + 2}px`;
      } else {
        ta.style.height = 'auto';
        ta.style.height = `${Math.max(it.rect.h, ta.scrollHeight)}px`;
      }
    };
    ta.addEventListener('input', fit);
    fit();
    setTimeout(() => {
      ta.focus();
      ta.select();
    }, 20);
    const finish = () => {
      ta.remove();
      const val = ta.value;
      const target = this.items.find((x) => x.id === it.id);
      if (target) delete target._editing;
      if (!val.trim()) {
        if (isNew) {
          this.items = this.items.filter((x) => x.id !== it.id);
          this.renderAll();
        } else this.remove(it);
        return;
      }
      const apply = () => {
        const t = this.items.find((x) => x.id === it.id);
        if (!t) return;
        t.text = val;
        if (t.type !== 'freetext') {
          t.rect = { ...t.rect, w: measureText(val, t.size, t.family, t.bold) + 2, h: val.split('\n').length * t.size * 1.25 };
        } else {
          t.rect = { ...t.rect, h: Math.max(t.rect.h, parseFloat(ta.style.height) || t.rect.h) };
        }
      };
      if (isNew) {
        const b0 = JSON.stringify(this.items.filter((x) => x.id !== it.id));
        apply();
        this.tab.pushHistory({ type: 'overlay', before: b0, after: this.snapshot() });
        this.tab.setDirty(true);
        this.renderAll();
      } else {
        apply();
        this.tab.pushHistory({ type: 'overlay', before, after: this.snapshot() });
        this.tab.setDirty(true);
        this.renderAll();
      }
    };
    ta.addEventListener('blur', finish, { once: true });
    ta.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') ta.blur();
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) ta.blur();
      e.stopPropagation();
    });
  }

  // ---------------------------------------------------------------- text markup via run geometry
  async charAt(page, x, y) {
    const runs = await this.viewer.getRuns(page);
    let best = null;
    let bestD = 1e9;
    runs.forEach((r, ri) => {
      const dx = x < r.x ? r.x - x : x > r.x + r.w ? x - r.x - r.w : 0;
      const dy = y < r.y ? r.y - y : y > r.y + r.h ? y - r.y - r.h : 0;
      const d = dx * 3 + dy * 6;
      if (d < bestD) {
        bestD = d;
        best = ri;
      }
    });
    if (best == null || bestD > 40) return null;
    const r = runs[best];
    let k = 0;
    while (k < r.cx.length - 1 && x > r.x + (r.cx[k] + (k ? r.cx[k - 1] : 0)) / 2) k++;
    return { ri: best, k };
  }

  async quadsBetween(page, a, b) {
    const runs = await this.viewer.getRuns(page);
    if (!a || !b) return { quads: [], text: '' };
    let [s, e] = a.ri < b.ri || (a.ri === b.ri && a.k <= b.k) ? [a, b] : [b, a];
    const rects = [];
    let text = '';
    for (let ri = s.ri; ri <= e.ri; ri++) {
      const r = runs[ri];
      const k0 = ri === s.ri ? s.k : 0;
      const k1 = ri === e.ri ? e.k : r.cx.length - 1;
      const x0 = r.x + (k0 ? r.cx[k0 - 1] : 0);
      const x1 = r.x + r.cx[k1];
      rects.push({ x: x0, y: r.y, w: x1 - x0, h: r.h });
      text += [...r.t].slice(k0, k1 + 1).join('') + (r.nl ? '\n' : ' ');
    }
    // merge rects on the same line
    const merged = [];
    for (const q of rects) {
      const last = merged[merged.length - 1];
      if (last && Math.abs(last.y - q.y) < q.h * 0.5 && q.x - (last.x + last.w) < q.h * 1.5 && q.x >= last.x - 1) {
        const x1 = Math.max(last.x + last.w, q.x + q.w);
        const y0 = Math.min(last.y, q.y);
        const y1 = Math.max(last.y + last.h, q.y + q.h);
        last.w = x1 - last.x;
        last.y = y0;
        last.h = y1 - y0;
      } else merged.push({ ...q });
    }
    return { quads: merged, text: text.trim() };
  }

  /** Native text selection (long-press / mouse) -> floating actions. */
  onNativeSelection() {
    clearTimeout(this._selT);
    this._selT = setTimeout(async () => {
      document.querySelector('.selbar')?.remove();
      const s = document.getSelection();
      if (!s || s.isCollapsed || !s.rangeCount) return;
      const span = (n) => (n.nodeType === 3 ? n.parentElement : n)?.closest?.('.textlayer span');
      const sa = span(s.anchorNode);
      const sf = span(s.focusNode);
      if (!sa || !sf) return;
      const tl = sa.parentElement;
      if (tl !== sf.parentElement) return;
      const pageEl = tl.closest('.page');
      if (!pageEl || !this.viewer.el.contains(pageEl)) return;
      const page = +pageEl.dataset.page;
      const spans = [...tl.children];
      const ia = spans.indexOf(sa);
      const ifo = spans.indexOf(sf);
      const runs = await this.viewer.getRuns(page);
      const clampK = (ri, off) => Math.max(0, Math.min(runs[ri].cx.length - 1, off));
      const a = { ri: ia, k: clampK(ia, s.anchorOffset) };
      const b = { ri: ifo, k: clampK(ifo, s.focusOffset - 1) };
      const { quads, text } = await this.quadsBetween(page, a, b);
      if (!quads.length) return;
      const rr = s.getRangeAt(0).getBoundingClientRect();
      const bar = h('<div class="ctxbar selbar"></div>');
      const act = (ic, title, fn) => {
        const btn = h(`<button class="iconbtn" title="${title}">${icon(ic)}</button>`);
        btn.onpointerdown = (e) => e.preventDefault();
        btn.onclick = () => {
          fn();
          bar.remove();
          s.removeAllRanges();
        };
        bar.appendChild(btn);
      };
      act('copy', 'Copy', () => navigator.clipboard?.writeText(text).then(() => toast('Copied')));
      act('highlight', 'Highlight', () => this.addMarkup('highlight', page, quads, text));
      act('underline', 'Underline', () => this.addMarkup('underline', page, quads, text));
      act('strike', 'Strikeout', () => this.addMarkup('strikeout', page, quads, text));
      act('redact', 'Mark for redaction', () => this.addMarkup('redact-text', page, quads, text));
      act('speak', 'Read aloud', () => this.app.speak?.(text));
      document.body.appendChild(bar);
      bar.style.left = `${Math.max(8, Math.min(innerWidth - bar.offsetWidth - 8, rr.left + rr.width / 2 - bar.offsetWidth / 2))}px`;
      bar.style.top = `${Math.max(56, rr.top - bar.offsetHeight - 10)}px`;
    }, 250);
  }

  addMarkup(type, page, quads, text) {
    const d = TOOL_DEFAULTS[type] || {};
    const it = type === 'redact-text' ? { id: uid(), type: 'redact', page, quads, text } : { id: uid(), type, page, quads, text, color: this.tab.toolProps[type]?.color || d.color, opacity: this.tab.toolProps[type]?.opacity ?? d.opacity, author: settings.author, created: pdfDate() };
    this.change(() => this.items.push(it));
    return it;
  }

  // ---------------------------------------------------------------- pointer handling
  installPointer() {
    const v = this.viewer;
    let drag = null;
    v.el.addEventListener('pointerdown', async (e) => {
      if (e.button > 0) return;
      const pageEl = e.target.closest('.page');
      if (!pageEl || e.target.closest('.inline-editor, .formlayer, .editlayer')) return;
      const pt = v.pointAt(e, pageEl);
      const tool = this.tool;
      const itemEl = e.target.closest('.it');
      // Selecting / moving existing items works in hand & select tools
      if ((tool === 'select' || tool === 'hand' || tool === 'eraser') && itemEl) {
        const id = itemEl.closest('[data-id]')?.dataset.id;
        const handle = itemEl.dataset.handle;
        const it = handle ? this.sel : this.items.find((x) => x.id === id);
        if (!it) return;
        e.preventDefault();
        e.stopPropagation();
        if (tool === 'hand' && it.type === 'link' && !handle) {
          this.app.followLink?.(this.tab, it);
          return;
        }
        if (tool === 'eraser') {
          this.remove(it);
          return;
        }
        if (this.sel !== it) this.select(it);
        drag = { kind: handle ? 'resize' : 'move', handle, it, start: pt, before: this.snapshot(), b0: { ...bbox(it) }, orig: JSON.parse(JSON.stringify(it)), moved: false };
        pageEl.setPointerCapture?.(e.pointerId);
        return;
      }
      if (!this.isDrawingTool()) {
        if (!e.target.closest('.ctxbar')) this.deselect();
        return;
      }
      if (e.pointerType === 'touch' && e.isPrimary === false) return;
      e.preventDefault();
      this.deselect();
      const props = { ...(TOOL_DEFAULTS[tool] || {}), ...(this.tab.toolProps[tool] || {}) };
      if (POLY_TOOLS.has(tool)) {
        this.polyClick(pt, tool, props, e.detail);
        return;
      }
      if (MARKUP.has(tool)) {
        const a = await this.charAt(pt.page, pt.x, pt.y);
        drag = { kind: 'markup', page: pt.page, a, b: a, props, tool };
      } else if (tool === 'pen' || tool === 'marker') {
        drag = { kind: 'ink', page: pt.page, path: [[pt.x, pt.y]], props, tool };
      } else if (DRAG_SHAPES.has(tool)) {
        drag = { kind: 'shape', page: pt.page, start: pt, cur: pt, props, tool };
      } else {
        this.placeAt(tool, pt, props);
        return;
      }
      pageEl.setPointerCapture?.(e.pointerId);
      drag.pageEl = pageEl;
      drag.preview = null;
    });
    v.el.addEventListener('pointermove', async (e) => {
      if (!drag && this.poly) {
        const pt = v.pointAt(e, v.pages[this.poly.page].el);
        if (pt) this.previewPoly([pt.x, pt.y]);
        return;
      }
      if (!drag) return;
      const pageEl = drag.pageEl || v.pages[drag.it?.page]?.el;
      const pt = v.pointAt(e, pageEl);
      if (!pt) return;
      const svg = v.pages[drag.page ?? drag.it.page].layers.querySelector('svg.overlay');
      if (drag.kind === 'move') {
        const dx = pt.x - drag.start.x;
        const dy = pt.y - drag.start.y;
        if (Math.abs(dx) + Math.abs(dy) > 0.5) drag.moved = true;
        const o = JSON.parse(JSON.stringify(drag.orig));
        this.translate(o, dx, dy);
        Object.assign(drag.it, o);
        this.renderPage(drag.it.page);
        this.positionCtx();
      } else if (drag.kind === 'resize') {
        const b = drag.b0;
        let { x, y, w, h: hh } = b;
        const hd = drag.handle;
        if (hd.startsWith('p')) {
          const k = +hd[1];
          drag.it.points[k] = [pt.x, pt.y];
        } else {
          const keepAspect = ['image', 'signature', 'initials', 'stamp', 'note'].includes(drag.it.type) !== e.shiftKey;
          const x1 = hd.includes('w') ? pt.x : b.x + b.w;
          const x0 = hd.includes('w') ? b.x + b.w : b.x;
          const y1 = hd.includes('n') ? pt.y : b.y + b.h;
          const y0 = hd.includes('n') ? b.y + b.h : b.y;
          let nx = hd.includes('w') ? pt.x : b.x;
          let ny = hd.includes('n') ? pt.y : b.y;
          w = Math.max(4, Math.abs(x1 - x0));
          hh = Math.max(4, Math.abs(y1 - y0));
          if (keepAspect && b.w && b.h) {
            const s = Math.max(w / b.w, hh / b.h);
            w = b.w * s;
            hh = b.h * s;
            if (hd.includes('w')) nx = b.x + b.w - w;
            if (hd.includes('n')) ny = b.y + b.h - hh;
          }
          x = Math.min(nx, nx + w);
          y = Math.min(ny, ny + hh);
          const o = JSON.parse(JSON.stringify(drag.orig));
          this.resizeTo(o, drag.b0, { x, y, w, h: hh });
          Object.assign(drag.it, o);
        }
        drag.moved = true;
        this.renderPage(drag.it.page);
        this.positionCtx();
      } else if (drag.kind === 'ink') {
        const last = drag.path[drag.path.length - 1];
        if (Math.hypot(pt.x - last[0], pt.y - last[1]) * v.zoom < 1.5) return;
        drag.path.push([+pt.x.toFixed(2), +pt.y.toFixed(2)]);
        drag.preview?.remove();
        drag.preview = this.drawItem(svg, { type: 'ink', paths: [drag.path], color: drag.props.color, width: drag.props.width, opacity: drag.props.opacity }, true);
      } else if (drag.kind === 'shape') {
        drag.cur = pt;
        drag.preview?.remove();
        drag.preview = this.drawItem(svg, this.shapeItem(drag), true);
      } else if (drag.kind === 'markup') {
        const b = await this.charAt(drag.page, pt.x, pt.y);
        if (!drag) return;
        if (b) drag.b = b;
        const { quads } = await this.quadsBetween(drag.page, drag.a, drag.b);
        drag.preview?.remove();
        drag.preview = this.drawItem(svg, { type: drag.tool === 'redact-text' ? 'redact' : drag.tool, quads, color: drag.props.color, opacity: drag.props.opacity }, true);
      }
    });
    const up = async () => {
      if (!drag) return;
      const d = drag;
      drag = null;
      d.preview?.remove();
      if (d.kind === 'move' || d.kind === 'resize') {
        if (d.it.type === 'measure') d.it.label = measureLabel(d.it);
        if (d.moved) {
          this.tab.pushHistory({ type: 'overlay', before: d.before, after: this.snapshot() });
          this.tab.setDirty(true);
        }
        this.renderAll();
        this.showCtx();
      } else if (d.kind === 'ink') {
        const it = { id: uid(), type: 'ink', page: d.page, paths: [d.path], color: d.props.color, width: d.props.width, opacity: d.props.opacity, author: settings.author, created: pdfDate() };
        // merge consecutive strokes made within 1.2s into one ink annotation
        const last = this.items[this.items.length - 1];
        if (last && last.type === 'ink' && last.page === d.page && last._t && Date.now() - last._t < 1200 && last.color === it.color && last.width === it.width) {
          this.change(() => {
            last.paths.push(d.path);
            last._t = Date.now();
          });
        } else {
          it._t = Date.now();
          this.change(() => this.items.push(it));
        }
      } else if (d.kind === 'shape') {
        const it = this.shapeItem(d);
        const b = bbox(it);
        if (b.w < 3 && b.h < 3) {
          // simple click: create a default-size shape
          if (it.type === 'field') {
            const [fw, fh] = FIELD_SIZE[it.kind];
            it.rect = { x: d.start.x, y: d.start.y - fh / 2, w: fw, h: fh };
          } else if (it.type === 'link') it.rect = { x: d.start.x - 50, y: d.start.y - 9, w: 100, h: 18 };
          else if (it.rect) it.rect = { x: d.start.x - 40, y: d.start.y - 25, w: 80, h: 50 };
          else it.points = [[d.start.x, d.start.y], [d.start.x + 80, d.start.y - 40]];
        }
        it.id = uid();
        it.author = settings.author;
        it.created = pdfDate();
        if (it.type === 'measure') it.label = measureLabel(it);
        this.change(() => this.items.push(it));
        if (!['redact', 'whiteout', 'measure-distance'].includes(d.tool) && !d.tool.startsWith('field-') && !this.tab.stickyTool) this.app.setTool(this.tab, 'select', true);
        this.select(it);
        if (it.type === 'link') this.app.linkProps?.(this.tab, it, true);
      } else if (d.kind === 'markup') {
        const { quads, text } = await this.quadsBetween(d.page, d.a, d.b);
        if (quads.length) this.addMarkup(d.tool, d.page, quads, text);
      }
    };
    v.el.addEventListener('pointerup', up);
    v.el.addEventListener('pointercancel', () => {
      drag?.preview?.remove();
      drag = null;
    });
    document.addEventListener('keydown', (e) => {
      if (this.app.activeTab?.() !== this.tab) return;
      if (e.target.closest?.('input, textarea, [contenteditable]')) return;
      if (this.sel && (e.key === 'Delete' || e.key === 'Backspace')) {
        e.preventDefault();
        this.remove(this.sel);
      }
      if (this.sel && e.key.startsWith('Arrow')) {
        e.preventDefault();
        const s = e.shiftKey ? 10 : 1;
        const [dx, dy] = { ArrowLeft: [-s, 0], ArrowRight: [s, 0], ArrowUp: [0, -s], ArrowDown: [0, s] }[e.key];
        this.change(() => this.translate(this.sel, dx, dy));
        this.positionCtx();
      }
      if (e.key === 'Escape') {
        if (this.poly) this.cancelPoly();
        this.deselect();
      }
      if (e.key === 'Enter' && this.poly) this.finishPoly();
    });
  }

  // ---------------------------------------------------------------- click-to-add-vertex tools (perimeter / area)
  polyClick(pt, tool, props, clicks) {
    const z = this.viewer.zoom;
    if (!this.poly || this.poly.page !== pt.page || this.poly.tool !== tool) {
      this.cancelPoly();
      this.poly = { page: pt.page, tool, props, pts: [[pt.x, pt.y]] };
      this.previewPoly([pt.x, pt.y]);
      return;
    }
    const pts = this.poly.pts;
    const first = pts[0];
    const last = pts[pts.length - 1];
    if (clicks >= 2 || (tool === 'measure-area' && pts.length >= 3 && Math.hypot(pt.x - first[0], pt.y - first[1]) * z < 9)) return this.finishPoly();
    if (Math.hypot(pt.x - last[0], pt.y - last[1]) * z > 2) pts.push([pt.x, pt.y]);
    this.previewPoly([pt.x, pt.y]);
  }
  previewPoly(cursor) {
    const P = this.poly;
    if (!P) return;
    const svg = this.viewer.pages[P.page].layers.querySelector('svg.overlay');
    P.preview?.remove();
    const pts = cursor ? [...P.pts, cursor] : P.pts;
    if (pts.length < 2) return;
    P.preview = this.drawItem(svg, { type: 'measure', kind: P.tool === 'measure-area' ? 'area' : 'perimeter', points: pts, color: P.props.color, width: P.props.width }, true);
  }
  finishPoly() {
    const P = this.poly;
    if (!P) return;
    P.preview?.remove();
    this.poly = null;
    const kind = P.tool === 'measure-area' ? 'area' : 'perimeter';
    if (P.pts.length < (kind === 'area' ? 3 : 2)) return toast(kind === 'area' ? 'Click at least 3 points' : 'Click at least 2 points');
    const it = { id: uid(), type: 'measure', kind, page: P.page, points: P.pts, color: P.props.color, width: P.props.width, author: settings.author, created: pdfDate() };
    it.label = measureLabel(it);
    this.change(() => this.items.push(it));
    this.select(it);
  }
  cancelPoly() {
    this.poly?.preview?.remove();
    this.poly = null;
  }

  shapeItem(d) {
    const { start, cur, props, tool } = d;
    if (tool === 'measure-distance') return { type: 'measure', kind: 'distance', page: d.page, points: [[start.x, start.y], [cur.x, cur.y]], color: props.color, width: props.width };
    if (tool === 'line' || tool === 'arrow') return { type: tool, page: d.page, points: [[start.x, start.y], [cur.x, cur.y]], color: props.color, width: props.width, opacity: props.opacity };
    const rect = { x: Math.min(start.x, cur.x), y: Math.min(start.y, cur.y), w: Math.abs(cur.x - start.x), h: Math.abs(cur.y - start.y) };
    if (tool === 'whiteout') return { type: 'whiteout', page: d.page, rect, fill: props.fill || '#ffffff' };
    if (tool === 'link') return { type: 'link', page: d.page, rect, url: '' };
    if (tool.startsWith('field-')) {
      const kind = tool.slice(6);
      const same = this.items.filter((i) => i.type === 'field' && i.kind === kind);
      const it = { type: 'field', kind, page: d.page, rect, name: `${FIELD_LABEL[kind]} ${same.length + 1}`, size: 10, required: false };
      if (kind === 'radio') {
        // consecutive options join the most recent group
        const last = same[same.length - 1];
        it.name = last ? last.name : 'Choice';
        it.export = `Option ${same.filter((i) => i.name === it.name).length + 1}`;
      }
      if (kind === 'dropdown' || kind === 'listbox') it.options = ['Option 1', 'Option 2', 'Option 3'];
      if (kind === 'button') Object.assign(it, { caption: 'Button', action: 'none', target: '', printable: false });
      if (kind === 'checkbox' || kind === 'radio') {
        // keep toggle boxes square when dragged
        const side = Math.max(rect.w, rect.h);
        if (side > 3) it.rect = { x: rect.x, y: rect.y, w: side, h: side };
      }
      return it;
    }
    if (tool === 'redact') return { type: 'redact', page: d.page, rect };
    return { type: tool, page: d.page, rect, color: props.color, width: props.width, opacity: props.opacity, fill: props.fill || '' };
  }

  /** Click-to-place tools. */
  placeAt(tool, pt, props) {
    const base = { id: uid(), page: pt.page, author: settings.author, created: pdfDate() };
    let it = null;
    if (tool === 'freetext') {
      it = { ...base, type: 'freetext', rect: { x: pt.x, y: pt.y, w: 180, h: 40 }, text: '', color: props.color, size: props.size, fill: props.fill, border: props.border };
      this.items.push(it);
      this.editText(it, true);
    } else if (tool === 'text' || tool === 'date') {
      const size = props.size || 11;
      const text = tool === 'date' ? new Date().toLocaleDateString(undefined, { day: '2-digit', month: 'short', year: 'numeric' }) : '';
      it = { ...base, type: tool, rect: { x: pt.x, y: pt.y - size * 0.7, w: Math.max(30, measureText(text || 'M', size, props.family)), h: size * 1.25 }, text, color: props.color, size, family: props.family || settings.defaultFont, bold: false, italic: false };
      if (tool === 'date') {
        this.change(() => this.items.push(it));
        this.select(it);
      } else {
        this.items.push(it);
        this.editText(it, true);
      }
    } else if (tool === 'note') {
      it = { ...base, type: 'note', rect: { x: pt.x - 10, y: pt.y - 10, w: 20, h: 20 }, color: props.color, contents: '' };
      this.change(() => this.items.push(it));
      this.editComment(it);
    } else if (tool === 'stamp') {
      const st = this.tab.pendingStamp || { label: 'APPROVED', color: '#2e7d32' };
      const hh = 46;
      const w = Math.max(120, measureText(st.label, hh * 0.55, 'Helvetica', true) + 30);
      it = { ...base, type: 'stamp', rect: { x: pt.x - w / 2, y: pt.y - hh / 2, w, h: hh }, label: st.label, sub: st.sub ? st.sub.replace('{name}', settings.author).replace('{date}', new Date().toLocaleString()) : '', color: st.color, opacity: 1 };
      this.change(() => this.items.push(it));
      this.select(it);
    } else if (tool === 'check' || tool === 'cross' || tool === 'dot') {
      const s = 14;
      it = { ...base, type: 'symbol', symbol: tool, rect: { x: pt.x - s / 2, y: pt.y - s / 2, w: s, h: s }, color: props.color || '#111' };
      this.change(() => this.items.push(it));
    } else if (tool === 'place-image') {
      const pi = this.tab.pendingImage;
      if (!pi) return;
      const w = pi.w;
      const hh = pi.h;
      it = { ...base, type: pi.kind || 'image', rect: { x: pt.x - w / 2, y: pt.y - hh / 2, w, h: hh }, image: pi.data };
      this.change(() => this.items.push(it));
      this.select(it);
      if (!this.tab.stickyTool) this.app.setTool(this.tab, 'select', true);
    }
    if (it && tool !== 'freetext' && tool !== 'text' && !this.tab.stickyTool && !['check', 'cross', 'dot', 'stamp', 'date', 'place-image'].includes(tool)) this.app.setTool(this.tab, 'select', true);
  }

  /** Re-map item pages after page operations. mapping: old index -> new index or null */
  remap(mapping) {
    this.items = this.items.filter((it) => mapping(it.page) != null).map((it) => ({ ...it, page: mapping(it.page) }));
  }
}

export function pdfDate() {
  const d = new Date();
  const p = (n) => String(n).padStart(2, '0');
  return `D:${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
}
