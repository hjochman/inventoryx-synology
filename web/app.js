// InventoryX — application logic.
// GPL-3.0-or-later.
'use strict';

const $ = id => document.getElementById(id);

const prefs = {
  get(key, fallback) {
    try { const v = localStorage.getItem('ix.' + key); return v == null ? fallback : JSON.parse(v); }
    catch { return fallback; }
  },
  set(key, value) { try { localStorage.setItem('ix.' + key, JSON.stringify(value)); } catch { /* optional */ } },
};

const S = {
  status: null,
  scan: null,          // summary of the loaded scan
  kinds: { names: [], colors: [] },
  zoom: 0,             // node id the treemap shows
  sel: null,           // { node, path, real_path, ancestors }
  chain: [],           // ids from the scan root to the selection
  hoverCell: -1,
  hoverInfo: null,
  highlight: null,     // kind id
  showStart: false,
  physical: prefs.get('physical', true),
  free: prefs.get('free', false),
  other: prefs.get('other', false),
  links: prefs.get('links', false),   // count every hard link in full
  mapToken: 0,
};

async function api(path, params, body) {
  const qs = params ? '?' + new URLSearchParams(params) : '';
  const init = body === undefined ? {} : {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': window.IX_CSRF || '' },
    body: JSON.stringify(body),
  };
  const res = await fetch('api/' + path + qs, init);
  if (res.redirected) throw sessionLost();
  if (path === 'treemap' && res.ok) return res.arrayBuffer();
  let data = null;
  try { data = await res.json(); } catch { /* not JSON */ }
  if (res.status === 401 && data && data.code === 'session_expired') throw sessionLost();
  if (!res.ok) {
    const err = new Error((data && (data.error || data.reason)) || t('err.http', { status: res.status }));
    err.code = data && data.code;
    throw err;
  }
  // A refused request can come back as an empty page; never mistake that for success.
  if (data == null) throw new Error(t('err.refused'));
  return data;
}

function fmtSize(bytes) {
  if (bytes < 1000) return `${fmtNum(bytes)} ${lang === 'de' ? 'Bytes' : 'bytes'}`;
  const units = ['KB', 'MB', 'GB', 'TB', 'PB'];
  let v = bytes, u = -1;
  do { v /= 1000; u++; } while (v >= 999.5 && u < units.length - 1);
  return `${fmtNum(v, v >= 100 ? 0 : v >= 10 ? 1 : 2)} ${units[u]}`;
}
const fmtCount = n => fmtNum(Number(n));
const nodeSize = n => S.links ? (S.physical ? n.full_physical : n.full_logical) : (S.physical ? n.physical : n.logical);
const css = c => c ? `rgb(${c.map(v => Math.round(Math.min(1, v) * 255)).join(',')})` : '#999';
const kindColor = k => css(S.kinds.colors[k]);
const kindName = k => tKind(S.kinds.names[k] || 'Other');

function ago(unixSeconds) {
  const s = Math.max(0, Date.now() / 1000 - unixSeconds);
  if (s < 60) return t('ago.now');
  if (s < 3600) return t('ago.min', { n: Math.floor(s / 60) });
  if (s < 86400) return t('ago.h', { n: Math.floor(s / 3600) });
  return t('ago.d', { n: Math.floor(s / 86400) });
}

function show(view) {
  for (const v of ['login', 'start', 'scanning', 'doc']) $(v).hidden = v !== view;
}

// ---------- login ----------

const LOGIN = { mode: 'off', user: null, host: '', group: '' };

/// The server no longer knows this browser: back to the login page, and stop asking for the status.
function sessionLost() {
  clearTimeout(pollTimer);
  LOGIN.user = null;
  showLogin('session_expired');
  return Object.assign(new Error(t('err.session')), { session: true });
}

/// Shows the error of a login code in the chosen language; a text the page has no translation for is shown as it is.
function loginError(code, fallback) {
  LOGIN.errCode = code;
  LOGIN.errText = fallback;
  const key = 'login.err.' + code;
  const text = !code ? '' : I18N.en[key] !== undefined ? t(key) : (fallback || t('login.err.network'));
  $('login-error').textContent = text;
  $('login-error').hidden = !text;
}

/// The texts of the login page that depend on the language.
function renderLogin() {
  $('login-info').textContent = LOGIN.mode === 'dsm' ? t('login.infoDsm', { host: LOGIN.host, group: LOGIN.group })
    : LOGIN.mode === 'local' ? t('login.infoLocal') : '';
  loginError(LOGIN.errCode, LOGIN.errText);
}

function showLogin(code) {
  S.status = null;
  S.scan = null;
  S.showStart = false;
  lastState = null;
  hideMenu();
  updateUserBox();
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(location.hostname);
  $('login-http').hidden = location.protocol !== 'http:' || local;
  loginError(code);
  renderLogin();
  show('login');
  $('login-password').value = '';
  $('login-otp').value = '';
  (($('login-user').value ? $('login-password') : $('login-user'))).focus();
}

function updateUserBox() {
  for (const box of document.querySelectorAll('.user-box')) {
    box.hidden = !LOGIN.user;
    box.querySelector('.user-name').textContent = LOGIN.user || '';
  }
}

async function submitLogin(e) {
  e.preventDefault();
  loginError('');
  $('login-go').disabled = true;
  try {
    const r = await api('login', null, {
      user: $('login-user').value.trim(), password: $('login-password').value, otp: $('login-otp').value.trim(),
    });
    LOGIN.user = r.user;
    $('login-password').value = '';
    $('login-otp').value = '';
    $('login-otp-row').hidden = true;
    updateUserBox();
    await poll(true);
  } catch (err) {
    loginError(err.code || 'network', err.message);
    const code = err.code;
    if (code === 'otp_required' || code === 'otp_wrong') {
      $('login-otp-row').hidden = false;
      $('login-otp').value = '';
      $('login-otp').focus();
    }
  } finally {
    $('login-go').disabled = false;
  }
}

