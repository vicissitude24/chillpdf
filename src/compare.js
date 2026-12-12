// Compare two PDFs: page alignment + word-level text diff, shown side by side.
// Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, h, esc, toast, toastErr, withBusy, formBox, promptBox, uid } from './ui.js';
import { settings } from './store.js';
import { pdfDate } from './overlay.js';

let app;
export function init(a) {
  app = a;
}

// ------------------------------------------------------------------ diff
/** Myers diff on token arrays. Returns indices deleted from `a` and inserted from `b`. */
export function diffTokens(a, b) {
  let s = 0;
  while (s < a.length && s < b.length && a[s] === b[s]) s++;
  let ea = a.length;
  let eb = b.length;
  while (ea > s && eb > s && a[ea - 1] === b[eb - 1]) {
    ea--;
    eb--;
  }
  const N = ea - s;
  const M = eb - s;
  const del = [];
  const ins = [];
  const all = () => {
    for (let i = 0; i < N; i++) del.push(s + i);
    for (let j = 0; j < M; j++) ins.push(s + j);
    return { del, ins };
  };
  if (!N || !M) return all();
  const max = Math.min(N + M, 2000);
  const off = max + 1;
  const v = new Int32Array(2 * max + 3);
  const trace = [];
  let D = -1;
  outer: for (let d = 0; d <= max; d++) {
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v[off + k - 1] < v[off + k + 1]) ? v[off + k + 1] : v[off + k - 1] + 1;
      let y = x - k;
      while (x < N && y < M && a[s + x] === b[s + y]) {
        x++;
        y++;
      }
      v[off + k] = x;
      if (x >= N && y >= M) {
        D = d;
        break outer;
      }
    }
    trace.push(v.slice(off - d, off + d + 1));
  }
  if (D < 0) return all(); // too different: treat the whole span as replaced
  let x = N;
  let y = M;
  for (let d = D; d > 0; d--) {
    const pv = trace[d - 1];
    const get = (kk) => pv[kk + d - 1];
    const k = x - y;
    const pk = k === -d || (k !== d && get(k - 1) < get(k + 1)) ? k + 1 : k - 1;
    const px = get(pk);
    const py = px - pk;
    if (pk === k + 1) ins.push(s + py);
    else del.push(s + px);
    x = px;
    y = py;
  }
  del.reverse();
  ins.reverse();
  return { del, ins };
}

/** Longest common subsequence of two string arrays -> list of [i, j] anchor pairs. */
function lcsPairs(a, b) {
  const n = a.length;
  const m = b.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
  const out = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) out.push([i++, j++]);
    else if (dp[i + 1][j] >= dp[i][j + 1]) i++;
    else j++;
  }
  return out;
}

/** Merge word boxes on the same line into one rectangle each. */
function mergeRects(words) {
  const out = [];
  for (const w of words) {
    const l = out[out.length - 1];
    if (l && Math.abs(l.y + l.h / 2 - (w.y + w.h / 2)) < Math.max(l.h, w.h) * 0.5 && w.x >= l.x - 1 && w.x - (l.x + l.w) < w.h * 1.2) {
      const x1 = Math.max(l.x + l.w, w.x + w.w);
      const y0 = Math.min(l.y, w.y);
      const y1 = Math.max(l.y + l.h, w.y + w.h);
      l.w = x1 - l.x;
      l.y = y0;
      l.h = y1 - y0;
    } else out.push({ x: w.x, y: w.y, w: w.w, h: w.h });
  }
  return out;
}

async function pageWords(doc, n, b, label) {
  const pages = [];
  for (let p = 0; p < n; p++) {
    if (p % 5 === 0) b?.update(`Reading ${label} — page ${p + 1} of ${n}…`);
    const runs = await bridge.call('runs', { doc, page: p }).catch(() => []);
    pages.push(runs.map((r) => ({ t: r.t, x: r.x, y: r.y, w: r.w, h: r.h })));
  }
  return pages;
}

/** Share of words two pages have in common (0..1). */
function similarity(wa, wb) {
  if (!wa.length || !wb.length) return wa.length === wb.length ? 1 : 0;
  const cnt = new Map();
  for (const w of wa) cnt.set(w.t, (cnt.get(w.t) || 0) + 1);
  let common = 0;
  for (const w of wb) {
    const c = cnt.get(w.t);
    if (c) {
      common++;
      cnt.set(w.t, c - 1);
    }
  }
  return (2 * common) / (wa.length + wb.length);
}

