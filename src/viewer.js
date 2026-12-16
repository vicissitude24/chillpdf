// Page viewer: virtualised rendering, zoom/pinch, text layer, search highlights, links.
// All page-level layers use PDF points ("view space": origin top-left of the displayed
// page) inside a container scaled by the zoom factor. Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { h, esc } from './ui.js';

const MARGIN = 16;
const MAX_FULL_PX = 4096;
const measureCtx = document.createElement('canvas').getContext('2d');

export class Viewer {
  constructor(tab, el) {
    this.tab = tab;
    this.el = el; // scroll container
    this.zoom = 1;
    this.pages = []; // {el, layers, img, w, h, top, left, state}
    this.runs = new Map(); // page -> runs (current rev)
    this.links = new Map();
    this.cur = 0;
    this.night = false;
    this.listeners = {};
    this.inflight = 0;
    this.queue = [];
    this.searchHits = [];
    this.searchIdx = -1;
    this.mode = 'continuous'; // 'continuous' | 'single' | 'two' | 'two-cont'
    this.cover = false;
    this.grid = 0; // grid spacing in points (0 = off)
    this.rulers = null;
    this.wrap = h('<div class="pages"></div>');
    el.appendChild(this.wrap);
    this.pageLabel = h('<div class="mobile-pg"></div>');
    el.parentElement?.appendChild(this.pageLabel);
    el.addEventListener('scroll', () => this.schedule(), { passive: true });
    new ResizeObserver(() => {
      if (this.fitMode) this.applyFit(this.fitMode);
      else this.layout();
    }).observe(el);
    this.installGestures();
    this.build();
  }

  on(ev, fn) {
    (this.listeners[ev] ||= []).push(fn);
  }
  emit(ev, ...a) {
    (this.listeners[ev] || []).forEach((f) => f(...a));
  }

  get info() {
    return this.tab.info;
  }

  build() {
    this.wrap.innerHTML = '';
    this.pages = this.info.pages.map((p, i) => {
      const el = h(`<div class="page" data-page="${i}"></div>`);
      const layers = h('<div class="layers" style="position:absolute;left:0;top:0;transform-origin:0 0"></div>');
      el.appendChild(layers);
      this.wrap.appendChild(el);
      return { i, el, layers, img: null, w: p.w, h: p.h, top: 0, left: 0, loadedKey: '', textRev: -1, linkRev: -1 };
    });
    this.runs.clear();
    this.links.clear();
    this.layout();
  }

  /** Refresh after the document structure changed (page ops, undo). */
  reload(keepScroll = true) {
    const st = this.el.scrollTop / Math.max(1, this.el.scrollHeight);
    this.build();
    if (keepScroll) this.el.scrollTop = st * this.el.scrollHeight;
    this.emit('rebuilt');
  }

  /** Re-render specific pages (content changed) without rebuilding. */
  invalidate(pages) {
    const list = pages ?? this.pages.map((p) => p.i);
    for (const i of list) {
      const p = this.pages[i];
      if (!p) continue;
      p.loadedKey = '';
      p.textRev = -1;
      p.linkRev = -1;
      this.runs.delete(i);
      this.links.delete(i);
      p.patch?.remove();
      p.patch = null;
    }
    this.schedule();
  }

  get paged() {
    return this.mode === 'single' || this.mode === 'two';
  }
  get twoUp() {
    return this.mode === 'two' || this.mode === 'two-cont';
  }

  /** Rows of page indices according to the page-display mode. */
  spreads() {
    const n = this.pages.length;
    const rows = [];
    if (!this.twoUp) {
      for (let i = 0; i < n; i++) rows.push([i]);
      return rows;
    }
    let i = 0;
    if (this.cover && n) {
      rows.push([0]);
      i = 1;
    }
    for (; i < n; i += 2) rows.push(i + 1 < n ? [i, i + 1] : [i]);
    return rows;
  }
  spreadOf(i) {
    const rows = this.spreads();
    return Math.max(0, rows.findIndex((r) => r.includes(i)));
  }

