// UI helpers: dialogs, toasts, menus, progress. Author: Jorge Maravilla
import { icon } from './icons.js';

export const $ = (sel, root = document) => root.querySelector(sel);
export const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
export function h(html) {
  const t = document.createElement('template');
  t.innerHTML = html.trim();
  return t.content.firstElementChild;
}
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

let toastWrap;
export function toast(msg, kind = '', ms = 2600) {
  if (!toastWrap) {
    toastWrap = h('<div class="toasts"></div>');
    document.body.appendChild(toastWrap);
  }
  const t = h(`<div class="toast ${kind}">${esc(msg)}</div>`);
  toastWrap.appendChild(t);
  setTimeout(() => t.remove(), ms);
}
export const toastErr = (e) => toast(e?.message || String(e), 'err', 5000);

/** Generic modal. `body` is an element or HTML string. Buttons: [{label, kind, value, close}] */
export function modal({ title, body, buttons = [{ label: 'Close', value: null }], wide = false, onOpen, dismissable = true }) {
  return new Promise((resolve) => {
    const bd = h('<div class="backdrop"></div>');
    const m = h(`<div class="modal ${wide ? 'wide' : ''}" role="dialog" aria-modal="true">
      <header><span class="grow">${esc(title)}</span><button class="iconbtn x" aria-label="Close">${icon('close')}</button></header>
      <div class="body"></div><footer></footer></div>`);
    const b = $('.body', m);
    if (typeof body === 'string') b.innerHTML = body;
    else if (body) b.appendChild(body);
    const close = (v) => {
      document.removeEventListener('keydown', onKey);
      bd.remove();
      resolve(v);
    };
    const ctl = { close, el: m, body: b };
    for (const btn of buttons) {
      const e = h(`<button class="btn ${btn.kind || ''}">${esc(btn.label)}</button>`);
      e.onclick = async () => {
        if (btn.action) {
          try {
            const r = await btn.action(ctl);
            if (r === false) return;
            close(r === undefined ? btn.value : r);
          } catch (err) {
            toastErr(err);
          }
        } else close(btn.value);
      };
      $('footer', m).appendChild(e);
    }
    $('.x', m).onclick = () => close(null);
    const onKey = (ev) => {
      if (ev.key === 'Escape' && dismissable) close(null);
      if (ev.key === 'Enter' && ev.target.tagName !== 'TEXTAREA') {
        const prim = $('footer .btn.primary', m);
        if (prim) {
          ev.preventDefault();
          prim.click();
        }
      }
    };
    document.addEventListener('keydown', onKey);
    bd.addEventListener('pointerdown', (ev) => {
      if (ev.target === bd && dismissable) close(null);
    });
    bd.appendChild(m);
    document.body.appendChild(bd);
    onOpen?.(ctl);
    // put the cursor in the first field, unless it is already somewhere inside the dialog
    setTimeout(() => {
      if (!m.contains(document.activeElement)) $('input:not([type=checkbox]):not([type=radio]):not([data-nofocus]), textarea, select', b)?.focus();
    }, 30);
  });
}

export async function confirmBox(title, text, okLabel = 'OK', danger = false) {
  return (await modal({ title, body: `<div>${text}</div>`, buttons: [{ label: 'Cancel', value: false }, { label: okLabel, kind: danger ? 'danger' : 'primary', value: true }] })) === true;
}

export async function promptBox(title, label, value = '', type = 'text', extra = '') {
  const body = h(`<div class="col"><label class="field"><span>${esc(label)}</span><input type="${type}" value="${esc(value)}"></label>${extra}</div>`);
  const r = await modal({
    title,
    body,
    buttons: [
      { label: 'Cancel', value: null },
      { label: 'OK', kind: 'primary', action: () => $('input', body).value },
    ],
  });
  return r;
}

