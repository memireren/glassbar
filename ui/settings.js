// The settings window. Reads the current settings from the backend and
// writes each change at once; the backend then tells the dock.
//
// Controls are plain HTML with a `data-key`: switches (.sw), choices
// (.seg), sliders (input[type=range]) and colour dots (.swatches). Keys
// starting with "ui_" are look-and-feel options with defaults in
// options.js; the rest are fields of the backend's Settings struct.

(() => {
  'use strict';

  const TAURI = window.__TAURI__;
  // Opened in a plain browser there is no backend: keep values in memory.
  const mock = { settings: { theme: 'glass', taskbar_mode: 'hide', show_pinned: true, show_stats: true, show_claude: true, live_glass: true, reserve_space: true, tray_view: 'list', ui: {} }, autostart: true, monitors: 2, version: '0.8.3' };
  const invoke = TAURI ? TAURI.core.invoke : async (cmd, args = {}) => {
    if (cmd === 'set_setting') {
      if (args.key === 'autostart') mock.autostart = args.value;
      else if (args.key === 'ui_reset') mock.settings.ui = {};
      else if (args.key.startsWith('ui_')) mock.settings.ui[args.key] = args.value;
      else mock.settings[args.key] = args.value;
    }
    return JSON.parse(JSON.stringify(mock));
  };

  // Must match UPDATE_URL in app.js.
  const UPDATE_URL = 'https://gist.githubusercontent.com/memireren/791716722a29bef321b0ef58b7c94351/raw/glassbar-latest.json';
  let version = '';
  let dragging = null; // slider being moved; not overwritten meanwhile

  const valueOf = (payload, key) => {
    if (key === 'autostart') return !!payload.autostart;
    if (key.startsWith('ui_')) return GlassOptions.get(payload.settings, key);
    return payload.settings[key];
  };

  function show(payload) {
    if (!payload || !payload.settings) return;
    version = payload.version || version;
    document.body.dataset.theme = payload.settings.theme;
    const accent = GlassOptions.get(payload.settings, 'ui_accent');
    if (accent) document.body.style.setProperty('--accent', accent);
    else document.body.style.removeProperty('--accent');
    document.getElementById('version').textContent = version;
    // The screen choice only makes sense with more than one screen.
    const screens = Number(payload.monitors) || 1;
    document.getElementById('monitor-row').hidden = screens < 2;
    document.getElementById('all-monitors-row').hidden = screens < 2;
    for (const b of document.getElementById('monitor-seg').children) b.hidden = Number(b.dataset.value) >= screens;

    for (const el of document.querySelectorAll('.sw[data-key], .wtile[data-key]')) {
      el.classList.toggle('on', !!valueOf(payload, el.dataset.key));
    }
    paintClockPreview(payload.settings);
    for (const group of document.querySelectorAll('.seg[data-key], .swatches[data-key]')) {
      const current = String(valueOf(payload, group.dataset.key));
      for (const b of group.children) b.classList.toggle('sel', b.dataset.value === current);
    }
    for (const el of document.querySelectorAll('input[type="range"][data-key]')) {
      if (el !== dragging) el.value = valueOf(payload, el.dataset.key);
    }
  }

  // The clock tile shows the time in the chosen format.
  let clockSettings = null;
  function paintClockPreview(settings) {
    clockSettings = settings || clockSettings;
    if (!clockSettings) return;
    const fmt = { hour: '2-digit', minute: '2-digit' };
    if (GlassOptions.get(clockSettings, 'ui_clock_seconds')) fmt.second = '2-digit';
    const mode = GlassOptions.get(clockSettings, 'ui_clock');
    if (mode === '24') fmt.hour12 = false;
    if (mode === '12') fmt.hour12 = true;
    const now = new Date();
    document.getElementById('prev-time').textContent = new Intl.DateTimeFormat(undefined, fmt).format(now);
    document.getElementById('prev-date').textContent = GlassOptions.get(clockSettings, 'ui_show_date')
      ? new Intl.DateTimeFormat(undefined, { weekday: 'short', day: 'numeric', month: 'short' }).format(now)
      : '';
  }
  setInterval(() => paintClockPreview(), 1000);

  const set = async (key, value) => show(await invoke('set_setting', { key, value }));

  // Colour dots
  const accents = document.getElementById('accents');
  for (const [color, name] of GlassOptions.ACCENTS) {
    const b = document.createElement('button');
    b.dataset.value = color;
    b.title = name;
    b.setAttribute('aria-label', name);
    if (color) b.style.backgroundColor = color;
    else b.className = 'theme';
    accents.appendChild(b);
  }

  // Switches, and the widget tiles (which work the same way).
  for (const el of document.querySelectorAll('.sw[data-key], .wtile[data-key]')) {
    el.addEventListener('click', () => set(el.dataset.key, !el.classList.contains('on')));
  }
  for (const group of document.querySelectorAll('.seg[data-key], .swatches[data-key]')) {
    const numeric = group.dataset.type === 'number';
    for (const b of group.children) {
      b.addEventListener('click', () => set(group.dataset.key, numeric ? Number(b.dataset.value) : b.dataset.value));
    }
  }
  // Sliders apply while being dragged, at most every 60 ms.
  for (const el of document.querySelectorAll('input[type="range"][data-key]')) {
    let timer = 0;
    const send = () => { timer = 0; set(el.dataset.key, Number(el.value)); };
    el.addEventListener('input', () => {
      dragging = el;
      if (!timer) timer = setTimeout(send, 60);
    });
    el.addEventListener('change', () => {
      clearTimeout(timer);
      dragging = null;
      send();
    });
    // "change" does not fire when the thumb ends where it started.
    for (const ev of ['pointerup', 'blur']) el.addEventListener(ev, () => { if (dragging === el) dragging = null; });
  }

  // Tabs
  const tabs = document.getElementById('tabs');
  for (const tab of tabs.children) {
    tab.addEventListener('click', () => {
      for (const t of tabs.children) t.classList.toggle('sel', t === tab);
      for (const page of document.querySelectorAll('.page')) page.hidden = page.dataset.page !== tab.dataset.page;
    });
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
  document.getElementById('reset').addEventListener('click', () => set('ui_reset', true));
  document.getElementById('quit').addEventListener('click', () => invoke('quit'));
  document.addEventListener('contextmenu', (e) => e.preventDefault());

  // Another window (or the dock) may change a setting too.
  if (TAURI) TAURI.event.listen('settings', (e) => show(e.payload));
  invoke('get_settings').then(show);
})();