/** Order-preserving pairing of pages A[i0..i1) with B[j0..j1) that maximises similarity. */
function alignStretch(A, B, i0, i1, j0, j1) {
  const n = i1 - i0;
  const m = j1 - j0;
  const sim = Array.from({ length: n }, (_, x) => Array.from({ length: m }, (_, y) => similarity(A[i0 + x], B[j0 + y])));
  const dp = Array.from({ length: n + 1 }, () => new Float64Array(m + 1));
  for (let x = n - 1; x >= 0; x--)
    for (let y = m - 1; y >= 0; y--) dp[x][y] = Math.max(dp[x + 1][y], dp[x][y + 1], sim[x][y] >= 0.3 ? sim[x][y] + dp[x + 1][y + 1] : 0);
  const out = [];
  let x = 0;
  let y = 0;
  while (x < n || y < m) {
    if (x < n && y < m && sim[x][y] >= 0.3 && dp[x][y] === sim[x][y] + dp[x + 1][y + 1]) out.push([i0 + x++, j0 + y++]);
    else if (y >= m || (x < n && dp[x + 1][y] >= dp[x][y + 1])) out.push([i0 + x++, null]);
    else out.push([null, j0 + y++]);
  }
  return out;
}

/** Build the comparison model: rows of page pairs with change hunks. */
export function buildRows(A, B) {
  const sig = (ws) => ws.map((w) => w.t).join(' ');
  const sa = A.map(sig);
  const sb = B.map(sig);
  const anchors = [...lcsPairs(sa, sb), [A.length, B.length]];
  const rows = [];
  let i = 0;
  let j = 0;
  for (const [ai, bj] of anchors) {
    // unmatched stretch before this anchor: pair the pages that resemble each other
    for (const [x, y] of alignStretch(A, B, i, ai, j, bj)) rows.push({ a: x, b: y });
    i = ai;
    j = bj;
    if (ai < A.length) rows.push({ a: i++, b: j++, same: true });
  }
  for (const r of rows) {
    r.hunks = [];
    if (r.same) continue;
    if (r.a == null || r.b == null) {
      r.hunks.push({ a: [], b: [], whole: true });
      continue;
    }
    const wa = A[r.a];
    const wb = B[r.b];
    const { del, ins } = diffTokens(wa.map((w) => w.t), wb.map((w) => w.t));
    const ds = new Set(del);
    const is = new Set(ins);
    let x = 0;
    let y = 0;
    let cur = null;
    while (x < wa.length || y < wb.length) {
      if (x < wa.length && ds.has(x)) (cur ??= { a: [], b: [], at: x }).a.push(x++);
      else if (y < wb.length && is.has(y)) (cur ??= { a: [], b: [], at: x }).b.push(y++);
      else {
        if (cur) r.hunks.push(cur);
        cur = null;
        x++;
        y++;
      }
    }
    if (cur) r.hunks.push(cur);
  }
  return rows;
}

// ------------------------------------------------------------------ UI
async function openOther(path, name) {
  let password;
  for (;;) {
    try {
      const res = await bridge.call('open', { path, password });
      return res.info;
    } catch (e) {
      if (String(e.message).includes('PASSWORD_REQUIRED')) {
        password = await promptBox(password ? 'Wrong password — try again' : 'Password required', `“${name}” is protected. Enter the password to open it.`, '', 'password');
        if (password == null) return null;
        continue;
      }
      throw e;
    }
  }
}

export async function open(t) {
  const others = app.tabs.filter((x) => x !== t);
  let other = null; // {id, name, info, owned}
  let choice = 'file';
  if (others.length) {
    const r = await formBox(
      'Compare documents',
      [{ name: 'with', label: `Compare “${t.name}” with`, type: 'select', value: 'file', options: [{ value: 'file', label: 'Choose a PDF file…' }, ...others.map((o) => ({ value: String(o.id), label: `${o.name} (open)` }))] }],
      'Continue',
    );
    if (!r) return;
    choice = r.with;
  }
  if (choice === 'file') {
    const f = await bridge.pickPdf(false);
    if (!f.length) return;
    const info = await openOther(f[0].path, f[0].name);
    if (!info) return;
    other = { id: info.id, name: f[0].name || info.name, info, owned: true };
  } else {
    const o = others.find((x) => String(x.id) === choice);
    other = { id: o.id, name: o.name, info: o.info, owned: false, rev: o.rev };
  }
  try {
    const { A, B } = await withBusy('Comparing…', async (b) => ({
      A: await pageWords(t.id, t.info.pages.length, b, 'this document'),
      B: await pageWords(other.id, other.info.pages.length, b, 'the other document'),
    }));
    const rows = buildRows(A, B);
    show(t, other, A, B, rows);
  } catch (e) {
    if (other.owned) bridge.call('close', { doc: other.id }).catch(() => {});
    toastErr(e);
  }
}

