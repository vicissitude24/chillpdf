// Signatures: handwritten signature library, certificate-based digital signatures,
// verification and Digital ID management. Author: Jorge Maravilla
import '@fontsource/dancing-script/600.css';
import '@fontsource/great-vibes/400.css';
import '@fontsource/satisfy/400.css';
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, $$, h, esc, toast, toastErr, modal, confirmBox, formBox, withBusy, uid } from './ui.js';
import { settings, signatures, saveSignature, deleteSignature } from './store.js';

let app;
export function init(a) {
  app = a;
}

// ------------------------------------------------------------------ signature pad
function trimCanvas(c) {
  const ctx = c.getContext('2d');
  const { width: w, height: hh } = c;
  const d = ctx.getImageData(0, 0, w, hh).data;
  let x0 = w;
  let y0 = hh;
  let x1 = 0;
  let y1 = 0;
  for (let y = 0; y < hh; y++)
    for (let x = 0; x < w; x++)
      if (d[(y * w + x) * 4 + 3] > 10) {
        if (x < x0) x0 = x;
        if (y < y0) y0 = y;
        if (x > x1) x1 = x;
        if (y > y1) y1 = y;
      }
  if (x1 <= x0 || y1 <= y0) return null;
  const pad = 6;
  x0 = Math.max(0, x0 - pad);
  y0 = Math.max(0, y0 - pad);
  x1 = Math.min(w - 1, x1 + pad);
  y1 = Math.min(hh - 1, y1 + pad);
  const out = document.createElement('canvas');
  out.width = x1 - x0 + 1;
  out.height = y1 - y0 + 1;
  out.getContext('2d').drawImage(c, x0, y0, out.width, out.height, 0, 0, out.width, out.height);
  return out;
}