/** Form dialog from field specs. Returns object of values or null. */
export async function formBox(title, fields, okLabel = 'OK', { wide = false, intro = '' } = {}) {
  const body = h('<div class="col"></div>');
  if (intro) body.appendChild(h(`<div class="note">${intro}</div>`));
  for (const f of fields) {
    let el;
    if (f.type === 'check') el = h(`<label class="check"><input type="checkbox" name="${f.name}" ${f.value ? 'checked' : ''}> ${esc(f.label)}</label>`);
    else if (f.type === 'select')
      el = h(`<label class="field"><span>${esc(f.label)}</span><select name="${f.name}">${f.options.map((o) => `<option value="${esc(o.value ?? o)}" ${String(o.value ?? o) === String(f.value) ? 'selected' : ''}>${esc(o.label ?? o)}</option>`).join('')}</select></label>`);
    else if (f.type === 'textarea') el = h(`<label class="field"><span>${esc(f.label)}</span><textarea name="${f.name}" rows="${f.rows || 3}" placeholder="${esc(f.placeholder || '')}">${esc(f.value || '')}</textarea></label>`);
    else if (f.type === 'html') el = h(`<div>${f.html}</div>`);
    else if (f.type === 'row') {
      el = h('<div class="row" style="align-items:flex-end;flex-wrap:wrap"></div>');
      for (const sub of f.fields) el.appendChild(h(`<label class="field grow"><span>${esc(sub.label)}</span><input type="${sub.type || 'text'}" name="${sub.name}" value="${esc(sub.value ?? '')}" ${sub.attrs || ''}></label>`));
    } else el = h(`<label class="field"><span>${esc(f.label)}</span><input type="${f.type || 'text'}" name="${f.name}" value="${esc(f.value ?? '')}" placeholder="${esc(f.placeholder || '')}" ${f.attrs || ''}></label>`);
    if (f.hint) el.appendChild(h(`<div class="tiny muted">${esc(f.hint)}</div>`));
    body.appendChild(el);
  }
  return modal({
    title,
    body,
    wide,
    buttons: [
      { label: 'Cancel', value: null },
      {
        label: okLabel,
        kind: 'primary',
        action: () => {
          const out = {};
          for (const inp of $$('[name]', body)) out[inp.name] = inp.type === 'checkbox' ? inp.checked : inp.type === 'number' ? Number(inp.value) : inp.value;
          return out;
        },
      },
    ],
  });
}

let busyEl = null;
let busyCount = 0;
export function busy(msg = 'Working…') {
  busyCount++;
  if (!busyEl) {
    busyEl = h(`<div class="backdrop" style="z-index:400"><div class="modal" style="width:min(340px,100%);align-self:center;border-radius:16px"><div class="body" style="align-items:center;padding:22px;gap:14px"><div class="spinner"></div><div class="bmsg" style="text-align:center"></div></div></div></div>`);
    document.body.appendChild(busyEl);
  }
  $('.bmsg', busyEl).textContent = msg;
  return {
    update: (m) => busyEl && ($('.bmsg', busyEl).textContent = m),
    done: () => {
      busyCount = Math.max(0, busyCount - 1);
      if (!busyCount && busyEl) {
        busyEl.remove();
        busyEl = null;
      }
    },
  };
}
export async function withBusy(msg, fn) {
  const b = busy(msg);
  try {
    return await fn(b);
  } finally {
    b.done();
  }
}

/** Popup menu at an anchor element or {x,y}. items: [{label, icon, action, kbd} | '-'] */
export function menu(anchor, items) {
  document.querySelectorAll('.menu').forEach((m) => m.remove());
  const m = h('<div class="menu" role="menu"></div>');
  for (const it of items) {
    if (it === '-') {
      m.appendChild(h('<hr>'));
      continue;
    }
    if (!it) continue;
    const b = h(`<button>${it.icon ? icon(it.icon) : ''}<span>${esc(it.label)}</span>${it.kbd ? `<span class="kbd">${esc(it.kbd)}</span>` : ''}</button>`);
    b.onclick = () => {
      m.remove();
      it.action?.();
    };
    if (it.disabled) b.disabled = true;
    m.appendChild(b);
  }
  document.body.appendChild(m);
  const r = anchor.getBoundingClientRect ? anchor.getBoundingClientRect() : { left: anchor.x, bottom: anchor.y, right: anchor.x, top: anchor.y };
  const mw = m.offsetWidth;
  const mh = m.offsetHeight;
  let x = Math.min(r.left, innerWidth - mw - 8);
  let y = r.bottom + 4;
  if (y + mh > innerHeight - 8) y = Math.max(8, r.top - mh - 4);
  m.style.left = `${Math.max(8, x)}px`;
  m.style.top = `${y}px`;
  setTimeout(() => {
    const off = (e) => {
      if (!m.contains(e.target)) {
        m.remove();
        document.removeEventListener('pointerdown', off, true);
      }
    };
    document.addEventListener('pointerdown', off, true);
  });
  return m;
}

export function fmtBytes(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1048576) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}
export function uid() {
  return Math.random().toString(36).slice(2, 10) + Date.now().toString(36).slice(-4);
}
/** Parse "1-3, 5, 8-" into 0-based indices for n pages. */
export function parseRanges(s, n) {
  const out = new Set();
  for (const part of String(s).split(/[,;\s]+/).filter(Boolean)) {
    const m = part.match(/^(\d*)\s*-\s*(\d*)$/);
    if (m) {
      const a = m[1] ? +m[1] : 1;
      const b = m[2] ? +m[2] : n;
      for (let i = Math.max(1, a); i <= Math.min(n, b); i++) out.add(i - 1);
    } else if (/^\d+$/.test(part)) {
      const i = +part;
      if (i >= 1 && i <= n) out.add(i - 1);
    }
  }
  return [...out].sort((a, b) => a - b);
}