async function logout() {
  try { await api('logout', null, {}); } catch { /* the session is gone either way */ }
  location.reload();
}

// ---------- start screen ----------

async function loadTargets() {
  const box = $('targets');
  try {
    const { targets } = await api('targets');
    box.textContent = '';
    if (!targets.length) {
      const p = document.createElement('p');
      p.className = 'dim';
      p.textContent = t('start.none');
      box.appendChild(p);
    }
    let group = null, cards = null;
    for (const d of targets) {
      if (d.group !== group) {
        group = d.group;
        const h = document.createElement('h2');
        h.className = 'group-title';
        h.textContent = tGroup(group);
        cards = document.createElement('div');
        cards.className = 'cards';
        box.append(h, cards);
      }
      const wrap = document.createElement('div');
      wrap.className = 'card-wrap';
      // A drive seen before that is not connected now: shown grey, only its saved scan can be opened.
      const gone = d.present === false;
      const card = document.createElement(gone ? 'div' : 'button');
      card.className = 'card' + (gone ? ' gone' : '');
      const name = document.createElement('span');
      name.className = 'card-name';
      name.textContent = d.label;
      const detail = document.createElement('span');
      detail.className = 'card-detail';
      card.append(name, detail);
      if (gone) {
        detail.textContent = t('card.gone', { size: d.total > 0 ? ', ' + fmtSize(d.total) : '', ago: ago(d.last_seen) });
      } else if (d.total > 0) {
        const used = d.total - d.free;
        detail.textContent = t('card.used', { used: fmtSize(used), total: fmtSize(d.total) });
        const meter = document.createElement('div');
        meter.className = 'meter' + (used / d.total > 0.9 ? ' high' : '');
        const fill = document.createElement('div');
        fill.style.width = (used / d.total * 100).toFixed(1) + '%';
        meter.appendChild(fill);
        card.appendChild(meter);
        card.title = tDetail(d.detail);
      } else {
        detail.textContent = tDetail(d.detail);
      }
      wrap.appendChild(card);
      // A scan that is only a short while old is opened as it is; the small button scans again.
      // A scan made with another "system folders" setting than the one ticked now is not reused.
      const fresh = !gone && d.saved && Date.now() / 1000 - d.saved.finished < FRESH_SCAN_SECS &&
        d.saved.system === $('show-system').checked;
      if (!gone) card.addEventListener('click', () => fresh ? openSaved(d.id) : startScan(d.id, d.label));
      if (d.saved || gone) {
        const extra = document.createElement('div');
        extra.className = 'card-extra';
        if (fresh) extra.appendChild(smallButton(t('card.rescan'), () => startScan(d.id, d.label)));
        else if (d.saved) {
          const key = d.saved_count > 1 ? 'card.openMany' : 'card.open';
          extra.appendChild(smallButton(t(key, { ago: ago(d.saved.finished), n: d.saved_count }), () => openSaved(d.id)));
        }
        if (gone) extra.appendChild(smallButton(t('card.forget'), () => forgetDrive(d.id, d.label)));
        wrap.appendChild(extra);
      }
      cards.appendChild(wrap);
    }
  } catch (e) {
    startError(e.message);
  }
  await loadScans();
}

/// The "Saved scans" list below the cards.
async function loadScans() {
  const box = $('scans-box');
  try {
    const { keep, total_bytes, scans } = await api('scans');
    box.hidden = !scans.length;
    if (!scans.length) return;
    $('scans-count').textContent = t('scans.count', { n: scans.length, size: fmtSize(total_bytes) });
    $('scans-note').textContent = keep > 0 ? t('scans.keep', { keep }) : t('scans.keepAll');
    const list = $('scans-list');
    list.textContent = '';
    for (const s of scans) {
      const row = document.createElement('div');
      row.className = 'scan-row' + (s.pinned ? ' pinned' : '') + (s.current ? ' current' : '');
      const name = document.createElement('span');
      name.className = 'scan-name';
      name.textContent = s.label;
      if (s.current) {
        const badge = document.createElement('span');
        badge.className = 'badge';
        badge.textContent = t('scans.current');
        name.appendChild(badge);
      }
      const when = document.createElement('span');
      when.className = 'dim';
      when.textContent = ago(s.finished);
      const nums = document.createElement('span');
      nums.className = 'dim';
      nums.textContent = `${t('files', { n: s.files })} · ${fmtSize(s.physical)}`;
      const disk = document.createElement('span');
      disk.className = 'dim';
      disk.textContent = t('scans.file', { size: fmtSize(s.bytes) });
      disk.title = t('scans.file.tip');
      const keepBtn = smallButton('📌', () => pinScan(s.target, s.finished_ms, !s.pinned));
      keepBtn.classList.toggle('on', s.pinned);
      keepBtn.title = t(s.pinned ? 'scans.unpin' : 'scans.pin');
      const buttons = document.createElement('span');
      buttons.className = 'scan-buttons';
      buttons.append(
        keepBtn,
        smallButton(t('scans.open'), () => openSaved(s.target, s.finished_ms)),
        smallButton(t('scans.remove'), () => removeScan(s)));
      row.append(name, when, nums, disk, buttons);
      list.appendChild(row);
    }
  } catch (e) {
    startError(e.message);
  }
}

async function pinScan(target, finishedMs, pinned) {
  startError('');
  try {
    await api('pin', null, { target, finished_ms: finishedMs, pinned });
    await loadScans();
    await poll(true);
  } catch (e) {
    startError(e.message);
  }
}

async function removeScan(s) {
  if (!confirm(t(s.pinned ? 'scans.removePinnedAsk' : 'scans.removeAsk', { label: s.label, ago: ago(s.finished) }))) return;
  startError('');
  try {
    await api('scan-remove', null, { target: s.target, finished_ms: s.finished_ms });
    await loadTargets();
    if (s.current) await poll(true);
  } catch (e) {
    startError(e.message);
  }
}

/// A saved scan younger than this is opened when its drive is clicked, instead of scanning again.
const FRESH_SCAN_SECS = 3600;