export async function createSignature(kind = 'signature') {
  const body = h(`<div class="col">
    <div class="seg"><button class="on" data-m="draw">Draw</button><button data-m="type">Type</button><button data-m="image">Image</button></div>
    <div data-p="draw" class="col">
      <canvas class="sigpad"></canvas>
      <div class="row"><span class="small muted">Pen</span>${['#0b1f66', '#000000', '#1d4ed8', '#b91c1c'].map((c, i) => `<span class="swatch ${i === 0 ? 'on' : ''}" data-c="${c}" style="background:${c}"></span>`).join('')}<span class="grow"></span><button class="btn sm ghost" data-a="clear">Clear</button></div>
    </div>
    <div data-p="type" class="col hidden">
      <input type="text" value="${esc(kind === 'initials' ? settings.author.split(/\s+/).map((w) => w[0]).join('') : settings.author)}">
      <div class="col type-opts"></div>
    </div>
    <div data-p="image" class="col hidden">
      <button class="btn" data-a="pick">${icon('upload')} Choose image of your signature</button>
      <label class="check small"><input type="checkbox" checked data-a="bg"> Remove white background</label>
      <div class="img-prev" style="min-height:80px;display:flex;align-items:center;justify-content:center;background:#fff;border:1px dashed var(--line-2);border-radius:10px"></div>
    </div>
    <label class="check small"><input type="checkbox" checked data-a="keep"> Save to my signatures${settings.driveSyncSignatures ? ' (synced to your Google Drive when connected)' : ''}</label>
  </div>`);
  let mode = 'draw';
  let pen = '#0b1f66';
  let typeFont = "'Dancing Script'";
  let imgCanvas = null;
  const pad = $('canvas', body);
  const fonts = ["'Dancing Script'", "'Great Vibes'", "'Satisfy'", "'Montserrat'"];
  const drawTypeOpts = () => {
    const box = $('.type-opts', body);
    box.innerHTML = '';
    const txt = $('[data-p=type] input', body).value || ' ';
    for (const f of fonts) {
      const o = h(`<div class="sig-item" style="height:64px;font-family:${f};font-size:30px;color:${pen};${f === typeFont ? 'border-color:var(--brand-2);border-width:2px' : ''}">${esc(txt)}</div>`);
      o.onclick = () => {
        typeFont = f;
        drawTypeOpts();
      };
      box.appendChild(o);
    }
  };
  const setupPad = () => {
    const dpr = devicePixelRatio || 1;
    pad.width = pad.clientWidth * dpr;
    pad.height = pad.clientHeight * dpr;
    const ctx = pad.getContext('2d');
    ctx.scale(dpr, dpr);
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    let last = null;
    let lastW = 2.4;
    pad.onpointerdown = (e) => {
      pad.setPointerCapture(e.pointerId);
      last = { x: e.offsetX, y: e.offsetY, t: performance.now() };
    };
    pad.onpointermove = (e) => {
      if (!last) return;
      const p = { x: e.offsetX, y: e.offsetY, t: performance.now() };
      const v = Math.hypot(p.x - last.x, p.y - last.y) / Math.max(1, p.t - last.t);
      const w = Math.max(1.2, Math.min(3.6, 3.4 - v * 1.1)) * (e.pressure && e.pointerType === 'pen' ? 0.6 + e.pressure : 1);
      ctx.strokeStyle = pen;
      ctx.lineWidth = (lastW + w) / 2;
      ctx.beginPath();
      ctx.moveTo(last.x, last.y);
      ctx.lineTo(p.x, p.y);
      ctx.stroke();
      last = p;
      lastW = w;
    };
    pad.onpointerup = () => (last = null);
  };
  body.addEventListener('click', async (e) => {
    const m = e.target.closest('[data-m]')?.dataset.m;
    if (m) {
      mode = m;
      $$('.seg button', body).forEach((b) => b.classList.toggle('on', b.dataset.m === m));
      $$('[data-p]', body).forEach((p) => p.classList.toggle('hidden', p.dataset.p !== m));
      if (m === 'type') drawTypeOpts();
    }
    const c = e.target.closest('[data-c]')?.dataset.c;
    if (c) {
      pen = c;
      $$('[data-c]', body).forEach((s) => s.classList.toggle('on', s.dataset.c === c));
    }
    const a = e.target.closest('[data-a]')?.dataset.a;
    if (a === 'clear') pad.getContext('2d').clearRect(0, 0, pad.width, pad.height);
    if (a === 'pick') {
      const f = await bridge.pickImages(false);
      if (!f.length) return;
      const url = bridge.isTauri ? `${bridge.platform === 'windows' || bridge.platform === 'android' ? 'http://chillpdf.localhost' : 'chillpdf://localhost'}/file?path=${encodeURIComponent(f[0].path)}` : `/api/file?path=${encodeURIComponent(f[0].path)}`;
      const img = new Image();
      img.crossOrigin = 'anonymous';
      img.onload = () => {
        const s = Math.min(1, 900 / img.naturalWidth);
        const cv = document.createElement('canvas');
        cv.width = img.naturalWidth * s;
        cv.height = img.naturalHeight * s;
        const ctx = cv.getContext('2d');
        ctx.drawImage(img, 0, 0, cv.width, cv.height);
        if ($('[data-a=bg]', body).checked) {
          const id = ctx.getImageData(0, 0, cv.width, cv.height);
          for (let i = 0; i < id.data.length; i += 4) {
            const lum = 0.3 * id.data[i] + 0.59 * id.data[i + 1] + 0.11 * id.data[i + 2];
            if (lum > 200) id.data[i + 3] = 0;
            else if (lum > 150) id.data[i + 3] = Math.round(((200 - lum) / 50) * 255);
          }
          ctx.putImageData(id, 0, 0);
        }
        imgCanvas = cv;
        const prev = $('.img-prev', body);
        prev.innerHTML = '';
        cv.style.maxWidth = '100%';
        cv.style.maxHeight = '120px';
        prev.appendChild(cv);
      };
      img.src = url;
    }
  });
  $('[data-p=type] input', body).oninput = drawTypeOpts;
  const r = await modal({
    title: kind === 'initials' ? 'Create initials' : 'Create signature',
    body,
    onOpen: () => setTimeout(setupPad, 30),
    buttons: [
      { label: 'Cancel', value: null },
      {
        label: 'Use',
        kind: 'primary',
        action: () => {
          let c;
          if (mode === 'draw') c = trimCanvas(pad);
          else if (mode === 'type') {
            const txt = $('[data-p=type] input', body).value.trim();
            if (!txt) return false;
            const cv = document.createElement('canvas');
            cv.width = 1200;
            cv.height = 300;
            const ctx = cv.getContext('2d');
            ctx.fillStyle = pen;
            ctx.font = `140px ${typeFont}`;
            ctx.textBaseline = 'middle';
            ctx.fillText(txt, 20, 150);
            c = trimCanvas(cv);
          } else c = imgCanvas && trimCanvas(imgCanvas);
          if (!c) {
            toast('Please create your signature first');
            return false;
          }
          return { data: c.toDataURL('image/png'), w: c.width, h: c.height, keep: $('[data-a=keep]', body).checked };
        },
      },
    ],
  });
  if (!r) return null;
  const sig = { id: uid(), kind, data: r.data, w: r.w, h: r.h, created: Date.now() };
  if (r.keep) {
    saveSignature(sig);
    import('./drive.js').then((d) => d.syncSignaturesUp?.().catch(() => {}));
  }
  return sig;
}

