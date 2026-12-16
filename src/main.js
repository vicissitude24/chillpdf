// ChillPDF application shell. Author: Jorge Maravilla
import '@fontsource/montserrat/400.css';
import '@fontsource/montserrat/500.css';
import '@fontsource/montserrat/600.css';
import '@fontsource/montserrat/700.css';
import './styles.css';
import * as bridge from './bridge.js';
import { icon } from './icons.js';
import { $, $$, h, esc, toast, toastErr, modal, confirmBox, promptBox, menu, withBusy, fmtBytes } from './ui.js';
import { settings, recents, addRecent, removeRecent, updateRecentThumb, applyTheme } from './store.js';
import { Viewer } from './viewer.js';
import { Overlay, TOOL_DEFAULTS } from './overlay.js';
import { EditLayer, FormLayer } from './layers.js';
import * as tools from './tools.js';
import * as sign from './sign.js';
import * as organizer from './organizer.js';
import * as drive from './drive.js';
import * as view from './view.js';
import * as structure from './structure.js';
import * as compare from './compare.js';
import * as batch from './batch.js';
import * as cad from './cad.js';

applyTheme();
const app = {
  tabs: [],
  active: null,
  activeTab: () => app.active,
};
window.chill = app; // debugging aid

// ===================================================================== document tab
class DocTab {
  constructor(res, meta) {
    this.info = res.info;
    this.id = res.info.id;
    this.items = (res.items || []).map((x) => ({ ...x, id: x.id || Math.random().toString(36).slice(2) }));
    this.path = meta.path || res.info.path || null;
    this.uri = meta.uri || null;
    this.isNew = !!meta.isNew;
    this.name = meta.name || res.info.name || 'Untitled.pdf';
    this.rev = 1;
    this.formRev = 0;
    this.dirty = !!meta.isNew;
    this.history = [];
    this.future = [];
    this.tool = 'hand';
    this.toolProps = JSON.parse(JSON.stringify(TOOL_DEFAULTS));
    this.toolProps.addtext = { size: 12, color: '#000000', family: settings.defaultFont };
    this.ribbon = 'home';
    this.quality = settings.renderQuality;
    this.view = 'viewer';
  }
  /** Tile cache key: document revision plus the layer visibility version. */
  get vrev() {
    return this.lrev ? `${this.rev}.${this.lrev}` : this.rev;
  }
  pushHistory(e) {
    this.history.push(e);
    if (this.history.length > 200) this.history.shift();
    this.future = [];
    refreshChrome();
  }
  setDirty(v) {
    this.dirty = v;
    renderTabs();
    refreshChrome();
  }
  /** Run an engine mutation; `pages` = list of pages to re-render or 'structure'. */
  async engineOp(fn, pages, opts = {}) {
    const itemsBefore = JSON.stringify(this.items);
    const r = await fn();
    if (opts.remap) this.overlay.remap(opts.remap);
    this.history.push({ type: 'engine', itemsBefore, itemsAfter: JSON.stringify(this.items) });
    this.future = [];
    this.rev++;
    if (!opts.keepForms) this.formRev++;
    this.dirty = true;
    if (pages === 'structure') {
      this.logicRev = (this.logicRev ?? 0) + 1;
      this.info = await bridge.call('info', { doc: this.id });
      this.viewer.reload();
      this.overlay.renderAll();
    } else this.viewer.invalidate(pages);
    if (this.edit.active) this.edit.setActive(true);
    renderTabs();
    refreshChrome();
    sidebarRefresh(this);
    return r;
  }
  async undo() {
    const e = this.history.pop();
    if (!e) return;
    if (e.type === 'overlay') this.overlay.restore(e.before);
    else if (e.type === 'outline') {
      this.outline = JSON.parse(e.before);
      sidebarRefresh(this);
    } else {
      const r = await bridge.call('undo', { doc: this.id });
      this.items = JSON.parse(e.itemsBefore);
      await this.afterEngineHistory(r.info);
    }
    this.future.push(e);
    this.setDirty(true);
  }
  async redo() {
    const e = this.future.pop();
    if (!e) return;
    if (e.type === 'overlay') this.overlay.restore(e.after);
    else if (e.type === 'outline') {
      this.outline = JSON.parse(e.after);
      sidebarRefresh(this);
    } else {
      const r = await bridge.call('redo', { doc: this.id });
      this.items = JSON.parse(e.itemsAfter);
      await this.afterEngineHistory(r.info);
    }
    this.history.push(e);
    this.setDirty(true);
  }
  async afterEngineHistory(info) {
    const structural = info.pages.length !== this.info.pages.length || info.pages.some((p, i) => p.w !== this.info.pages[i]?.w || p.h !== this.info.pages[i]?.h);
    this.info = info;
    this.rev++;
    this.formRev++;
    this.logicRev = (this.logicRev ?? 0) + 1;
    if (structural) this.viewer.reload();
    else this.viewer.invalidate();
    this.overlay.deselect();
    this.overlay.renderAll();
    if (this.edit.active) this.edit.setActive(true);
    sidebarRefresh(this);
  }
  /** Items ready for saving (drops UI-only fields and pending redaction marks). */
  exportItems() {
    return this.items.filter((i) => i.type !== 'redact').map((i) => Object.fromEntries(Object.entries(i).filter(([k]) => !k.startsWith('_'))));
  }
}

// ===================================================================== layout
const root = $('#app');
root.innerHTML = `
  <div class="topbar">
    <div class="brand" data-act="home" title="Home"><img src="/icon.svg" alt=""><span>Chill<b>PDF</b></span></div>
    <button class="iconbtn mobile-only back-btn hidden" data-act="home">${icon('chevl')}</button>
    <div class="mobile-only grow ellipsis mtitle" style="font-weight:600"></div>
    <div class="tabs"></div>
    <div class="row doc-actions" style="gap:2px">
      <button class="iconbtn" data-act="undo" title="Undo (Ctrl+Z)">${icon('undo')}</button>
      <button class="iconbtn" data-act="redo" title="Redo (Ctrl+Y)">${icon('redo')}</button>
      <button class="iconbtn" data-act="search" title="Find (Ctrl+F)">${icon('search')}</button>
      <button class="iconbtn mobile-only" data-act="save" title="Save (Ctrl+S)">${icon('save')}</button>
      <button class="btn sm primary save-btn" data-act="save" title="Save (Ctrl+S)">${icon('save')}<span>Save</span></button>
      <button class="iconbtn" data-act="more" title="More">${icon('more')}</button>
    </div>
    <button class="iconbtn home-only" data-act="open" title="Open PDF (Ctrl+O)">${icon('open')}</button>
    <button class="iconbtn home-only" data-act="settings" title="Settings">${icon('settings')}</button>
  </div>
  <div class="ribbon hidden"><div class="ribbon-tabs"></div><div class="ribbon-body"></div></div>
  <div class="workspace"></div>
  <div class="statusbar hidden"></div>
  <div class="bottombar hidden"><div class="sheet-tools"></div><div class="modes"></div></div>`;
const workspace = $('.workspace');