function smallButton(text, onClick) {
  const b = document.createElement('button');
  b.className = 'btn small';
  b.textContent = text;
  b.addEventListener('click', onClick);
  return b;
}

async function openSaved(target, finishedMs) {
  startError('');
  try {
    // Already on screen: no need to read it from disk again.
    const onScreen = S.scan && S.scan.target === target && (finishedMs == null || S.scan.id === String(finishedMs));
    if (!onScreen) await api('open', null, finishedMs == null ? { target } : { target, finished_ms: finishedMs });
    S.showStart = false;
    S.scan = null;
    await poll(true);
  } catch (e) {
    startError(e.message);
  }
}

async function forgetDrive(target, label) {
  if (!confirm(t('card.forgetAsk', { label }))) return;
  startError('');
  try {
    await api('forget', null, { target });
    await loadTargets();
  } catch (e) {
    startError(e.message);
  }
}

function startError(message) {
  $('start-error').textContent = message || '';
  $('start-error').hidden = !message;
}

async function startScan(target, label) {
  // Other targets keep their own saved scans; only an unsaved scan on screen would be lost.
  if (S.scan && S.scan.target !== target && !S.scan.saved_to &&
      !confirm(t('scan.replace', { label: label || target, current: S.scan.label }))) return;
  startError('');
  try {
    await api('scan', null, { target, system: $('show-system').checked });
    S.showStart = false;
    S.scan = null;
    await poll(true);
  } catch (e) {
    S.showStart = true;
    show('start');
    startError(e.message);
  }
}

// ---------- polling ----------

let pollTimer = null;
async function poll(now) {
  clearTimeout(pollTimer);
  let delay = 5000;
  try {
    const st = await api('status');
    S.status = st;
    S.delUntil = Date.now() + (st.delete_remaining || 0) * 1000;
    await applyStatus(st);
    updateDeleteState();
    updateButtons();
    if (st.state === 'scanning') delay = 400;
  } catch (e) {
    // The login page is on screen; polling resumes after the next login.
    if (e.session) return;
    // Nothing else is on screen yet when the very first request fails.
    if (!S.status) show('start');
    startError(e.message);
    lastError = e.message;
  }
  pollTimer = setTimeout(poll, delay);
}

let lastState = null, lastError = '';