/** Pick a saved signature (or create one) and place it by clicking on the page. */
export async function chooseSignature(t, kind = 'signature') {
  let sig = null;
  const saved = signatures().filter((s) => s.kind === kind);
  if (saved.length) {
    const body = h('<div class="col"><div class="sig-list"></div></div>');
    const list = $('.sig-list', body);
    let chosen = null;
    const close = () => document.querySelector('.backdrop .x')?.click();
    for (const s of saved) {
      const it = h(`<div class="sig-item" title="Use this ${kind}"><img src="${s.data}" alt=""><button class="iconbtn rm" title="Delete">${icon('trash')}</button></div>`);
      it.onclick = (e) => {
        if (e.target.closest('.rm')) {
          deleteSignature(s.id);
          it.remove();
          return;
        }
        chosen = s;
        close();
      };
      list.appendChild(it);
    }
    let wantNew = false;
    const add = h(`<div class="sig-item add">${icon('plus')}<span>New ${kind}</span></div>`);
    add.onclick = () => {
      wantNew = true;
      close();
    };
    list.appendChild(add);
    body.insertBefore(h(`<div class="small muted">Choose ${kind === 'initials' ? 'your initials' : 'a signature'}, then click on the page where it should go.</div>`), list);
    await modal({ title: kind === 'initials' ? 'Your initials' : 'Your signatures', body, buttons: [] });
    if (chosen) sig = chosen;
    else if (wantNew) sig = await createSignature(kind);
  } else sig = await createSignature(kind);
  if (!sig) return;
  const targetW = kind === 'initials' ? 50 : 150;
  const s = targetW / sig.w;
  t.pendingImage = { data: sig.data, w: sig.w * s, h: sig.h * s, kind };
  if (t.ribbon !== 'sign') {
    t.ribbon = 'sign';
    app.refreshChrome();
  }
  app.setTool(t, 'place-image', true);
  toast('Click where you want to sign. Drag the corners to resize.', '', 3000);
}