// ===================================================================== ribbon definitions
const RIBBONS = [
  {
    key: 'home',
    label: 'Home',
    mobile: 'View',
    mobileIcon: 'page',
    items: [
      { k: 'hand', label: 'Hand', icon: 'hand', tool: 'hand' },
      { k: 'select', label: 'Select', icon: 'pointer', tool: 'select' },
      '|',
      { k: 'zoomout', label: 'Zoom out', icon: 'zoomout', act: (t) => t.viewer.zoomBy(1 / 1.2) },
      { k: 'zoomin', label: 'Zoom in', icon: 'zoomin', act: (t) => t.viewer.zoomBy(1.2) },
      { k: 'fitw', label: 'Fit width', icon: 'fitw', act: (t) => t.viewer.applyFit('width') },
      { k: 'fitp', label: 'Fit page', icon: 'fitp', act: (t) => t.viewer.applyFit('page') },
      '|',
      { k: 'readmode', label: 'Read mode', icon: 'readmode', act: (t) => view.readMode(t) },
      { k: 'speak', label: 'Read aloud', icon: 'speak', act: (t) => tools.readAloud(t) },
      { k: 'sidebar', label: 'Panel', icon: 'sidebar', desktop: true, act: () => toggleSidebar() },
      '|',
      { k: 'compare', label: 'Compare', icon: 'compare', act: (t) => compare.open(t) },
      { k: 'print', label: 'Print', icon: 'print', act: (t) => tools.print(t) },
      { k: 'share', label: 'Share', icon: 'share', act: (t) => tools.shareDoc(t) },
      { k: 'drive-save', label: 'Save to Drive', icon: 'drive', act: (t) => drive.saveToDrive(t) },
      { k: 'props', label: 'Properties', icon: 'info', act: (t) => tools.properties(t) },
    ],
  },
  {
    key: 'view',
    label: 'View',
    mobile: null, // on phones these tools appear in the "View" strip
    mobileIcon: 'book',
    items: [
      { k: 'read', label: 'Read mode', icon: 'readmode', act: (t) => view.readMode(t) },
      { k: 'reader', label: 'Reader view', icon: 'book', act: (t) => view.readerView(t) },
      { k: 'present', label: 'Present', icon: 'present', desktop: true, act: (t) => view.presentation(t) },
      '|',
      { k: 'single', label: 'Single page', icon: 'single', on: (t) => t.viewer.mode === 'single', act: (t) => view.setLayout(t, 'single') },
      { k: 'cont', label: 'Continuous', icon: 'continuous', on: (t) => t.viewer.mode === 'continuous', act: (t) => view.setLayout(t, 'continuous') },
      { k: 'two', label: 'Two pages', icon: 'twopage', on: (t) => t.viewer.mode === 'two', act: (t) => view.setLayout(t, 'two') },
      { k: 'twocont', label: 'Two-page scroll', icon: 'twocont', on: (t) => t.viewer.mode === 'two-cont', act: (t) => view.setLayout(t, 'two-cont') },
      { k: 'cover', label: 'Cover page', icon: 'cover', on: (t) => t.viewer.cover, act: (t) => view.toggleCover(t) },
      '|',
      { k: 'rulers', label: 'Rulers', icon: 'ruler', desktop: true, on: (t) => !!t.viewer.rulers, act: (t, b) => view.rulersMenu(t, b) },
      { k: 'grid', label: 'Grid', icon: 'grid', on: (t) => t.viewer.grid > 0, act: (t, b) => view.gridMenu(t, b) },
      '|',
      { k: 'night', label: 'Night', icon: 'moon', on: (t) => t.viewer.night, act: (t) => (t.viewer.setNight(!t.viewer.night), app.refreshChrome()) },
      { k: 'fitw2', label: 'Fit width', icon: 'fitw', desktop: true, act: (t) => t.viewer.applyFit('width') },
      { k: 'fitp2', label: 'Fit page', icon: 'fitp', desktop: true, act: (t) => t.viewer.applyFit('page') },
    ],
  },
  {
    key: 'comment',
    label: 'Comment',
    mobile: 'Comment',
    mobileIcon: 'comment',
    items: [
      { k: 'select', label: 'Select', icon: 'pointer', tool: 'select' },
      { k: 'highlight', label: 'Highlight', icon: 'highlight', tool: 'highlight' },
      { k: 'underline', label: 'Underline', icon: 'underline', tool: 'underline' },
      { k: 'strikeout', label: 'Strikeout', icon: 'strike', tool: 'strikeout' },
      { k: 'squiggly', label: 'Squiggly', icon: 'squiggly', tool: 'squiggly' },
      '|',
      { k: 'pen', label: 'Pen', icon: 'pen', tool: 'pen' },
      { k: 'marker', label: 'Marker', icon: 'marker', tool: 'marker' },
      { k: 'rect', label: 'Rectangle', icon: 'square', tool: 'rect' },
      { k: 'ellipse', label: 'Ellipse', icon: 'circle', tool: 'ellipse' },
      { k: 'line', label: 'Line', icon: 'line', tool: 'line' },
      { k: 'arrow', label: 'Arrow', icon: 'arrow', tool: 'arrow' },
      '|',
      { k: 'freetext', label: 'Text box', icon: 'textbox', tool: 'freetext' },
      { k: 'note', label: 'Note', icon: 'note', tool: 'note' },
      { k: 'stamp', label: 'Stamp', icon: 'stamp', act: (t) => tools.chooseStamp(t) },
      { k: 'eraser', label: 'Eraser', icon: 'eraser', tool: 'eraser' },
      '|',
      { k: 'mdist', label: 'Distance', icon: 'distance', tool: 'measure-distance' },
      { k: 'mper', label: 'Perimeter', icon: 'perimeter', tool: 'measure-perimeter' },
      { k: 'marea', label: 'Area', icon: 'area', tool: 'measure-area' },
      { k: 'mscale', label: 'Scale', icon: 'scale', act: () => view.scaleDialog() },
      '|',
      { k: 'colour', label: 'Colour', icon: 'palette', act: (t, b) => tools.toolColor(t, b) },
      { k: 'comments', label: 'Comments', icon: 'comment', act: (t) => showSidebarTab('comments') },
    ],
  },
  {
    key: 'edit',
    label: 'Edit',
    mobile: 'Edit',
    mobileIcon: 'edit',
    items: [
      { k: 'edit', label: 'Edit text & images', icon: 'edit', tool: 'edit' },
      { k: 'addtext', label: 'Add text', icon: 'text', tool: 'addtext' },
      { k: 'addimage', label: 'Add image', icon: 'image', act: (t) => tools.addImage(t) },
      { k: 'whiteout', label: 'Whiteout', icon: 'whiteout', tool: 'whiteout' },
      { k: 'paramode', label: 'Paragraphs', icon: 'paragraph', on: () => settings.editParagraphs !== false, act: (t) => toggleParagraphMode(t) },
      { k: 'replace', label: 'Find & replace', icon: 'replace', act: (t) => openSearch(t, true) },
      '|',
      { k: 'link', label: 'Link', icon: 'link', tool: 'link' },
      { k: 'bookmark', label: 'Bookmark', icon: 'bookmark', act: (t) => structure.addBookmark(t).then(() => showSidebarTab('outline')) },
      '|',
      { k: 'watermark', label: 'Watermark', icon: 'watermark', act: (t) => tools.watermark(t) },
      { k: 'header', label: 'Header & footer', icon: 'header', act: (t) => tools.headerFooter(t) },
      { k: 'numbers', label: 'Page numbers', icon: 'numbers', act: (t) => tools.pageNumbers(t) },
      { k: 'bates', label: 'Bates', icon: 'bates', act: (t) => tools.bates(t) },
      { k: 'attach', label: 'Attachments', icon: 'clip', act: (t) => showSidebarTab('attachments') },
    ],
  },
  {
    key: 'sign',
    label: 'Fill & Sign',
    mobile: 'Sign',
    mobileIcon: 'signature',
    items: [
      { k: 'fill', label: 'Fill form', icon: 'form', tool: 'fill' },
      { k: 'text', label: 'Text', icon: 'text', tool: 'text' },
      { k: 'check', label: 'Check', icon: 'check', tool: 'check' },
      { k: 'cross', label: 'Cross', icon: 'cross', tool: 'cross' },
      { k: 'dot', label: 'Dot', icon: 'dot', tool: 'dot' },
      { k: 'date', label: 'Date', icon: 'calendar', tool: 'date' },
      '|',
      { k: 'signature', label: 'Signature', icon: 'signature', act: (t) => sign.chooseSignature(t, 'signature') },
      { k: 'initials', label: 'Initials', icon: 'pen', act: (t) => sign.chooseSignature(t, 'initials') },
      '|',
      { k: 'digisign', label: 'Digital signature', icon: 'idcard', act: (t) => sign.digitalSign(t) },
      { k: 'verify', label: 'Verify signatures', icon: 'verify', act: (t) => sign.verifyPanel(t) },
      { k: 'ids', label: 'Digital IDs', icon: 'key', act: () => sign.manageIds() },
      { k: 'request', label: 'Request signature', icon: 'send', act: (t) => drive.requestSignature(t) },
    ],
  },
  {
    key: 'form',
    label: 'Form',
    mobile: null, // on phones these tools appear in the "Sign" strip
    mobileIcon: 'form',
    items: [
      { k: 'fill', label: 'Fill form', icon: 'form', tool: 'fill' },
      { k: 'select', label: 'Select', icon: 'pointer', tool: 'select' },
      '|',
      { k: 'f-text', label: 'Text field', icon: 'textfield', tool: 'field-text' },
      { k: 'f-check', label: 'Checkbox', icon: 'checkbox', tool: 'field-checkbox' },
      { k: 'f-radio', label: 'Radio button', icon: 'radio', tool: 'field-radio' },
      { k: 'f-drop', label: 'Dropdown', icon: 'dropdown', tool: 'field-dropdown' },
      { k: 'f-listbox', label: 'List box', icon: 'listbox', tool: 'field-listbox' },
      { k: 'f-button', label: 'Button', icon: 'pushbutton', tool: 'field-button' },
      { k: 'f-sig', label: 'Signature field', icon: 'sigfield', tool: 'field-signature' },
      '|',
      { k: 'f-list', label: 'All fields', icon: 'fields', act: (t) => structure.manageFields(t) },
    ],
  },
  {
    key: 'pages',
    label: 'Pages',
    mobile: 'Pages',
    mobileIcon: 'pages',
    items: [
      { k: 'organize', label: 'Organize', icon: 'pages', act: (t) => organizer.open(t, app) },
      { k: 'insert', label: 'Insert blank', icon: 'pageplus', act: (t) => tools.insertBlank(t) },
      { k: 'insertfile', label: 'Insert from file', icon: 'plus', act: (t) => tools.insertFile(t) },
      { k: 'rotate', label: 'Rotate', icon: 'rotate', act: (t) => tools.rotateCurrent(t) },
      { k: 'delete', label: 'Delete', icon: 'trash', act: (t) => tools.deleteCurrent(t) },
      { k: 'extract', label: 'Extract', icon: 'extract', act: (t) => tools.extract(t) },
      { k: 'split', label: 'Split', icon: 'scissors', act: (t) => tools.split(t) },
      { k: 'merge', label: 'Merge', icon: 'merge', act: (t) => tools.mergeInto(t) },
      { k: 'crop', label: 'Crop', icon: 'crop', act: (t) => tools.crop(t) },
      { k: 'nup', label: 'N-up', icon: 'layers', act: (t) => tools.nUp(t) },
    ],
  },
  {
    key: 'protect',
    label: 'Protect',
    mobile: 'Protect',
    mobileIcon: 'shield',
    items: [
      { k: 'password', label: 'Password', icon: 'lock', act: (t) => tools.protect(t) },
      { k: 'unlock', label: 'Remove security', icon: 'unlock', act: (t) => tools.removeSecurity(t) },
      '|',
      { k: 'redact', label: 'Mark area', icon: 'redact', tool: 'redact' },
      { k: 'redact-text', label: 'Mark text', icon: 'strike', tool: 'redact-text' },
      { k: 'redact-search', label: 'Search & redact', icon: 'search', act: (t) => tools.searchRedact(t) },
      { k: 'redact-apply', label: 'Apply redactions', icon: 'shield', act: (t) => tools.applyRedactions(t) },
      '|',
      { k: 'sanitize', label: 'Sanitize', icon: 'sanitize', act: (t) => tools.sanitize(t) },
      { k: 'flatten', label: 'Flatten', icon: 'layers', act: (t) => tools.flatten(t) },
    ],
  },
  {
    key: 'convert',
    label: 'Convert',
    mobile: 'Convert',
    mobileIcon: 'convert',
    items: [
      { k: 'batch', label: 'Batch', icon: 'batch', act: () => batch.open() },
      { k: 'ocr', label: 'OCR', icon: 'ocr', act: (t) => tools.ocr(t) },
      { k: 'compress', label: 'Compress', icon: 'compress', act: (t) => tools.compress(t) },
      '|',
      { k: 'toimg', label: 'To images', icon: 'image', act: (t) => tools.toImages(t) },
      { k: 'totext', label: 'To text', icon: 'text', act: (t) => tools.toText(t) },
      { k: 'toexcel', label: 'To Excel', icon: 'excel', act: (t) => tools.toExcel(t) },
      { k: 'toppt', label: 'To PowerPoint', icon: 'slides', act: (t) => tools.toPowerPoint(t) },
      { k: 'toword', label: 'To Word', icon: 'word', act: (t) => tools.toWord(t) },
      { k: 'toworddrive', label: 'To Word (Drive)', icon: 'drive', act: (t) => drive.pdfToWord(t) },
      { k: 'topdfa', label: 'To PDF/A', icon: 'archive', act: (t) => tools.toPdfA(t) },
      { k: 'checkpdfa', label: 'Check PDF/A', icon: 'archivecheck', act: (t) => tools.checkPdfA(t) },
      '|',
      { k: 'scan', label: 'Scan pages', icon: 'scanner', act: (t) => tools.scanInto(t) },
      { k: 'imgadd', label: 'Images → pages', icon: 'upload', act: (t) => tools.imagesInto(t) },
    ],
  },
];
const TEXT_BLOCKING = new Set(['pen', 'marker', 'rect', 'ellipse', 'line', 'arrow', 'freetext', 'note', 'stamp', 'text', 'check', 'cross', 'dot', 'date', 'whiteout', 'redact', 'place-image', 'eraser', 'edit', 'addtext', 'fill', 'link', 'field-text', 'field-checkbox', 'field-radio', 'field-dropdown', 'field-listbox', 'field-button', 'field-signature']);

