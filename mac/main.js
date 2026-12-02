// Go 18 for Mac: one window that runs Go 18's page, no Terminal and no browser bars.
const { app, BrowserWindow, Menu, session, desktopCapturer, net, Notification } = require('electron');
const path = require('path');
const fs = require('fs');

app.setName('Go 18');
const UPDATE_URL = 'https://github.com/cybernetic991287-ux/hros-iso/releases/latest/download/update.json';
const MAX_DL = 200 * 1024 * 1024;
const SELFTEST = process.env.GO18_SELFTEST === '1';

const bundled = path.join(__dirname, 'go18.html');
const cached = () => path.join(app.getPath('userData'), 'go18-latest.html');

function versionOf(file) {
  try {
    const m = fs.readFileSync(file, 'utf8').match(/HROS_VERSION="([0-9.]+)"/);
    return m ? m[1] : '0';
  } catch (e) { return '0'; }
}
function newer(a, b) { // is version a newer than b?
  const x = a.split('.').map(Number), y = b.split('.').map(Number);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0);
  }
  return false;
}
// Use a downloaded update if it's newer than the one inside the app.
function pagePath() {
  if (!SELFTEST && fs.existsSync(cached()) && newer(versionOf(cached()), versionOf(bundled))) return cached();
  return bundled;
}

// Quietly fetch a newer Go 18 for next time (about 2 MB, only when there is one).
async function checkForUpdate(current) {
  try {
    const r = await net.fetch(UPDATE_URL);
    if (!r.ok) return;
    const u = await r.json();
    if (!u.version || !u.url || !newer(u.version, current)) return;
    const p = await net.fetch(u.url);
    if (!p.ok) return;
    const html = await p.text();
    if (!/HROS_VERSION="/.test(html)) return;
    fs.writeFileSync(cached() + '.part', html);
    fs.renameSync(cached() + '.part', cached());
    if (Notification.isSupported()) new Notification({ title: 'Go ' + u.version + ' is ready', body: 'It starts the next time you open Go 18.' }).show();
  } catch (e) { /* offline: try again next launch */ }
}

let win;
function send(ch, v) { if (win && !win.isDestroyed()) win.webContents.send(ch, v); }

function createWindow() {
  win = new BrowserWindow({
    width: 1440, height: 900, minWidth: 900, minHeight: 600,
    title: 'Go 18', backgroundColor: '#0b1030', show: false,
    webPreferences: { preload: path.join(__dirname, 'preload.js'), contextIsolation: true, spellcheck: true },
  });
  win.on('page-title-updated', (e) => e.preventDefault());
  win.once('ready-to-show', () => win.show());

  const wc = win.webContents;
  // Links that want a new window open inside Go's own browser instead.
  wc.setWindowOpenHandler(({ url }) => {
    if (/^https?:/.test(url)) send('go:open-url', url);
    return { action: 'deny' };
  });
  // Never let the whole app navigate away from Go.
  wc.on('will-navigate', (e, url) => {
    if (!url.startsWith('file:')) { e.preventDefault(); if (/^https?:/.test(url)) send('go:open-url', url); }
  });

  const page = pagePath();
  win.loadFile(page);
  if (!SELFTEST) setTimeout(() => checkForUpdate(versionOf(page)), 8000);
  if (SELFTEST) selfTest(wc);
}

// Used by the Mac builder on GitHub: opens Go, checks it, then quits.
function selfTest(wc) {
  const errors = [];
  wc.on('console-message', (...a) => {
    const d = a[0] && a[0].level !== undefined ? a[0] : { level: a[1], message: a[2] };
    if (d.level === 3 || d.level === 'error') errors.push(String(d.message).slice(0, 200));
  });
  wc.on('preload-error', (_e, p, err) => errors.push('preload: ' + err));
  setTimeout(async () => {
    let r = {};
    try {
      r = await wc.executeJavaScript(`({
        version: window.HROS_VERSION,
        native: !!(window.hrosNative && window.hrosNative.isElectron),
        setupShown: !!document.getElementById('v9Setup'),
        lockName: (document.querySelector('#lgForm h2')||{}).textContent,
        lockLogo: !!document.querySelector('#login .av svg'),
        title: document.title
      })`);
    } catch (e) { errors.push('js: ' + e.message); }
    const ok = r.native && !r.setupShown && /Zack/.test(r.lockName || '') && r.version;
    console.log('GO18_SELFTEST ' + JSON.stringify({ ok: !!ok, ...r, errors }));
    app.exit(ok ? 0 : 1);
  }, 9000);
}

function setupSession() {
  const ses = session.defaultSession;
  // Let websites show inside Go's browser windows (same as the ISO's liveframe helper).
  ses.webRequest.onHeadersReceived((d, cb) => {
    if (d.resourceType !== 'subFrame') return cb({});
    const h = {};
    for (const [k, v] of Object.entries(d.responseHeaders || {})) {
      const lk = k.toLowerCase();
      if (lk === 'x-frame-options') continue;
      if (lk === 'content-security-policy') {
        h[k] = v.map((s) => s.split(';').filter((p) => !/^\s*frame-ancestors/i.test(p)).join(';'));
        continue;
      }
      h[k] = v;
    }
    cb({ responseHeaders: h });
  });
  // Downloads go into Go's Files app, not the Mac's Downloads folder.
  ses.on('will-download', (_e, item) => {
    const name = item.getFilename();
    if (item.getTotalBytes() > MAX_DL) { item.cancel(); send('go:download-status', { state: 'too-big', name }); return; }
    const tmp = path.join(app.getPath('temp'), 'go18-' + Date.now() + '-' + name);
    item.setSavePath(tmp);
    send('go:download-status', { state: 'started', name });
    item.once('done', (_ev, state) => {
      try {
        if (state === 'completed') {
          const data = fs.readFileSync(tmp);
          if (data.length > MAX_DL) send('go:download-status', { state: 'too-big', name });
          else send('go:download', { name, mime: item.getMimeType(), data });
        } else send('go:download-status', { state: 'failed', name });
      } catch (e) { send('go:download-status', { state: 'failed', name }); }
      fs.rm(tmp, { force: true }, () => {});
    });
  });
  // Snip and screen recording.
  ses.setDisplayMediaRequestHandler((_req, cb) => {
    desktopCapturer.getSources({ types: ['screen'] }).then((s) => cb(s[0] ? { video: s[0] } : {})).catch(() => cb({}));
  });
  ses.setPermissionRequestHandler((_wc, perm, cb) => {
    cb(['media', 'display-capture', 'notifications', 'clipboard-read', 'clipboard-sanitized-write', 'fullscreen', 'geolocation'].includes(perm));
  });
}

function setupMenu() {
  Menu.setApplicationMenu(Menu.buildFromTemplate([
    { role: 'appMenu' },
    { role: 'editMenu' },
    { label: 'View', submenu: [
      { role: 'reload', label: 'Restart Go 18' },
      { type: 'separator' },
      { role: 'resetZoom' }, { role: 'zoomIn' }, { role: 'zoomOut' },
      { type: 'separator' },
      { role: 'togglefullscreen' },
      { role: 'toggleDevTools' },
    ] },
    { role: 'windowMenu' },
  ]));
}

app.whenReady().then(() => {
  setupSession();
  setupMenu();
  createWindow();
  app.on('activate', () => { if (BrowserWindow.getAllWindows().length === 0) createWindow(); });
});
app.on('window-all-closed', () => app.quit());