  setMode(mode, cover = this.cover) {
    const cur = this.cur;
    this.mode = mode;
    this.cover = cover;
    if (this.fitMode) this.applyFit(this.fitMode);
    else this.layout();
    this.goto(cur);
    this.emit('mode', mode);
  }

  layout() {
    const vw = this.el.clientWidth;
    const gap = bridge.isMobile ? 10 : 16;
    const z = this.zoom;
    let rows = this.spreads();
    const shown = this.paged ? [rows[this.spreadOf(this.cur)] || rows[0]] : rows;
    const rowW = (r) => r.reduce((a, i) => a + this.pages[i].w * z, 0) + gap * (r.length - 1);
    const maxRowW = Math.max(...shown.map(rowW), 1);
    const contentW = Math.max(vw, maxRowW + MARGIN * 2);
    const visible = new Set(shown.flat());
    let y = MARGIN;
    for (const r of shown) {
      let x = Math.round((contentW - rowW(r)) / 2);
      let rowH = 0;
      for (const i of r) {
        const p = this.pages[i];
        const w = p.w * z;
        const hh = p.h * z;
        p.left = x;
        p.top = Math.round(y);
        Object.assign(p.el.style, { display: '', left: `${p.left}px`, top: `${p.top}px`, width: `${Math.round(w)}px`, height: `${Math.round(hh)}px` });
        p.layers.style.width = `${p.w}px`;
        p.layers.style.height = `${p.h}px`;
        p.layers.style.transform = `scale(${z})`;
        x += Math.round(w) + gap;
        rowH = Math.max(rowH, hh);
      }
      y += rowH + gap;
    }
    for (const p of this.pages) {
      p.hidden = !visible.has(p.i);
      if (p.hidden) p.el.style.display = 'none';
    }
    this.wrap.style.width = `${contentW}px`;
    this.wrap.style.height = `${y + MARGIN}px`;
    this.wrap.classList.toggle('grid', this.grid > 0);
    if (this.grid > 0) this.wrap.style.setProperty('--grid-px', `${this.grid * z}px`);
    this.schedule();
    this.drawRulers?.();
  }

  next() {
    if (!this.twoUp) return this.goto(this.cur + 1);
    const rows = this.spreads();
    const r = rows[Math.min(rows.length - 1, this.spreadOf(this.cur) + 1)];
    this.goto(r[0]);
  }
  prev() {
    if (!this.twoUp) return this.goto(this.cur - 1);
    const rows = this.spreads();
    const r = rows[Math.max(0, this.spreadOf(this.cur) - 1)];
    this.goto(r[0]);
  }

  setGrid(spacing) {
    this.grid = spacing;
    this.layout();
  }

  setZoom(z, anchor) {
    z = Math.min(8, Math.max(0.1, z));
    if (Math.abs(z - this.zoom) < 1e-4) return;
    const rect = this.el.getBoundingClientRect();
    const ax = anchor ? anchor.x - rect.left : this.el.clientWidth / 2;
    const ay = anchor ? anchor.y - rect.top : this.el.clientHeight / 2;
    // anchor in page-local points
    const docY = this.el.scrollTop + ay;
    let pi = this.pages.findIndex((p) => !p.hidden && docY < p.top + p.h * this.zoom + 8);
    if (pi < 0) pi = this.cur;
    const p = this.pages[pi];
    const localY = (docY - p.top) / this.zoom;
    const localX = (this.el.scrollLeft + ax - p.left) / this.zoom;
    this.zoom = z;
    this.layout();
    this.el.scrollTop = p.top + localY * z - ay;
    this.el.scrollLeft = p.left + localX * z - ax;
    this.emit('zoom', z);
  }