// ===================================================================== chrome rendering
function renderTabs() {
  const tabsEl = $('.tabs');
  tabsEl.innerHTML = '';
  for (const t of app.tabs) {
    const e = h(`<div class="tab ${t === app.active ? 'active' : ''}" title="${esc(t.path || t.name)}">${t.dirty ? '<span class="dirty"></span>' : ''}<span class="ellipsis">${esc(t.name)}</span><button class="iconbtn x">${icon('close')}</button></div>`);
    e.onclick = (ev) => {
      if (ev.target.closest('.x')) closeTab(t);
      else activate(t);
    };
    e.onauxclick = (ev) => ev.button === 1 && closeTab(t);
    tabsEl.appendChild(e);
  }
  $('.mtitle').textContent = app.active ? app.active.name : '';
}

function refreshChrome() {
  const t = app.active;
  const onHome = !t;
  $$('.doc-actions, .ribbon, .statusbar, .bottombar').forEach((e) => e.classList.toggle('hidden', onHome));
  $$('.home-only').forEach((e) => e.classList.toggle('hidden', !onHome));
  $('.back-btn').classList.toggle('hidden', onHome);
  $('.brand').classList.toggle('desktop-only', !onHome);
  if (!t) return;
  $('[data-act=undo]').disabled = !t.history.length;
  $('[data-act=redo]').disabled = !t.future.length;
  renderRibbon();
  renderStatus();
}

function renderRibbon() {
  const t = app.active;
  if (!t) return;
  const rt = $('.ribbon-tabs');
  rt.innerHTML = '';
  for (const r of RIBBONS) {
    if (bridge.isMobile && r.mobile === null) continue;
    const b = h(`<button class="ribbon-tab ${t.ribbon === r.key ? 'on' : ''}">${r.label}</button>`);
    b.onclick = () => switchRibbon(t, r.key);
    rt.appendChild(b);
  }
  const def = RIBBONS.find((r) => r.key === t.ribbon) || RIBBONS[0];
  const body = $('.ribbon-body');
  const strip = $('.bottombar .sheet-tools');
  body.innerHTML = '';
  strip.innerHTML = '';
  let group = h('<div class="rgroup"></div>');
  body.appendChild(group);
  for (const it of def.items) {
    if (it === '|') {
      group = h('<div class="rgroup"></div>');
      body.appendChild(group);
      continue;
    }
    group.appendChild(mkTool(t, it));
  }
  // phones: the View strip also carries the page-display tools
  const extra = { home: 'view', sign: 'form' }[def.key];
  const stripItems = bridge.isMobile && extra ? [...def.items, ...RIBBONS.find((r) => r.key === extra).items] : def.items;
  const seen = new Set();
  for (const it of stripItems) {
    if (it === '|' || it.desktop || seen.has(it.label)) continue;
    seen.add(it.label);
    strip.appendChild(mkTool(t, it));
  }
  const modes = $('.bottombar .modes');
  modes.innerHTML = '';
  for (const r of RIBBONS) {
    if (r.mobile === null) continue;
    const b = h(`<button class="${t.ribbon === r.key ? 'on' : ''}">${icon(r.mobileIcon)}<span>${r.mobile}</span></button>`);
    b.onclick = () => switchRibbon(t, r.key);
    modes.appendChild(b);
  }
}

