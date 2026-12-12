// Edit layer (1:1 object editing of existing PDF content) and form-filling layer.
// Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { h, esc, toast, toastErr, confirmBox, modal } from './ui.js';
import { icon } from './icons.js';
import { settings } from './store.js';

export function cssFontFor(font) {
  const n = `${font?.family || ''} ${font?.name || ''}`.toLowerCase();
  const fams = [];
  const fam = (font?.family || '').replace(/^[A-Z]{6}\+/, '');
  if (fam) fams.push(`'${fam}'`);
  if (n.includes('calibri') || n.includes('carlito')) fams.push("'Calibri'", "'Carlito'");
  if (n.includes('cambria') || n.includes('caladea')) fams.push("'Cambria'", "'Caladea'");
  if (n.includes('times') || (font?.serif && !n.includes('sans'))) fams.push("'Times New Roman'", "'Liberation Serif'", 'serif');
  else if (n.includes('courier') || font?.mono) fams.push("'Courier New'", "'Liberation Mono'", 'monospace');
  else fams.push("'Arial'", "'Liberation Sans'", 'Helvetica', 'sans-serif');
  return fams.join(', ');
}

/** Sample the background colour of the rendered page under a rect (points). */
function sampleBg(p, r, zoom) {
  try {
    const img = p.img;
    if (!img || !img.naturalWidth) return '#ffffff';
    const sx = img.naturalWidth / p.w;
    const c = document.createElement('canvas');
    c.width = 3;
    c.height = 1;
    const ctx = c.getContext('2d');
    const pts = [
      [r.x - 1.5, r.y + r.h / 2],
      [r.x + r.w + 1.5, r.y + r.h / 2],
      [r.x + r.w / 2, r.y - 1.5],
    ];
    pts.forEach(([x, y], k) => ctx.drawImage(img, Math.max(0, x * sx), Math.max(0, y * sx), 1, 1, k, 0, 1, 1));
    const d = ctx.getImageData(0, 0, 3, 1).data;
    const avg = [0, 1, 2].map((ch) => Math.round((d[ch] + d[ch + 4] + d[ch + 8]) / 3));
    return `rgb(${avg.join(',')})`;
  } catch {
    return '#ffffff';
  }
}

export class EditLayer {
  constructor(tab, viewer, app) {
    this.tab = tab;
    this.viewer = viewer;
    this.app = app;
    this.cache = new Map(); // page -> {rev, lines, objs}
    this.active = false;
    this.sel = null;
    viewer.on('pagevisible', (p) => this.active && this.ensure(p));
    viewer.on('rebuilt', () => this.cache.clear());
  }

  setActive(on) {
    this.active = on;
    this.clearSel();
    for (const p of this.viewer.pages) p.layers.querySelector('.editlayer')?.remove();
    if (on) for (const p of this.viewer.pages) if (p.img) this.ensure(p);
  }

  async data(i) {
    const c = this.cache.get(i);
    if (c && c.rev === this.tab.rev && c.paraMode === (settings.editParagraphs !== false)) return c;
    const paraMode = settings.editParagraphs !== false;
    const [lines, objs] = await Promise.all([bridge.call(paraMode ? 'paragraphs' : 'text_lines', { doc: this.tab.id, page: i }), bridge.call('objects', { doc: this.tab.id, page: i })]);
    const d = { rev: this.tab.rev, lines, objs, paraMode };
    this.cache.set(i, d);
    return d;
  }