// ------------------------------------------------------------------ digital IDs
export async function manageIds() {
  const body = h('<div class="col"></div>');
  const draw = async () => {
    const ids = await bridge.call('ids_list');
    body.innerHTML = '';
    if (!ids.length) body.appendChild(h('<div class="empty small">No Digital IDs yet. Create a self-signed ID or import one from a certificate authority (.p12 / .pfx).</div>'));
    for (const d of ids) {
      const e = h(`<div class="list-item" style="cursor:default">
        <div class="row"><b class="grow">${esc(d.name)}</b>${d.self_signed ? '<span class="badge warn">Self-signed</span>' : `<span class="badge ok">Issued by ${esc(d.issuer)}</span>`}</div>
        <div class="tiny muted" style="margin:4px 0">${esc(d.email || '')} ${d.organization ? '· ' + esc(d.organization) : ''} · valid until ${esc(d.not_after.slice(0, 10))}</div>
        <div class="tiny muted" style="word-break:break-all">SHA-256 ${esc(d.fingerprint.slice(0, 32))}…</div>
        <div class="row" style="margin-top:8px;flex-wrap:wrap"><button class="btn sm" data-a="cert">Export certificate (.cer)</button><button class="btn sm" data-a="p12">Back up (.p12)</button><button class="btn sm ghost" data-a="del">Delete</button></div></div>`);
      e.onclick = async (ev) => {
        const a = ev.target.closest('[data-a]')?.dataset.a;
        try {
          if (a === 'cert') {
            const pw = await askPassword(`Password for “${d.name}”`);
            if (pw == null) return;
            const tg = await bridge.saveTarget(`${d.name}.cer`, 'cer');
            if (!tg) return;
            await bridge.call('cert_export', { id: d.id, password: pw, out: tg.path });
            await bridge.finishSave(tg);
            toast('Certificate exported — share it with people who need to validate your signatures', 'ok', 4000);
          }
          if (a === 'p12') {
            const tg = await bridge.saveTarget(`${d.name}.p12`, 'p12');
            if (!tg) return;
            await bridge.call('id_export', { id: d.id, out: tg.path });
            await bridge.finishSave(tg);
            toast('Backup saved (still protected by your Digital ID password)', 'ok');
          }
          if (a === 'del' && (await confirmBox('Delete Digital ID', `Delete “${esc(d.name)}”? Documents already signed stay valid, but you will not be able to sign with this ID again unless you have a backup.`, 'Delete', true))) {
            await bridge.call('id_delete', { id: d.id });
            draw();
          }
        } catch (err) {
          toastErr(err);
        }
      };
      body.appendChild(e);
    }
    const actions = h(`<div class="row" style="flex-wrap:wrap"><button class="btn primary" data-a="new">${icon('plus')} Create Digital ID</button><button class="btn" data-a="import">${icon('upload')} Import .p12 / .pfx</button><button class="btn ghost" data-a="trust">Trust a certificate…</button></div>`);
    actions.onclick = async (ev) => {
      const a = ev.target.closest('[data-a]')?.dataset.a;
      try {
        if (a === 'new' && (await createId())) draw();
        if (a === 'import' && (await importId())) draw();
        if (a === 'trust') {
          const f = await bridge.pickFiles({ accept: '.cer,.crt,.pem,.der', kind: 'cert' });
          if (!f.length) return;
          const who = await bridge.call('cert_trust', { path: f[0].path });
          toast(`Signatures by “${who}” will now show as trusted`, 'ok');
        }
      } catch (err) {
        toastErr(err);
      }
    };
    body.appendChild(actions);
  };
  await draw();
  await modal({ title: 'Digital IDs', body, wide: true });
}

async function askPassword(title) {
  const r = await formBox(title, [{ name: 'pw', label: 'Password', type: 'password' }], 'OK');
  return r ? r.pw : null;
}

export async function createId() {
  const r = await formBox(
    'Create a Digital ID',
    [
      { name: 'name', label: 'Full name', value: settings.author },
      { name: 'email', label: 'Email (optional)', type: 'email', value: '' },
      { name: 'org', label: 'Organisation (optional)', value: '' },
      { name: 'country', label: 'Country code', value: 'PH' },
      { name: 'password', label: 'Password to protect this ID (min. 6 characters)', type: 'password' },
      { name: 'confirm', label: 'Confirm password', type: 'password' },
      { name: 'years', label: 'Valid for (years)', type: 'number', value: 5 },
    ],
    'Create',
    { intro: 'Creates an RSA-2048 self-signed certificate stored encrypted on this device. Signatures are cryptographically valid and tamper-evident; recipients see “unknown identity” until they trust your certificate. For legally recognised signatures, import an ID issued by an accredited certificate authority.' },
  );
  if (!r) return null;
  if (r.password !== r.confirm) {
    toast('Passwords do not match', 'err');
    return null;
  }
  const d = await withBusy('Generating keys…', () => bridge.call('id_create', r));
  toast(`Digital ID created for ${d.name}`, 'ok');
  return d;
}

async function importId() {
  const f = await bridge.pickFiles({ accept: '.p12,.pfx', kind: 'p12' });
  if (!f.length) return null;
  const pw = await askPassword('Password of the .p12 / .pfx file');
  if (pw == null) return null;
  const d = await withBusy('Importing…', () => bridge.call('id_import', { path: f[0].path, password: pw }));
  toast(`Imported Digital ID: ${d.name}`, 'ok');
  return d;
}