function mkTool(t, it) {
  const on = it.tool ? t.tool === it.tool : !!it.on?.(t);
  const b = h(`<button class="rb ${on ? 'on' : ''}" title="${esc(it.label)}">${icon(it.icon)}<span>${esc(it.label)}</span></button>`);
  b.onclick = () => (it.tool ? setTool(t, it.tool) : Promise.resolve(it.act(t, b)).catch(toastErr));
  return b;
}

function switchRibbon(t, key) {
  t.ribbon = key;
  const defaults = { home: 'hand', view: 'hand', comment: 'select', edit: 'edit', sign: t.info.has_form ? 'fill' : 'select', form: 'select', pages: t.tool, protect: 'select', convert: t.tool };
  if (key === 'pages' && bridge.isMobile) {
    renderRibbon();
    return organizer.open(t, app);
  }
  setTool(t, defaults[key] || 'hand');
}

function setTool(t, tool, quiet) {
  if (t.overlay?.poly && tool !== t.tool) t.overlay.cancelPoly();
  t.tool = tool;
  t.mode = { blocksText: TEXT_BLOCKING.has(tool), blocksLinks: tool !== 'hand' && tool !== 'select' };
  t.viewer.setTextSelectable(!TEXT_BLOCKING.has(tool));
  t.edit.setActive(tool === 'edit' || tool === 'addtext');
  t.forms.setActive(tool === 'fill' || (t.info.has_form && (tool === 'hand' || tool === 'select')));
  if (tool !== 'select' && tool !== 'hand') t.overlay.deselect();
  t.overlay.renderAll();
  for (const p of t.viewer.pages) p.layers.querySelector('svg.overlay')?.classList.toggle('drawing', t.overlay.isDrawingTool());
  t.viewer.el.style.cursor = tool === 'hand' ? 'grab' : '';
  if (!quiet) {
    const hints = { link: 'Drag a box over the text or image that should become a link', 'field-text': 'Click or drag on the page to place a text field', 'field-checkbox': 'Click where the checkbox should go', 'field-radio': 'Click to place each option; options placed one after another form one group', 'field-dropdown': 'Click or drag to place a dropdown list', 'field-listbox': 'Click or drag to place a list box', 'field-button': 'Click or drag to place a button, then choose what it does', 'field-signature': 'Drag a box where the signer should sign', 'measure-distance': 'Drag to measure a distance', 'measure-perimeter': 'Click each point; double-click or press Enter to finish', 'measure-area': 'Click each corner; click the first point, double-click or press Enter to finish', highlight: 'Drag across text to highlight', 'redact-text': 'Drag across text to mark it for redaction', redact: 'Drag a box over content to redact', edit: 'Click any text to edit it in place; drag images to move', addtext: 'Click where the text should go', fill: 'Click a field to fill it in', whiteout: 'Drag to cover content with white' };
    if (hints[tool]) toast(hints[tool], '', 2200);
  }
  renderRibbon();
}
app.setTool = setTool;

function renderStatus() {
  const t = app.active;
  const sb = $('.statusbar');
  if (!t) return;
  const info = [t.info.encrypted ? 'Protected' : '', t.info.signatures ? `${t.info.signatures} signature${t.info.signatures > 1 ? 's' : ''}` : '', t.items.length ? `${t.items.length} markup` : ''].filter(Boolean).join(' · ');
  sb.innerHTML = `
    <button class="iconbtn" data-s="prev" title="Previous page">${icon('chevu')}</button>
    <input class="pg" value="${t.viewer.cur + 1}" aria-label="Page"><span class="muted" style="padding:0 2px">of ${t.info.pages.length}</span>
    <button class="iconbtn" data-s="next" title="Next page">${icon('chevd')}</button>
    <span class="sb-sep"></span>
    <button class="iconbtn" data-s="out" title="Zoom out">${icon('zoomout')}</button>
    <span class="zv" title="Zoom presets">${Math.round(t.viewer.zoom * 100)}%</span>
    <button class="iconbtn" data-s="in" title="Zoom in">${icon('zoomin')}</button>
    <span class="sb-sep"></span>
    <button class="iconbtn" data-s="fitw" title="Fit width">${icon('fitw')}</button>
    <button class="iconbtn" data-s="fitp" title="Fit page">${icon('fitp')}</button>
    ${info ? `<span class="sb-sep"></span><span class="sb-info">${esc(info)}</span>` : ''}`;
  $('.pg', sb).onchange = (e) => t.viewer.goto(+e.target.value - 1);
  sb.onclick = (e) => {
    const s = e.target.closest('[data-s]')?.dataset.s;
    if (s === 'prev') t.viewer.prev();
    if (s === 'next') t.viewer.next();
    if (s === 'in') t.viewer.zoomBy(1.2);
    if (s === 'out') t.viewer.zoomBy(1 / 1.2);
    if (s === 'fitw') t.viewer.applyFit('width');
    if (s === 'fitp') t.viewer.applyFit('page');
    if (e.target.closest('.zv'))
      menu(e.target, [50, 75, 100, 125, 150, 200, 300, 400].map((z) => ({ label: `${z}%`, action: () => { t.viewer.fitMode = null; t.viewer.setZoom(z / 100); } })));
  };
}