  applyFit(mode) {
    this.fitMode = mode;
    const vw = this.el.clientWidth - MARGIN * 2 - (bridge.isMobile ? 0 : 8);
    const vh = this.el.clientHeight - MARGIN * 2;
    const p = this.pages[this.cur] || this.pages[0];
    if (!p) return;
    // width of one row (two pages side by side in two-up modes)
    const k = this.twoUp ? 2 : 1;
    const gapPts = this.twoUp ? 16 : 0;
    const maxW = Math.max(...this.pages.map((q) => q.w));
    let z = mode === 'page' ? Math.min((vw - gapPts) / (p.w * k), vh / p.h) : (vw - gapPts) / (maxW * k);
    // 'auto' = fit width, but never larger than 150% on wide desktop screens (comfortable reading size)
    if (mode === 'auto') z = Math.min(z, bridge.isMobile ? 8 : 1.5);
    this.zoom = Math.min(8, Math.max(0.1, z));
    this.layout();
    this.goto(this.cur, false);
    this.emit('zoom', this.zoom);
  }

  zoomBy(f, anchor) {
    this.fitMode = null;
    this.setZoom(this.zoom * f, anchor);
  }

  goto(i, smooth = false, yPoints = null) {
    const p = this.pages[Math.max(0, Math.min(this.pages.length - 1, i))];
    if (!p) return;
    if (this.paged) {
      const changed = this.spreadOf(p.i) !== this.spreadOf(this.cur) || p.hidden;
      this.cur = p.i;
      if (changed) this.layout();
      this.el.scrollTo({ top: yPoints != null ? Math.max(0, yPoints * this.zoom - 60) : 0 });
      this.emit('page', p.i);
      this.schedule();
      return;
    }
    const top = p.top - MARGIN + (yPoints != null ? Math.max(0, yPoints * this.zoom - 60) : 0);
    this.el.scrollTo({ top, behavior: smooth ? 'smooth' : 'auto' });
    this.cur = p.i;
    this.emit('page', p.i);
    this.schedule();
  }

  schedule() {
    if (this._raf) return;
    this._raf = requestAnimationFrame(() => {
      this._raf = 0;
      this.update();
    });
  }

  visibleRange() {
    const top = this.el.scrollTop;
    const bottom = top + this.el.clientHeight;
    let first = -1;
    let last = -1;
    for (const p of this.pages) {
      if (p.hidden) continue;
      const pb = p.top + p.h * this.zoom;
      if (pb >= top - 200 && p.top <= bottom + 200) {
        if (first < 0) first = p.i;
        last = p.i;
      }
    }
    return [first, last];
  }

  update() {
    const [first, last] = this.visibleRange();
    if (first < 0) return;
    // current page = the one covering the viewport centre
    const mid = this.el.scrollTop + this.el.clientHeight * 0.4;
    const cur = this.paged ? null : this.pages.find((p) => !p.hidden && mid >= p.top && mid <= p.top + p.h * this.zoom + 16) || this.pages[first];
    if (cur && cur.i !== this.cur) {
      this.cur = cur.i;
      this.emit('page', cur.i);
    }
    this.pageLabel.textContent = `${this.cur + 1} / ${this.pages.length}`;
    const dpr = (window.devicePixelRatio || 1) * (this.tab.quality || 1);
    for (const p of this.pages) {
      const near = !p.hidden && p.i >= first - 1 && p.i <= last + 1;
      if (!near) {
        if (p.img && Math.abs(p.i - this.cur) > 6) {
          p.img.remove();
          p.img = null;
          p.loadedKey = '';
          p.patch?.remove();
          p.patch = null;
        }
        continue;
      }
      const scale = this.zoom * dpr;
      const fullW = p.w * scale;
      const s = fullW > MAX_FULL_PX ? MAX_FULL_PX / p.w : scale;
      const key = `${s.toFixed(3)}:${this.tab.vrev}`;
      if (p.loadedKey !== key) {
        p.loadedKey = key;
        this.enqueue(p, s, key);
      }
      if (fullW > MAX_FULL_PX && p.i >= first && p.i <= last) this.patchLater(p, scale);
      else if (p.patch) {
        p.patch.remove();
        p.patch = null;
      }
      if (p.i >= first && p.i <= last) {
        this.ensureText(p);
        this.ensureLinks(p);
        this.emit('pagevisible', p);
      }
    }
  }