/** Let the user drag a rectangle on a page. Resolves {page, rect} or null. */
function dragRect(t, hint) {
  return new Promise((resolve) => {
    toast(hint, '', 3500);
    const v = t.viewer;
    const prev = t.tool;
    app.setTool(t, 'select', true);
    let st = null;
    let box = null;
    const down = (e) => {
      const pageEl = e.target.closest('.page');
      if (!pageEl) return;
      e.preventDefault();
      e.stopPropagation();
      st = v.pointAt(e, pageEl);
      st.el = pageEl;
      box = h('<div class="selbox" style="background:rgba(37,99,235,.08)"></div>');
      v.pages[st.page].layers.appendChild(box);
    };
    const move = (e) => {
      if (!st) return;
      const p = v.pointAt(e, st.el);
      Object.assign(box.style, { left: `${Math.min(st.x, p.x)}px`, top: `${Math.min(st.y, p.y)}px`, width: `${Math.abs(p.x - st.x)}px`, height: `${Math.abs(p.y - st.y)}px` });
    };
    const up = (e) => {
      if (!st) return;
      const p = v.pointAt(e, st.el);
      cleanup();
      let rect = { x: Math.min(st.x, p.x), y: Math.min(st.y, p.y), w: Math.abs(p.x - st.x), h: Math.abs(p.y - st.y) };
      if (rect.w < 20 || rect.h < 10) rect = { x: st.x - 90, y: st.y - 30, w: 180, h: 60 };
      resolve({ page: st.page, rect });
    };
    const key = (e) => {
      if (e.key === 'Escape') {
        cleanup();
        resolve(null);
      }
    };
    const cleanup = () => {
      v.el.removeEventListener('pointerdown', down, true);
      v.el.removeEventListener('pointermove', move, true);
      v.el.removeEventListener('pointerup', up, true);
      document.removeEventListener('keydown', key);
      box?.remove();
      app.setTool(t, prev, true);
    };
    v.el.addEventListener('pointerdown', down, true);
    v.el.addEventListener('pointermove', move, true);
    v.el.addEventListener('pointerup', up, true);
    document.addEventListener('keydown', key);
  });
}

// Well-known public timestamp servers (RFC 3161). The user can type any other address.
const TSA_SERVERS = ['http://timestamp.digicert.com', 'http://timestamp.sectigo.com', 'http://timestamp.globalsign.com/tsa/r6advanced1', 'https://freetsa.org/tsr'];