// ===================================================================== sidebar
function buildSidebar(t) {
  const sb = h(`<div class="sidebar ${settings.showSidebar ? '' : 'hidden-panel'}">
    <div class="side-tabs">
      <button class="iconbtn on" data-st="thumbs" title="Pages">${icon('pages')}</button>
      <button class="iconbtn" data-st="outline" title="Bookmarks">${icon('bookmark')}</button>
      <button class="iconbtn" data-st="comments" title="Comments">${icon('comment')}</button>
      <button class="iconbtn" data-st="attachments" title="Attachments">${icon('clip')}</button>
      <button class="iconbtn" data-st="signatures" title="Signatures">${icon('verify')}</button>
      <button class="iconbtn" data-st="layers" title="Layers" hidden>${icon('layers')}</button>
    </div><div class="side-body"></div></div>`);
  sb.querySelector('.side-tabs').onclick = (e) => {
    const b = e.target.closest('[data-st]');
    if (b) showSidebarTab(b.dataset.st, t);
  };
  t.sidebarTab = 'thumbs';
  return sb;
}
function toggleSidebar() {
  settings.showSidebar = !settings.showSidebar;
  document.body.classList.toggle('no-sidebar', !settings.showSidebar);
  for (const t of app.tabs) t.sidebar.classList.toggle('hidden-panel', !settings.showSidebar);
  app.active?.viewer.layout();
}
function showSidebarTab(key, t = app.active) {
  if (!t) return;
  if (!settings.showSidebar && !bridge.isMobile) toggleSidebar();
  t.sidebarTab = key;
  $$('.side-tabs .iconbtn', t.sidebar).forEach((b) => b.classList.toggle('on', b.dataset.st === key));
  if (bridge.isMobile) return mobileSidebar(t, key);
  sidebarRefresh(t);
}
async function mobileSidebar(t, key) {
  const body = h('<div style="max-height:60vh;overflow:auto"></div>');
  await fillSidebar(t, key, body, true);
  modal({ title: { thumbs: 'Pages', outline: 'Bookmarks', comments: 'Comments', attachments: 'Attachments', signatures: 'Signatures', layers: 'Layers' }[key], body });
}
async function sidebarRefresh(t) {
  if (!t?.sidebar) return;
  const body = $('.side-body', t.sidebar);
  await fillSidebar(t, t.sidebarTab, body);
}
async function fillSidebar(t, key, body, closeOnPick) {
  body.innerHTML = '';
  const pick = () => closeOnPick && document.querySelector('.backdrop .x')?.click();
  if (key === 'thumbs') {
    const wrap = h('<div class="thumbs"></div>');
    t.info.pages.forEach((p, i) => {
      const scale = Math.min(150 / p.w, 190 / p.h);
      const th = h(`<div class="thumb ${i === t.viewer.cur ? 'cur' : ''}" data-i="${i}"><img loading="lazy" width="${Math.round(p.w * scale)}" height="${Math.round(p.h * scale)}" src="${bridge.renderUrl(t.id, i, scale * (devicePixelRatio || 1), t.vrev, null, true)}"><div class="num">${i + 1}</div></div>`);
      th.onclick = () => {
        t.viewer.goto(i, true);
        pick();
      };
      wrap.appendChild(th);
    });
    body.appendChild(wrap);
  } else if (key === 'outline') {
    await structure.renderOutline(t, body, pick);
  } else if (key === 'comments') {
    const list = t.items.filter((i) => i.type !== 'redact');
    if (!list.length) body.innerHTML = '<div class="empty small">No comments or markup yet. Use the Comment tools to add some.</div>';
    const names = { field: 'Form field', link: 'Link', measure: 'Measurement', highlight: 'Highlight', underline: 'Underline', strikeout: 'Strikeout', squiggly: 'Squiggly', ink: 'Drawing', rect: 'Rectangle', ellipse: 'Ellipse', line: 'Line', arrow: 'Arrow', freetext: 'Text box', note: 'Note', stamp: 'Stamp', text: 'Text', date: 'Date', symbol: 'Mark', signature: 'Signature', initials: 'Initials', image: 'Image', whiteout: 'Whiteout' };
    for (const it of list.sort((a, b) => a.page - b.page)) {
      const desc = it.contents || it.text || it.label || (it.type === 'field' ? it.name : it.type === 'link' ? it.url || `Page ${(it.target ?? 0) + 1}` : '');
      const e = h(`<div class="list-item"><div class="row small"><span class="swatch" style="width:12px;height:12px;background:${esc(it.color || '#888')}"></span><b>${names[it.type] || it.type}</b><span class="grow"></span><span class="muted tiny">p.${it.page + 1}</span></div>${desc ? `<div class="small" style="margin-top:4px">${esc(desc).slice(0, 160)}</div>` : ''}<div class="tiny muted" style="margin-top:3px">${esc(it.author || '')}</div></div>`);
      e.onclick = () => {
        t.viewer.goto(it.page, true, (it.rect || it.quads?.[0] || { y: 0 }).y);
        setTimeout(() => t.overlay.select(it), 250);
        pick();
      };
      body.appendChild(e);
    }
  } else if (key === 'attachments') {
    const list = await bridge.call('attachments', { doc: t.id }).catch(() => []);
    const add = h(`<button class="btn sm" style="width:100%;margin-bottom:10px">${icon('plus')} Attach file</button>`);
    add.onclick = async () => {
      const f = await bridge.pickFiles({ accept: '*/*', kind: 'any' });
      if (!f.length) return;
      await t.engineOp(() => bridge.call('attachment_add', { doc: t.id, path: f[0].path, name: f[0].name }), []).catch(toastErr);
      sidebarRefresh(t);
    };
    body.appendChild(add);
    if (!list.length) body.appendChild(h('<div class="empty small">No attached files</div>'));
    for (const a of list) {
      const e = h(`<div class="list-item"><div class="row"><span class="grow ellipsis small"><b>${esc(a.name)}</b></span><span class="tiny muted">${fmtBytes(a.size)}</span></div><div class="row" style="margin-top:6px"><button class="btn sm" data-a="save">Save</button><button class="btn sm ghost" data-a="del">Remove</button></div></div>`);
      e.onclick = async (ev) => {
        const act = ev.target.closest('[data-a]')?.dataset.a;
        if (act === 'save') {
          const tg = await bridge.saveTarget(a.name, 'any');
          if (!tg) return;
          await bridge.call('attachment_save', { doc: t.id, index: a.index, out: tg.path });
          await bridge.finishSave(tg);
        } else if (act === 'del') {
          await t.engineOp(() => bridge.call('attachment_delete', { doc: t.id, index: a.index }), []);
          sidebarRefresh(t);
        }
      };
      body.appendChild(e);
    }
  } else if (key === 'signatures') {
    await sign.renderSignatureList(t, body);
  } else if (key === 'layers') {
    await cad.renderLayers(t, body);
  }
}

// ===================================================================== tabs lifecycle
function buildTab(t) {
  t.el = h('<div class="workspace-doc" style="display:flex;flex:1;min-width:0;min-height:0"></div>');
  t.sidebar = buildSidebar(t);
  const main = h('<div style="flex:1;display:flex;flex-direction:column;min-width:0;position:relative"></div>');
  const vEl = h('<div class="viewer" tabindex="0"></div>');
  main.appendChild(vEl);
  t.el.appendChild(t.sidebar);
  t.el.appendChild(main);
  workspace.appendChild(t.el);
  t.viewer = new Viewer(t, vEl);
  t.overlay = new Overlay(t, t.viewer, app);
  t.edit = new EditLayer(t, t.viewer, app);
  t.forms = new FormLayer(t, t.viewer, app);
  t.viewer.on('page', (i) => {
    if (t === app.active) {
      const pg = $('.statusbar .pg');
      if (pg && document.activeElement !== pg) pg.value = i + 1;
      $$('.thumb', t.sidebar).forEach((e) => e.classList.toggle('cur', +e.dataset.i === i));
      $(`.thumb[data-i="${i}"]`, t.sidebar)?.scrollIntoView({ block: 'nearest' });
    }
  });
  t.viewer.on('zoom', () => t === app.active && renderStatus());
  t.viewer.on('external', async (url) => {
    if (await confirmBox('Open link?', `<div class="small" style="word-break:break-all">${esc(url)}</div>`, 'Open')) bridge.openExternal(url);
  });
  // first-page thumbnail for the recent list
  const once = () => {
    const p = t.viewer.pages[0];
    if (!p?.img) return setTimeout(once, 400);
    try {
      const c = document.createElement('canvas');
      const s = 180 / p.img.naturalWidth;
      c.width = 180;
      c.height = Math.round(p.img.naturalHeight * s);
      c.getContext('2d').drawImage(p.img, 0, 0, c.width, c.height);
      if (t.path) updateRecentThumb(t.path, c.toDataURL('image/jpeg', 0.7));
    } catch {
      /* cross-origin render in some setups */
    }
  };
  setTimeout(once, 600);
  setTool(t, t.info.has_form ? 'fill' : 'hand', true);
  if (settings.rulerUnit && !bridge.isMobile) setTimeout(() => view.setRulers(t, settings.rulerUnit), 50);
  requestAnimationFrame(() => t.viewer.applyFit('auto'));
  sidebarRefresh(t);
}

function activate(t) {
  app.active = t;
  $('.home')?.remove();
  for (const x of app.tabs) x.el.style.display = x === t ? 'flex' : 'none';
  document.querySelectorAll('.ctxbar').forEach((e) => e.remove());
  renderTabs();
  refreshChrome();
  t?.viewer.layout();
}

async function closeTab(t) {
  if (t.dirty) {
    const r = await modal({ title: 'Save changes?', body: `<div>Save changes to <b>${esc(t.name)}</b> before closing?</div>`, buttons: [{ label: 'Cancel', value: 'cancel' }, { label: "Don't save", value: 'discard' }, { label: 'Save', kind: 'primary', value: 'save' }] });
    if (r === 'cancel' || r == null) return;
    if (r === 'save' && !(await save(t))) return;
  }
  await bridge.call('close', { doc: t.id }).catch(() => {});
  t.viewer.destroy();
  t.el.remove();
  app.tabs = app.tabs.filter((x) => x !== t);
  document.querySelectorAll('.ctxbar').forEach((e) => e.remove());
  if (app.active === t) {
    const n = app.tabs[app.tabs.length - 1];
    if (n) activate(n);
    else showHome();
  } else renderTabs();
}

export function addTab(res, meta) {
  const t = new DocTab(res, meta);
  app.tabs.push(t);
  buildTab(t);
  activate(t);
  if (res.items?.length) toast(`${res.items.length} ChillPDF annotation(s) restored for editing`);
  // PDFs with layers get the Layers tab (checked in the background)
  cad.detectLayers(t).then((has) => {
    if (has && !res.cad && settings.showSidebar && !bridge.isMobile && t.sidebarTab === 'thumbs') toast('This PDF has layers: see the Layers tab in the side panel', '', 4000);
  });
  return t;
}
app.addTab = addTab;

