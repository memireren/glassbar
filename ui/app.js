// GlassBar dock UI.
//
// Talks to the Rust side through Tauri commands (invoke) and events
// (listen). Opened in a normal browser there is no Tauri, so mock.js-style
// stand-ins below feed it fake apps: handy for working on the look.

(() => {
  'use strict';

  const TAURI = window.__TAURI__;
  const MOCK = !TAURI;
  const $ = (id) => document.getElementById(id);

  const dock = $('dock');
  const appsEl = $('apps');
  const tip = $('tip');
  const panel = $('panel');
  const root = document.documentElement;

  let invoke, listen;
  let settings = { theme: 'glass', taskbar_mode: 'hide', show_pinned: true, show_stats: true };
  let autostart = false;
  let apps = [];                 // latest list from the backend
  const cells = new Map();       // app id -> its <button> in the dock
  const iconCache = new Map();   // icon key -> Promise<data URL | null>

  // ------------------------------------------------------------ regions
  // The window is much bigger than the dock and fully transparent. Rust
  // clips it to the rectangles sent here, so only the dock, the tooltip
  // and the open menu are visible and clickable.

  let regionKey = '';
  function rectOf(el, pad, radius) {
    const r = el.getBoundingClientRect();
    return { x: r.left - pad, y: r.top - pad, w: r.width + pad * 2, h: r.height + pad * 2, r: radius + pad };
  }
  function syncRegions() {
    const rects = [rectOf(dock, 10, 18)];
    if (!tip.hidden) rects.push(rectOf(tip, 6, 10));
    if (!panel.hidden) rects.push(rectOf(panel, 10, 14));
    const key = rects.map((r) => [r.x, r.y, r.w, r.h].map(Math.round).join(',')).join('|');
    if (key === regionKey) return;
    regionKey = key;
    invoke('set_regions', { rects });
  }
  // Follow an animation frame by frame for a short while.
  function pulse(ms = 520) {
    const end = performance.now() + ms;
    const step = () => {
      syncRegions();
      if (performance.now() < end) requestAnimationFrame(step);
    };
    step();
  }

  // -------------------------------------------------------------- icons

  function getIcon(key) {
    if (!key) return Promise.resolve(null);
    if (!iconCache.has(key)) {
      iconCache.set(key, invoke('get_icon', { key }).catch(() => null));
    }
    return iconCache.get(key);
  }

  // A coloured tile with the app's initial, for apps without an icon.
  function letterStyle(app) {
    let h = 0;
    for (const c of app.id) h = (h * 31 + c.charCodeAt(0)) % 360;
    return `hsl(${h} 55% 46%)`;
  }

  // --------------------------------------------------------------- apps

  function tipText(app) {
    const n = app.windows.length;
    if (n === 0) return app.name;
    if (n === 1) return app.windows[0].title || app.name;
    return `${app.name} · ${n} pencere`;
  }

  function createCell(app) {
    const el = document.createElement('button');
    el.className = 'app';
    el.innerHTML = '<span class="letter"></span><img alt="" hidden><span class="inds"></span>';
    el.addEventListener('animationend', (e) => {
      if (e.animationName === 'app-in') el.classList.add('settled');
    });

    el.addEventListener('click', (e) => {
      const a = el._app;
      hideTip();
      if (e.shiftKey || a.windows.length === 0) return launchApp(a, el);
      if (a.windows.length === 1) {
        closePanel();
        return invoke('activate', { hwnd: a.windows[0].hwnd });
      }
      openAppPanel(a, el, false);
    });
    // Middle click opens another window of the app, as on the taskbar.
    el.addEventListener('auxclick', (e) => {
      if (e.button === 1) launchApp(el._app, el);
    });
    el.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      e.stopPropagation();
      hideTip();
      openAppPanel(el._app, el, true);
    });
    el.addEventListener('mouseenter', () => showTip(el, () => tipText(el._app)));
    el.addEventListener('mouseleave', hideTip);
    return el;
  }

  function updateCell(el, app) {
    const prev = el._app;
    el._app = app;

    if (!prev || prev.icon !== app.icon) {
      const img = el.querySelector('img');
      const letter = el.querySelector('.letter');
      letter.textContent = (app.name || '?').trim().charAt(0).toUpperCase();
      letter.style.background = letterStyle(app);
      getIcon(app.icon).then((src) => {
        if (el._app.icon !== app.icon || !src) return;
        // Swap the letter tile for the icon only once it has really loaded.
        img.onload = () => { img.hidden = false; letter.hidden = true; };
        img.src = src;
      });
    }

    const n = app.windows.length;
    el.classList.toggle('running', n > 0);
    el.classList.toggle('active', app.windows.some((w) => w.active));
    el.classList.toggle('all-min', n > 0 && app.windows.every((w) => w.minimized));
    if (n > 0) el.classList.remove('launching');

    const inds = el.querySelector('.inds');
    const want = Math.min(n, 3);
    while (inds.children.length < want) inds.appendChild(document.createElement('i'));
    while (inds.children.length > want) inds.lastChild.remove();
  }

  let firstRender = true;
  function render() {
    const visible = apps.filter((a) => a.windows.length > 0 || (a.pinned && settings.show_pinned));
    const seen = new Set();
    let prev = null;

    for (const app of visible) {
      let el = cells.get(app.id);
      if (!el) {
        el = createCell(app);
        cells.set(app.id, el);
      }
      updateCell(el, app);
      // Keep DOM order equal to list order, ignoring icons that are on
      // their way out.
      let ref = prev ? prev.nextSibling : appsEl.firstChild;
      while (ref && ref.classList.contains('leaving')) ref = ref.nextSibling;
      if (el !== ref) appsEl.insertBefore(el, ref);
      prev = el;
      seen.add(app.id);
    }

    for (const [id, el] of cells) {
      if (seen.has(id)) continue;
      cells.delete(id);
      el.classList.remove('settled');
      el.classList.add('leaving');
      const remove = () => el.remove();
      el.addEventListener('animationend', remove, { once: true });
      setTimeout(remove, 400);
    }

    dock.classList.toggle('no-apps', visible.length === 0);

    if (firstRender && visible.length) {
      firstRender = false;
      appsEl.classList.add('instant');
      requestAnimationFrame(() => requestAnimationFrame(() => {
        for (const el of cells.values()) el.classList.add('settled');
        appsEl.classList.remove('instant');
      }));
    }

    // If the open panel belongs to an app, keep it in step or close it.
    if (panelApp) {
      const cur = apps.find((a) => a.id === panelApp.id);
      if (!cur || (!panelActions && cur.windows.length < 2)) closePanel();
      else if (JSON.stringify(cur.windows.map((w) => [w.hwnd, w.title, w.active])) !== panelSig) {
        openAppPanel(cur, cells.get(cur.id), panelActions);
      }
    }
    pulse();
  }

  function launchApp(app, el) {
    closePanel();
    el.classList.add('launching');
    setTimeout(() => el.classList.remove('launching'), 2500);
    invoke('launch', { id: app.id });
  }

  // ------------------------------------------------------------ tooltip

  let tipTimer = 0;
  function showTip(target, textFn) {
    clearTimeout(tipTimer);
    if (!panel.hidden) return;
    const wasOpen = !tip.hidden;
    tipTimer = setTimeout(() => {
      const text = textFn();
      if (!text || !target.isConnected) return;
      tip.textContent = text;
      tip.hidden = false;
      if (wasOpen) tip.style.animation = 'none';
      else tip.style.animation = '';
      placeAbove(tip, target);
      syncRegions();
    }, wasOpen ? 60 : 420);
  }
  function hideTip() {
    clearTimeout(tipTimer);
    if (tip.hidden) return;
    tip.hidden = true;
    syncRegions();
  }

  // Centres `el` above `target`, kept inside the window.
  function placeAbove(el, target) {
    const t = target.getBoundingClientRect();
    const w = el.offsetWidth;
    const left = Math.max(8, Math.min(window.innerWidth - w - 8, t.left + t.width / 2 - w / 2));
    el.style.left = `${Math.round(left)}px`;
  }

  // -------------------------------------------------------------- panel

  let panelApp = null;       // app the panel is showing, if any
  let panelActions = false;  // opened by right-click (with actions)
  let panelSig = '';
  let closeTimer = 0;

  function h(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text != null) el.textContent = text;
    return el;
  }
  function item(label, onClick, cls) {
    const b = h('button', `mi ${cls || ''}`);
    b.appendChild(h('span', 'label', label));
    b.addEventListener('click', onClick);
    return b;
  }

  function openPanel(target, build) {
    hideTip();
    clearTimeout(closeTimer);
    const wasOpen = !panel.hidden;
    panel.textContent = '';
    build(panel);
    panel.hidden = false;
    panel.style.animation = wasOpen ? 'none' : '';
    placeAbove(panel, target);
    pulse(260);
  }
  function closePanel() {
    clearTimeout(closeTimer);
    panelApp = null;
    if (panel.hidden) return;
    panel.hidden = true;
    syncRegions();
  }

  // The dock never has keyboard focus and cannot see clicks elsewhere, so
  // a panel closes when the pointer has been away from it for a moment.
  function scheduleClose() {
    clearTimeout(closeTimer);
    if (!panel.hidden) closeTimer = setTimeout(closePanel, 650);
  }
  for (const el of [dock, panel]) {
    el.addEventListener('mouseenter', () => clearTimeout(closeTimer));
    el.addEventListener('mouseleave', scheduleClose);
  }

  // An app's windows; with `actions`, also "new window" and "close".
  function openAppPanel(app, el, actions) {
    if (!el) return closePanel();
    panelApp = app;
    panelActions = actions;
    panelSig = JSON.stringify(app.windows.map((w) => [w.hwnd, w.title, w.active]));
    openPanel(el, (p) => {
      p.appendChild(h('div', 'mh', app.name));
      for (const w of app.windows) {
        const row = h('button', `mi ${w.active ? 'current' : ''}`);
        row.appendChild(h('span', 'dot'));
        row.appendChild(h('span', 'label', w.title || app.name));
        const x = h('span', 'x', '×');
        x.title = 'Kapat';
        x.addEventListener('click', (e) => {
          e.stopPropagation();
          invoke('close_window', { hwnd: w.hwnd });
        });
        row.appendChild(x);
        row.addEventListener('click', () => {
          closePanel();
          invoke('activate', { hwnd: w.hwnd });
        });
        p.appendChild(row);
      }
      if (!actions) return;
      if (app.windows.length) p.appendChild(h('div', 'msep'));
      p.appendChild(item(app.windows.length ? 'Yeni pencere aç' : 'Aç', () => launchApp(app, el)));
      if (app.windows.length) {
        const label = app.windows.length > 1 ? `Tüm pencereleri kapat (${app.windows.length})` : 'Pencereyi kapat';
        p.appendChild(item(label, () => {
          closePanel();
          for (const w of app.windows) invoke('close_window', { hwnd: w.hwnd });
        }, 'danger'));
      }
    });
  }

  function seg(options, current, onPick) {
    const box = h('div', 'seg');
    for (const [value, label] of options) {
      const b = h('button', value === current ? 'sel' : '', label);
      b.addEventListener('click', () => onPick(value));
      box.appendChild(b);
    }
    return box;
  }
  function toggle(label, on, onChange) {
    const b = item(label, () => onChange(!on), on ? 'on' : '');
    b.appendChild(h('span', 'sw'));
    return b;
  }

  // Right-click on the dock itself: settings.
  let settingsAnchor = dock;
  function openSettings(anchor) {
    settingsAnchor = anchor || settingsAnchor;
    panelApp = null;
    const set = async (key, value) => {
      applySettings(await invoke('set_setting', { key, value }));
      openSettings();
    };
    openPanel(settingsAnchor, (p) => {
      p.appendChild(h('div', 'mh', 'Tema'));
      p.appendChild(seg([['glass', 'Cam'], ['frost', 'Buzlu'], ['midnight', 'Gece']],
        settings.theme, (v) => set('theme', v)));
      p.appendChild(h('div', 'mh', 'Windows görev çubuğu'));
      p.appendChild(seg([['hide', 'Tamamen gizli'], ['autohide', 'Kenarda çıksın']],
        settings.taskbar_mode, (v) => set('taskbar_mode', v)));
      p.appendChild(h('div', 'msep'));
      p.appendChild(toggle('Sabitlenmiş uygulamalar', settings.show_pinned, (v) => set('show_pinned', v)));
      p.appendChild(toggle('CPU / RAM göstergesi', settings.show_stats, (v) => set('show_stats', v)));
      p.appendChild(toggle('Windows ile başlat', autostart, (v) => set('autostart', v)));
      p.appendChild(h('div', 'msep'));
      p.appendChild(item('Görev Yöneticisi', () => { closePanel(); invoke('shell_action', { name: 'taskmgr' }); }));
      p.appendChild(item('Masaüstünü göster', () => { closePanel(); invoke('shell_action', { name: 'desktop' }); }));
      p.appendChild(item('GlassBar\'ı kapat', () => invoke('quit'), 'danger'));
    });
  }

  // A small marker so the menu opens where the pointer is.
  const anchor = h('div');
  anchor.style.cssText = 'position:fixed;width:0;height:0;bottom:0;pointer-events:none';
  document.body.appendChild(anchor);

  dock.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    anchor.style.left = `${e.clientX}px`;
    openSettings(anchor);
  });
  dock.addEventListener('click', (e) => {
    if (e.target === dock || e.target.classList.contains('sec') || e.target.classList.contains('sep')) closePanel();
  });
  document.addEventListener('contextmenu', (e) => e.preventDefault());
  // Ctrl + wheel would zoom the whole dock like a web page.
  window.addEventListener('wheel', (e) => { if (e.ctrlKey) e.preventDefault(); }, { passive: false });

  // ------------------------------------------------- buttons and widgets

  for (const btn of document.querySelectorAll('[data-action]')) {
    btn.addEventListener('click', () => {
      closePanel();
      hideTip();
      invoke('shell_action', { name: btn.dataset.action });
    });
    btn.addEventListener('mouseenter', () => showTip(btn, () => btn.dataset.tip));
    btn.addEventListener('mouseleave', hideTip);
  }

  const timeFmt = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
  const dateFmt = new Intl.DateTimeFormat(undefined, { weekday: 'short', day: 'numeric', month: 'short' });
  function tick() {
    const now = new Date();
    const t = timeFmt.format(now);
    const d = dateFmt.format(now);
    if ($('time').textContent !== t) $('time').textContent = t;
    if ($('date').textContent !== d) $('date').textContent = d;
  }

  function applySys(s) {
    const set = (bar, val, pct) => {
      $(bar).style.width = `${pct}%`;
      $(bar).classList.toggle('high', pct >= 85);
      $(val).textContent = `${pct}%`;
    };
    set('cpu-bar', 'cpu-v', s.cpu);
    set('mem-bar', 'mem-v', s.mem);

    const batt = $('batt');
    const was = batt.hidden;
    batt.hidden = !s.battery_present;
    if (s.battery_present) {
      $('batt-v').textContent = `${s.battery}%`;
      $('batt-fill').setAttribute('width', (17.8 * Math.max(4, s.battery) / 100).toFixed(1));
      batt.classList.toggle('charging', s.charging);
      batt.classList.toggle('low', !s.charging && s.battery <= 20);
    }
    if (was !== batt.hidden) pulse(120);
  }

  function applyWall(p) {
    if (!p) return;
    root.style.setProperty('--wall', p.image ? `url("${p.image}")` : 'none');
    if (p.color) root.style.setProperty('--wall-color', p.color);
  }

  function applySettings(payload) {
    if (!payload || !payload.settings) return;
    settings = payload.settings;
    autostart = !!payload.autostart;
    document.body.dataset.theme = settings.theme;
    $('stats').hidden = !settings.show_stats;
    render();
  }

  // --------------------------------------------------------------- boot

  async function boot() {
    if (MOCK) ({ invoke, listen } = mockBackend());
    else ({ invoke, listen } = { invoke: TAURI.core.invoke, listen: TAURI.event.listen });

    window.addEventListener('error', (e) => invoke('log_js', { msg: `${e.message} @ ${e.filename}:${e.lineno}` }));
    window.addEventListener('unhandledrejection', (e) => invoke('log_js', { msg: `rejection: ${e.reason}` }));

    tick();
    setInterval(tick, 1000);

    await listen('state', (e) => { apps = e.payload; render(); });
    await listen('sys', (e) => applySys(e.payload));
    await listen('wallpaper', (e) => applyWall(e.payload));
    await listen('geometry', () => { regionKey = ''; pulse(800); });

    // From here the backend hides the Windows taskbar and shows the dock.
    applySettings(await invoke('ready'));
    syncRegions();

    apps = await invoke('get_state');
    render();
    applyWall(await invoke('get_wallpaper'));

    new ResizeObserver(() => syncRegions()).observe(dock);
    setInterval(syncRegions, 1000); // safety net
  }

  // --------------------------------------------- browser-only stand-in

  function mockBackend() {
    document.body.classList.add('mock');
    const handlers = {};
    const emit = (name, payload) => (handlers[name] || []).forEach((fn) => fn({ payload }));

    // A fake desktop: paint some soft shapes, show them sharp behind the
    // page and blurred inside the glass, like the real wallpaper pipeline.
    const paintWall = () => {
      const c = document.createElement('canvas');
      c.width = 640;
      c.height = Math.max(8, Math.round(640 * window.innerHeight / window.innerWidth));
      const g = c.getContext('2d');
      const bg = g.createLinearGradient(0, 0, c.width, c.height);
      bg.addColorStop(0, '#0b3b44'); bg.addColorStop(0.5, '#0f6b72'); bg.addColorStop(1, '#0a2230');
      g.fillStyle = bg; g.fillRect(0, 0, c.width, c.height);
      const blob = (x, y, r, col) => {
        const rg = g.createRadialGradient(x, y, 0, x, y, r);
        rg.addColorStop(0, col); rg.addColorStop(1, 'transparent');
        g.fillStyle = rg; g.fillRect(0, 0, c.width, c.height);
      };
      blob(c.width * 0.25, c.height * 0.95, c.width * 0.3, 'rgba(120,230,220,.75)');
      blob(c.width * 0.62, c.height * 0.8, c.width * 0.28, 'rgba(210,220,235,.7)');
      blob(c.width * 0.9, c.height * 1.0, c.width * 0.22, 'rgba(20,40,90,.9)');
      g.strokeStyle = 'rgba(255,255,255,.55)'; g.lineWidth = 3;
      g.beginPath(); g.moveTo(0, c.height * 0.9); g.quadraticCurveTo(c.width * 0.5, c.height * 0.2, c.width, c.height * 0.75); g.stroke();
      document.body.style.backgroundImage = `url(${c.toDataURL()})`;
      const b = document.createElement('canvas');
      b.width = c.width; b.height = c.height;
      const bg2 = b.getContext('2d');
      bg2.filter = 'blur(7px) saturate(1.3)';
      bg2.drawImage(c, -8, -8, c.width + 16, c.height + 16);
      return b.toDataURL();
    };

    const iconFor = (label, col) => 'data:image/svg+xml,' + encodeURIComponent(
      `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="4" y="4" width="56" height="56" rx="14" fill="${col}"/><text x="32" y="43" font-size="30" font-family="Segoe UI,Arial" font-weight="700" text-anchor="middle" fill="#fff">${label}</text></svg>`);
    const icons = { explorer: iconFor('📁', '#e9b63c'), edge: iconFor('e', '#1b8fd6'), code: iconFor('{}', '#2b7fd9'), term: iconFor('>_', '#2a2f3a'), music: iconFor('♪', '#1fb86a'), mail: iconFor('@', '#d2553f') };

    let hw = 100;
    const win = (title, active = false, minimized = false) => ({ hwnd: hw++, title, active, minimized });
    let list = [
      { id: 'explorer', name: 'Dosya Gezgini', pinned: true, icon: 'explorer', windows: [win('İndirilenler')] },
      { id: 'edge', name: 'Microsoft Edge', pinned: true, icon: 'edge', windows: [win('GitHub - Microsoft Edge', true), win('Yeni sekme - Microsoft Edge')] },
      { id: 'mail', name: 'Posta', pinned: true, icon: 'mail', windows: [] },
      { id: 'code', name: 'Code', pinned: false, icon: 'code', windows: [win('dock.rs - glassbar - Visual Studio Code')] },
      { id: 'noicon', name: 'Notlar', pinned: false, icon: '', windows: [win('Notlar', false, true)] },
    ];
    const extra = [
      { id: 'term', name: 'Terminal', pinned: false, icon: 'term', windows: [win('PowerShell')] },
      { id: 'music', name: 'Müzik', pinned: false, icon: 'music', windows: [win('Şimdi çalıyor')] },
    ];
    window.__mock = {
      add: () => { if (extra.length) { list = [...list, extra.shift()]; emit('state', list); } },
      remove: () => { const i = list.findIndex((a) => !a.pinned); if (i >= 0) { extra.push(list[i]); list = list.filter((_, j) => j !== i); emit('state', list); } },
    };

    const state = { settings: { ...settings }, autostart: false };
    const invoke = async (cmd, args = {}) => {
      switch (cmd) {
        case 'ready': return { ...state, strip_h: 72, win_h: 440, version: 'mock' };
        case 'get_state': return list;
        case 'get_icon': return icons[args.key] || null;
        case 'get_wallpaper': return { image: paintWall(), color: '#1d2430' };
        case 'set_setting':
          if (args.key === 'autostart') state.autostart = args.value;
          else state.settings = { ...state.settings, [args.key]: args.value };
          return { ...state };
        case 'activate':
          list = list.map((a) => ({ ...a, windows: a.windows.map((w) => ({ ...w, active: w.hwnd === args.hwnd, minimized: w.hwnd === args.hwnd ? false : w.minimized })) }));
          emit('state', list);
          return null;
        default:
          console.log('[mock]', cmd, args);
          return null;
      }
    };
    setTimeout(() => emit('sys', { cpu: 23, mem: 61, battery_present: true, battery: 82, charging: false }), 300);
    return { invoke, listen: async (name, fn) => { (handlers[name] = handlers[name] || []).push(fn); } };
  }

  boot();
})();