  enqueue(p, scale, key) {
    this.queue = this.queue.filter((q) => q.p !== p);
    // nearest pages first
    this.queue.push({ p, scale, key });
    this.queue.sort((a, b) => Math.abs(a.p.i - this.cur) - Math.abs(b.p.i - this.cur));
    this.pump();
  }

  pump() {
    while (this.inflight < 3 && this.queue.length) {
      const { p, scale, key } = this.queue.shift();
      if (p.loadedKey !== key) continue;
      this.inflight++;
      const img = new Image();
      img.className = 'render';
      img.decoding = 'async';
      img.draggable = false;
      img.onload = img.onerror = () => {
        this.inflight--;
        if (p.loadedKey === key && img.naturalWidth) {
          if (p.img) p.img.replaceWith(img);
          else p.el.insertBefore(img, p.layers);
          p.img = img;
        }
        this.pump();
      };
      img.src = bridge.renderUrl(this.tab.id, p.i, scale, this.tab.vrev);
    }
  }

  patchLater(p, scale) {
    clearTimeout(p.patchTimer);
    p.patchTimer = setTimeout(() => {
      const vr = this.el.getBoundingClientRect();
      const pr = p.el.getBoundingClientRect();
      const x0 = Math.max(0, vr.left - pr.left);
      const y0 = Math.max(0, vr.top - pr.top);
      const x1 = Math.min(pr.width, vr.right - pr.left);
      const y1 = Math.min(pr.height, vr.bottom - pr.top);
      if (x1 <= x0 || y1 <= y0) return;
      const dpr = scale / this.zoom;
      const clip = { x: x0 * dpr, y: y0 * dpr, w: (x1 - x0) * dpr, h: (y1 - y0) * dpr };
      const img = new Image();
      img.className = 'patch';
      img.onload = () => {
        p.patch?.remove();
        Object.assign(img.style, { left: `${x0}px`, top: `${y0}px`, width: `${x1 - x0}px`, height: `${y1 - y0}px` });
        p.el.insertBefore(img, p.layers);
        p.patch = img;
      };
      img.src = bridge.renderUrl(this.tab.id, p.i, scale, this.tab.vrev, clip);
    }, 180);
  }

  // ---------------------------------------------------------------- text layer
  async getRuns(i) {
    if (this.runs.has(i)) return this.runs.get(i);
    const pr = bridge.call('runs', { doc: this.tab.id, page: i }).catch(() => []);
    this.runs.set(i, pr);
    return pr;
  }

  async ensureText(p) {
    if (p.textRev === this.tab.rev) return;
    p.textRev = this.tab.rev;
    const runs = await this.getRuns(p.i);
    if (p.textRev !== this.tab.rev) return;
    p.layers.querySelector('.textlayer')?.remove();
    const tl = h('<div class="textlayer"></div>');
    if (this.tab.mode && this.tab.mode.blocksText) tl.classList.add('noselect');
    const frag = document.createDocumentFragment();
    for (const r of runs) {
      const s = document.createElement('span');
      s.textContent = r.t + (r.nl ? '\n' : ' ');
      const fs = r.h * 0.92;
      measureCtx.font = `${fs}px sans-serif`;
      const mw = measureCtx.measureText(r.t).width || 1;
      s.style.cssText = `left:${r.x}px;top:${r.y}px;font-size:${fs}px;font-family:sans-serif;transform:scaleX(${r.w / mw})`;
      frag.appendChild(s);
    }
    tl.appendChild(frag);
    p.layers.prepend(tl);
    this.emit('textready', p);
  }

  setTextSelectable(on) {
    for (const p of this.pages) p.layers.querySelector('.textlayer')?.classList.toggle('noselect', !on);
  }