export async function digitalSign(t, preset) {
  let ids = await bridge.call('ids_list');
  // Certificates Windows knows about: smart cards, USB tokens and installed certificates.
  const sys = await bridge.call('system_ids').catch(() => ({ available: false, ids: [] }));
  const canStamp = await bridge.call('can_timestamp').catch(() => false);
  if (!ids.length && !sys.ids.length) {
    const hint = sys.available ? '<div class="small muted" style="margin-top:6px">Have a smart card or USB token? Plug it in, wait a few seconds and open this dialog again.</div>' : '';
    const choice = await modal({ title: 'Digital signature', body: `<div>You need a Digital ID (certificate) to sign digitally.</div>${hint}`, buttons: [{ label: 'Cancel', value: null }, { label: 'Import .p12/.pfx', value: 'import' }, { label: 'Create one', kind: 'primary', value: 'create' }] });
    if (!choice) return;
    const d = choice === 'create' ? await createId() : await importId();
    if (!d) return;
    ids = await bridge.call('ids_list');
  }
  const label = (d) => `${esc(d.name)}${d.email ? ` <${esc(d.email)}>` : ''} — ${d.self_signed ? 'self-signed' : esc(d.issuer)}`;
  const idOptions = sys.ids.length
    ? `${ids.length ? `<optgroup label="ChillPDF Digital IDs">${ids.map((d) => `<option value="p12:${d.id}" data-self="${d.self_signed ? 1 : ''}">${label(d)}</option>`).join('')}</optgroup>` : ''}<optgroup label="Windows certificates and smart cards">${sys.ids.map((d) => `<option value="sys:${d.id}" data-self="${d.self_signed ? 1 : ''}">${label(d)}</option>`).join('')}</optgroup>`
    : ids.map((d) => `<option value="p12:${d.id}" data-self="${d.self_signed ? 1 : ''}">${label(d)}</option>`).join('');
  const lastId = settings.signLastId;
  const stampBlock = canStamp
    ? `<div class="small" style="font-weight:600">Trusted time</div>
    <label class="check small"><input type="checkbox" name="stamp" ${settings.tsaOn ? 'checked' : ''}> Add a timestamp from a timestamp server</label>
    <label class="field ts-url" ${settings.tsaOn ? '' : 'hidden'}><span>Timestamp server address</span><input name="tsa" list="tsa-servers" value="${esc(settings.tsaUrl || TSA_SERVERS[0])}" placeholder="http://…" spellcheck="false"><datalist id="tsa-servers">${TSA_SERVERS.map((u) => `<option value="${u}">`).join('')}</datalist></label>
    <div class="tiny muted ts-url" ${settings.tsaOn ? '' : 'hidden'}>Proves when you signed, independently of this device's clock. Needs internet. Only a fingerprint (hash) of your signature is sent to the server — never the document.</div>
    <div class="small" style="font-weight:600">Long-term validation</div>
    <label class="check small"><input type="checkbox" name="ltv" ${settings.signLtv ? 'checked' : ''}> Include proof that my certificate was not revoked (LTV)</label>
    <div class="tiny muted ltv-note">The signature can then still be checked years from now, after the certificate has expired. ChillPDF asks the certificate authority's revocation service while signing (needs internet; only certificate serial numbers are sent). Best combined with a timestamp.</div>
    <div class="tiny muted ltv-self" hidden>Not available for self-signed Digital IDs — there is no certificate authority to ask.</div>`
    : '';
  const sigs = signatures().filter((s) => s.kind === 'signature');
  const body = h(`<div class="col">
    <label class="field"><span>Sign as</span><select name="id">${idOptions}</select></label>
    <label class="field pw-row"><span>Digital ID password</span><input type="password" name="password"></label>
    <div class="tiny muted sys-row" hidden>The key stays in Windows or on your smart card / token. Windows asks for the PIN when you sign.</div>
    <label class="field"><span>Reason</span><select name="reason"><option>I approve this document</option><option>I am the author of this document</option><option>I have reviewed this document</option><option>I agree to the terms defined by this document</option><option value="">(none)</option></select></label>
    <div class="row"><label class="field grow"><span>Location</span><input name="location" value="Bacolod City, Philippines"></label><label class="field grow"><span>Contact</span><input name="contact" value=""></label></div>
    <div class="small" style="font-weight:600">Appearance</div>
    <label class="check small"><input type="checkbox" name="visible" checked> Visible signature on the page</label>
    <label class="check small"><input type="checkbox" name="withimg" ${sigs.length ? 'checked' : ''} ${sigs.length ? '' : 'disabled'}> Include my handwritten signature ${sigs.length ? '' : '(create one under Fill & Sign → Signature)'}</label>
    <label class="check small"><input type="checkbox" name="show_name" checked> Show name</label>
    <label class="check small"><input type="checkbox" name="show_date" checked> Show date</label>
    <label class="check small"><input type="checkbox" name="show_reason"> Show reason</label>
    <label class="field"><span>Certify (author signature)</span><select name="certify"><option value="">No — normal approval signature</option><option value="2">Certify: allow form filling and signing only</option><option value="3">Certify: allow forms, signing and comments</option><option value="1">Certify: no changes allowed</option></select></label>
    ${stampBlock}
    <div class="note">The document is saved as a new file and sealed. Any later change to the signed content will show as <b>modified</b> in Acrobat, PDFelement and ChillPDF.</div></div>`);
  const idSel = $('[name=id]', body);
  if (lastId && [...idSel.options].some((o) => o.value === lastId)) idSel.value = lastId;
  const syncSource = () => {
    const system = idSel.value.startsWith('sys:');
    $('.pw-row', body).hidden = system;
    $('.sys-row', body).hidden = !system;
    // long-term validation needs a certificate authority behind the ID
    const ltvBox = $('[name=ltv]', body);
    if (ltvBox) {
      const self = !!idSel.selectedOptions[0]?.dataset.self;
      ltvBox.disabled = self;
      $('.ltv-note', body).hidden = self;
      $('.ltv-self', body).hidden = !self;
    }
  };
  idSel.onchange = syncSource;
  syncSource();
  const stampBox = $('[name=stamp]', body);
  if (stampBox) stampBox.onchange = () => $$('.ts-url', body).forEach((e) => (e.hidden = !stampBox.checked));
  const r = await modal({ title: 'Sign with Digital ID', body, wide: true, buttons: [{ label: 'Cancel', value: null }, { label: 'Continue', kind: 'primary', action: () => Object.fromEntries($$('[name]', body).map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value])) }] });
  if (!r) return;
  const system = r.id.startsWith('sys:');
  const signId = r.id.slice(4);
  if (!system && !r.password) return toast('Enter your Digital ID password', 'err');
  let tsa = null;
  if (r.stamp) {
    tsa = (r.tsa || '').trim();
    if (!/^https?:\/\/[^\s/]+/i.test(tsa)) return toast('Enter the timestamp server address, starting with http:// or https://', 'err', 5000);
  }
  let place = preset || null;
  if (r.visible && !place) {
    place = await dragRect(t, 'Drag a box where the signature should appear (Esc to cancel)');
    if (!place) return;
  }
  const opts = { reason: r.reason || null, location: r.location || null, contact: r.contact || null, show_name: r.show_name, show_date: r.show_date, show_reason: r.show_reason, certify: r.certify ? Number(r.certify) : null, tsa, ltv: !!r.ltv && !idSel.selectedOptions[0]?.dataset.self };
  if (place) {
    opts.page = place.page;
    opts.rect = place.rect;
    if (r.withimg && sigs[0]) opts.image = sigs[0].data;
  }
  const tg = await bridge.saveTarget(`${t.name.replace(/\.pdf$/i, '')} (signed).pdf`);
  if (!tg) return;
  const ok = await app.exportTo(t, tg, { sign: system ? { id: signId, source: 'system', opts } : { id: signId, password: r.password, opts }, markSaved: false });
  if (!ok) return;
  // Remember what worked for next time.
  settings.signLastId = r.id;
  if (canStamp) {
    settings.tsaOn = !!r.stamp;
    if (tsa) settings.tsaUrl = tsa;
    if (!idSel.selectedOptions[0]?.dataset.self) settings.signLtv = !!r.ltv;
  }
  if (tg.finalize !== 'download' && (await confirmBox('Signed', 'The signed document was saved. Open it now to view and verify the signature?', 'Open signed file'))) {
    const nt = await app.openPath(tg.final_path || tg.path, tg.name);
    if (nt) setTimeout(() => verifyPanel(nt), 500);
  }
}

