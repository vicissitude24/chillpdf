// Page organiser: thumbnail grid with multi-select, drag-to-reorder, rotate, delete,
// duplicate, extract and insert. Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { h, esc, toast, toastErr, withBusy } from './ui.js';
import * as tools from './tools.js';

let app;
export function init(a) {
  app = a;
}

export function open(t) {
  if (t.organizerEl) return;
  const host = t.viewer.el.parentElement;
  const wrap = h(`<div style="position:absolute;inset:0;display:flex;flex-direction:column;background:var(--canvas);z-index:28">
    <div class="row" style="padding:8px 12px;background:var(--panel);border-bottom:1px solid var(--line);flex-wrap:wrap;gap:4px">
      <b class="grow">Organize pages</b>
      <span class="small muted selcount"></span>
      <button class="btn sm" data-a="all">Select all</button>
      <button class="iconbtn" data-a="rotl" title="Rotate left">${icon('rotatel')}</button>
      <button class="iconbtn" data-a="rotr" title="Rotate right">${icon('rotate')}</button>
      <button class="iconbtn" data-a="dup" title="Duplicate">${icon('copy')}</button>
      <button class="iconbtn" data-a="extract" title="Extract to new file">${icon('extract')}</button>
      <button class="iconbtn" data-a="del" title="Delete">${icon('trash')}</button>
      <button class="iconbtn" data-a="blank" title="Insert blank page">${icon('pageplus')}</button>
      <button class="iconbtn" data-a="file" title="Insert from file">${icon('plus')}</button>
      <button class="btn sm primary" data-a="done">Done</button>
    </div>
    <div class="organizer"></div></div>`);
  host.appendChild(wrap);
  t.organizerEl = wrap;
  const grid = wrap.querySelector('.organizer');
  const sel = new Set([t.viewer.cur]);
  let dragFrom = null;

  const draw = () => {
    grid.innerHTML = '';
    t.info.pages.forEach((p, i) => {
      const s = Math.min(140 / p.w, 180 / p.h);
      const card = h(`<div class="org-page ${sel.has(i) ? 'sel' : ''}" draggable="true" data-i="${i}"><div class="pv"><img loading="lazy" src="${bridge.renderUrl(t.id, i, s * (devicePixelRatio || 1), t.rev)}" width="${Math.round(p.w * s)}" height="${Math.round(p.h * s)}" draggable="false"></div><div class="lbl">${i + 1}</div></div>`);
      card.onclick = (e) => {
        if (e.shiftKey && sel.size) {
          const last = [...sel].pop();
          for (let k = Math.min(last, i); k <= Math.max(last, i); k++) sel.add(k);
        } else if (e.ctrlKey || e.metaKey || bridge.isMobile) {
          sel.has(i) ? sel.delete(i) : sel.add(i);
        } else {
          sel.clear();
          sel.add(i);
        }
        refresh();
      };
      card.ondblclick = () => {
        close();
        t.viewer.goto(i);
      };
      card.ondragstart = (e) => {
        dragFrom = sel.has(i) ? [...sel].sort((a, b) => a - b) : [i];
        e.dataTransfer.effectAllowed = 'move';
      };
      card.ondragover = (e) => {
        e.preventDefault();
        grid.querySelectorAll('.drop-before').forEach((x) => x.classList.remove('drop-before'));
        card.classList.add('drop-before');
      };
      card.ondrop = async (e) => {
        e.preventDefault();
        card.classList.remove('drop-before');
        if (!dragFrom) return;
        await movePages(dragFrom, i);
        dragFrom = null;
      };
      grid.appendChild(card);
    });
    // drop at end
    const end = h('<div style="min-height:180px"></div>');
    end.ondragover = (e) => e.preventDefault();
    end.ondrop = async () => {
      if (dragFrom) await movePages(dragFrom, t.info.pages.length);
      dragFrom = null;
    };
    grid.appendChild(end);
    refresh();
  };
  const refresh = () => {
    grid.querySelectorAll('.org-page').forEach((c) => c.classList.toggle('sel', sel.has(+c.dataset.i)));
    wrap.querySelector('.selcount').textContent = `${sel.size} selected`;
  };
  const movePages = async (pages, before) => {
    const n = t.info.pages.length;
    const rest = [...Array(n).keys()].filter((i) => !pages.includes(i));
    const insertAt = rest.filter((i) => i < before).length;
    const order = [...rest.slice(0, insertAt), ...pages, ...rest.slice(insertAt)];
    if (order.every((v, k) => v === k)) return;
    const inv = new Map(order.map((old, idx) => [old, idx]));
    await t.engineOp(() => bridge.call('reorder', { doc: t.id, order }), 'structure', { remap: (i) => inv.get(i) });
    sel.clear();
    pages.forEach((_, k) => sel.add(insertAt + k));
    draw();
  };
  const close = () => {
    wrap.remove();
    t.organizerEl = null;
  };
  wrap.onclick = async (e) => {
    const a = e.target.closest('[data-a]')?.dataset.a;
    if (!a) return;
    const pages = [...sel].sort((x, y) => x - y);
    try {
      if (a === 'done') return close();
      if (a === 'all') {
        t.info.pages.forEach((_, i) => sel.add(i));
        return refresh();
      }
      if (!pages.length && !['blank', 'file'].includes(a)) return toast('Select pages first');
      if (a === 'rotl' || a === 'rotr') await tools.rotatePages(t, pages, a === 'rotr' ? 90 : -90);
      if (a === 'del') {
        if (pages.length >= t.info.pages.length) return toast('Cannot delete every page');
        await tools.deletePages(t, pages);
        sel.clear();
      }
      if (a === 'dup') {
        await withBusy('Duplicating…', () => t.engineOp(() => bridge.call('duplicate_pages', { doc: t.id, pages }), 'structure', { remap: (i) => i + pages.filter((p) => p < i).length }));
      }
      if (a === 'extract') {
        const tg = await bridge.saveTarget(`${t.name.replace(/\.pdf$/i, '')} (extract).pdf`);
        if (!tg) return;
        await bridge.call('extract_pages', { doc: t.id, pages, out: tg.path });
        await bridge.finishSave(tg);
        toast(`${pages.length} page(s) extracted`, 'ok');
      }
      if (a === 'blank') {
        const at = pages.length ? pages[pages.length - 1] + 1 : t.info.pages.length;
        const p = t.info.pages[Math.max(0, at - 1)];
        await t.engineOp(() => bridge.call('insert_blank', { doc: t.id, at, w: p.w, h: p.h }), 'structure', { remap: (i) => (i >= at ? i + 1 : i) });
      }
      if (a === 'file') {
        t.viewer.cur = pages.length ? pages[pages.length - 1] : t.info.pages.length - 1;
        await tools.insertFile(t);
      }
      draw();
    } catch (err) {
      toastErr(err);
    }
  };
  draw();
}