  async ensureLinks(p) {
    if (p.linkRev === this.tab.rev) return;
    p.linkRev = this.tab.rev;
    const links = await bridge.call('links', { doc: this.tab.id, page: p.i }).catch(() => []);
    p.layers.querySelector('.linklayer')?.remove();
    if (!links.length) return;
    const ll = h('<div class="linklayer"></div>');
    for (const l of links) {
      const a = h(`<a title="${esc(l.uri || `Go to page ${(l.page ?? 0) + 1}`)}"></a>`);
      Object.assign(a.style, { left: `${l.rect.x}px`, top: `${l.rect.y}px`, width: `${l.rect.w}px`, height: `${l.rect.h}px` });
      a.onclick = (e) => {
        if (this.tab.mode?.blocksLinks) return;
        e.preventDefault();
        if (l.uri) this.emit('external', l.uri);
        else if (l.page != null && l.page >= 0) this.goto(l.page, true);
      };
      ll.appendChild(a);
    }
    p.layers.appendChild(ll);
  }

  // ---------------------------------------------------------------- search highlights
  setSearch(hits, idx) {
    this.searchHits = hits;
    this.searchIdx = idx;
    for (const p of this.pages) p.layers.querySelectorAll('.hl').forEach((e) => e.remove());
    hits.forEach((m, k) => {
      const p = this.pages[m.page];
      if (!p) return;
      for (const r of m.rects) {
        const d = h(`<div class="hl ${k === idx ? 'cur' : ''}"></div>`);
        Object.assign(d.style, { left: `${r.x - 1}px`, top: `${r.y - 1}px`, width: `${r.w + 2}px`, height: `${r.h + 2}px` });
        p.layers.appendChild(d);
      }
    });
    const m = hits[idx];
    if (m) {
      const p = this.pages[m.page];
      const r = m.rects[0];
      const y = p.top + r.y * this.zoom;
      if (y < this.el.scrollTop + 40 || y > this.el.scrollTop + this.el.clientHeight - 60) this.el.scrollTo({ top: y - this.el.clientHeight / 3 });
    }
  }

  setNight(on) {
    this.night = on;
    for (const p of this.pages) p.el.classList.toggle('night', on);
  }

  /** Convert a pointer event to {page, x, y} in points. */
  pointAt(ev, pageEl) {
    const el = pageEl || ev.target.closest?.('.page');
    if (!el) return null;
    const i = +el.dataset.page;
    const r = el.getBoundingClientRect();
    return { page: i, x: (ev.clientX - r.left) / this.zoom, y: (ev.clientY - r.top) / this.zoom };
  }