// ------------------------------------------------------------------ verification
function statusOf(s) {
  if (s.error) return { cls: 'err', text: 'Invalid', detail: s.error };
  if (!s.integrity_ok || !s.signature_ok) return { cls: 'err', text: 'Invalid — document altered', detail: 'The signed content was changed after signing.' };
  if (s.revocation === 'revoked') return { cls: 'err', text: 'Certificate revoked', detail: `The signer's certificate was revoked${s.revocation_time ? ' on ' + new Date(s.revocation_time).toLocaleDateString() : ''}. Do not rely on this signature unless a trusted timestamp proves it was made before that date.` };
  if (!s.covers_whole_file && !s.only_validation_added) return { cls: 'warn', text: 'Valid, with later changes', detail: 'The signed revision is intact; changes (e.g. additional signatures or comments) were added afterwards.' };
  if (!s.trusted) return { cls: 'warn', text: 'Valid, identity unknown', detail: s.self_signed ? 'Self-signed certificate. Trust it only if you know it belongs to the signer.' : 'The certificate is not in your trusted list.' };
  return { cls: 'ok', text: 'Valid & trusted', detail: 'Unchanged since signing and signed by a trusted identity.' };
}

// Row describing the revocation information embedded with a signature (long-term validation).
function revocationRow(s) {
  if (!s.revocation) return '';
  const when = s.revocation_time ? new Date(s.revocation_time).toLocaleString() : '';
  const src = s.revocation_source === 'CRL' ? 'revocation list (CRL)' : 'OCSP response';
  if (s.revocation === 'revoked') return `<tr><td>Revocation</td><td><span class="badge err">Revoked</span> ${esc(when)} — embedded ${src}</td></tr>`;
  if (s.revocation !== 'good') return `<tr><td>Revocation</td><td><span class="badge warn">Unknown</span> the embedded ${src} does not know this certificate</td></tr>`;
  const ltv = s.ltv ? '<span class="badge ok">LTV enabled</span>' : '<span class="badge warn">Incomplete</span><div class="muted">Revocation information is missing for part of the certificate chain.</div>';
  return `<tr><td>Revocation</td><td>Not revoked as of ${esc(when)} — embedded ${src} ${ltv}</td></tr>`;
}