// ===================================================================== open / save
export async function openPath(path, name, extra = {}) {
  if (cad.isDrawing(name || path)) return cad.openDrawing(path, name, extra);
  const existing = app.tabs.find((t) => t.path === path);
  if (existing) return activate(existing);
  let password;
  for (;;) {
    try {
      const res = await withBusy('Opening…', () => bridge.call('open', { path, password }));
      const t = addTab(res, { path, name: name || res.info.name, uri: extra.uri });
      if (password) {
        t.info.password_known = true;
        toast('Unlocked. The password will be kept when saving unless you remove it in Protect.');
      }
      addRecent({ path, name: t.name, uri: extra.uri || null, pages: res.info.pages.length, driveId: extra.driveId || null });
      return t;
    } catch (e) {
      // not a PDF after all: perhaps a drawing that came without its file extension
      if (String(e.message).includes('not a valid PDF')) {
        const d = await bridge.call('cad_open', { path, name: name || 'Drawing', author: settings.author }).catch(() => null);
        if (d) {
          await bridge.call('close', { doc: d.info.id }).catch(() => {});
          return cad.openDrawing(path, (name || 'Drawing').replace(/\.[^.]*$/, '') + '.dxf', extra);
        }
      }
      if (String(e.message).includes('PASSWORD_REQUIRED')) {
        password = await promptBox(password ? 'Wrong password — try again' : 'Password required', `“${name || path.split(/[\\/]/).pop()}” is protected. Enter the password to open it.`, '', 'password');
        if (password == null) return null;
        continue;
      }
      toastErr(e);
      return null;
    }
  }
}
app.openPath = openPath;

export async function openDialog() {
  const files = await bridge.pickDocs(true).catch((e) => (toastErr(e), []));
  for (const f of files) await openPath(f.path, f.name, { uri: f.uri });
}
app.openDialog = openDialog;

async function confirmRedactions(t) {
  const pending = t.items.filter((i) => i.type === 'redact');
  if (!pending.length) return true;
  const r = await modal({ title: 'Unapplied redactions', body: `<div>${pending.length} area(s) are marked for redaction but not applied yet. Marked content is <b>not removed</b> until you apply.</div>`, buttons: [{ label: 'Cancel', value: null }, { label: 'Save without', value: 'skip' }, { label: 'Apply & save', kind: 'danger', value: 'apply' }] });
  if (r == null) return false;
  if (r === 'apply') await tools.applyRedactions(t, true);
  return true;
}

/** Save to the current file (or Save As when new/not writable). */
export async function save(t = app.active, opts = {}) {
  if (!t) return false;
  if (!(await confirmRedactions(t))) return false;
  let target = null;
  if (!t.isNew && t.path && !opts.saveAs) target = await bridge.saveInPlace(t);
  if (!target) target = await bridge.saveTarget(t.name.replace(/\.pdf$/i, '') + '.pdf');
  if (!target) return false;
  return exportTo(t, target, opts);
}
app.save = save;

export async function exportTo(t, target, opts = {}) {
  try {
    const r = await withBusy('Saving…', () =>
      bridge.call('export', {
        doc: t.id,
        out: target.path,
        optimize: !!opts.optimize,
        mark_saved: opts.markSaved !== false,
        opts: { items: t.exportItems(), author: settings.author, flatten: !!opts.flatten, encrypt: opts.encrypt || null, sanitize: opts.sanitize || null, keep_password: opts.keepPassword ?? true, meta: opts.meta || {}, outline: t.outlineEdited ? t.outline : null },
        sign: opts.sign || null,
      }),
    );
    // Designed form fields become real, fillable fields once written: pick up the saved copy.
    const reload = opts.markSaved !== false && !opts.encrypt && !opts.flatten && t.items.some((i) => i.type === 'field');
    if (reload) await structure.afterFieldSave(t, target.path).catch(toastErr);
    await bridge.finishSave(target);
    if (reload) setTool(t, 'fill', true);
    if (opts.markSaved !== false) {
      if (target.finalize !== 'download') {
        t.path = target.final_path || target.path;
        t.uri = target.uri || t.uri;
        t.name = target.name || t.path.split(/[\\/]/).pop();
        t.isNew = false;
        addRecent({ path: t.path, name: t.name, uri: t.uri, pages: t.info.pages.length });
      }
      t.setDirty(false);
    }
    toast(`Saved ${t.name} (${fmtBytes(r.size)})`, 'ok');
    return true;
  } catch (e) {
    toastErr(e);
    return false;
  }
}
app.exportTo = exportTo;

// ===================================================================== home
function showHome() {
  app.active = null;
  for (const x of app.tabs) x.el.style.display = 'none';
  $('.home')?.remove();
  const home = h('<div class="home"></div>');
  const toolsList = [
    ['Merge PDFs', 'merge', '#7c3aed', () => tools.mergeFiles()],
    ['Split PDF', 'scissors', '#db2777', () => tools.pickThen((t) => tools.split(t))],
    ['Compress', 'compress', '#059669', () => tools.pickThen((t) => tools.compress(t))],
    ['Protect', 'lock', '#dc2626', () => tools.pickThen((t) => tools.protect(t))],
    ['Unlock', 'unlock', '#ea580c', () => tools.pickThen((t) => tools.removeSecurity(t))],
    ['Sign', 'signature', '#2563eb', () => tools.pickThen((t) => sign.chooseSignature(t, 'signature'))],
    ['Redact', 'redact', '#475569', () => tools.pickThen((t) => tools.searchRedact(t))],
    ['OCR', 'ocr', '#0891b2', () => tools.pickThen((t) => tools.ocr(t))],
    ['Images → PDF', 'image', '#ca8a04', () => tools.imagesToPdf()],
    ['PDF → Images', 'download', '#65a30d', () => tools.pickThen((t) => tools.toImages(t))],
    ['Office → PDF', 'convert', '#4f46e5', () => drive.officeToPdf()],
    ['PDF → Word', 'word', '#1d4ed8', () => tools.pickThen((t) => tools.toWord(t))],
    ['PDF → Excel', 'excel', '#15803d', () => tools.pickThen((t) => tools.toExcel(t))],
    ['PDF → PowerPoint', 'slides', '#c2410c', () => tools.pickThen((t) => tools.toPowerPoint(t))],
    ['Organize pages', 'pages', '#0d9488', () => tools.pickThen((t) => organizer.open(t, app))],
    ['Watermark', 'watermark', '#64748b', () => tools.pickThen((t) => tools.watermark(t))],
    ['Compare PDFs', 'compare', '#be185d', () => tools.pickThen((t) => compare.open(t))],
    ['Batch process', 'batch', '#0f766e', () => batch.open()],
    ['Open CAD drawing', 'layers', '#ea580c', () => cad.openDrawingDialog()],
    ['Create form', 'form', '#7e22ce', () => tools.pickThen((t) => switchRibbon(t, 'form'))],
    ['Digital IDs', 'key', '#9333ea', () => sign.manageIds()],
    ['Verify signature', 'verify', '#16a34a', () => tools.pickThen((t) => sign.verifyPanel(t))],
  ];
  const isAndroid = bridge.platform === 'android';
  const hr = new Date().getHours();
  const greet = hr < 12 ? 'Good morning' : hr < 18 ? 'Good afternoon' : 'Good evening';
  const first = (settings.author || '').trim().split(/\s+/)[0];
  home.innerHTML = `
    <div class="home-head"><h1>${greet}${first ? `, ${esc(first)}` : ''}</h1><p>Open a PDF to view, edit, sign or protect it — everything stays on this ${isAndroid ? 'phone' : 'computer'}.</p></div>
    <div class="hero">
      <div class="card accent" data-h="open"><div class="ic">${icon('open')}</div><div><b>Open PDF</b><span class="small muted">From this ${isAndroid ? 'phone' : 'computer'}</span></div></div>
      <div class="card" data-h="scan"><div class="ic">${icon(isAndroid ? 'camera' : 'scanner')}</div><div><b>Scan document</b><span class="small muted">${isAndroid ? 'Camera with edge detection' : 'Flatbed / feeder scanner'}</span></div></div>
      <div class="card" data-h="create"><div class="ic">${icon('pageplus')}</div><div><b>Create PDF</b><span class="small muted">Blank, images or Office files</span></div></div>
      <div class="card" data-h="drive"><div class="ic">${icon('drive')}</div><div><b>Google Drive</b><span class="small muted">Your personal cloud</span></div></div>
    </div>
    <div class="section-head"><h2 class="grow">Tools</h2></div><div class="toolgrid"></div>
    <div class="section-head"><h2 class="grow">Recent files</h2>${recents().length ? '<button class="btn sm ghost" data-h="clear">Clear list</button>' : ''}</div>
    <div class="recent"></div>`;
  const grid = $('.toolgrid', home);
  for (const [label, ic, col, fn] of toolsList) {
    const e = h(`<div class="tool"><div class="ic" style="--c:${col}">${icon(ic)}</div><span>${label}</span></div>`);
    e.onclick = () => Promise.resolve(fn()).catch(toastErr);
    grid.appendChild(e);
  }
  const rec = $('.recent', home);
  const list = recents();
  if (!list.length) rec.outerHTML = `<div class="empty">No recent files yet. ${bridge.isMobile ? 'Tap <b>Open PDF</b>' : 'Open a PDF or drag one here'} to get started.</div>`;
  for (const r of list) {
    const e = h(`<div class="rc" title="${esc(r.path)}"><div class="th">${r.thumb ? `<img src="${r.thumb}" alt="">` : icon('pdf')}</div><div class="nm ellipsis">${esc(r.name)}</div><div class="tiny muted">${new Date(r.at).toLocaleString()}${r.pages ? ` · ${r.pages} p` : ''}</div><button class="iconbtn rm" title="Remove">${icon('close')}</button></div>`);
    e.onclick = (ev) => {
      if (ev.target.closest('.rm')) {
        removeRecent(r.path);
        showHome();
        return;
      }
      openPath(r.path, r.name, { uri: r.uri });
    };
    rec?.appendChild?.(e);
  }
  home.onclick = (e) => {
    const a = e.target.closest('[data-h]')?.dataset.h;
    if (a === 'open') openDialog();
    if (a === 'scan') tools.scanNew().catch(toastErr);
    if (a === 'create') tools.createMenu(e.target.closest('.card'));
    if (a === 'drive') drive.browse().catch(toastErr);
    if (a === 'clear') {
      for (const r of recents()) removeRecent(r.path);
      showHome();
    }
  };
  workspace.appendChild(home);
  renderTabs();
  refreshChrome();
}
app.showHome = showHome;

