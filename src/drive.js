// Google Drive integration (your personal Drive is the only cloud ChillPDF talks to).
// Uses least-privilege scopes: drive.file (only files ChillPDF creates or you open with it)
// and drive.appdata (hidden app folder for synced signatures). Author: Jorge Maravilla
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { h, esc, toast, toastErr, modal, confirmBox, formBox, withBusy, fmtBytes } from './ui.js';
import { settings, signatures, replaceSignatures } from './store.js';

let app;
export function init(a) {
  app = a;
}

const call = (cmd, args) => bridge.driveCall(cmd, args);

async function ensureConnected() {
  const st = await call('status');
  if (st.connected) return st;
  const ok = await confirmBox(
    'Connect Google Drive',
    `<div class="col small"><div>ChillPDF will ask Google for permission to:</div><ul style="margin:0;padding-left:18px"><li>create and open <b>only the files ChillPDF saves</b> in your Drive (folder “${esc(settings.driveFolder)}”)</li><li>keep your saved signatures in a hidden app folder</li></ul><div class="muted">ChillPDF cannot see your other Drive files. You can disconnect any time.</div></div>`,
    'Connect',
  );
  if (!ok) throw new Error('Google Drive not connected');
  if (!st.configured) await configureClient();
  let res;
  try {
    res = await withBusy('Waiting for Google sign-in in your browser…', () => call('connect', { folder: settings.driveFolder }));
  } catch (e) {
    if (String(e.message).includes('NEEDS_CLIENT_ID')) {
      await configureClient();
      res = await withBusy('Waiting for Google sign-in in your browser…', () => call('connect', { folder: settings.driveFolder }));
    } else throw e;
  }
  toast(`Connected as ${res.email || 'your Google account'}`, 'ok');
  syncSignaturesDown().catch(() => {});
  return res;
}

/** One-time setup: your own Google Cloud OAuth client (Desktop app) keeps Drive access private to you. */
export async function configureClient() {
  const r = await formBox(
    'Google Drive setup (one time)',
    [
      { name: 'client_id', label: 'OAuth Client ID (Desktop app)', placeholder: '1234-abc.apps.googleusercontent.com' },
      { name: 'client_secret', label: 'Client secret', type: 'password' },
    ],
    'Save',
    { intro: 'ChillPDF connects to <b>your own</b> Google Cloud project so no third party can access your Drive. In Google Cloud Console: enable the <b>Google Drive API</b>, configure the OAuth consent screen (add yourself as a test user), then create an <b>OAuth client ID → Desktop app</b> and paste the values here. See the setup guide shipped with ChillPDF.' },
  );
  if (!r || !r.client_id) throw new Error('Google Drive setup cancelled');
  await call('configure', r);
}

export async function browse() {
  const st = await ensureConnected();
  const body = h('<div class="col"><div class="row"><span class="small muted grow"></span><button class="btn sm" data-a="up">' + icon('upload') + ' Upload PDF</button><button class="btn sm ghost" data-a="refresh">' + icon('refresh') + '</button><button class="btn sm ghost" data-a="out">' + icon('logout') + ' Disconnect</button></div><div class="list"></div></div>');
  body.querySelector('.muted').textContent = `${st.email || ''} · folder “${settings.driveFolder}”`;
  const list = body.querySelector('.list');
  const draw = async () => {
    list.innerHTML = '<div class="small muted">Loading…</div>';
    const files = await call('list', { folder: settings.driveFolder });
    list.innerHTML = '';
    if (!files.length) list.innerHTML = '<div class="empty small">No PDFs saved from ChillPDF yet. Use “Save to Drive” in any document.</div>';
    for (const f of files) {
      const e = h(`<div class="list-item row"><span style="color:#d93025">${icon('pdf')}</span><div class="grow"><div class="small ellipsis"><b>${esc(f.name)}</b></div><div class="tiny muted">${new Date(f.modifiedTime).toLocaleString()} · ${fmtBytes(+f.size || 0)}</div></div></div>`);
      e.onclick = async () => {
        document.querySelector('.backdrop .x')?.click();
        const path = await withBusy('Downloading from Drive…', () => call('download', { id: f.id, name: f.name }));
        const t = await app.openPath(path, f.name, { driveId: f.id });
        if (t) t.driveId = f.id;
      };
      list.appendChild(e);
    }
  };
  body.onclick = async (e) => {
    const a = e.target.closest('[data-a]')?.dataset.a;
    try {
      if (a === 'refresh') draw();
      if (a === 'up') {
        const fs = await bridge.pickPdf(true);
        for (const f of fs) await withBusy(`Uploading ${f.name}…`, () => call('upload', { path: f.path, name: f.name, folder: settings.driveFolder }));
        draw();
      }
      if (a === 'out' && (await confirmBox('Disconnect Google Drive', 'Remove ChillPDF’s access to your Google Drive on this device?', 'Disconnect'))) {
        await call('disconnect');
        document.querySelector('.backdrop .x')?.click();
        toast('Disconnected');
      }
    } catch (err) {
      toastErr(err);
    }
  };
  draw().catch(toastErr);
  await modal({ title: 'Google Drive', body, wide: true });
}

