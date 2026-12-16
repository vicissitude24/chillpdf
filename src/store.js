// Local persistence: settings, recent files, signature library. Everything stays on
// this device unless the user turns on Google Drive sync. Author: Jorge Maravilla

const KEY = 'chillpdf.v1';
const defaults = {
  author: 'Jorge Maravilla',
  defaultFont: 'Montserrat',
  theme: 'system',
  ocrLang: 'eng',
  renderQuality: 1,
  driveScope: 'file',
  driveSyncSignatures: true,
  driveFolder: 'ChillPDF',
  continuous: true,
  recentMax: 30,
  showSidebar: true,
  googleClientId: '',
  scanDriver: 'wia',
  twainSource: '',
  odaPath: '',
};

function load() {
  try {
    return JSON.parse(localStorage.getItem(KEY) || '{}');
  } catch {
    return {};
  }
}
let state = load();
function persist() {
  try {
    localStorage.setItem(KEY, JSON.stringify(state));
  } catch {
    /* storage unavailable (private mode) */
  }
}

export const settings = new Proxy(
  {},
  {
    get: (_, k) => (state.settings?.[k] ?? defaults[k]),
    set: (_, k, v) => {
      state.settings = { ...(state.settings || {}), [k]: v };
      persist();
      return true;
    },
  },
);

export function recents() {
  return state.recents || [];
}
export function addRecent(entry) {
  const list = recents().filter((r) => r.path !== entry.path);
  list.unshift({ ...entry, at: Date.now() });
  state.recents = list.slice(0, settings.recentMax);
  persist();
}
export function removeRecent(path) {
  state.recents = recents().filter((r) => r.path !== path);
  persist();
}
export function updateRecentThumb(path, thumb) {
  const r = recents().find((x) => x.path === path);
  if (r) {
    r.thumb = thumb;
    persist();
  }
}

/** Signatures & initials: [{id, kind:'signature'|'initials', data (png data URL), w, h, created}] */
export function signatures() {
  return state.signatures || [];
}
export function saveSignature(sig) {
  state.signatures = [sig, ...signatures().filter((s) => s.id !== sig.id)].slice(0, 20);
  persist();
}
export function deleteSignature(id) {
  state.signatures = signatures().filter((s) => s.id !== id);
  persist();
}
export function replaceSignatures(list) {
  state.signatures = list;
  persist();
}
export function customStamps() {
  return state.stamps || [];
}
export function saveStamp(s) {
  state.stamps = [s, ...customStamps().filter((x) => x.label !== s.label)].slice(0, 30);
  persist();
}
export function applyTheme() {
  const t = settings.theme;
  if (t === 'system') document.documentElement.removeAttribute('data-theme');
  else document.documentElement.setAttribute('data-theme', t);
}