function show(t, other, A, B, rows) {
  document.querySelector('.compare-view')?.remove();
  const hunks = rows.flatMap((r) => r.hunks);
  const changedPages = rows.filter((r) => r.hunks.length).length;
  const noText = !A.some((p) => p.length) && !B.some((p) => p.length);
  const el = h(`<div class="compare-view">
    <div class="cmp-bar">
      <b class="cmp-title">${icon('compare')}<span>Compare</span></b>
      <span class="cmp-sum">${hunks.length ? `<b>${hunks.length}</b> difference${hunks.length > 1 ? 's' : ''} on ${changedPages} page${changedPages > 1 ? 's' : ''}` : noText ? 'No text found — run OCR on scanned documents first' : 'The text of both documents is identical'}</span>
      <span class="grow"></span>
      <button class="btn sm" data-c="prev" ${hunks.length ? '' : 'disabled'}>${icon('chevu')}<span>Previous</span></button>
      <span class="cmp-pos small muted"></span>
      <button class="btn sm" data-c="next" ${hunks.length ? '' : 'disabled'}>${icon('chevd')}<span>Next</span></button>
      <label class="check small cmp-only"><input type="checkbox" data-c="only"> Changed pages only</label>
      <button class="btn sm" data-c="mark" ${hunks.length ? '' : 'disabled'} title="Add highlights and notes for every difference to ${esc(t.name)}">${icon('highlight')}<span>Mark changes</span></button>
      <button class="btn sm primary" data-c="close">${icon('close')}<span>Close</span></button>
    </div>
    <div class="cmp-heads"><div><span class="dot del"></span><span class="ellipsis">${esc(t.name)}</span><span class="tiny muted">this document</span></div><div><span class="dot ins"></span><span class="ellipsis">${esc(other.name)}</span><span class="tiny muted">compared file</span></div></div>
    <div class="cmp-body"></div>
    <div class="cmp-foot tiny muted">Text is compared word by word. Differences in images, drawings and formatting are not detected.</div>
  </div>`);
  document.body.appendChild(el);
  const body = $('.cmp-body', el);
  const stacked = innerWidth < 720;
  const colW = Math.max(200, Math.min(820, stacked ? body.clientWidth - 32 : (body.clientWidth - 48) / 2));
  const dpr = Math.min(devicePixelRatio || 1, 2);

  const pageBox = (doc, rev, info, pi, words, idxs, cls) => {
    if (pi == null) return h(`<div class="cmp-missing" style="width:${colW}px"><div>${icon('page')}<div class="small">No matching page</div></div></div>`);
    const pg = info.pages[pi];
    const sc = colW / pg.w;
    const box = h(`<div class="cmp-page" style="width:${colW}px;height:${Math.round(pg.h * sc)}px"><img loading="lazy" decoding="async" src="${bridge.renderUrl(doc, pi, sc * dpr, rev, null, true)}" alt=""><span class="cmp-num">${pi + 1}</span></div>`);
    box._scale = sc;
    box._cls = cls;
    return box;
  };
  const addMarks = (box, words, idxs, hk) => {
    const first = [];
    for (const r of mergeRects(idxs.map((k) => words[k]))) {
      const m = h(`<div class="cmp-mark ${box._cls}" style="left:${r.x * box._scale - 1}px;top:${r.y * box._scale - 1}px;width:${r.w * box._scale + 2}px;height:${r.h * box._scale + 2}px"></div>`);
      box.appendChild(m);
      first.push(m);
    }
    (hk.els ??= []).push(...first);
  };

  for (const r of rows) {
    const rowEl = h(`<div class="cmp-row ${r.hunks.length ? 'changed' : 'same'}"></div>`);
    const a = pageBox(t.id, t.rev, t.info, r.a, A[r.a], null, 'del');
    const b = pageBox(other.id, other.rev ?? 1, other.info, r.b, B[r.b], null, 'ins');
    rowEl.appendChild(a);
    rowEl.appendChild(b);
    for (const hk of r.hunks) {
      if (hk.whole) {
        const tgt = r.a != null ? a : b;
        tgt.classList.add('whole', r.a != null ? 'del' : 'ins');
        tgt.appendChild(h(`<span class="cmp-tag ${r.a != null ? 'del' : 'ins'}">${r.a != null ? 'Only in this document' : 'Only in compared file'}</span>`));
        hk.els = [tgt];
      } else {
        if (hk.a.length) addMarks(a, A[r.a], hk.a, hk);
        if (hk.b.length) addMarks(b, B[r.b], hk.b, hk);
      }
    }
    body.appendChild(rowEl);
  }
  const live = hunks;
  let cur = -1;
  const go = (d) => {
    if (!live.length) return;
    cur = (cur + d + live.length) % live.length;
    el.querySelectorAll('.cmp-mark.cur, .cmp-page.cur').forEach((e) => e.classList.remove('cur'));
    const els = live[cur].els || [];
    els.forEach((e) => e.classList.add('cur'));
    els[0]?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    $('.cmp-pos', el).textContent = `${cur + 1} / ${live.length}`;
  };
  const close = () => {
    document.removeEventListener('keydown', onKey, true);
    el.remove();
    if (other.owned) bridge.call('close', { doc: other.id }).catch(() => {});
  };
  const onKey = (e) => {
    if (document.querySelector('.backdrop')) return;
    if (e.key === 'Escape') close();
    else if (e.key === 'ArrowDown' || e.key === 'n') go(1);
    else if (e.key === 'ArrowUp' || e.key === 'p') go(-1);
    else return;
    e.preventDefault();
    e.stopPropagation();
  };
  document.addEventListener('keydown', onKey, true);
  el.addEventListener('click', (e) => {
    const c = e.target.closest('[data-c]')?.dataset.c;
    if (c === 'close') close();
    if (c === 'next') go(1);
    if (c === 'prev') go(-1);
    if (c === 'mark') {
      const n = markChanges(t, other, A, B, rows);
      close();
      toast(`${n} change mark${n === 1 ? '' : 's'} added — see the Comments panel. Undo removes them.`, 'ok', 5000);
      app.showSidebarTab?.('comments');
    }
  });
  $('[data-c=only]', el).onchange = (e) => el.classList.toggle('only-changed', e.target.checked);
  if (live.length) setTimeout(() => go(1), 250);
}

