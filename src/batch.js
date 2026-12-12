// Batch processing: apply the same operations to many PDFs in one go.
// Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, $$, h, esc, toast, toastErr, modal, promptBox, fmtBytes } from './ui.js';
import { settings } from './store.js';
import { ocrDoc } from './tools.js';

let app;
export function init(a) {
  app = a;
}

const OCR_LANGS = [['eng', 'English'], ['fil', 'Filipino'], ['spa', 'Spanish'], ['chi_sim', 'Chinese (Simplified)'], ['jpn', 'Japanese'], ['msa', 'Malay']];

export async function open() {
  let files = [];
  const body = h(`<div class="col batch">
    <div class="batch-files"></div>
    <div class="row"><button class="btn sm" data-b="add">${icon('plus')} Add PDF files</button><button class="btn sm ghost" data-b="clear">Clear</button><span class="grow"></span><span class="small muted cnt"></span></div>
    <div class="row batch-presets"><label class="field grow"><span>Saved sequence</span><select name="preset"></select></label><button class="btn sm" data-b="psave">${icon('save')} Save as…</button><button class="btn sm ghost" data-b="pdel">Delete</button></div>
    <b class="small">What to do with every file</b>
    <div class="batch-ops">
      <label class="check"><input type="checkbox" name="watermark"> Add a text watermark</label>
      <div class="sub" data-for="watermark"><input type="text" name="wm_text" value="CONFIDENTIAL" aria-label="Watermark text"><select name="wm_layout"><option value="center">Centred</option><option value="tile">Tiled</option></select></div>
      <label class="check"><input type="checkbox" name="numbers"> Add page numbers</label>
      <div class="sub" data-for="numbers"><select name="num_style"><option value="{page}">1, 2, 3 …</option><option value="Page {page} of {pages}">Page 1 of N</option></select><select name="num_pos"><option value="footer_center">Bottom centre</option><option value="footer_right">Bottom right</option><option value="header_right">Top right</option></select></div>
      <label class="check"><input type="checkbox" name="ocr"> Recognise text (OCR) so scans become searchable</label>
      <div class="sub" data-for="ocr"><select name="ocr_lang">${OCR_LANGS.map(([v, l]) => `<option value="${v}" ${v === settings.ocrLang ? 'selected' : ''}>${l}</option>`).join('')}</select></div>
      <label class="check"><input type="checkbox" name="compress"> Compress (reduce file size)</label>
      <div class="sub" data-for="compress"><select name="cmp_q"><option value="200,85">High quality</option><option value="150,75" selected>Balanced</option><option value="96,60">Smallest file</option></select></div>
      <label class="check"><input type="checkbox" name="flatten"> Flatten comments and form fields</label>
      <label class="check"><input type="checkbox" name="sanitize"> Remove hidden data (metadata, scripts, attachments)</label>
      <label class="check"><input type="checkbox" name="protect"> Protect with a password (AES-256)</label>
      <div class="sub" data-for="protect"><input type="password" name="pw" placeholder="Password to open" autocomplete="new-password"><input type="password" name="pw2" placeholder="Confirm password" autocomplete="new-password"></div>
    </div>
    <label class="field"><span>Add to each file name</span><input type="text" name="suffix" value=" (processed)"></label>
    <div class="tiny muted">The originals are never changed — processed copies are saved to a folder you choose.</div>
    <div class="batch-log hidden"></div>
  </div>`);
  const draw = () => {
    const box = $('.batch-files', body);
    box.innerHTML = files.length ? '' : '<div class="empty small">No files yet. Add the PDFs you want to process.</div>';
    files.forEach((f, i) => {
      const e = h(`<div class="row bf"><span class="i-wrap">${icon('pdf')}</span><span class="grow ellipsis small">${esc(f.name)}</span><span class="tiny muted st">${esc(f.status || '')}</span><button class="iconbtn rm" style="width:26px;height:26px" title="Remove">${icon('close')}</button></div>`);
      if (f.state) e.classList.add(f.state);
      $('.rm', e).onclick = () => {
        files.splice(i, 1);
        draw();
      };
      box.appendChild(e);
    });
    $('.cnt', body).textContent = files.length ? `${files.length} file${files.length > 1 ? 's' : ''}` : '';
  };
  const sync = () => $$('.sub', body).forEach((s) => s.classList.toggle('hidden', !$(`[name=${s.dataset.for}]`, body).checked));
  // ---- saved sequences: the ticked operations and their options, kept on this device.
  // Passwords are never stored; a sequence that protects files asks for one each run.
  const CHECKS = ['watermark', 'numbers', 'ocr', 'compress', 'flatten', 'sanitize', 'protect'];
  const VALUES = ['wm_text', 'wm_layout', 'num_style', 'num_pos', 'ocr_lang', 'cmp_q', 'suffix'];
  const el = (n) => $(`[name=${n}]`, body);
  const presets = () => (Array.isArray(settings.batchPresets) ? settings.batchPresets : []);
  const snapshot = () => ({ on: CHECKS.filter((n) => el(n).checked), val: Object.fromEntries(VALUES.map((n) => [n, el(n).value])) });
  const drawPresets = (selected = '') => {
    const list = presets();
    el('preset').innerHTML = `<option value="">${list.length ? 'Choose a saved sequence…' : 'None saved yet'}</option>` + list.map((p) => `<option ${p.name === selected ? 'selected' : ''}>${esc(p.name)}</option>`).join('');
    $('[data-b=pdel]', body).disabled = !selected;
  };
  const applyPreset = (name) => {
    const p = presets().find((x) => x.name === name);
    $('[data-b=pdel]', body).disabled = !p;
    if (!p) return;
    for (const n of CHECKS) el(n).checked = p.on.includes(n);
    for (const n of VALUES) {
      if (p.val[n] == null) continue;
      el(n).value = p.val[n];
      if (el(n).tagName === 'SELECT' && el(n).value !== p.val[n]) el(n).selectedIndex = 0; // option no longer offered
    }
    el('pw').value = el('pw2').value = '';
    sync();
    if (p.on.includes('protect')) toast('This sequence protects files — enter the password for this run', '', 4000);
  };
  body.addEventListener('change', (e) => {
    if (e.target.name === 'preset') applyPreset(e.target.value);
    sync();
  });
  body.addEventListener('click', async (e) => {
    const a = e.target.closest('[data-b]')?.dataset.b;
    if (a === 'add') {
      const picked = await bridge.pickPdf(true).catch((err) => (toastErr(err), []));
      for (const p of picked) if (!files.some((f) => f.path === p.path)) files.push({ path: p.path, name: p.name || p.path.split(/[\\/]/).pop() });
      draw();
    }
    if (a === 'clear') {
      files = [];
      draw();
    }
    if (a === 'psave') {
      const snap = snapshot();
      if (!snap.on.length) return toast('Tick at least one operation first', 'err');
      const name = (await promptBox('Save sequence', 'Name for this sequence', el('preset').value || '', 'text', snap.on.includes('protect') ? '<div class="tiny muted">The password is not saved — you type it each time the sequence runs.</div>' : ''))?.trim();
      if (!name) return;
      const list = presets().filter((p) => p.name.toLowerCase() !== name.toLowerCase());
      const replaced = list.length !== presets().length;
      list.push({ name, ...snap });
      list.sort((x, y) => x.name.localeCompare(y.name));
      settings.batchPresets = list;
      drawPresets(name);
      toast(replaced ? `Sequence “${name}” updated` : `Sequence “${name}” saved`, 'ok');
    }
    if (a === 'pdel') {
      const name = el('preset').value;
      if (!name) return;
      settings.batchPresets = presets().filter((p) => p.name !== name);
      drawPresets();
      toast(`Sequence “${name}” deleted`);
    }
  });
  draw();
  drawPresets();
  sync();

  await modal({
    title: 'Batch process',
    body,
    wide: true,
    buttons: [
      { label: 'Close', value: null },
      {
        label: 'Run',
        kind: 'primary',
        action: async (ctl) => {
          const v = (n) => $(`[name=${n}]`, body);
          const on = (n) => v(n).checked;
          const ops = ['watermark', 'numbers', 'ocr', 'compress', 'flatten', 'sanitize', 'protect'].filter(on);
          if (!files.length) return toast('Add at least one PDF', 'err'), false;
          if (!ops.length) return toast('Choose at least one operation', 'err'), false;
          if (on('watermark') && !v('wm_text').value.trim()) return toast('Enter the watermark text', 'err'), false;
          if (on('protect') && (!v('pw').value || v('pw').value !== v('pw2').value)) return toast(v('pw').value ? 'Passwords do not match' : 'Enter a password', 'err'), false;
          const folder = await bridge.saveFolder('ChillPDF batch');
          if (!folder) return false;
          const cfg = {
            ops,
            wm: { text: v('wm_text').value.trim(), layout: v('wm_layout').value },
            num: { style: v('num_style').value, pos: v('num_pos').value },
            lang: v('ocr_lang').value,
            cmp: v('cmp_q').value.split(',').map(Number),
            pw: v('pw').value,
            suffix: v('suffix').value,
          };
          const runBtn = $('footer .btn.primary', ctl.el);
          runBtn.disabled = true;
          const out = [];
          const used = new Set();
          for (const f of files) {
            f.state = 'busy';
            f.status = 'Working…';
            draw();
            try {
              const r = await processOne(f, cfg, folder.path, used, (m) => {
                f.status = m;
                draw();
              });
              out.push({ path: r.path });
              f.state = 'ok';
              f.status = `Done · ${fmtBytes(r.size)}`;
            } catch (err) {
              f.state = 'err';
              f.status = (err?.message || String(err)).slice(0, 80);
            }
            draw();
          }
          runBtn.disabled = false;
          if (out.length) await bridge.finishSave(folder, out).catch(toastErr);
          const failed = files.length - out.length;
          toast(`${out.length} of ${files.length} file${files.length > 1 ? 's' : ''} processed${failed ? ` — ${failed} failed` : ''}`, failed ? 'err' : 'ok', 5000);
          return false; // keep the dialog open so the per-file results stay visible
        },
      },
    ],
  });
}