// Row describing the RFC 3161 timestamp of a signature, if it has one.
function stampRow(s) {
  if (!s.timestamp && !s.timestamp_note) return '';
  const when = s.timestamp ? new Date(s.timestamp).toLocaleString() : '—';
  const by = s.timestamp_by ? ` by ${esc(s.timestamp_by)}` : '';
  const state = s.timestamp_ok ? '<span class="badge ok">Verified</span>' : `<span class="badge warn">Not confirmed</span>${s.timestamp_note ? `<div class="muted">${esc(s.timestamp_note)}</div>` : ''}`;
  return `<tr><td>Timestamp</td><td>${esc(when)}${by} ${state}</td></tr>`;
}

export async function renderSignatureList(t, body) {
  body.innerHTML = '<div class="small muted">Checking signatures…</div>';
  let list = [];
  try {
    list = t.info.signatures ? await bridge.call('verify', { doc: t.id }) : [];
  } catch (e) {
    body.innerHTML = `<div class="note err small">${esc(e.message)}</div>`;
    return;
  }
  body.innerHTML = '';
  if (!list.length) {
    body.innerHTML = '<div class="empty small">This document has no digital signatures.</div>';
    return;
  }
  for (const s of list) {
    const st = statusOf(s);
    body.appendChild(
      h(`<div class="list-item" style="cursor:default"><div class="row"><b class="grow ellipsis">${esc(s.signer || s.field)}</b><span class="badge ${st.cls}">${st.text}</span></div>
      <div class="tiny muted" style="margin-top:6px">${esc(st.detail)}</div>
      <table class="kv tiny" style="margin-top:6px"><tr><td>Signed</td><td>${esc(formatPdfDate(s.signed_at))}${s.timestamp ? '' : ' <span class="muted">(signer’s device clock)</span>'}</td></tr>${stampRow(s)}${revocationRow(s)}${s.reason ? `<tr><td>Reason</td><td>${esc(s.reason)}</td></tr>` : ''}${s.location ? `<tr><td>Location</td><td>${esc(s.location)}</td></tr>` : ''}<tr><td>Issuer</td><td>${esc(s.issuer || '—')}</td></tr><tr><td>Certificate</td><td>${s.cert_valid_now ? 'Within validity period' : 'Expired / not yet valid'}</td></tr><tr><td>Format</td><td>${esc(s.sub_filter)}</td></tr></table></div>`),
    );
  }
}

export async function verifyPanel(t) {
  const body = h('<div class="col"></div>');
  await renderSignatureList(t, body);
  modal({ title: 'Signature validation', body, wide: true, buttons: [{ label: 'Manage trusted certificates', value: null, action: () => manageIds() }, { label: 'Close', kind: 'primary', value: null }] });
}

function formatPdfDate(s) {
  const m = /D:(\d{4})(\d{2})(\d{2})(\d{2})?(\d{2})?(\d{2})?/.exec(s || '');
  if (!m) return s || '—';
  return new Date(`${m[1]}-${m[2]}-${m[3]}T${m[4] || '00'}:${m[5] || '00'}:${m[6] || '00'}`).toLocaleString();
}
