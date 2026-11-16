// The settings window. Reads the current settings from the backend and
// writes each change at once; the backend then tells the dock.

(() => {
  'use strict';

  const TAURI = window.__TAURI__;
  // Opened in a plain browser there is no backend: keep values in memory.
  const mock = { settings: { theme: 'glass', taskbar_mode: 'hide', show_pinned: true, show_stats: true, show_claude: true, live_glass: true, reserve_space: true, tray_style: 'list' }, autostart: true, version: '0.4.1' };
  const invoke = TAURI ? TAURI.core.invoke : async (cmd, args = {}) => {
    if (cmd === 'set_setting') {
      if (args.key === 'autostart') mock.autostart = args.value;
      else mock.settings[args.key] = args.value;
    }
    return JSON.parse(JSON.stringify(mock));
  };

  // Must match UPDATE_URL in app.js.
  const UPDATE_URL = 'https://gist.githubusercontent.com/memireren/791716722a29bef321b0ef58b7c94351/raw/glassbar-latest.json';
  let version = '';

  function show(payload) {
    if (!payload || !payload.settings) return;
    version = payload.version || version;
    document.body.dataset.theme = payload.settings.theme;
    document.getElementById('version').textContent = version;
    const values = { ...payload.settings, autostart: !!payload.autostart };
    for (const el of document.querySelectorAll('.sw[data-key]')) {
      el.classList.toggle('on', !!values[el.dataset.key]);
    }
    for (const seg of document.querySelectorAll('.seg[data-key]')) {
      for (const b of seg.children) b.classList.toggle('sel', b.dataset.value === values[seg.dataset.key]);
    }
  }

  const set = async (key, value) => show(await invoke('set_setting', { key, value }));

  for (const el of document.querySelectorAll('.sw[data-key]')) {
    el.addEventListener('click', () => set(el.dataset.key, !el.classList.contains('on')));
  }
  for (const seg of document.querySelectorAll('.seg[data-key]')) {
    for (const b of seg.children) b.addEventListener('click', () => set(seg.dataset.key, b.dataset.value));
  }

  function isNewer(a, b) {
    const ok = (v) => /^\d+(\.\d+)*$/.test(v);
    if (!ok(a) || !ok(b)) return false;
    const x = a.split('.').map(Number);
    const y = b.split('.').map(Number);
    for (let i = 0; i < Math.max(x.length, y.length); i++) {
      if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0);
    }
    return false;
  }

  document.getElementById('check').addEventListener('click', async () => {
    const state = document.getElementById('update-state');
    state.textContent = 'Denetleniyor…';
    try {
      const res = await fetch(`${UPDATE_URL}?t=${Date.now()}`, { cache: 'no-store' });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const latest = String((await res.json()).version || '');
      const newer = isNewer(latest, version);
      state.textContent = newer ? `Yeni sürüm var: ${latest}` : 'Güncel.';
      document.getElementById('download').hidden = !newer;
    } catch (e) {
      state.textContent = 'Denetlenemedi. İnternet bağlantını kontrol et.';
    }
  });
  document.getElementById('download').addEventListener('click', () => invoke('open_releases'));
  document.getElementById('quit').addEventListener('click', () => invoke('quit'));
  document.addEventListener('contextmenu', (e) => e.preventDefault());

  // Another window (or the dock) may change a setting too.
  if (TAURI) TAURI.event.listen('settings', (e) => show(e.payload));
  invoke('get_settings').then(show);
})();
