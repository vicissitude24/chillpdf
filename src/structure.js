// Form-field design, links and bookmark editing. Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, h, esc, toast, toastErr, menu, modal, formBox, promptBox, confirmBox } from './ui.js';

let app;
export function init(a) {
  app = a;
  app.fieldProps = fieldProps;
  app.linkProps = linkProps;
  app.followLink = followLink;
}

// ------------------------------------------------------------------ form fields
export async function fieldProps(t, it) {
  const k = it.kind;
  const fields = [
    { name: 'name', label: k === 'radio' ? 'Group name (options with the same group exclude each other)' : 'Field name', value: it.name },
    { name: 'tooltip', label: 'Tooltip / description (optional)', value: it.tooltip || '' },
  ];
  if (k === 'text') {
    fields.push({ name: 'value', label: 'Default value (optional)', value: it.value || '' });
    fields.push({ type: 'row', fields: [{ name: 'size', label: 'Font size', type: 'number', value: it.size || 10, attrs: 'min="6" max="36"' }] });
    fields.push({ name: 'multiline', label: 'Multiple lines', type: 'check', value: !!it.multiline });
  }
  if (k === 'checkbox') fields.push({ name: 'checked', label: 'Ticked by default', type: 'check', value: !!it.checked });
  if (k === 'radio') {
    fields.push({ name: 'export', label: 'Option value', value: it.export || '' });
    fields.push({ name: 'checked', label: 'Selected by default', type: 'check', value: !!it.checked });
  }
  if (k === 'dropdown') {
    fields.push({ name: 'options', label: 'Choices (one per line)', type: 'textarea', rows: 5, value: (it.options || []).join('\n') });
    fields.push({ name: 'value', label: 'Default choice (optional)', value: it.value || '' });
  }
  if (k !== 'signature') {
    fields.push({ name: 'required', label: 'Required', type: 'check', value: !!it.required });
    fields.push({ name: 'readonly', label: 'Read-only', type: 'check', value: !!it.readonly });
  }
  const r = await formBox(`${{ text: 'Text field', checkbox: 'Checkbox', radio: 'Radio option', dropdown: 'Dropdown', signature: 'Signature field' }[k]} properties`, fields, 'Apply');
  if (!r) return;
  if (!r.name.trim()) return toast('A field needs a name', 'err');
  t.overlay.change(() => {
    Object.assign(it, { ...r, name: r.name.trim() });
    if (k === 'dropdown') it.options = r.options.split('\n').map((x) => x.trim()).filter(Boolean);
    if (k === 'radio' && r.checked) for (const o of t.items) if (o !== it && o.type === 'field' && o.kind === 'radio' && o.name === it.name) o.checked = false;
  });
  t.overlay.showCtx();
}

// ------------------------------------------------------------------ links
export async function linkProps(t, it, isNew = false) {
  const n = t.info.pages.length;
  const r = await formBox(
    isNew ? 'Add link' : 'Edit link',
    [
      { name: 'kind', label: 'Link to', type: 'select', value: it.url || isNew ? 'url' : 'page', options: [{ value: 'url', label: 'Web address or e-mail' }, { value: 'page', label: 'A page in this document' }] },
      { name: 'url', label: 'Web address (https://…) or e-mail', value: it.url || '', placeholder: 'https://example.com' },
      { name: 'target', label: `Page number (1–${n})`, type: 'number', value: (it.target ?? t.viewer.cur) + 1, attrs: `min="1" max="${n}"` },
    ],
    isNew ? 'Add link' : 'Save',
  );
  const drop = () => isNew && t.overlay.remove(it);
  if (!r) return drop();
  if (r.kind === 'url') {
    let url = r.url.trim();
    if (!url) {
      toast('Enter a web address', 'err');
      return drop();
    }
    if (/^[^@\s:]+@[^@\s]+\.[^@\s]+$/.test(url)) url = `mailto:${url}`;
    else if (!/^(https?:|mailto:)/i.test(url)) url = `https://${url}`;
    t.overlay.change(() => {
      it.url = url;
      delete it.target;
    });
  } else {
    const pg = Math.max(1, Math.min(n, Math.round(r.target || 1)));
    t.overlay.change(() => {
      it.url = '';
      it.target = pg - 1;
    });
  }
  t.overlay.showCtx();
}