  async ensure(p) {
    const existing = p.layers.querySelector('.editlayer');
    if (existing && existing.dataset.rev === String(this.tab.rev) && existing.dataset.para === String(settings.editParagraphs !== false)) return;
    const d = await this.data(p.i);
    if (!this.active) return;
    p.layers.querySelector('.editlayer')?.remove();
    const layer = h(`<div class="editlayer" data-rev="${this.tab.rev}" data-para="${d.paraMode}"></div>`);
    // images & vector objects first (below text boxes)
    for (const o of d.objs) {
      if (o.kind !== 'image' && o.kind !== 'path' && o.kind !== 'form') continue;
      if (o.rect.w > p.w * 0.98 && o.rect.h > p.h * 0.98) continue; // full-page backgrounds
      if (o.rect.w < 1.5 && o.rect.h < 1.5) continue;
      const b = h(`<div class="ob obj" title="${o.kind === 'image' ? 'Image' : 'Graphic'} — drag to move"></div>`);
      Object.assign(b.style, { left: `${o.rect.x}px`, top: `${o.rect.y}px`, width: `${Math.max(o.rect.w, 2)}px`, height: `${Math.max(o.rect.h, 2)}px` });
      b.onpointerdown = (e) => this.startObjDrag(e, p, o, b);
      layer.appendChild(b);
    }
    for (const ln of d.lines) {
      const tip = ln.invisible ? 'Scanned text (OCR) — click to edit' : `Click to edit: ${esc(ln.font.name)} ${ln.size.toFixed(1)}pt`;
      const b = h(`<div class="ob text ${ln.invisible ? 'ocr' : ''} ${ln.lines?.length > 1 ? 'para' : ''}" title="${tip}"></div>`);
      Object.assign(b.style, { left: `${ln.rect.x - 1}px`, top: `${ln.rect.y - 1}px`, width: `${ln.rect.w + 2}px`, height: `${ln.rect.h + 2}px` });
      b.onpointerdown = (e) => this.startTextDrag(e, p, ln, b);
      layer.appendChild(b);
    }
    layer.onpointerdown = (e) => {
      if (e.target === layer) {
        if (this.tab.tool === 'addtext') this.newText(p, this.viewer.pointAt(e, p.el));
        else this.clearSel();
      }
    };
    p.layers.appendChild(layer);
  }

  clearSel() {
    this.sel = null;
    document.querySelectorAll('.editlayer .ob.sel').forEach((e) => e.classList.remove('sel'));
    document.querySelectorAll('.edit-ctx').forEach((e) => e.remove());
    this.viewer.pages.forEach((p) => p.layers.querySelectorAll('.handle').forEach((e) => e.remove()));
  }

  // ---- text: click edits in place, drag moves the line
  startTextDrag(e, p, ln, box) {
    e.stopPropagation();
    if (this.tab.tool === 'addtext') return this.newText(p, this.viewer.pointAt(e, p.el));
    const start = { x: e.clientX, y: e.clientY };
    let moved = false;
    const mv = (ev) => {
      const dx = (ev.clientX - start.x) / this.viewer.zoom;
      const dy = (ev.clientY - start.y) / this.viewer.zoom;
      if (Math.abs(dx) + Math.abs(dy) > 3) moved = true;
      if (moved) box.style.transform = `translate(${dx}px, ${dy}px)`;
    };
    const upx = async (ev) => {
      window.removeEventListener('pointermove', mv);
      window.removeEventListener('pointerup', upx);
      // paragraphs and OCR text re-wrap in the engine; single visible lines edit 1:1
      if (!moved) return ln.lines || ln.invisible ? this.editPara(p, ln.lines ? ln : { ...ln, lines: [{ ids: ln.ids, text: ln.text, rect: ln.rect }], leading: ln.size * 1.2 }, box) : this.editLine(p, ln, box);
      const dx = (ev.clientX - start.x) / this.viewer.zoom;
      const dy = (ev.clientY - start.y) / this.viewer.zoom;
      await this.tab.engineOp(() => bridge.call('move_objects', { doc: this.tab.id, page: p.i, ids: ln.lines ? ln.lines.flatMap((l) => l.ids) : ln.ids, dx, dy }), [p.i]);
    };
    window.addEventListener('pointermove', mv);
    window.addEventListener('pointerup', upx);
  }