// ===================================================================== global actions
root.addEventListener('click', (e) => {
  const a = e.target.closest('[data-act]')?.dataset.act;
  if (!a) return;
  const t = app.active;
  if (a === 'home') showHome();
  if (a === 'open') openDialog();
  if (a === 'settings') tools.settingsDialog();
  if (!t) return;
  if (a === 'undo') t.undo().catch(toastErr);
  if (a === 'redo') t.redo().catch(toastErr);
  if (a === 'save') save(t);
  if (a === 'search') openSearch(t);
  if (a === 'more')
    menu(e.target.closest('button'), [
      { label: 'Save', icon: 'save', kbd: 'Ctrl+S', action: () => save(t) },
      { label: 'Save as…', icon: 'saveas', kbd: 'Ctrl+Shift+S', action: () => save(t, { saveAs: true }) },
      { label: 'Save a copy to Google Drive', icon: 'drive', action: () => drive.saveToDrive(t) },
      { label: 'Share', icon: 'share', action: () => tools.shareDoc(t) },
      { label: 'Print', icon: 'print', kbd: 'Ctrl+P', action: () => tools.print(t) },
      '-',
      { label: 'Open…', icon: 'open', kbd: 'Ctrl+O', action: () => openDialog() },
      { label: 'Pages panel', icon: 'pages', action: () => showSidebarTab('thumbs') },
      { label: 'Bookmarks', icon: 'bookmark', action: () => showSidebarTab('outline') },
      { label: 'Comments', icon: 'comment', action: () => showSidebarTab('comments') },
      { label: 'Signatures', icon: 'verify', action: () => showSidebarTab('signatures') },
      ...(t.layerInfo?.layers?.length ? [{ label: 'Layers', icon: 'layers', action: () => showSidebarTab('layers') }] : []),
      { label: 'Document properties', icon: 'info', action: () => tools.properties(t) },
      '-',
      { label: 'Settings', icon: 'settings', action: () => tools.settingsDialog() },
      { label: 'Close document', icon: 'close', action: () => closeTab(t) },
    ]);
});

function toggleParagraphMode(t) {
  settings.editParagraphs = settings.editParagraphs === false;
  for (const x of app.tabs) if (x.edit.active) x.edit.setActive(true);
  refreshChrome();
  toast(settings.editParagraphs ? 'Paragraph editing: text re-wraps inside its paragraph when you edit' : 'Line editing: each line is edited on its own, nothing else moves', '', 3600);
  if (t.tool !== 'edit') setTool(t, 'edit');
}

function openSearch(t, withReplace = false) {
  const host = t.viewer.el.parentElement;
  let bar = $('.searchbar', host);
  if (bar) {
    if (withReplace) bar.classList.add('with-replace');
    $(withReplace && $('.find', bar).value ? '.repl' : '.find', bar).focus();
    return;
  }
  bar = h(`<div class="searchbar ${withReplace ? 'with-replace' : ''}"><div class="sb-row"><input type="search" class="find" placeholder="Find in document"><span class="small muted cnt" style="min-width:52px;text-align:center"></span>
    <button class="iconbtn" data-k="prev" title="Previous">${icon('chevu')}</button><button class="iconbtn" data-k="next" title="Next">${icon('chevd')}</button>
    <button class="iconbtn" data-k="toggle" title="Find & replace">${icon('replace')}</button>
    <button class="iconbtn" data-k="opts" title="Options">${icon('settings')}</button><button class="iconbtn" data-k="close" title="Close">${icon('close')}</button></div>
    <div class="sb-row sb-replace"><input type="text" class="repl" placeholder="Replace with">
    <button class="btn sm" data-k="rep1">Replace</button><button class="btn sm" data-k="repall">Replace all</button></div></div>`);
  host.appendChild(bar);
  const inp = $('.find', bar);
  const repl = $('.repl', bar);
  const st = { hits: [], idx: -1, q: '', case: false, word: false };
  const run = async () => {
    const q = inp.value.trim();
    if (!q) {
      st.hits = [];
      st.q = '';
      t.viewer.setSearch([], -1);
      $('.cnt', bar).textContent = '';
      return;
    }
    if (q !== st.q || st.dirty) {
      st.q = q;
      st.dirty = false;
      st.hits = await bridge.call('search', { doc: t.id, q, case: st.case, word: st.word });
      st.idx = st.hits.findIndex((m) => m.page >= t.viewer.cur);
      if (st.idx < 0) st.idx = 0;
    }
    if (st.idx >= st.hits.length) st.idx = 0;
    $('.cnt', bar).textContent = st.hits.length ? `${st.idx + 1}/${st.hits.length}` : '0';
    t.viewer.setSearch(st.hits, st.idx);
    if (st.hits[st.idx]) t.viewer.goto(st.hits[st.idx].page, false, st.hits[st.idx].rects[0]?.y);
    t.viewer.setSearch(st.hits, st.idx);
  };
  const replace = async (all) => {
    const q = inp.value.trim();
    if (!q) return inp.focus();
    if (q !== st.q || st.dirty) await run();
    if (!st.hits.length) return toast('Nothing to replace — no matches found');
    if (t.info.signatures && !(await confirmBox('Document is signed', 'Replacing text changes the content and will invalidate the existing signature(s). Continue?', 'Replace anyway'))) return;
    const hit = st.hits[st.idx];
    if (all && st.hits.length > 1 && !(await confirmBox('Replace all?', `Replace ${st.hits.length} occurrences of “${q}” with “${repl.value}” in the whole document? You can undo this with Ctrl+Z.`, 'Replace all'))) return;
    const args = { doc: t.id, q, with: repl.value, case: st.case, word: st.word };
    if (!all) Object.assign(args, { page: hit.page, rect: hit.rects[0] });
    try {
      const keepIdx = st.idx;
      const r = await withBusy(all ? 'Replacing…' : 'Replacing…', () => t.engineOp(() => bridge.call('replace_text', args), all ? null : [hit.page]));
      st.dirty = true;
      await run();
      if (!all && st.hits.length) {
        // stay on the occurrence that followed the one just replaced
        st.idx = Math.min(keepIdx, st.hits.length - 1);
        await run();
      }
      const bits = [];
      if (r.replaced) bits.push(`${r.replaced} replaced`);
      else bits.push('Nothing replaced');
      if (r.skipped) bits.push(`${r.skipped} could not be replaced (text is split across separate blocks — edit those by hand)`);
      if (r.substituted) bits.push(`${r.substituted} used a matching font because the embedded font lacks some characters`);
      if (r.revealed) bits.push(`${r.revealed} in scanned text (now real text)`);
      toast(bits.join(' · '), r.replaced ? 'ok' : '', r.skipped || r.substituted || r.revealed ? 6500 : 2600);
    } catch (err) {
      toastErr(err);
    }
  };
  let timer;
  inp.oninput = () => {
    clearTimeout(timer);
    timer = setTimeout(run, 280);
  };
  inp.onkeydown = (e) => {
    if (e.key === 'Enter') {
      if (st.hits.length && inp.value.trim() === st.q) st.idx = (st.idx + (e.shiftKey ? -1 : 1) + st.hits.length) % st.hits.length;
      run();
    }
    if (e.key === 'Escape') bar.querySelector('[data-k=close]').click();
  };
  repl.onkeydown = (e) => {
    e.stopPropagation();
    if (e.key === 'Enter') replace(false);
    if (e.key === 'Escape') bar.querySelector('[data-k=close]').click();
  };
  bar.onclick = (e) => {
    const k = e.target.closest('[data-k]')?.dataset.k;
    if (k === 'next' && st.hits.length) {
      st.idx = (st.idx + 1) % st.hits.length;
      run();
    }
    if (k === 'prev' && st.hits.length) {
      st.idx = (st.idx - 1 + st.hits.length) % st.hits.length;
      run();
    }
    if (k === 'toggle') {
      bar.classList.toggle('with-replace');
      if (bar.classList.contains('with-replace')) repl.focus();
    }
    if (k === 'rep1') replace(false);
    if (k === 'repall') replace(true);
    if (k === 'opts')
      menu(e.target, [
        { label: `${st.case ? '✓ ' : ''}Match case`, action: () => ((st.case = !st.case), (st.dirty = true), run()) },
        { label: `${st.word ? '✓ ' : ''}Whole words`, action: () => ((st.word = !st.word), (st.dirty = true), run()) },
        { label: 'Highlight all results', icon: 'highlight', action: () => st.hits.length && (st.hits.forEach((m) => t.overlay.addMarkup('highlight', m.page, m.rects, m.text)), toast(`${st.hits.length} highlights added`)) },
        { label: 'Mark all for redaction', icon: 'redact', action: () => st.hits.length && (st.hits.forEach((m) => t.overlay.addMarkup('redact-text', m.page, m.rects, m.text)), toast(`${st.hits.length} redaction marks added`)) },
      ]);
    if (k === 'close') {
      bar.remove();
      t.viewer.setSearch([], -1);
    }
  };
  inp.focus();
}