export async function saveToDrive(t) {
  await ensureConnected();
  const out = await bridge.tempPath(t.name.endsWith('.pdf') ? t.name : `${t.name}.pdf`);
  await withBusy('Uploading to Google Drive…', async () => {
    await bridge.call('export', { doc: t.id, out, mark_saved: false, opts: { items: t.exportItems(), author: settings.author, keep_password: true } });
    const r = await call('upload', { path: out, name: t.name, folder: settings.driveFolder, id: t.driveId || null });
    t.driveId = r.id;
  });
  toast(`Saved to Google Drive › ${settings.driveFolder}`, 'ok');
}

export async function officeToPdf() {
  const f = await bridge.pickFiles({ accept: '.doc,.docx,.odt,.rtf,.txt,.xls,.xlsx,.ods,.csv,.ppt,.pptx,.odp', kind: 'office' });
  if (!f.length) return;
  await ensureConnected();
  const path = await withBusy('Converting with Google Drive…', () => call('office_to_pdf', { path: f[0].path, name: f[0].name }));
  const name = f[0].name.replace(/\.[^.]+$/, '') + '.pdf';
  const t = await app.openPath(path, name);
  if (t) {
    t.isNew = true;
    t.setDirty(true);
  }
  toast('Converted. The temporary copy was removed from your Drive.', 'ok');
}

export async function pdfToWord(t) {
  await ensureConnected();
  const r = await formBox('PDF → Word', [{ name: 'fmt', label: 'Format', type: 'select', value: 'docx', options: [{ value: 'docx', label: 'Word (.docx)' }, { value: 'odt', label: 'OpenDocument (.odt)' }, { value: 'txt', label: 'Plain text (.txt)' }] }], 'Convert', { intro: 'Converted by Google Drive (includes OCR for scanned pages). Layout fidelity depends on the document; tables and columns may need touch-up. The temporary Drive copy is deleted afterwards.' });
  if (!r) return;
  const tg = await bridge.saveTarget(t.name.replace(/\.pdf$/i, '') + '.' + r.fmt, r.fmt);
  if (!tg) return;
  const src = await bridge.tempPath(t.name);
  await withBusy('Converting with Google Drive…', async () => {
    await bridge.call('export', { doc: t.id, out: src, mark_saved: false, opts: { items: t.exportItems(), keep_password: false } });
    await call('pdf_to_doc', { path: src, name: t.name, format: r.fmt, out: tg.path });
  });
  await bridge.finishSave(tg);
  toast('Document saved', 'ok');
}

export async function requestSignature(t) {
  await ensureConnected();
  const r = await formBox(
    'Request a signature (via Google Drive)',
    [
      { name: 'email', label: 'Signer’s email', type: 'email' },
      { name: 'message', label: 'Message', type: 'textarea', value: `Hi, please review and sign “${t.name}”. You can sign it with ChillPDF, Adobe Acrobat or PDFelement, then upload the signed version back to this shared file (File › Manage versions in Drive).` },
      { name: 'role', label: 'Permission', type: 'select', value: 'writer', options: [{ value: 'writer', label: 'Can edit (needed to upload the signed version)' }, { value: 'commenter', label: 'Can comment' }] },
    ],
    'Upload & share',
    { intro: 'Uploads this PDF to your Drive folder “Signature requests” and shares it with the signer. Google emails them the link. For legally binding multi-party workflows with an audit trail, a dedicated e-signature service is still recommended.' },
  );
  if (!r) return;
  if (!/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(r.email)) return toast('Enter a valid email', 'err');
  const out = await bridge.tempPath(t.name);
  const res = await withBusy('Uploading & sharing…', async () => {
    await bridge.call('export', { doc: t.id, out, mark_saved: false, opts: { items: t.exportItems(), author: settings.author, keep_password: true } });
    return call('share_for_signature', { path: out, name: t.name, email: r.email, message: r.message, role: r.role, folder: `${settings.driveFolder}/Signature requests` });
  });
  toast(`Shared with ${r.email}`, 'ok');
  modal({ title: 'Signature requested', body: `<div class="col small"><div>${esc(r.email)} received an email from Google with access to the file.</div><div class="note">Track it under Google Drive › ${esc(settings.driveFolder)} › Signature requests. When the signer uploads a new version, open it from Drive in ChillPDF and use <b>Verify signatures</b>.</div><div style="word-break:break-all">${esc(res.link || '')}</div></div>` });
}

// ---- signature sync (hidden appDataFolder)
export async function syncSignaturesUp() {
  if (!bridge.isTauri || !settings.driveSyncSignatures) return;
  const st = await call('status');
  if (!st.connected) return;
  await call('appdata_put', { name: 'signatures.json', content: JSON.stringify(signatures()) });
}
export async function syncSignaturesDown() {
  if (!bridge.isTauri || !settings.driveSyncSignatures) return;
  const txt = await call('appdata_get', { name: 'signatures.json' });
  if (!txt) return syncSignaturesUp();
  const remote = JSON.parse(txt);
  const map = new Map([...remote, ...signatures()].map((s) => [s.id, s]));
  replaceSignatures([...map.values()].sort((a, b) => b.created - a.created).slice(0, 20));
  await syncSignaturesUp();
}