export async function followLink(t, it) {
  if (it.url) {
    if (await confirmBox('Open link?', `<div class="small" style="word-break:break-all">${esc(it.url)}</div>`, 'Open')) bridge.openExternal(it.url);
  } else if (it.target != null) t.viewer.goto(it.target, true);
}

// ------------------------------------------------------------------ bookmarks
async function ensureOutline(t) {
  if (!t.outline) t.outline = await bridge.call('outline', { doc: t.id }).catch(() => []);
  return t.outline;
}

function editOutline(t, fn) {
  const before = JSON.stringify(t.outline);
  fn(t.outline);
  const after = JSON.stringify(t.outline);
  if (before === after) return;
  t.outlineEdited = true;
  t.pushHistory({ type: 'outline', before, after });
  t.setDirty(true);
  app.sidebarRefresh(t);
}

/** Locate a node by path (array of indices). Returns {list, index, node, parentPath}. */
function locate(tree, path) {
  let list = tree;
  for (let i = 0; i < path.length - 1; i++) list = list[path[i]].children;
  const index = path[path.length - 1];
  return { list, index, node: list[index] };
}

export async function addBookmark(t, parentPath = null) {
  await ensureOutline(t);
  const sel = String(getSelection?.() || '').trim().replace(/\s+/g, ' ').slice(0, 80);
  const title = await promptBox('Add bookmark', `Title (jumps to page ${t.viewer.cur + 1})`, sel || `Page ${t.viewer.cur + 1}`);
  if (!title || !title.trim()) return;
  editOutline(t, (tree) => {
    const node = { title: title.trim(), page: t.viewer.cur, children: [] };
    if (parentPath) locate(tree, parentPath).node.children.push(node);
    else tree.push(node);
  });
}

export async function renderOutline(t, body, pick) {
  const tree = await ensureOutline(t);
  body.innerHTML = '';
  const add = h(`<button class="btn sm" style="width:100%;margin-bottom:10px">${icon('plus')} Add bookmark for this page</button>`);
  add.onclick = () => addBookmark(t).catch(toastErr);
  body.appendChild(add);
  if (!tree.length) body.appendChild(h('<div class="empty small">No bookmarks yet. Add one to jump to important pages quickly.</div>'));
  const walk = (items, path) =>
    items.forEach((b, i) => {
      const p = [...path, i];
      const row = h(`<div class="outline-item row" style="padding-left:${8 + path.length * 14}px;gap:4px"><span class="grow ellipsis" title="${esc(b.title)}">${esc(b.title)}</span><span class="tiny muted">${b.page >= 0 ? b.page + 1 : ''}</span><button class="iconbtn om" style="width:24px;height:24px" title="Bookmark options">${icon('more')}</button></div>`);
      row.onclick = (e) => {
        if (e.target.closest('.om')) {
          e.stopPropagation();
          menu(e.target.closest('.om'), [
            { label: 'Rename', icon: 'edit', action: async () => {
              const nv = await promptBox('Rename bookmark', 'Title', b.title);
              if (nv && nv.trim()) editOutline(t, (tr) => (locate(tr, p).node.title = nv.trim()));
            } },
            { label: `Point to current page (${t.viewer.cur + 1})`, icon: 'page', action: () => editOutline(t, (tr) => (locate(tr, p).node.page = t.viewer.cur)) },
            { label: 'Add sub-bookmark', icon: 'plus', action: () => addBookmark(t, p).catch(toastErr) },
            '-',
            { label: 'Move up', icon: 'chevu', disabled: i === 0, action: () => editOutline(t, (tr) => { const { list } = locate(tr, p); [list[i - 1], list[i]] = [list[i], list[i - 1]]; }) },
            { label: 'Move down', icon: 'chevd', disabled: i === items.length - 1, action: () => editOutline(t, (tr) => { const { list } = locate(tr, p); [list[i + 1], list[i]] = [list[i], list[i + 1]]; }) },
            { label: 'Indent (make sub-bookmark)', icon: 'chevr', disabled: i === 0, action: () => editOutline(t, (tr) => { const { list } = locate(tr, p); const [n] = list.splice(i, 1); list[i - 1].children.push(n); }) },
            { label: 'Outdent', icon: 'chevl', disabled: path.length === 0, action: () => editOutline(t, (tr) => {
              const { list } = locate(tr, p);
              const [n] = list.splice(i, 1);
              const parent = locate(tr, path);
              parent.list.splice(parent.index + 1, 0, n);
            }) },
            '-',
            { label: 'Delete', icon: 'trash', action: () => editOutline(t, (tr) => locate(tr, p).list.splice(i, 1)) },
          ]);
          return;
        }
        if (b.page >= 0) t.viewer.goto(b.page, true);
        pick?.();
      };
      body.appendChild(row);
      walk(b.children || [], p);
    });
  walk(tree, []);
}