/** Add highlights (text that differs) and notes (text only in the other file) to document A. */
function markChanges(t, other, A, B, rows) {
  const base = () => ({ id: uid(), author: settings.author, created: pdfDate() });
  const text = (ws, idx) => idx.map((k) => ws[k].t).join(' ');
  const clip = (s) => (s.length > 400 ? `${s.slice(0, 400)}…` : s);
  const items = [];
  let lastA = 0;
  for (const r of rows) {
    if (r.a != null) lastA = r.a;
    for (const hk of r.hunks) {
      if (hk.whole) {
        const pg = r.a ?? Math.min(lastA, t.info.pages.length - 1);
        const contents = r.a != null ? `This page has no matching page in “${other.name}”.` : `“${other.name}” has an extra page (its page ${r.b + 1}) around here:\n${clip(B[r.b].map((w) => w.t).join(' '))}`;
        items.push({ ...base(), type: 'note', page: pg, rect: { x: 12, y: 12, w: 20, h: 20 }, color: r.a != null ? '#f87171' : '#4ade80', contents });
        continue;
      }
      const wa = A[r.a];
      const wb = B[r.b];
      const added = text(wb, hk.b);
      if (hk.a.length) {
        const removed = text(wa, hk.a);
        items.push({ ...base(), type: 'highlight', page: r.a, quads: mergeRects(hk.a.map((k) => wa[k])), text: removed, color: '#f87171', opacity: 0.45, contents: added ? `Changed. “${other.name}” says: ${clip(added)}` : `Not in “${other.name}”.` });
      } else {
        const ref = wa[Math.min(hk.at, wa.length - 1)] || { x: 20, y: 20, h: 12 };
        items.push({ ...base(), type: 'note', page: r.a, rect: { x: Math.max(2, ref.x - 22), y: Math.max(2, ref.y - 4), w: 18, h: 18 }, color: '#4ade80', contents: `“${other.name}” adds here: ${clip(added)}` });
      }
    }
  }
  if (items.length) t.overlay.change(() => t.items.push(...items));
  return items.length;
}