  editLine(p, ln, box) {
    this.clearSel();
    document.querySelectorAll('.inline-editor').forEach((x) => x.blur());
    const bg = sampleBg(p, ln.rect, this.viewer.zoom);
    const ed = h('<div class="inline-editor" contenteditable="true" spellcheck="false"></div>');
    ed.textContent = ln.text;
    const style = { size: ln.size, color: ln.color, bold: ln.font.bold, italic: ln.font.italic, family: null };
    const apply = () => {
      ed.style.cssText = `left:${ln.rect.x}px;top:${ln.rect.y - ln.size * 0.08}px;min-width:${ln.rect.w}px;height:${ln.rect.h + ln.size * 0.16}px;font-size:${style.size}px;line-height:${ln.rect.h + ln.size * 0.16}px;font-family:${style.family ? `'${style.family}', sans-serif` : cssFontFor(ln.font)};font-weight:${style.bold ? 700 : 400};font-style:${style.italic ? 'italic' : 'normal'};color:${style.color};background:${bg}`;
    };
    apply();
    p.layers.appendChild(ed);
    box.style.visibility = 'hidden';
    // floating style bar
    const bar = h(`<div class="ctxbar edit-ctx">
      <button class="iconbtn" data-a="smaller" title="Smaller">A−</button><span class="small" data-v="size">${style.size.toFixed(1)}</span><button class="iconbtn" data-a="bigger" title="Larger">A+</button>
      <button class="iconbtn ${style.bold ? 'on' : ''}" data-a="bold" title="Bold">${icon('bold')}</button>
      <button class="iconbtn ${style.italic ? 'on' : ''}" data-a="italic" title="Italic">${icon('italic')}</button>
      <input type="color" data-a="color" value="${/^#/.test(style.color) ? style.color : '#000000'}" title="Text colour">
      <button class="iconbtn" data-a="ok" title="Apply (Enter)">${icon('check')}</button>
      <button class="iconbtn" data-a="cancel" title="Cancel (Esc)">${icon('close')}</button></div>`);
    document.body.appendChild(bar);
    const pos = () => {
      const r = ed.getBoundingClientRect();
      bar.style.left = `${Math.max(8, Math.min(innerWidth - bar.offsetWidth - 8, r.left))}px`;
      bar.style.top = `${Math.max(56, r.top - bar.offsetHeight - 8)}px`;
    };
    pos();
    let cancelled = false;
    let done = false;
    bar.onpointerdown = (e) => {
      if (e.target.tagName !== 'INPUT') e.preventDefault();
    };
    bar.onclick = (e) => {
      const a = e.target.closest('[data-a]')?.dataset.a;
      if (a === 'smaller') style.size = Math.max(3, style.size - 0.5);
      if (a === 'bigger') style.size += 0.5;
      if (a === 'bold') style.bold = !style.bold;
      if (a === 'italic') style.italic = !style.italic;
      if (a === 'ok') return ed.blur();
      if (a === 'cancel') {
        cancelled = true;
        return ed.blur();
      }
      bar.querySelector('[data-v=size]').textContent = style.size.toFixed(1);
      bar.querySelector('[data-a=bold]').classList.toggle('on', style.bold);
      bar.querySelector('[data-a=italic]').classList.toggle('on', style.italic);
      apply();
      ed.focus();
    };
    bar.querySelector('[data-a=color]').oninput = (e) => {
      style.color = e.target.value;
      apply();
    };
    const finish = async () => {
      if (done) return;
      done = true;
      const text = ed.textContent.replace(/\n/g, ' ');
      ed.remove();
      bar.remove();
      box.style.visibility = '';
      if (cancelled) return;
      const changed = text !== ln.text || Math.abs(style.size - ln.size) > 0.01 || style.color !== ln.color || style.bold !== ln.font.bold || style.italic !== ln.font.italic;
      if (!changed) return;
      const st = {};
      if (Math.abs(style.size - ln.size) > 0.01) st.size = style.size;
      if (style.color !== ln.color) st.color = style.color;
      if (style.bold !== ln.font.bold) st.bold = style.bold;
      if (style.italic !== ln.font.italic) st.italic = style.italic;
      try {
        const r = await this.tab.engineOp(() => bridge.call('edit_text', { doc: this.tab.id, page: p.i, ids: ln.ids, text, style: st }), [p.i]);
        if (r && !r.kept_font) toast(`Embedded font lacked some characters — matched with ${r.font_used}`, '', 4200);
      } catch (err) {
        toastErr(err);
      }
    };
    ed.addEventListener('blur', () => setTimeout(() => !bar.matches(':hover') || done ? finish() : null, 0));
    ed.addEventListener('focusout', (e) => {
      if (!bar.contains(e.relatedTarget)) finish();
    });
    ed.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter') {
        e.preventDefault();
        ed.blur();
      }
      if (e.key === 'Escape') {
        cancelled = true;
        ed.blur();
      }
    });
    ed.focus();
    const range = document.createRange();
    range.selectNodeContents(ed);
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(range);
  }

  /** Floating style bar shared by the line and paragraph editors. */
  styleBar(ed, style, apply, onCancel) {
    const bar = h(`<div class="ctxbar edit-ctx">
      <button class="iconbtn" data-a="smaller" title="Smaller">A−</button><span class="small" data-v="size">${style.size.toFixed(1)}</span><button class="iconbtn" data-a="bigger" title="Larger">A+</button>
      <button class="iconbtn ${style.bold ? 'on' : ''}" data-a="bold" title="Bold">${icon('bold')}</button>
      <button class="iconbtn ${style.italic ? 'on' : ''}" data-a="italic" title="Italic">${icon('italic')}</button>
      <input type="color" data-a="color" value="${/^#/.test(style.color) ? style.color : '#000000'}" title="Text colour">
      <button class="iconbtn" data-a="ok" title="Apply (Enter)">${icon('check')}</button>
      <button class="iconbtn" data-a="cancel" title="Cancel (Esc)">${icon('close')}</button></div>`);
    document.body.appendChild(bar);
    const r = ed.getBoundingClientRect();
    bar.style.left = `${Math.max(8, Math.min(innerWidth - bar.offsetWidth - 8, r.left))}px`;
    bar.style.top = `${Math.max(56, r.top - bar.offsetHeight - 8)}px`;
    bar.onpointerdown = (e) => {
      if (e.target.tagName !== 'INPUT') e.preventDefault();
    };
    bar.onclick = (e) => {
      const a = e.target.closest('[data-a]')?.dataset.a;
      if (!a || a === 'color') return;
      if (a === 'smaller') style.size = Math.max(3, style.size - 0.5);
      if (a === 'bigger') style.size += 0.5;
      if (a === 'bold') style.bold = !style.bold;
      if (a === 'italic') style.italic = !style.italic;
      if (a === 'ok') return ed.blur();
      if (a === 'cancel') {
        onCancel();
        return ed.blur();
      }
      bar.querySelector('[data-v=size]').textContent = style.size.toFixed(1);
      bar.querySelector('[data-a=bold]').classList.toggle('on', style.bold);
      bar.querySelector('[data-a=italic]').classList.toggle('on', style.italic);
      apply();
      ed.focus();
    };
    bar.querySelector('[data-a=color]').oninput = (e) => {
      style.color = e.target.value;
      apply();
    };
    return bar;
  }

  /** Edit a whole paragraph: the text re-wraps inside the paragraph's own width. */
  editPara(p, para, box) {
    this.clearSel();
    document.querySelectorAll('.inline-editor').forEach((x) => x.blur());
    const bg = sampleBg(p, para.lines[0].rect, this.viewer.zoom);
    const ed = h('<div class="inline-editor para" contenteditable="true" spellcheck="false"></div>');
    // Every original line starts on its own row, exactly as on the page. Those row breaks are
    // "soft" (the text flows across them again when applied); Shift+Enter adds a hard break.
    const original = para.lines.map((l) => l.text.trim().replace(/\s+/g, ' '));
    original.forEach((row, i) => {
      if (i) ed.appendChild(h('<br data-soft="1">'));
      ed.appendChild(document.createTextNode(row));
    });
    const readText = () => {
      let out = '';
      const walk = (n) => {
        for (const c of n.childNodes) {
          if (c.nodeType === 3) out += c.nodeValue;
          else if (c.nodeName === 'BR') out += c.dataset.soft ? ' ' : '\n';
          else {
            if (out && !out.endsWith('\n')) out += '\n';
            walk(c);
          }
        }
      };
      walk(ed);
      return out.replace(/\u00a0/g, ' ').replace(/[ \t]+/g, ' ').replace(/ ?\n ?/g, '\n').replace(/\n+$/, '').trim();
    };
    const orig = { size: para.size, color: para.color, bold: !!para.font.bold, italic: !!para.font.italic };
    const style = { ...orig };
    const lead = Math.max(para.leading || 0, para.size * 1.05);
    const top = para.lines[0].rect.y - Math.max(0, (lead - para.lines[0].rect.h) / 2);
    const apply = () => {
      const k = style.size / orig.size;
      ed.style.cssText = `left:${para.rect.x}px;top:${top}px;min-width:${para.rect.w}px;min-height:${para.rect.h}px;font-size:${style.size}px;line-height:${lead * k}px;font-family:${para.invisible ? "'Arial', 'Liberation Sans', sans-serif" : cssFontFor(para.font)};font-weight:${style.bold ? 700 : 400};font-style:${style.italic ? 'italic' : 'normal'};color:${para.invisible && style.color === orig.color ? '#111' : style.color};background:${bg}`;
    };
    apply();
    p.layers.appendChild(ed);
    box.style.visibility = 'hidden';
    let cancelled = false;
    let done = false;
    const bar = this.styleBar(ed, style, apply, () => (cancelled = true));
    const finish = async () => {
      if (done) return;
      done = true;
      const text = readText();
      ed.remove();
      bar.remove();
      box.style.visibility = '';
      if (cancelled) return;
      const st = {};
      if (Math.abs(style.size - orig.size) > 0.01) st.size = style.size;
      if (style.color !== orig.color) st.color = style.color;
      if (style.bold !== orig.bold) st.bold = style.bold;
      if (style.italic !== orig.italic) st.italic = style.italic;
      if (text === original.join(' ') && !Object.keys(st).length) return;
      try {
        const r = await this.tab.engineOp(() => bridge.call('edit_paragraph', { doc: this.tab.id, page: p.i, lines: para.lines.map((l) => l.ids), text, style: st }), [p.i]);
        if (!r) return;
        if (r.revealed) toast(`Scanned text replaced with real text (${r.font_used}) — check that it matches the page`, '', 5200);
        else if (!r.kept_font) toast(`Embedded font lacked some characters — matched with ${r.font_used}`, '', 4200);
        else if (r.overlaps) toast('The paragraph now runs into the content below it — there was no room to move that down. Shorten the text, reduce the size or drag the paragraph.', '', 6500);
        else if (r.shifted) toast(`Paragraph re-wrapped: ${r.lines_before} → ${r.lines_after} lines. The content below moved down to make room.`, '', 3800);
        else if (r.lines_after !== r.lines_before) toast(`Paragraph re-wrapped: ${r.lines_before} → ${r.lines_after} lines`, '', 2600);
      } catch (err) {
        toastErr(err);
      }
    };
    ed.addEventListener('blur', () => setTimeout(() => (!bar.matches(':hover') || done ? finish() : null), 0));
    ed.addEventListener('focusout', (e) => {
      if (!bar.contains(e.relatedTarget)) finish();
    });
    ed.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        ed.blur();
      } else if (e.key === 'Enter') {
        // plain line break instead of the browser's <div> wrapping
        e.preventDefault();
        document.execCommand('insertLineBreak');
      }
      if (e.key === 'Escape') {
        cancelled = true;
        ed.blur();
      }
    });
    ed.addEventListener('paste', (e) => {
      e.preventDefault();
      document.execCommand('insertText', false, (e.clipboardData?.getData('text/plain') || '').replace(/\r/g, ''));
    });
    ed.focus();
    // caret at the click position when possible, otherwise at the end
    const s = getSelection();
    const range = document.createRange();
    range.selectNodeContents(ed);
    range.collapse(false);
    s.removeAllRanges();
    s.addRange(range);
  }

  newText(p, pt) {
    const st = this.tab.toolProps.addtext || { size: 12, color: '#000000', family: 'Montserrat' };
    const ed = h('<div class="inline-editor" contenteditable="true"></div>');
    ed.style.cssText = `left:${pt.x}px;top:${pt.y - st.size * 0.6}px;min-width:60px;font-size:${st.size}px;font-family:'${st.family}',sans-serif;color:${st.color};background:rgba(255,255,255,.7);white-space:pre`;
    p.layers.appendChild(ed);
    setTimeout(() => ed.focus(), 10);
    const finish = async () => {
      const text = ed.innerText.trim();
      ed.remove();
      if (!text) return;
      await this.tab.engineOp(() => bridge.call('add_text', { doc: this.tab.id, page: p.i, x: pt.x, y: pt.y - st.size * 0.6, text, family: st.family, size: st.size, color: st.color }), [p.i]).catch(toastErr);
    };
    ed.addEventListener('blur', finish, { once: true });
    ed.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Escape') ed.blur();
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) ed.blur();
    });
  }

  // ---- objects: select, move, resize, delete, replace
  startObjDrag(e, p, o, box) {
    e.stopPropagation();
    e.preventDefault();
    this.selectObj(p, o, box);
    const start = { x: e.clientX, y: e.clientY };
    let moved = false;
    const mv = (ev) => {
      const dx = (ev.clientX - start.x) / this.viewer.zoom;
      const dy = (ev.clientY - start.y) / this.viewer.zoom;
      if (Math.abs(dx) + Math.abs(dy) > 2) moved = true;
      if (moved) {
        box.style.transform = `translate(${dx}px,${dy}px)`;
        p.layers.querySelectorAll('.handle').forEach((hd) => (hd.style.transform = `translate(${dx}px,${dy}px)`));
      }
    };
    const upx = async (ev) => {
      window.removeEventListener('pointermove', mv);
      window.removeEventListener('pointerup', upx);
      if (!moved) return;
      const dx = (ev.clientX - start.x) / this.viewer.zoom;
      const dy = (ev.clientY - start.y) / this.viewer.zoom;
      this.clearSel();
      await this.tab.engineOp(() => bridge.call('move_objects', { doc: this.tab.id, page: p.i, ids: [o.idx], dx, dy }), [p.i]).catch(toastErr);
    };
    window.addEventListener('pointermove', mv);
    window.addEventListener('pointerup', upx);
  }

  selectObj(p, o, box) {
    this.clearSel();
    this.sel = { p, o };
    box.classList.add('sel');
    // resize handle (bottom-right) keeps aspect for images
    const hd = h('<div class="handle" title="Resize"></div>');
    Object.assign(hd.style, { left: `${o.rect.x + o.rect.w - 6 / this.viewer.zoom}px`, top: `${o.rect.y + o.rect.h - 6 / this.viewer.zoom}px`, width: `${12 / this.viewer.zoom}px`, height: `${12 / this.viewer.zoom}px`, cursor: 'nwse-resize' });
    hd.onpointerdown = (e) => {
      e.stopPropagation();
      e.preventDefault();
      const s0 = { x: e.clientX, y: e.clientY };
      const mv = (ev) => {
        const k = Math.max(0.05, 1 + ((ev.clientX - s0.x) / this.viewer.zoom) / o.rect.w);
        box.style.width = `${o.rect.w * k}px`;
        box.style.height = `${o.rect.h * (o.kind === 'image' ? k : 1 + ((ev.clientY - s0.y) / this.viewer.zoom) / o.rect.h)}px`;
      };
      const upx = async () => {
        window.removeEventListener('pointermove', mv);
        window.removeEventListener('pointerup', upx);
        const to = { x: o.rect.x, y: o.rect.y, w: parseFloat(box.style.width), h: parseFloat(box.style.height) };
        this.clearSel();
        await this.tab.engineOp(() => bridge.call('resize_objects', { doc: this.tab.id, page: p.i, ids: [o.idx], from: o.rect, to }), [p.i]).catch(toastErr);
      };
      window.addEventListener('pointermove', mv);
      window.addEventListener('pointerup', upx);
    };
    p.layers.appendChild(hd);
    const bar = h('<div class="ctxbar edit-ctx"></div>');
    const add = (ic, title, fn) => {
      const b = h(`<button class="iconbtn" title="${title}">${icon(ic)}</button>`);
      b.onclick = fn;
      bar.appendChild(b);
    };
    if (o.kind === 'image') {
      add('image', 'Replace image', async () => {
        const f = await bridge.pickImages(false);
        if (!f.length) return;
        this.clearSel();
        await this.tab.engineOp(() => bridge.call('replace_image', { doc: this.tab.id, page: p.i, idx: o.idx, path: f[0].path }), [p.i]).catch(toastErr);
      });
      add('download', 'Save image as…', async () => {
        const t = await bridge.saveTarget(`image-p${p.i + 1}.png`, 'png');
        if (!t) return;
        await bridge.call('extract_image', { doc: this.tab.id, page: p.i, idx: o.idx, out: t.path }).catch(toastErr);
        await bridge.finishSave(t);
      });
    } else {
      const c = h('<input type="color" title="Colour" value="#000000">');
      c.onchange = () => {
        this.clearSel();
        this.tab.engineOp(() => bridge.call('recolor_objects', { doc: this.tab.id, page: p.i, ids: [o.idx], color: c.value, stroke: true }), [p.i]).catch(toastErr);
      };
      bar.appendChild(c);
    }
    add('trash', 'Delete', async () => {
      this.clearSel();
      await this.tab.engineOp(() => bridge.call('delete_objects', { doc: this.tab.id, page: p.i, ids: [o.idx] }), [p.i]).catch(toastErr);
    });
    document.body.appendChild(bar);
    const r = box.getBoundingClientRect();
    bar.style.left = `${Math.max(8, Math.min(innerWidth - bar.offsetWidth - 8, r.left))}px`;
    bar.style.top = `${Math.max(56, r.top - bar.offsetHeight - 10)}px`;
  }

  async deleteSelected() {
    if (!this.sel) return false;
    const { p, o } = this.sel;
    this.clearSel();
    await this.tab.engineOp(() => bridge.call('delete_objects', { doc: this.tab.id, page: p.i, ids: [o.idx] }), [p.i]).catch(toastErr);
    return true;
  }
}