  // ---------------------------------------------------------------- gestures
  installGestures() {
    const el = this.el;
    let lastFlip = 0;
    el.addEventListener(
      'wheel',
      (e) => {
        if (e.ctrlKey || e.metaKey) {
          e.preventDefault();
          this.zoomBy(Math.exp(-e.deltaY * 0.0022), { x: e.clientX, y: e.clientY });
          return;
        }
        // single / two-page modes: scrolling past the edge turns the page
        if (this.paged && Date.now() - lastFlip > 450) {
          const atBottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
          const atTop = el.scrollTop <= 1;
          if (e.deltaY > 30 && atBottom && this.spreadOf(this.cur) < this.spreads().length - 1) {
            lastFlip = Date.now();
            this.next();
          } else if (e.deltaY < -30 && atTop && this.spreadOf(this.cur) > 0) {
            lastFlip = Date.now();
            this.prev();
          }
        }
      },
      { passive: false },
    );
    el.addEventListener('mousemove', (e) => this.rulers && this.drawRulers(e), { passive: true });
    el.addEventListener('scroll', () => this.rulers && this.drawRulers(), { passive: true });
    // pinch zoom (touch)
    const pts = new Map();
    let pinch = null;
    el.addEventListener('pointerdown', (e) => {
      if (e.pointerType !== 'touch') return;
      pts.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (pts.size === 2) {
        const [a, b] = [...pts.values()];
        pinch = { d0: Math.hypot(a.x - b.x, a.y - b.y), cx: (a.x + b.x) / 2, cy: (a.y + b.y) / 2, s: 1 };
        const r = this.wrap.getBoundingClientRect();
        this.wrap.style.transformOrigin = `${pinch.cx - r.left}px ${pinch.cy - r.top}px`;
        this.emit('pinchstart');
      }
    });
    el.addEventListener(
      'pointermove',
      (e) => {
        if (!pts.has(e.pointerId)) return;
        pts.set(e.pointerId, { x: e.clientX, y: e.clientY });
        if (pinch && pts.size === 2) {
          const [a, b] = [...pts.values()];
          pinch.s = Math.min(6, Math.max(0.25, Math.hypot(a.x - b.x, a.y - b.y) / pinch.d0));
          this.wrap.style.transform = `scale(${pinch.s})`;
        }
      },
      { passive: true },
    );
    const end = (e) => {
      pts.delete(e.pointerId);
      if (pinch && pts.size < 2) {
        const s = pinch.s;
        const c = { x: pinch.cx, y: pinch.cy };
        pinch = null;
        this.wrap.style.transform = '';
        this.fitMode = null;
        this.setZoom(this.zoom * s, c);
      }
    };
    el.addEventListener('pointerup', end);
    el.addEventListener('pointercancel', end);
    // hand tool: drag to pan with mouse
    let pan = null;
    el.addEventListener('pointerdown', (e) => {
      if (e.pointerType === 'mouse' && (this.tab.tool === 'hand' || e.button === 1) && !e.target.closest('.overlay.drawing, .editlayer, .formlayer, input, textarea')) {
        pan = { x: e.clientX, y: e.clientY, sl: el.scrollLeft, st: el.scrollTop };
        el.style.cursor = 'grabbing';
        e.preventDefault();
      }
    });
    window.addEventListener('pointermove', (e) => {
      if (!pan) return;
      el.scrollLeft = pan.sl - (e.clientX - pan.x);
      el.scrollTop = pan.st - (e.clientY - pan.y);
    });
    window.addEventListener('pointerup', () => {
      if (pan) {
        pan = null;
        el.style.cursor = '';
      }
    });
  }

  // ---------------------------------------------------------------- rulers
  /** unit: 'in' | 'cm' | 'mm' | 'pt' ; null turns rulers off */
  setRulers(unit) {
    const host = this.el.parentElement;
    host.querySelectorAll('.ruler').forEach((e) => e.remove());
    host.classList.toggle('with-rulers', !!unit);
    this.rulers = null;
    if (unit) {
      const top = h('<canvas class="ruler ruler-top"></canvas>');
      const left = h('<canvas class="ruler ruler-left"></canvas>');
      const corner = h(`<div class="ruler ruler-corner" title="Ruler units">${unit}</div>`);
      host.append(top, left, corner);
      this.rulers = { unit, top, left, corner, mouse: null };
      corner.onclick = () => this.emit('rulerunit');
    }
    requestAnimationFrame(() => this.drawRulers());
  }