document.addEventListener('keydown', (e) => {
  const t = app.active;
  const mod = e.ctrlKey || e.metaKey;
  const inField = e.target.closest?.('input, textarea, [contenteditable=true], select');
  if (mod && e.key.toLowerCase() === 'o') {
    e.preventDefault();
    openDialog();
  }
  if (!t) return;
  if (mod && e.key.toLowerCase() === 's') {
    e.preventDefault();
    save(t, { saveAs: e.shiftKey });
  }
  if (mod && e.key.toLowerCase() === 'f') {
    e.preventDefault();
    openSearch(t);
  }
  if (mod && e.key.toLowerCase() === 'h') {
    e.preventDefault();
    openSearch(t, true);
  }
  if (mod && e.key.toLowerCase() === 'p') {
    e.preventDefault();
    tools.print(t);
  }
  if (mod && e.key.toLowerCase() === 'w') {
    e.preventDefault();
    closeTab(t);
  }
  if (inField) return;
  if (mod && e.key.toLowerCase() === 'z') {
    e.preventDefault();
    (e.shiftKey ? t.redo() : t.undo()).catch(toastErr);
  }
  if (mod && e.key.toLowerCase() === 'y') {
    e.preventDefault();
    t.redo().catch(toastErr);
  }
  if (mod && (e.key === '=' || e.key === '+')) {
    e.preventDefault();
    t.viewer.zoomBy(1.2);
  }
  if (mod && e.key === '-') {
    e.preventDefault();
    t.viewer.zoomBy(1 / 1.2);
  }
  if (mod && e.key === '0') {
    e.preventDefault();
    t.viewer.applyFit('width');
  }
  if (!mod) {
    if (e.key === 'PageDown') t.viewer.next();
    if (e.key === 'PageUp') t.viewer.prev();
    if (e.key === 'Home' && !t.overlay.sel) t.viewer.goto(0);
    if (e.key === 'End' && !t.overlay.sel) t.viewer.goto(t.info.pages.length - 1);
    if ((e.key === 'Delete' || e.key === 'Backspace') && t.edit.active) t.edit.deleteSelected();
    const keyTools = { h: 'hand', v: 'select', e: 'edit', p: 'pen', t: 'freetext' };
    if (keyTools[e.key] && !t.overlay.sel) setTool(t, keyTools[e.key]);
  }
});

// drag & drop (desktop browsers / Tauri webview file drop in dev)
let dz;
window.addEventListener('dragover', (e) => {
  if (![...(e.dataTransfer?.types || [])].includes('Files')) return;
  e.preventDefault();
  if (!dz) {
    dz = h('<div class="dropzone">Drop PDF files or drawings to open</div>');
    document.body.appendChild(dz);
  }
});
window.addEventListener('dragleave', (e) => {
  if (e.relatedTarget == null && dz) {
    dz.remove();
    dz = null;
  }
});
window.addEventListener('drop', async (e) => {
  e.preventDefault();
  dz?.remove();
  dz = null;
  if (bridge.isTauri) return; // Tauri delivers native paths via the open-files event
  for (const f of e.dataTransfer.files) {
    if (!/\.(pdf|dxf|dwg)$/i.test(f.name)) continue;
    const up = await bridge.uploadFile(f);
    await openPath(up.path, f.name);
  }
});

window.addEventListener('beforeunload', (e) => {
  if (app.tabs.some((t) => t.dirty) && !bridge.isTauri) {
    e.preventDefault();
    e.returnValue = '';
  }
});

// hooks used by other modules
app.onItemsChanged = (t) => {
  if (t === app.active) renderStatus();
  if (t.sidebarTab === 'comments') sidebarRefresh(t);
};
app.speak = (text) => bridge.speak(text);
app.signField = (t, page, rect) => sign.digitalSign(t, { page, rect });
app.printDoc = (t) => tools.print(t);
app.sidebarRefresh = sidebarRefresh;
app.refreshChrome = refreshChrome;
app.closeTab = closeTab;
app.activate = activate;
app.showSidebarTab = showSidebarTab;
app.switchRibbon = switchRibbon;
tools.init(app);
view.init(app);
sign.init(app);
organizer.init(app);
drive.init(app);
structure.init(app);
compare.init(app);
batch.init(app);
cad.init(app);

// ===================================================================== start
document.body.classList.toggle('no-sidebar', !settings.showSidebar);
showHome();
(async () => {
  try {
    const files = await bridge.launchFiles();
    for (const f of files || []) await openPath(f.path, f.name, { uri: f.uri });
  } catch (e) {
    console.warn(e);
  }
  bridge.onOpenRequest(async (files) => {
    for (const f of files || []) await openPath(f.path, f.name, { uri: f.uri });
  });
  // Android delivers "Open with" / "Share" files while the app is running: check on resume.
  document.addEventListener('visibilitychange', async () => {
    if (document.visibilityState !== 'visible' || !bridge.isTauri) return;
    const files = await bridge.launchFiles().catch(() => []);
    for (const f of files || []) await openPath(f.path, f.name, { uri: f.uri });
  });
  // Windows: offer once to become the default PDF app.
  if (bridge.platform === 'windows' && !settings.askedDefault) {
    const st = await bridge.defaultPdfApp('status');
    settings.askedDefault = true;
    if (st.supported && !st.isDefault && (await confirmBox('Make ChillPDF your default PDF app?', 'PDF files will open in ChillPDF when you double-click them. You can change this any time in Settings.', 'Yes, set as default'))) tools.makeDefault().catch(toastErr);
  }
  const q = new URLSearchParams(location.search).get('open');
  if (q) openPath(q, q.split('/').pop());
})();