export class FormLayer {
  constructor(tab, viewer, app) {
    this.tab = tab;
    this.viewer = viewer;
    this.app = app;
    this.active = false;
    this.cache = new Map();
    viewer.on('pagevisible', (p) => this.active && this.ensure(p));
  }
  setActive(on) {
    this.active = on;
    for (const p of this.viewer.pages) p.layers.querySelector('.formlayer')?.remove();
    if (on) for (const p of this.viewer.pages) if (p.img) this.ensure(p);
  }
  /** Calculations and button actions of this form (read once, again after the document's structure changes). */
  logic() {
    const rev = this.tab.logicRev ?? 0;
    if (!this._logic || this._logicRev !== rev) {
      this._logicRev = rev;
      this._logic = bridge.call('form_logic', { doc: this.tab.id }).catch(() => ({ calcs: [], buttons: {}, scripts: 0 }));
      this._logic.then((l) => {
        if (l.scripts && this.active) toast(`This form has ${l.scripts} script${l.scripts > 1 ? 's' : ''} that ChillPDF does not run. Simple totals still update.`, '', 6000);
      });
    }
    return this._logic;
  }
  rebuild() {
    for (const p of this.viewer.pages) p.layers.querySelector('.formlayer')?.remove();
    if (this.active) for (const p of this.viewer.pages) if (p.img) this.ensure(p);
  }
  async ensure(p) {
    const ex = p.layers.querySelector('.formlayer');
    if (ex && ex.dataset.rev === String(this.tab.formRev ?? 0)) return;
    const [fields, logic] = await Promise.all([bridge.call('fields', { doc: this.tab.id, page: p.i }).catch(() => []), this.logic()]);
    if (!this.active) return;
    p.layers.querySelector('.formlayer')?.remove();
    if (!fields.length) return;
    const layer = h(`<div class="formlayer" data-rev="${this.tab.formRev ?? 0}"></div>`);
    for (const f of fields) {
      let inp;
      const r = f.rect;
      const fs = Math.max(6, Math.min(r.h * 0.65, 14));
      if (f.kind === 'text') {
        inp = f.multiline ? h('<textarea class="ff"></textarea>') : h(`<input class="ff" type="${f.password ? 'password' : 'text'}">`);
        inp.value = f.value;
        inp.onchange = () => this.set(p, f, { value: inp.value });
      } else if (f.kind === 'checkbox' || f.kind === 'radio') {
        inp = h(`<input class="ff" type="checkbox" ${f.checked ? 'checked' : ''}>`);
        inp.onchange = () => this.set(p, f, { checked: inp.checked });
      } else if (f.kind === 'list') {
        inp = h(`<select class="ff fflist" size="${Math.max(2, f.options.length)}">${f.options.map((o) => `<option ${o === f.value ? 'selected' : ''}>${esc(o)}</option>`).join('')}</select>`);
        inp.onchange = () => this.set(p, f, { value: inp.value });
      } else if (f.kind === 'combo') {
        inp = h(`<select class="ff">${['', ...f.options].map((o) => `<option ${o === f.value ? 'selected' : ''}>${esc(o)}</option>`).join('')}</select>`);
        inp.onchange = () => this.set(p, f, { value: inp.value });
      } else if (f.kind === 'button') {
        inp = h('<button class="ff ffbtn" type="button"></button>');
        inp.onclick = () => this.press(p, f, logic.buttons?.[f.name]);
      } else if (f.kind === 'signature') {
        inp = h(`<button class="ff" style="font-size:${fs}px;cursor:pointer">✍ Sign here</button>`);
        inp.onclick = () => this.app.signField?.(this.tab, p.i, f.rect);
      } else continue;
      inp.title = f.tooltip || f.name;
      inp.dataset.name = f.name;
      inp.dataset.kind = f.kind;
      if (f.readonly && f.kind !== 'button') inp.disabled = true;
      Object.assign(inp.style, { left: `${r.x}px`, top: `${r.y}px`, width: `${r.w}px`, height: `${r.h}px`, fontSize: `${f.kind === 'list' ? Math.min(fs, 11) : fs}px` });
      layer.appendChild(inp);
    }
    p.layers.appendChild(layer);
  }
  async set(p, f, v) {
    try {
      const { calcs } = await this.logic();
      const res = await this.tab.engineOp(() => bridge.call('set_field', { doc: this.tab.id, page: p.i, annot: f.annot, ...v, calcs }), [p.i], { keepForms: true });
      if (f.kind === 'radio' && v.checked) {
        // the other options of the group switch off
        for (const o of this.inputs(f.name)) if (o.dataset.kind === 'radio' && !(o.style.left === `${f.rect.x}px` && o.style.top === `${f.rect.y}px`)) o.checked = false;
      }
      this.applyRecalc(res, p.i);
    } catch (e) {
      toastErr(e);
    }
  }
  inputs(name) {
    return [...this.viewer.el.querySelectorAll('.formlayer .ff')].filter((x) => x.dataset.name === name);
  }
  /** Show freshly worked-out values and repaint the pages they sit on. */
  applyRecalc(res, donePage) {
    if (!res) return;
    for (const [name, value] of Object.entries(res.values || {})) for (const inp of this.inputs(name)) if ('value' in inp) inp.value = value;
    const pages = (res.pages || []).filter((i) => i !== donePage);
    if (pages.length) this.viewer.invalidate(pages);
  }
  /** A push button was pressed: run its action the way a desktop viewer would. */
  async press(p, f, act) {
    const t = this.tab;
    try {
      switch (act?.kind) {
        case 'reset': {
          if (!(await confirmBox('Clear the form?', 'Every field goes back to its starting value. You can undo this.', 'Clear form'))) return;
          const { calcs } = await this.logic();
          await t.engineOp(() => bridge.call('press_button', { doc: t.id, page: p.i, annot: f.annot, calcs }), undefined, { keepForms: true });
          this.rebuild();
          break;
        }
        case 'print':
          return this.app.printDoc?.(t);
        case 'uri':
          return act.url ? this.app.followLink?.(t, { url: act.url }) : undefined;
        case 'goto':
          if (act.page != null) t.viewer.goto(act.page, true);
          break;
        case 'named': {
          const cur = t.viewer.cur;
          const last = t.info.pages.length - 1;
          const to = { NextPage: Math.min(cur + 1, last), PrevPage: Math.max(cur - 1, 0), FirstPage: 0, LastPage: last }[act.name];
          if (to != null) t.viewer.goto(to, true);
          else toast('ChillPDF cannot run this button’s action');
          break;
        }
        case 'submit': {
          const url = act.url || '';
          if (/^mailto:/i.test(url)) {
            if (await confirmBox('Send this form by e-mail?', `<div class="small">ChillPDF opens your mail app addressed to <b>${esc(url.replace(/^mailto:/i, '').split('?')[0])}</b>.<br><br>The form is <b>not attached automatically</b>: save it first, then attach the saved file to the message.</div>`, 'Open mail app')) bridge.openExternal(url);
          } else await modal({ title: 'Sending online is not supported', body: h(`<div class="small">This button sends the form to a web address${url ? ` (<span style="word-break:break-all">${esc(url)}</span>)` : ''}. ChillPDF does not submit forms online.<br><br>Save the filled form and send the file yourself.</div>`) });
          break;
        }
        case 'script':
          toast('This button runs a script, which ChillPDF does not support');
          break;
        default:
          toast('This button has no action ChillPDF can run');
      }
    } catch (e) {
      toastErr(e);
    }
  }
}