// ------------------------------------------------------------------ existing fields
const KIND_NAME = { text: 'Text field', checkbox: 'Checkbox', radio: 'Radio option', combo: 'Dropdown', list: 'List', signature: 'Signature field', button: 'Button' };

/** List every live form field (already saved in the document) with jump / delete. */
export async function manageFields(t) {
  const body = h('<div class="col" style="max-height:60vh;overflow:auto"></div>');
  const draw = async () => {
    body.innerHTML = '<div class="small muted">Loading…</div>';
    const rows = [];
    for (let p = 0; p < t.info.pages.length; p++) {
      const fs = await bridge.call('fields', { doc: t.id, page: p }).catch(() => []);
      for (const f of fs) rows.push({ ...f, page: p });
    }
    const drafts = t.items.filter((i) => i.type === 'field');
    body.innerHTML = '';
    if (drafts.length) body.appendChild(h(`<div class="note">${drafts.length} new field(s) are still being designed. Save the document to make them fillable.</div>`));
    if (!rows.length && !drafts.length) body.appendChild(h('<div class="empty small">This document has no form fields yet. Pick a field type in the Form tab and click on the page to add one.</div>'));
    for (const f of rows) {
      const e = h(`<div class="list-item"><div class="row"><span class="grow ellipsis small"><b>${esc(f.name || '(unnamed)')}</b> <span class="muted">· ${KIND_NAME[f.kind] || f.kind}${f.required ? ' · required' : ''}</span></span><span class="tiny muted">p.${f.page + 1}</span>
        <button class="btn sm ghost" data-a="go">Show</button><button class="btn sm ghost" data-a="del">Delete</button></div></div>`);
      e.onclick = async (ev) => {
        const a = ev.target.closest('[data-a]')?.dataset.a;
        if (a === 'go') {
          t.viewer.goto(f.page, true, f.rect.y);
          document.querySelector('.backdrop .x')?.click();
        }
        if (a === 'del') {
          try {
            // delete highest index first is not needed: one deletion per redraw keeps indexes fresh
            await t.engineOp(() => bridge.call('delete_field', { doc: t.id, page: f.page, annot: f.annot }), [f.page]);
            await draw();
          } catch (err) {
            toastErr(err);
          }
        }
      };
      body.appendChild(e);
    }
  };
  draw();
  await modal({ title: 'Form fields', body, wide: true });
}

/** Called after a save that turned designed fields into real ones: reload the engine copy. */
export async function afterFieldSave(t, path) {
  const info = await bridge.call('reload', { doc: t.id, path });
  const CONTENT = new Set(['field', 'text', 'date', 'symbol', 'image', 'signature', 'initials', 'whiteout', 'shape']);
  t.items = t.items.filter((i) => !CONTENT.has(i.type));
  t.overlay.items = t.items;
  t.history = [];
  t.future = [];
  t.info = info;
  t.rev++;
  t.formRev++;
  t.outline = null;
  t.outlineEdited = false;
  t.overlay.deselect();
  t.viewer.reload();
  t.overlay.renderAll();
}