async function processOne(f, cfg, dir, used, progress) {
  let res;
  let password;
  for (;;) {
    try {
      res = await bridge.call('open', { path: f.path, password });
      break;
    } catch (e) {
      if (!String(e.message).includes('PASSWORD_REQUIRED')) throw e;
      password = await promptBox(password ? 'Wrong password — try again' : 'Password required', `“${f.name}” is protected. Enter its password, or cancel to skip this file.`, '', 'password');
      if (password == null) throw new Error('Skipped (password protected)');
    }
  }
  const doc = res.info.id;
  try {
    const all = res.info.pages.map((_, i) => i);
    for (const op of cfg.ops) {
      if (op === 'watermark') {
        progress('Watermark…');
        await bridge.call('watermark', { doc, opts: { text: cfg.wm.text, image: null, size: 60, rotation: 45, opacity: 0.25, color: '#9e9e9e', layout: cfg.wm.layout, behind: false, family: settings.defaultFont, bold: true, pages: [] } });
      } else if (op === 'numbers') {
        progress('Page numbers…');
        await bridge.call('header_footer', { doc, opts: { [cfg.num.pos]: cfg.num.style, size: 9, margin: 28, start: 1, color: '#000000', family: settings.defaultFont, filename: f.name, pages: [] } });
      } else if (op === 'ocr') {
        progress('OCR…');
        await ocrDoc(doc, all, cfg.lang, true, (m) => progress(`OCR · ${m}`));
      } else if (op === 'compress') {
        progress('Compressing…');
        await bridge.call('compress', { doc, dpi: cfg.cmp[0], quality: cfg.cmp[1], grayscale: false });
      }
    }
    progress('Saving…');
    const stem = f.name.replace(/\.pdf$/i, '');
    let name = `${stem}${cfg.suffix}.pdf`.replace(/[\\/:*?"<>|]/g, '_');
    for (let k = 2; used.has(name.toLowerCase()); k++) name = `${stem}${cfg.suffix} ${k}.pdf`.replace(/[\\/:*?"<>|]/g, '_');
    used.add(name.toLowerCase());
    const sep = dir.includes('\\') ? '\\' : '/';
    const out = `${dir}${sep}${name}`;
    const r = await bridge.call('export', {
      doc,
      out,
      optimize: cfg.ops.includes('compress'),
      mark_saved: false,
      opts: {
        items: res.items || [], // ChillPDF annotations found in the file are written back unchanged
        author: settings.author,
        flatten: cfg.ops.includes('flatten'),
        sanitize: cfg.ops.includes('sanitize') ? { metadata: true, javascript: true, attachments: true, comments: false, links: false, thumbnails: true, private_data: true } : null,
        encrypt: cfg.ops.includes('protect') ? { user_password: cfg.pw, owner_password: '', allow_print: true, allow_print_hq: true, allow_copy: true, allow_modify: true, allow_annotate: true, allow_fill_forms: true, allow_assemble: true, allow_accessibility: true } : null,
        keep_password: true,
        meta: {},
      },
      sign: null,
    });
    return { path: out, size: r.size };
  } finally {
    bridge.call('close', { doc }).catch(() => {});
  }
}