  drawRulers(ev) {
    const R = this.rulers;
    if (!R) return;
    if (ev) R.mouse = { x: ev.clientX, y: ev.clientY };
    const vr = this.el.getBoundingClientRect();
    // reference page: the one under the pointer, else the current one
    let ref = this.pages[this.cur];
    if (R.mouse) {
      for (const p of this.pages) {
        if (p.hidden) continue;
        const r = p.el.getBoundingClientRect();
        if (R.mouse.x >= r.left && R.mouse.x <= r.right && R.mouse.y >= r.top && R.mouse.y <= r.bottom) ref = p;
      }
    }
    if (!ref || ref.hidden) return;
    const pr = ref.el.getBoundingClientRect();
    const per = { in: 72, cm: 28.3465, mm: 2.83465, pt: 1 }[R.unit] * this.zoom; // px per unit
    const cs = getComputedStyle(document.documentElement);
    const ink = cs.getPropertyValue('--ink-2').trim() || '#555';
    const line = cs.getPropertyValue('--line-2').trim() || '#ccc';
    const bg = cs.getPropertyValue('--panel').trim() || '#fff';
    const brand = cs.getPropertyValue('--brand-2').trim() || '#14b8a6';
    const dpr = window.devicePixelRatio || 1;
    const draw = (cv, horiz) => {
      const len = horiz ? vr.width : vr.height;
      const T = 22;
      cv.width = (horiz ? len : T) * dpr;
      cv.height = (horiz ? T : len) * dpr;
      cv.style.width = `${horiz ? len : T}px`;
      cv.style.height = `${horiz ? T : len}px`;
      const c = cv.getContext('2d');
      c.scale(dpr, dpr);
      c.fillStyle = bg;
      c.fillRect(0, 0, horiz ? len : T, horiz ? T : len);
      const origin = horiz ? pr.left - vr.left : pr.top - vr.top;
      const pageLen = horiz ? pr.width : pr.height;
      // page extent highlight
      c.fillStyle = 'rgba(20,184,166,.08)';
      if (horiz) c.fillRect(origin, 0, pageLen, T);
      else c.fillRect(0, origin, T, pageLen);
      // choose a clean major step (>= ~50px) and a minor subdivision (>= ~6px)
      const steps = R.unit === 'in' ? [0.25, 0.5, 1, 2, 5, 10] : [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000];
      const step = steps.find((v) => v * per >= 50) || steps[steps.length - 1];
      const divs = R.unit === 'in' ? [8, 4, 2, 1] : [10, 5, 2, 1];
      const minor = step / (divs.find((d) => (step / d) * per >= 6) || 1);
      c.strokeStyle = line;
      c.fillStyle = ink;
      c.font = '10px Montserrat, sans-serif';
      c.lineWidth = 1;
      const startU = Math.floor(-origin / per / minor) * minor;
      const endU = (len - origin) / per;
      c.beginPath();
      for (let u = startU; u <= endU; u += minor) {
        const pos = Math.round(origin + u * per) + 0.5;
        const isMajor = Math.abs(u / step - Math.round(u / step)) < 1e-6;
        const tl = isMajor ? T * 0.55 : Math.abs((u / (step / 2)) - Math.round(u / (step / 2))) < 1e-6 ? T * 0.35 : T * 0.2;
        if (horiz) {
          c.moveTo(pos, T);
          c.lineTo(pos, T - tl);
        } else {
          c.moveTo(T, pos);
          c.lineTo(T - tl, pos);
        }
        if (isMajor) {
          const lbl = String(Math.round(u * 100) / 100);
          if (horiz) c.fillText(lbl, pos + 3, 10);
          else {
            c.save();
            c.translate(10, pos + 3);
            c.rotate(-Math.PI / 2);
            c.fillText(lbl, -c.measureText(lbl).width - 3, 0);
            c.restore();
          }
        }
      }
      c.stroke();
      // border
      c.strokeStyle = line;
      c.beginPath();
      if (horiz) {
        c.moveTo(0, T - 0.5);
        c.lineTo(len, T - 0.5);
      } else {
        c.moveTo(T - 0.5, 0);
        c.lineTo(T - 0.5, len);
      }
      c.stroke();
      // pointer position
      if (R.mouse) {
        const m = horiz ? R.mouse.x - vr.left : R.mouse.y - vr.top;
        if (m >= 0 && m <= len) {
          c.strokeStyle = brand;
          c.lineWidth = 1.5;
          c.beginPath();
          if (horiz) {
            c.moveTo(m, 0);
            c.lineTo(m, T);
          } else {
            c.moveTo(0, m);
            c.lineTo(T, m);
          }
          c.stroke();
        }
      }
    };
    draw(R.top, true);
    draw(R.left, false);
    if (R.mouse) {
      const x = (R.mouse.x - pr.left) / per;
      const y = (R.mouse.y - pr.top) / per;
      R.corner.title = `x ${x.toFixed(2)} ${R.unit}, y ${y.toFixed(2)} ${R.unit}`;
    }
    this.emit('rulerpos', R.mouse ? { x: (R.mouse.x - pr.left) / per, y: (R.mouse.y - pr.top) / per, unit: R.unit, page: ref.i } : null);
  }

  destroy() {
    this.pageLabel.remove();
    this.el.innerHTML = '';
  }
}