function fmtDuration(ms) {
  const s = Math.round(ms / 1000);
  if (s < 90) return `${s} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  return `${Math.floor(s / 3600)} h ${Math.round(s % 3600 / 60)} min`;
}

function showProgress(p) {
  const bar = $('scan-bar');
  const known = p.fraction != null;
  bar.classList.toggle('indeterminate', !known);
  bar.style.width = known ? (p.fraction * 100).toFixed(1) + '%' : '';
  let text = '';
  if (p.cancelling) text = t('scan.stopping');
  else if (known) {
    text = `${Math.floor(p.fraction * 100)}%`;
    text += p.eta_ms == null ? t('scan.estimating')
      : p.eta_ms < 5000 ? t('scan.almost') : t('scan.left', { t: fmtDuration(p.eta_ms) });
  } else {
    text = t('scan.unknownTotal');
  }
  $('scan-eta').textContent = text;

  const box = $('scan-sources');
  const rows = p.sources.length > 1 || (p.sources[0] && p.sources[0].fraction != null) ? p.sources : [];
  if (box.childElementCount !== rows.length * 3) {
    box.textContent = '';
    for (const s of rows) {
      const name = document.createElement('span');
      name.textContent = s.label;
      const meter = document.createElement('div');
      meter.className = 'meter';
      meter.appendChild(document.createElement('div'));
      const num = document.createElement('span');
      num.className = 'num';
      box.append(name, meter, num);
    }
  }
  rows.forEach((s, i) => {
    const meter = box.children[i * 3 + 1], num = box.children[i * 3 + 2];
    meter.firstChild.style.width = s.fraction == null ? '0' : (s.fraction * 100).toFixed(1) + '%';
    meter.style.visibility = s.fraction == null ? 'hidden' : '';
    num.textContent = s.fraction != null && s.fraction >= 1 ? t('scan.done')
      : t('scan.items', { n: fmtCount(s.entries), size: fmtSize(s.bytes) });
  });
}
async function applyStatus(st) {
  if (st.state === 'scanning') {
    show('scanning');
    const p = st.progress;
    $('scan-title').textContent = t('scan.title', { label: p.label });
    $('scan-files').textContent = fmtCount(p.files);
    $('scan-dirs').textContent = fmtCount(p.dirs);
    $('scan-bytes').textContent = fmtSize(p.bytes);
    $('scan-time').textContent = fmtDuration(p.elapsed_ms);
    $('scan-current').textContent = p.current;
    showProgress(p);
  } else if (st.state === 'ready') {
    if (!S.scan || S.scan.id !== st.scan.id) await openScan(st.scan);
    else { S.scan = st.scan; updateStatusBar(); }
    if (!S.showStart) show('doc');
    else show('start');
    if (lastState !== 'ready' && !S.showStart) requestAnimationFrame(loadMap);
  } else {
    S.scan = null;
    closeDeleteDialog();
    show('start');
    if (lastState !== 'idle') loadTargets();
    // Only replace the message when the server's own error changes, so a message from
    // the last click is not wiped by the next poll.
    if ((st.error || '') !== lastError) { lastError = st.error || ''; startError(lastError); }
  }
  $('back-to-scan').hidden = !S.scan;
  lastState = st.state;
}

// ---------- document ----------

const map = new Treemap($('map-canvas'), $('map-overlay'));
const outline = new Outline($('outline'), {
  fetchChildren: (id, offset, limit) => api('children', { node: id, offset, limit }),
  onSelect: node => select(node.id, 'outline'),
  onOpen: node => { if (node.dir) zoomTo(node.id); },
  onContext: (node, e) => showMenu(e.clientX, e.clientY, node.id, 'outline'),
  sizeText: n => fmtSize(nodeSize(n)),
  kindName, kindColor,
});

async function openScan(scan) {
  // A confirmation for the previous scan must not survive into this one.
  closeDeleteDialog();
  S.scan = scan;
  S.zoom = 0;
  S.sel = null;
  S.chain = [];
  S.highlight = null;
  S.kinds = await api('kinds');
  const root = await api('node', { id: 0 });
  await outline.setRoot(root.node);
  updateNotice();
  await setCrumbs();
  updateStatusBar();
  updateButtons();
  loadStats();
  requestAnimationFrame(loadMap);
}

function updateNotice() {
  const s = S.scan;
  if (!s) return;
  const lines = [];
  if (s.zfs) lines.push(t('notice.zfs'));
  const n = s.unreadable;
  if (n) lines.push(t('notice.unreadable', { n }));
  const age = Date.now() / 1000 - s.finished;
  if (s.from_disk && age > 3600) lines.push(t('notice.saved', { ago: ago(s.finished) }));
  else if (age > 86400) lines.push(t('notice.old', { ago: ago(s.finished) }));
  if (s.save_error) lines.push(s.save_error);
  $('notice').hidden = !lines.length;
  $('notice').textContent = lines.join('  ');
}

function updateStatusBar() {
  const s = S.scan;
  if (!s) return;
  updateNotice();
  $('status-scan').textContent =
    t('status.scan', { files: t('files', { n: s.files }), size: fmtSize(S.links ? (S.physical ? s.full_physical : s.full_logical) : (S.physical ? s.physical : s.logical)),
                       ago: ago(s.finished), secs: fmtNum(s.duration_ms / 1000, 1), mem: fmtSize(s.memory) }) +
    (s.saved_to ? t('status.saved') : '');
  $('status-scan').title = s.saved_to ? t('status.savedTip', { path: s.saved_to }) : '';
  // While the pointer rests on a map cell, that item is shown instead of the selection.
  const shown = S.hoverInfo || S.sel;
  const text = shown ? infoText(shown, s) : '';
  $('status-sel').textContent = text;
  const others = !S.hoverInfo && S.sel && S.sel.others && S.sel.others.length ? '\n' + t('status.linkPaths') + '\n' + S.sel.others.join('\n') : '';
  $('status-sel').title = text + others;
}

/// The status line of one item: full path, size, number of files or kind, link information.
function infoText(info, s) {
  const n = info.node;
  let text = `${info.path}  —  ${fmtSize(nodeSize(n))}`;
  text += ', ' + (n.dir ? t('files', { n: n.files }) : kindName(n.kind));
  if (n.source && s.sources.length > 1) text += t('status.on', { source: n.source });
  if (n.nlink > 1) {
    text += t('status.link', { n: fmtCount(n.nlink) });
    if (n.flags & 16) text += t('status.linkOther');
  }
  return text;
}

function updateButtons() {
  const sel = S.sel && S.sel.node;
  $('tb-zoom-out').disabled = S.zoom === 0;
  $('tb-zoom-in').disabled = !zoomTarget();
  $('tb-parent').disabled = !sel || sel.id === 0;
  $('tb-copy').disabled = !sel;
  const pin = $('tb-pin'), pinned = !!(S.scan && S.scan.pinned);
  pin.disabled = !(S.scan && S.scan.saved_to);
  pin.classList.toggle('on', pinned);
  pin.title = t(pinned ? 'tb.pinned' : 'tb.pin') + ' – ' + t(pinned ? 'tb.pinned.tip' : 'tb.pin.tip');
  pin.setAttribute('aria-label', t(pinned ? 'tb.pinned' : 'tb.pin'));
  $('tb-delete').hidden = !deleteActive();
  $('tb-delete').disabled = !sel || sel.id === 0;
  // A shared folder has no free or other space of its own (the numbers would be those of its
  // volume), so the switches are only there for a whole drive.
  for (const id of ['opt-free', 'opt-other']) $(id).closest('label').hidden = !hasDriveSpace();
  // The disk counts a file once, so free and other space only fit the view that does too.
  $('opt-free').disabled = $('opt-other').disabled = !S.scan || !S.scan.fs_total || S.links;
}

/// Whether free and other space make sense for the scan on screen: not for a shared folder.
const hasDriveSpace = () => !!S.scan && !S.scan.target.startsWith('share:');

/// The folder Zoom In goes to: the selection if it is a folder, otherwise its parent.
function zoomTarget() {
  if (!S.sel) return null;
  const n = S.sel.node;
  if (n.dir) return n.id !== S.zoom ? n.id : null;
  const parent = S.chain[S.chain.length - 2];
  return parent != null && parent !== S.zoom ? parent : null;
}

async function setCrumbs() {
  const info = await api('node', { id: S.zoom });
  const box = $('crumbs');
  box.textContent = '';
  info.ancestors.forEach((a, i) => {
    if (i) {
      const sep = document.createElement('span');
      sep.className = 'crumb-sep';
      sep.textContent = '›';
      box.appendChild(sep);
    }
    const b = document.createElement('button');
    b.className = 'crumb';
    b.textContent = a.name;
    b.addEventListener('click', () => zoomTo(a.id));
    box.appendChild(b);
  });
  box.scrollLeft = box.scrollWidth;
}

async function zoomTo(id) {
  S.zoom = id;
  updateButtons();
  await Promise.all([setCrumbs(), loadMap(), loadStats()]);
}

async function loadMap() {
  if (!S.scan || $('doc').hidden) return;
  const { w, h } = map.pixelSize();
  if (w < 4 || h < 4) return;
  const token = ++S.mapToken;
  try {
    const buf = await api('treemap', {
      root: S.zoom, w, h, physical: S.physical ? 1 : 0, links: S.links ? 1 : 0, free: S.free && hasDriveSpace() ? 1 : 0, other: S.other && hasDriveSpace() ? 1 : 0,
    });
    if (token !== S.mapToken) return;
    map.setData(buf);
    map.paint(S.kinds.colors, S.highlight);
    $('map-empty').hidden = map.count > 0;
    S.hoverCell = -1;
    S.hoverInfo = null;
    drawOverlay();
  } catch (e) {
    $('map-empty').hidden = false;
    $('map-empty').textContent = e.message;
  }
}

function drawOverlay() {
  map.drawOverlay(S.chain.length ? map.cellFor(S.chain) : -1, S.hoverCell);
}

async function select(id, from) {
  if (id >= OTHER_NODE) return;
  const info = await api('node', { id });
  S.sel = info;
  if (info.node.nlink > 1) {
    api('links', { node: id }).then(r => { if (S.sel === info) { info.others = r.paths; updateStatusBar(); } }).catch(() => {});
  }
  S.chain = info.ancestors.map(a => a.id);
  if (!S.chain.includes(S.zoom)) await zoomTo(0);
  if (from !== 'outline') await outline.reveal(info.ancestors);
  drawOverlay();
  updateStatusBar();
  updateButtons();
}

// ---------- right-click menu ----------

function hideMenu() { $('ctx').hidden = true; }

/// Selects the item, then offers the toolbar's actions for it where the pointer is.
async function showMenu(x, y, id, from) {
  hideMenu();
  if (id >= OTHER_NODE) return;
  try { await select(id, from); } catch { return; }
  const menu = $('ctx');
  menu.textContent = '';
  const add = (label, button, cls) => {
    if (button.hidden) return;
    const b = document.createElement('button');
    b.textContent = label;
    b.disabled = button.disabled;
    b.setAttribute('role', 'menuitem');
    if (cls) b.className = cls;
    // Every entry presses the toolbar button, so it follows exactly the same path;
    // Delete still opens the confirmation and nothing is removed from this menu.
    b.addEventListener('click', () => { hideMenu(); button.click(); });
    menu.appendChild(b);
  };
  add(t('menu.zoomIn'), $('tb-zoom-in'));
  add(t('menu.parent'), $('tb-parent'));
  add(t('menu.copy'), $('tb-copy'));
  if (!$('tb-delete').hidden) {
    menu.appendChild(document.createElement('hr'));
    add(t('menu.delete'), $('tb-delete'), 'danger');
  }
  menu.hidden = false;
  const r = menu.getBoundingClientRect();
  menu.style.left = Math.max(4, Math.min(x, window.innerWidth - r.width - 4)) + 'px';
  menu.style.top = Math.max(4, Math.min(y, window.innerHeight - r.height - 4)) + 'px';
}

// ---------- deleting ----------

let delBusy = false;

/// Deleting is switched on at the server and its window has not run out.
function deleteActive() {
  const st = S.status;
  return !!(st && st.can_delete && st.delete_active && S.delUntil > Date.now());
}

function fmtRemaining(ms) {
  const s = Math.max(0, Math.ceil(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

/// Shows the enable button or the banner with the time left; runs on every status and every second.
function updateDeleteState() {
  const can = !!(S.status && S.status.can_delete), active = deleteActive();
  $('tb-delete-enable').hidden = !can || active;
  $('del-banner').hidden = !active;
  $('tb-delete').hidden = !active;
  if (active) {
    $('del-banner-text').textContent = t('en.active', { time: fmtRemaining(S.delUntil - Date.now()) });
  } else {
    // The window closed (or was never open): nothing to confirm any more, unless a delete is running.
    if ($('en-dialog').open && !can) $('en-dialog').close();
    if (!$('del-cancel').disabled) closeDeleteDialog();
  }
}

function closeDeleteDialog() {
  if ($('del-dialog').open) $('del-dialog').close();
}

function openEnableDialog() {
  const dlg = $('en-dialog');
  if (dlg.open || !S.status || !S.status.can_delete) return;
  const list = $('en-roots'), hints = $('en-drive-list');
  list.textContent = '';
  hints.textContent = '';
  for (const r of S.status.delete_roots) {
    const li = document.createElement('li');
    li.textContent = r.name;
    if (r.read_only) {
      const badge = document.createElement('span');
      badge.className = 'badge';
      badge.textContent = t('en.readOnly');
      li.append(' ', badge);
    } else {
      const opt = document.createElement('option');
      opt.value = r.name;
      hints.appendChild(opt);
    }
    list.appendChild(li);
  }
  $('en-password').value = '';
  $('en-drive').value = '';
  $('en-understood').checked = false;
  $('en-error').hidden = true;
  $('en-go').disabled = true;
  dlg.showModal();
  $('en-password').focus();
}

function enableReady() {
  $('en-go').disabled = !($('en-password').value && $('en-drive').value && $('en-understood').checked);
}

async function submitEnable(e) {
  e.preventDefault();
  const go = $('en-go');
  go.disabled = true;
  try {
    await api('delete-enable', null, { password: $('en-password').value, understood: $('en-understood').checked, drive: $('en-drive').value });
    $('en-password').value = '';
    $('en-dialog').close();
    await poll(true);
  } catch (err) {
    $('en-error').textContent = err.message;
    $('en-error').hidden = false;
    enableReady();
  }
}

async function disableDeleting() {
  try { await api('delete-disable', null, {}); } catch (e) { startError(e.message); }
  await poll(true);
}

async function askDelete() {
  const dlg = $('del-dialog'), go = $('del-go'), input = $('del-input'), pw = $('del-password'), recycle = $('del-recycle');
  if (!S.sel || !S.scan || dlg.open || delBusy || !deleteActive()) return;
  // Fixed now: the dialog is about this item in this scan, whatever happens meanwhile.
  const id = S.sel.node.id, scanId = S.scan.id;
  delBusy = true;
  let check;
  try { check = await api('delete-check', { scan: scanId, node: id }); }
  catch (e) { check = { allowed: false, reason: e.message, name: S.sel.node.name, paths: [], bytes: 0, files: 0 }; }
  finally { delBusy = false; }
  if (!S.scan || S.scan.id !== scanId) return;

  $('del-error').hidden = true;
  $('del-name').textContent = check.name;
  const list = $('del-paths');
  list.textContent = '';
  for (const p of (check.paths && check.paths.length ? check.paths : [check.path || S.sel.path])) {
    const li = document.createElement('li');
    li.textContent = p;
    list.appendChild(li);
  }
  input.value = '';
  pw.value = '';
  recycle.checked = false;
  go.disabled = true;

  if (!check.allowed) {
    $('del-title').textContent = t('del.cannot');
    $('del-size').textContent = check.reason;
    $('del-frees').hidden = true;
    $('del-warn').hidden = true;
    $('del-confirm').hidden = true;
    go.hidden = true;
    $('del-cancel').textContent = t('del.close');
  } else {
    $('del-title').textContent = t('del.title');
    $('del-size').textContent = check.dir
      ? t('del.summary', { size: fmtSize(check.bytes), files: t('files', { n: check.files }) })
        + (check.paths.length > 1 ? t('del.disks', { n: check.paths.length }) : '')
      : fmtSize(check.bytes);
    // What really comes back: files that keep a hard link elsewhere stay on the disk.
    const frees = $('del-frees');
    frees.hidden = false;
    frees.textContent = t(check.frees_less ? 'del.freesLess' : 'del.frees', { size: fmtSize(check.frees) });
    $('del-warn').hidden = false;
    $('del-warn').textContent = t('del.warn') + (S.scan && S.scan.zfs ? t('del.warnZfs') : '');
    // The button only becomes live once the full path is typed exactly (and the password, if asked).
    $('del-confirm').hidden = false;
    $('del-path').textContent = check.path;
    $('del-pw').hidden = !check.needs_password;
    $('del-recycle-row').hidden = !check.recycle_available;
    go.hidden = false;
    $('del-cancel').textContent = t('del.cancel');
  }
  input.oninput = pw.oninput = () => {
    go.disabled = input.value !== check.path || (check.needs_password && !pw.value);
  };
  go.onclick = async () => {
    go.disabled = true;
    input.disabled = pw.disabled = recycle.disabled = true;
    $('del-cancel').disabled = true;
    const fail = message => {
      $('del-error').textContent = message;
      $('del-error').hidden = false;
      $('del-cancel').disabled = false;
      $('del-cancel').textContent = t('del.close');
      go.hidden = true;
    };
    try {
      await api('delete', null, { scan: scanId, node: id, token: check.token, confirm_path: input.value,
                                  password: check.needs_password ? pw.value : undefined,
                                  recycle: check.recycle_available && recycle.checked });
      // The removal runs on the server; watch it until it ends.
      for (;;) {
        const st = await api('status');
        const d = st.deleting;
        if (!d.active) {
          if (d.error) return fail(d.error);
          break;
        }
        $('del-size').textContent = t('del.progress', { done: fmtCount(d.done), total: fmtCount(d.total) });
        await new Promise(r => setTimeout(r, 500));
      }
      dlg.close();
      await afterDelete();
    } catch (e) {
      fail(e.message);
    }
  };
  input.disabled = pw.disabled = recycle.disabled = false;
  $('del-cancel').disabled = false;
  dlg.showModal();
  // Cancel has the focus, so Enter or Space never deletes.
  $('del-cancel').focus();
}

async function afterDelete() {
  const chain = S.chain.slice();
  const parent = chain.length > 1 ? chain[chain.length - 2] : 0;
  S.sel = null;
  S.chain = [];
  // If the view was inside what was deleted, step out to the folder that held it.
  try { await api('node', { id: S.zoom }); } catch { S.zoom = parent; }
  // The file tree keeps its open folders and its place; only the deleted row goes.
  await outline.removeItem(chain, id => api('node', { id }).then(info => info.node));
  await poll(true);
  await Promise.all([setCrumbs(), loadMap(), loadStats()]);
  await select(parent, 'toolbar');
}

// ---------- inspector ----------

async function loadStats() {
  if (!S.scan) return;
  const st = await api('stats', { root: S.zoom, physical: S.physical ? 1 : 0, links: S.links ? 1 : 0 });
  const row = (cls) => { const r = document.createElement('div'); r.className = 'row ' + (cls || ''); return r; };
  const span = (parent, cls, text) => {
    const s = document.createElement('span');
    s.className = cls;
    if (text != null) s.textContent = text;
    parent.appendChild(s);
    return s;
  };

  const kinds = $('kinds-list');
  kinds.textContent = '';
  const head = row('head');
  span(head, 'swatch').style.visibility = 'hidden';
  span(head, 'name', t('kinds.kind')); span(head, 'size', t('kinds.size')); span(head, 'count', t('kinds.files'));
  kinds.appendChild(head);
  const sorted = st.kinds.slice().sort((a, b) => (S.physical ? b.physical - a.physical : b.logical - a.logical));
  for (const k of sorted) {
    const r = row(S.highlight === k.kind ? 'selected' : '');
    span(r, 'swatch').style.background = kindColor(k.kind);
    span(r, 'name', tKind(k.name)).title = tKind(k.name);
    span(r, 'size', fmtSize(S.physical ? k.physical : k.logical));
    span(r, 'count dim', fmtCount(k.count));
    r.addEventListener('click', () => {
      S.highlight = S.highlight === k.kind ? null : k.kind;
      for (const el of kinds.querySelectorAll('.row.selected')) el.classList.remove('selected');
      if (S.highlight != null) r.classList.add('selected');
      map.paint(S.kinds.colors, S.highlight);
    });
    kinds.appendChild(r);
  }

  const largest = $('largest-list');
  largest.textContent = '';
  for (const n of st.largest) largest.appendChild(fileRow(n));
}

function fileRow(n) {
  const r = document.createElement('div');
  r.className = 'row two';
  const sw = document.createElement('span');
  sw.className = 'swatch' + (n.dir ? ' folder' : '');
  sw.style.background = kindColor(n.dir ? 0 : n.kind);
  const name = document.createElement('span');
  name.className = 'name';
  const a = document.createElement('span');
  a.textContent = n.name;
  const b = document.createElement('span');
  b.className = 'dim';
  b.textContent = n.folder;
  name.append(a, b);
  name.title = `${n.folder}/${n.name}`;
  const size = document.createElement('span');
  size.className = 'size';
  size.textContent = fmtSize(nodeSize(n));
  r.append(sw, name, size);
  r.addEventListener('click', () => select(n.id, 'list'));
  return r;
}

// ---------- search ----------

let searchTimer = null, searchToken = 0;
function runSearch() {
  const q = $('search').value.trim();
  const box = $('search-results');
  if (!q) { box.hidden = true; return; }
  const token = ++searchToken;
  api('search', { q, physical: S.physical ? 1 : 0, links: S.links ? 1 : 0 }).then(res => {
    if (token !== searchToken) return;
    box.textContent = '';
    const count = document.createElement('div');
    count.className = 'search-count';
    count.textContent = res.total === 0 ? t('search.none')
      : res.total > res.hits.length ? t('search.top', { n: fmtCount(res.total), shown: fmtCount(res.hits.length) })
      : t('search.some', { n: res.total });
    box.appendChild(count);
    for (const n of res.hits) {
      const r = fileRow(n);
      r.addEventListener('click', () => { box.hidden = true; });
      box.appendChild(r);
    }
    box.hidden = false;
  }).catch(e => {
    box.textContent = e.message;
    box.hidden = false;
  });
}

// ---------- wiring ----------

function copyText(text) {
  if (navigator.clipboard && window.isSecureContext) return navigator.clipboard.writeText(text);
  // Plain http has no clipboard API.
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  try { document.execCommand('copy'); } finally { ta.remove(); }
  return Promise.resolve();
}

/// Shows a check mark and `text` as hover text on a symbol button for a moment.
function flash(button, text) {
  const old = button.innerHTML, oldTitle = button.title;
  button.textContent = '✓';
  button.title = text;
  setTimeout(() => { button.innerHTML = old; button.title = oldTitle; }, 1200);
}

function switchLang() {
  setLang(lang === 'en' ? 'de' : 'en');
  hideMenu();
  if (!$('login').hidden) renderLogin();
  if (!$('start').hidden) loadTargets();
  if (S.scan) { updateStatusBar(); loadStats(); outline.refresh(); updateButtons(); }
}

// Answers of /api/node for the map's tooltips and status line, by item; cleared when the size view changes.
const names = new Map();

function setHoverInfo(info) {
  if (!info && !S.hoverInfo) return;
  S.hoverInfo = info;
  updateStatusBar();
}

function init() {
  applyStaticTexts();
  for (const b of document.querySelectorAll('.lang-btn')) b.addEventListener('click', switchLang);
  $('opt-physical').checked = S.physical;
  $('opt-free').checked = S.free;
  $('opt-other').checked = S.other;
  $('opt-links').checked = S.links;
  const option = (id, key) => $(id).addEventListener('change', e => {
    S[key] = e.target.checked;
    prefs.set(key, S[key]);
    loadMap();
    if (key === 'physical' || key === 'links') { names.clear(); S.hoverInfo = null; loadStats(); outline.refresh(); updateStatusBar(); updateButtons(); }
  });
  option('opt-physical', 'physical');
  option('opt-free', 'free');
  option('opt-other', 'other');
  option('opt-links', 'links');

  $('tb-volumes').addEventListener('click', () => { S.showStart = true; show('start'); loadTargets(); });
  $('back-to-scan').addEventListener('click', () => { S.showStart = false; show('doc'); requestAnimationFrame(loadMap); });
  $('tb-zoom-in').addEventListener('click', () => { const t = zoomTarget(); if (t != null) zoomTo(t); });
  $('tb-zoom-out').addEventListener('click', async () => {
    const info = await api('node', { id: S.zoom });
    const parent = info.ancestors[info.ancestors.length - 2];
    if (parent) zoomTo(parent.id);
  });
  $('tb-parent').addEventListener('click', () => {
    const parent = S.chain[S.chain.length - 2];
    if (parent == null) return;
    // Like the Mac app: selecting above the zoomed folder zooms out with it.
    if (S.chain[S.chain.length - 1] === S.zoom) S.zoom = parent, setCrumbs(), loadMap(), loadStats();
    select(parent, 'toolbar');
  });
  $('tb-refresh').addEventListener('click', () => { if (S.scan) startScan(S.scan.target, S.scan.label); });
  $('tb-pin').addEventListener('click', () => {
    if (S.scan) pinScan(S.scan.target, Number(S.scan.id), !S.scan.pinned);
  });
  // The start page decides from this setting whether a saved scan can be reused.
  $('show-system').addEventListener('change', loadTargets);
  $('tb-copy').addEventListener('click', () => {
    if (S.sel) copyText(S.sel.path).then(() => flash($('tb-copy'), t('tb.copied')));
  });
  $('tb-delete').addEventListener('click', askDelete);
  $('tb-delete-enable').addEventListener('click', openEnableDialog);
  $('del-banner-off').addEventListener('click', disableDeleting);
  $('en-cancel').addEventListener('click', () => $('en-dialog').close());
  $('en-form').addEventListener('submit', submitEnable);
  for (const id of ['en-password', 'en-drive', 'en-understood']) $(id).addEventListener('input', enableReady);
  setInterval(updateDeleteState, 1000);
  $('del-cancel').addEventListener('click', closeDeleteDialog);
  // Escape must not dismiss the dialog while a delete is under way.
  $('del-dialog').addEventListener('cancel', e => { if ($('del-cancel').disabled) e.preventDefault(); });
  $('scan-cancel').addEventListener('click', () => api('cancel', null, {}).then(() => poll(true)));
  $('path-form').addEventListener('submit', e => {
    e.preventDefault();
    const p = $('path-input').value.trim();
    if (!p.startsWith('/')) return startError(t('start.pathErr'));
    startScan('path:' + p, p);
  });

  const inspector = $('inspector');
  inspector.hidden = !prefs.get('inspector', true);
  $('tb-inspector').classList.toggle('on', !inspector.hidden);
  $('tb-inspector').addEventListener('click', () => {
    inspector.hidden = !inspector.hidden;
    prefs.set('inspector', !inspector.hidden);
    $('tb-inspector').classList.toggle('on', !inspector.hidden);
  });
  const tab = (which) => {
    $('tab-kinds').classList.toggle('active', which === 'kinds');
    $('tab-largest').classList.toggle('active', which === 'largest');
    $('kinds-list').hidden = which !== 'kinds';
    $('largest-list').hidden = which !== 'largest';
  };
  $('tab-kinds').addEventListener('click', () => tab('kinds'));
  $('tab-largest').addEventListener('click', () => tab('largest'));

  // Treemap mouse handling.
  const overlay = $('map-overlay'), tip = $('tip');
  const cellAt = e => {
    const r = overlay.getBoundingClientRect();
    if (!r.width || !r.height) return -1;
    return map.hit(Math.floor((e.clientX - r.left) * map.width / r.width),
                   Math.floor((e.clientY - r.top) * map.height / r.height));
  };
  let tipTimer = null;
  overlay.addEventListener('mousemove', e => {
    const cell = cellAt(e);
    const r = overlay.getBoundingClientRect();
    tip.style.left = Math.min(e.clientX - r.left + 14, r.width - 40) + 'px';
    tip.style.top = Math.max(0, e.clientY - r.top - 30) + 'px';
    if (cell === S.hoverCell) return;
    S.hoverCell = cell;
    drawOverlay();
    clearTimeout(tipTimer);
    setHoverInfo(null);
    if (cell < 0) { tip.hidden = true; return; }
    const id = map.node[cell];
    // The tooltip shows the name; the status line below shows the full path and the details.
    const showTip = info => {
      if (S.hoverCell !== cell) return;
      tip.textContent = `${info.node.name} — ${fmtSize(nodeSize(info.node))}`;
      tip.hidden = false;
      setHoverInfo(info);
    };
    const showText = text => { if (S.hoverCell === cell) { tip.textContent = text; tip.hidden = false; } };
    if (id === FREE_NODE) return showText(t('map.free', { size: fmtSize(S.scan.fs_free) }));
    if (id === OTHER_NODE) return showText(t('map.other', { size: fmtSize(S.scan.other) }));
    const key = `${S.scan.id}:${id}:${S.physical}${S.links}`;
    if (names.has(key)) return showTip(names.get(key));
    tipTimer = setTimeout(async () => {
      try {
        const info = await api('node', { id });
        if (names.size > 5000) names.clear();
        names.set(key, info);
        showTip(info);
      } catch { /* hover only */ }
    }, 50);
  });
  overlay.addEventListener('mouseleave', () => { S.hoverCell = -1; tip.hidden = true; setHoverInfo(null); drawOverlay(); });
  overlay.addEventListener('click', e => { const c = cellAt(e); if (c >= 0) select(map.node[c], 'map'); });
  overlay.addEventListener('dblclick', () => { const t = zoomTarget(); if (t != null) zoomTo(t); });
  overlay.addEventListener('contextmenu', e => {
    e.preventDefault();
    const c = cellAt(e);
    if (c >= 0) showMenu(e.clientX, e.clientY, map.node[c], 'map');
  });
  document.addEventListener('pointerdown', e => { if (!e.target.closest('#ctx')) hideMenu(); });
  window.addEventListener('blur', hideMenu);
  window.addEventListener('resize', hideMenu);
  $('outline').addEventListener('scroll', hideMenu);

  let resizeTimer = null;
  new ResizeObserver(() => { clearTimeout(resizeTimer); resizeTimer = setTimeout(loadMap, 150); }).observe($('map'));

  // Splitter between outline and treemap.
  const out = $('outline');
  const saved = prefs.get('outlineWidth', null);
  if (saved) out.style.flexBasis = saved + 'px';
  $('split').addEventListener('pointerdown', e => {
    e.preventDefault();
    $('split').setPointerCapture(e.pointerId);
    const move = ev => {
      const w = Math.max(180, Math.min(ev.clientX - out.getBoundingClientRect().left, window.innerWidth - 300));
      out.style.flexBasis = w + 'px';
    };
    const up = () => {
      $('split').removeEventListener('pointermove', move);
      prefs.set('outlineWidth', parseInt(out.style.flexBasis, 10));
    };
    $('split').addEventListener('pointermove', move);
    $('split').addEventListener('pointerup', up, { once: true });
  });

  // Search.
  $('search').addEventListener('input', () => { clearTimeout(searchTimer); searchTimer = setTimeout(runSearch, 120); });
  $('search').addEventListener('focus', () => { if ($('search').value.trim()) runSearch(); });
  document.addEventListener('keydown', e => {
    if (e.key === 'Escape') { hideMenu(); $('search-results').hidden = true; $('search').blur(); }
    if (e.key === '/' && !/INPUT|TEXTAREA/.test(document.activeElement.tagName) && !$('doc').hidden) {
      e.preventDefault();
      $('search').focus();
    }
  });
  document.addEventListener('click', e => {
    if (!e.target.closest('.search')) $('search-results').hidden = true;
  });

  setInterval(updateStatusBar, 30000);

  $('login-form').addEventListener('submit', submitLogin);
  for (const b of document.querySelectorAll('.logout-btn')) b.addEventListener('click', logout);
  startSession();
}

/// Asks the server how to log in and whether this browser already has; only then the first status is read.
async function startSession() {
  try {
    const r = await api('session');
    LOGIN.mode = r.mode;
    LOGIN.host = r.dsm_host || '';
    LOGIN.group = r.group || '';
    LOGIN.user = r.mode === 'off' ? null : r.user;
    updateUserBox();
    if (r.logged_in) poll(true);
    else showLogin();
  } catch (e) {
    show('start');
    startError(e.message);
    pollTimer = setTimeout(startSession, 5000);
  }
}

init();
