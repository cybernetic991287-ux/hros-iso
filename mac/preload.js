// Runs before Go 18's page. Two jobs:
// 1. First launch only: skip the setup wizard and start as "Zack" (password stays 927687).
// 2. Give the page window.hrosNative, which Go 18 already knows how to use
//    (links that open new windows and downloads come back into Go).
const { contextBridge, ipcRenderer } = require('electron');

try {
  if (!localStorage.getItem('go18.mac.seeded')) {
    localStorage.setItem('hros.setupDone', '1');
    localStorage.setItem('hros.os.setupDone', '1');
    if (!localStorage.getItem('xl10.displayName')) localStorage.setItem('xl10.displayName', 'Zack');
    localStorage.setItem('go18.mac.seeded', '1');
  }
} catch (e) {}

contextBridge.exposeInMainWorld('hrosNative', {
  isElectron: true,
  platform: 'mac',
  onOpenUrl: (cb) => ipcRenderer.on('go:open-url', (_e, url) => cb(url)),
  onDownload: (cb) => ipcRenderer.on('go:download', (_e, d) => cb(d)),
  onDownloadStatus: (cb) => ipcRenderer.on('go:download-status', (_e, s) => cb(s)),
});
