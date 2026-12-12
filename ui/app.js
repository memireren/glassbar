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
  let settings = {
    theme: 'glass', taskbar_mode: 'hide', show_pinned: true, show_stats: true,
    show_claude: true, live_glass: true, reserve_space: true, tray_view: 'list', ui: {},
  };
  let autostart = false;
  let apps = [];                 // latest list from the backend
  const cells = new Map();       // app id -> its <button> in the dock
  const iconCache = new Map();   // icon key -> Promise<data URL | null>
  let claude = null;             // latest Claude usage from the backend
  let version = '';              // this build's version
  let updateVersion = null;      // newer version found, if any
  let updateStatus = '';         // '', 'ok', 'new' or 'error' after a check

  // ------------------------------------------------------------ regions
  // The window is much bigger than the dock and fully transparent. Rust
  // clips it to the rectangles sent here, so only the dock, the tooltip
  // and the open menu are visible and clickable.

  // Must match DOCK_H and DOCK_GAP in src-tauri/src/dock.rs.
  const DOCK_H = 44;
  const DOCK_GAP = 4;
  const opt = (key) => GlassOptions.get(settings, key);
  // Size and corner radius follow the options; both in CSS px on screen.
  const dockScale = () => Math.min(1.5, Math.max(0.8, Number(opt('ui_dock_scale')) || 1));
  const dockRadius = () => Math.min(DOCK_H / 2, Math.max(0, Number(opt('ui_radius')))) * dockScale();
  let regionKey = '';
  let backdropKey = '';
  // `top` is the padding above the element when it differs from the rest.
  function rectOf(el, pad, radius, top = pad) {
    const r = el.getBoundingClientRect();
    return { x: r.left - pad, y: r.top - top, w: r.width + pad * 2, h: r.height + pad + top, r: radius + Math.min(pad, top) };
  }
  function syncRegions() {
    // The exact glass shapes, for the shader...
    const shapes = [rectOf(dock, 0, dockRadius())];
    if (!tip.hidden) shapes.push(rectOf(tip, 0, 10));
    if (!panel.hidden) shapes.push(rectOf(panel, 0, 14));
    Glass.setShapes(shapes);
    syncBackdropRect(shapes);

    // ...and the same shapes with room for their shadows, for the window.
    // Everything in these rectangles belongs to the dock's window and
    // takes the clicks there, also where only a faint shadow is drawn. So
    // the margins stay small wherever they lie over other programs'
    // windows: above the dock, and around the tooltip and the lists.
    const rects = [rectOf(dock, 10, dockRadius(), 2)];
    if (!tip.hidden) rects.push(rectOf(tip, 3, 10));
    if (!panel.hidden) rects.push(rectOf(panel, 4, 14));
    const key = rects.map((r) => [r.x, r.y, r.w, r.h].map(Math.round).join(',')).join('|');
    if (key === regionKey) return;
    regionKey = key;
    // If the call fails, forget the key so the next check sends it again.
    invoke('set_regions', { rects }).catch(() => { regionKey = ''; });
  }

  // Tells the backend which part of the window the live glass needs a
  // picture of: the shapes plus a margin (the bent rim samples a little
  // outside them). Snapped to a coarse grid so that it changes rarely
  // while the dock animates.
  // Live pictures are only worth capturing when the shader will draw
  // them: live glass on, a glass theme, and WebGL working.
  // A dock on another screen (see sync_extras in dock.rs): it has no app
  // icons, and no live glass: the screen capture follows the main dock.
  // (In the browser preview: open the page with ?secondary to see one.)
  const SECONDARY = !!window.__GLASSBAR_SECONDARY || (!window.__TAURI__ && location.search.includes('secondary'));
  // This dock window's name, as the backend knows it.
  const MY_LABEL = window.__GLASSBAR_LABEL || 'dock';
  let lastPressAt = -1e9; // when this page last saw a mouse button go down
  document.addEventListener('pointerdown', () => { lastPressAt = performance.now(); }, true);
  const liveWanted = () => !SECONDARY && !!settings.live_glass && settings.theme !== 'midnight' && Glass.ok;

  function syncBackdropRect(shapes) {
    if (SECONDARY) return; // the capture belongs to the main dock
    let rect = { x: 0, y: 0, w: 0, h: 0 }; // empty = "nothing wanted"
    if (liveWanted()) {
      const d = shapes[0]; // the dock
      let x0 = d.x, x1 = d.x + d.w;
      // Always leave room above the dock for a tooltip, so that showing
      // one does not move the rectangle (and trigger a new picture).
      let y0 = d.y - 56;
      // An open menu extends it; the tooltip never does.
      if (!panel.hidden) {
        const p = shapes[shapes.length - 1];
        x0 = Math.min(x0, p.x);
        x1 = Math.max(x1, p.x + p.w);
        y0 = Math.min(y0, p.y);
      }
      const margin = 40;
      x0 = Math.max(0, Math.floor((x0 - margin) / 64) * 64);
      x1 = Math.min(window.innerWidth, Math.ceil((x1 + margin) / 64) * 64);
      y0 = Math.max(0, Math.floor((y0 - margin) / 32) * 32);
      rect = { x: x0, y: y0, w: x1 - x0, h: window.innerHeight - y0 };
    }
    const key = `${rect.x},${rect.y},${rect.w},${rect.h}`;
    if (key === backdropKey) return;
    backdropKey = key;
    invoke('set_backdrop_rect', rect).catch(() => { backdropKey = ''; });
  }

  // Live pictures of the screen behind the dock. The backend announces
  // each new one; we fetch it and hand it to the shader.
  let liveSeq = 0;
  let liveBusy = false;
  let livePending = false;
  function toBuffer(v) {
    if (v instanceof ArrayBuffer) return v;
    if (ArrayBuffer.isView(v)) return v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength);
    if (Array.isArray(v)) return new Uint8Array(v).buffer;
    return null;
  }
  async function pullFrame() {
    if (!liveWanted()) return;
    if (liveBusy) {
      livePending = true;
      return;
    }
    liveBusy = true;
    try {
      do {
        livePending = false;
        const buf = toBuffer(await invoke('backdrop_frame', { after: liveSeq }));
        if (!buf || buf.byteLength <= 24) continue;
        const view = new DataView(buf);
        const w = view.getUint16(4, true);
        const h = view.getUint16(6, true);
        if (buf.byteLength < 24 + w * h * 4) continue;
        liveSeq = view.getUint32(0, true);
        const rect = [8, 12, 16, 20].map((at) => view.getFloat32(at, true));
        if (liveWanted()) Glass.setLive(w, h, new Uint8Array(buf, 24, w * h * 4), rect);
      } while (livePending);
    } catch (e) {
      invoke('log_js', { msg: `live glass frame failed: ${e}` });
    } finally {
      liveBusy = false;
    }
  }
  // Follow an animation frame by frame for a short while.
  // Calls while one is running only extend it: there is a single loop.
  let pulseEnd = 0;
  let pulsing = false;
  function pulse(ms = 520) {
    pulseEnd = Math.max(pulseEnd, performance.now() + ms);
    syncRegions();
    if (pulsing) return;
    pulsing = true;
    const step = () => {
      syncRegions(); // redraws the glass itself when a shape moved
      if (performance.now() < pulseEnd) requestAnimationFrame(step);
      else pulsing = false;
    };
    requestAnimationFrame(step);
  }

  // -------------------------------------------------------------- icons

  function getIcon(key) {
    if (!key) return Promise.resolve(null);
    if (!iconCache.has(key)) {
      // An icon the backend does not have yet is asked for again later.
      const asked = invoke('get_icon', { key }).catch(() => null);
      iconCache.set(key, asked);
      asked.then((src) => { if (!src && iconCache.get(key) === asked) iconCache.delete(key); });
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

  // What a click on an app does, wherever the app is shown: open it if
  // it is not running, switch to its window, or list its windows.
  function appClick(app, el, e) {
    hideTip();
    if (e.shiftKey || app.windows.length === 0) return launchApp(app, el);
    if (app.windows.length === 1) {
      closePanel();
      return invoke('activate', { hwnd: app.windows[0].hwnd });
    }
    openAppPanel(app, el, false);
  }

  function createCell(app) {
    const el = document.createElement('button');
    el.className = 'app';
    el.innerHTML = '<span class="letter"></span><img alt="" hidden><span class="badge" hidden></span><span class="inds"></span>';
    el.addEventListener('animationend', (e) => {
      if (e.animationName === 'app-in') el.classList.add('settled');
    });

    el.addEventListener('click', (e) => appClick(el._app, el, e));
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
    el.addEventListener('mouseleave', hideTipSoon);
    return el;
  }

  function loadIcon(el, app) {
    const img = el.querySelector('img');
    const letter = el.querySelector('.letter');
    getIcon(app.icon).then((src) => {
      if (el._app.icon !== app.icon || !src) return;
      // Swap the letter tile for the icon only once it has really loaded.
      img.onload = () => { img.hidden = false; letter.hidden = true; };
      img.src = src;
    });
  }
  // The backend has read more icons: ask again for the ones still missing.
  function loadMissingIcons() {
    for (const el of cells.values()) {
      if (el._app && el.querySelector('img').hidden) loadIcon(el, el._app);
    }
  }

  function updateCell(el, app) {
    const prev = el._app;
    el._app = app;

    if (!prev || prev.icon !== app.icon) {
      const letter = el.querySelector('.letter');
      letter.textContent = (app.name || '?').trim().charAt(0).toUpperCase();
      letter.style.background = letterStyle(app);
      loadIcon(el, app);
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

    // What the Windows taskbar would show on the app's button: the
    // program's own badge picture (Outlook's envelope, Teams' count), an
    // unread count from the window title, or a dot when a window flashes.
    const badge = el.querySelector('.badge');
    const note = opt('ui_show_badges') ? attentionOf(app) : null;
    el.classList.toggle('attention', !!(note && note.flash));
    badge.hidden = !note;
    if (note) {
      badge.className = `badge ${note.kind}`;
      badge.textContent = note.kind === 'num' ? (note.count > 99 ? '99+' : String(note.count)) : '';
      badge.style.backgroundImage = note.kind === 'pic' ? `url("${note.overlay}")` : '';
    }
  }

  // null when none of the app's windows wants attention.
  function attentionOf(app) {
    const ws = app.windows;
    const flash = ws.some((w) => w.flash);
    const withPic = ws.find((w) => w.overlay);
    const count = ws.reduce((sum, w) => sum + (w.count || 0), 0);
    if (withPic) return { kind: 'pic', overlay: withPic.overlay, flash };
    if (count > 0) return { kind: 'num', count, flash };
    if (flash || ws.some((w) => w.badge)) return { kind: 'dot', flash };
    return null;
  }

  // ------------------------------------------------ apps that do not fit
  // When there are more apps than the dock has room for, the last ones
  // move into a list behind a "…" button at the end of the row.

  // One app icon: 38px plus a 1px margin each side (style.css), scaled.
  const cellWidth = () => 40 * dockScale();
  let overflow = []; // apps currently behind the "…" button

  const moreBtn = document.createElement('button');
  moreBtn.className = 'app more settled';
  moreBtn.hidden = true;
  moreBtn.innerHTML = '<svg viewBox="0 0 20 20" width="20" height="20"><circle cx="4.4" cy="10" r="1.7"/><circle cx="10" cy="10" r="1.7"/><circle cx="15.6" cy="10" r="1.7"/></svg><span class="inds"></span>';
  moreBtn.addEventListener('click', () => (panelKind === 'overflow' ? closePanel() : openOverflowPanel()));
  moreBtn.addEventListener('mouseenter', () => showTip(moreBtn, () => `${overflow.length} uygulama daha`));
  moreBtn.addEventListener('mouseleave', hideTipSoon);

  // How many app icons fit next to everything else in the dock.
  function appCapacity() {
    const others = dock.getBoundingClientRect().width - appsEl.getBoundingClientRect().width;
    return Math.max(0, Math.floor((window.innerWidth - 16 - others) / cellWidth()));
  }

  // What the overflow list shows; it is rebuilt only when this changes.
  const overflowSig = () => JSON.stringify(overflow.map((a) => [a.id, tipText(a), a.windows.some((w) => w.active)]));
  let shownOverflowSig = '';
  function openOverflowPanel() {
    panelApp = null;
    panelKind = 'overflow';
    shownOverflowSig = overflowSig();
    openPanel(moreBtn, (p) => {
      p.appendChild(h('div', 'mh', 'Diğer uygulamalar'));
      for (const app of overflow) {
        const row = h('button', `mi ${app.windows.some((w) => w.active) ? 'current' : ''}`);
        const ico = h('span', 'ico');
        const letter = h('span', 'letter', (app.name || '?').trim().charAt(0).toUpperCase());
        letter.style.background = letterStyle(app);
        const img = document.createElement('img');
        img.alt = '';
        img.hidden = true;
        ico.append(letter, img);
        getIcon(app.icon).then((src) => {
          if (!src) return;
          img.onload = () => { img.hidden = false; letter.hidden = true; };
          img.src = src;
        });
        row.append(ico, h('span', 'label', tipText(app)));
        if (app.windows.length === 1) row.appendChild(h('span', 'dot'));
        row.addEventListener('click', (e) => appClick(app, moreBtn, e));
        row.addEventListener('contextmenu', (e) => {
          e.preventDefault();
          e.stopPropagation();
          openAppPanel(app, moreBtn, true);
        });
        p.appendChild(row);
      }
    });
  }

  let firstRender = true;
  let view = []; // the app list as shown: grouped or one entry per window
  function render() {
    // With grouping off, an app with several windows gets one icon per
    // window. Each keeps the app's real id for "open a new window".
    view = opt('ui_group_windows')
      ? apps
      : apps.flatMap((a) => (a.windows.length <= 1
        ? [a]
        : a.windows.map((w) => ({ ...a, id: `${a.id}#${w.hwnd}`, launchId: a.id, windows: [w] }))));
    const visible = view.filter((a) => a.windows.length > 0 || (a.pinned && settings.show_pinned));
    const seen = new Set();
    let prev = null;

    // When the icons do not fit, widgets give up their place before any
    // icon goes behind the "…" button: first Claude, then CPU / RAM.
    const yielding = [$('claude'), $('stats')];
    for (const el of yielding) el.classList.remove('squeezed');
    let capacity = appCapacity();
    for (const el of yielding) {
      if (visible.length <= capacity) break;
      if (el.hidden || el.classList.contains('off')) continue;
      el.classList.add('squeezed');
      capacity = appCapacity();
    }

    // The "…" button needs a slot of its own, so one icon fewer fits.
    const fits = visible.length <= capacity;
    const shown = fits ? visible : visible.slice(0, Math.max(0, capacity - 1));
    overflow = fits ? [] : visible.slice(shown.length);

    for (const app of shown) {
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

    moreBtn.hidden = overflow.length === 0;
    if (overflow.length) {
      if (appsEl.lastElementChild !== moreBtn) appsEl.appendChild(moreBtn);
      moreBtn.classList.toggle('active', overflow.some((a) => a.windows.some((w) => w.active)));
      moreBtn.classList.toggle('attention', opt('ui_show_badges') && overflow.some((a) => { const n = attentionOf(a); return n && n.flash; }));
      // One marker if anything behind the button is running.
      const inds = moreBtn.querySelector('.inds');
      const want = overflow.some((a) => a.windows.length) ? 1 : 0;
      while (inds.children.length < want) inds.appendChild(document.createElement('i'));
      while (inds.children.length > want) inds.lastChild.remove();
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
      const cur = view.find((a) => a.id === panelApp.id);
      const present = cur && (shown.includes(cur) || overflow.includes(cur));
      if (!present || (!panelActions && cur.windows.length < 2)) closePanel();
      else if (JSON.stringify(cur.windows.map((w) => [w.hwnd, w.title, w.active])) !== panelSig) {
        openAppPanel(cur, cells.get(cur.id) || moreBtn, panelActions, true);
      }
    }
    if (panelKind === 'overflow') {
      if (!overflow.length) closePanel();
      else if (overflowSig() !== shownOverflowSig) openOverflowPanel();
    }
    // Most updates only change a title or which window has focus. The
    // dock's shape then stays put and one check is enough; following the
    // animation frame by frame is kept for when icons come or go.
    const key = `${shown.map((a) => a.id).join('|')}#${overflow.length ? 1 : 0}`;
    if (key !== layoutKey) {
      layoutKey = key;
      pulse();
    } else {
      syncRegions();
    }
  }
  let layoutKey = '';

  // The room for app icons changes when the screen or a widget changes
  // size; lay the row out again then (at most once per frame).
  let renderQueued = false;
  function queueRender() {
    if (renderQueued) return;
    renderQueued = true;
    requestAnimationFrame(() => {
      renderQueued = false;
      render();
    });
  }

  function launchApp(app, el) {
    closePanel();
    el.classList.add('launching');
    setTimeout(() => el.classList.remove('launching'), 2500);
    invoke('launch', { id: app.launchId || app.id });
  }

  // ------------------------------------------------------------ tooltip

  let tipTimer = 0;
  let tipHideTimer = 0;
  let tipTarget = null;
  function showTip(target, textFn) {
    clearTimeout(tipTimer);
    clearTimeout(tipHideTimer);
    if (!panel.hidden) return;
    // Moving from one icon to the next: swap the text quickly and without
    // the entrance animation.
    const wasOpen = !tip.hidden;
    tipTimer = setTimeout(() => {
      const text = textFn();
      if (!text || !target.isConnected) return hideTip();
      tipTarget = target;
      tip.textContent = text;
      tip.hidden = false;
      tip.style.animation = wasOpen ? 'none' : '';
      placeAbove(tip, target);
      pulse(180); // follow the tooltip while it slides in
    }, wasOpen ? 60 : 420);
  }
  function hideTip() {
    clearTimeout(tipTimer);
    clearTimeout(tipHideTimer);
    tipTarget = null;
    if (tip.hidden) return;
    tip.hidden = true;
    syncRegions();
  }
  // On pointer-leave: wait a moment, in case the pointer is only moving
  // to the neighbouring icon (showTip cancels this).
  function hideTipSoon() {
    clearTimeout(tipTimer);
    clearTimeout(tipHideTimer);
    tipHideTimer = setTimeout(hideTip, 90);
  }
  // A tooltip must not outlive the thing it describes (an app that just
  // closed gets no pointer-leave).
  function checkTip() {
    if (tipTarget && (!tipTarget.isConnected || tipTarget.offsetParent === null)) hideTip();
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
  let panelKind = null;      // 'app', 'settings' or 'claude'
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

  // A list that is rebuilt while a mouse button is down on it loses the
  // click: the pressed row is gone when the button comes up. Titles of
  // open windows change all the time (a document being edited, a
  // download counting up), so a rebuild waits until the button is up.
  let panelPressed = false;
  let panelDeferred = null;
  panel.addEventListener('pointerdown', () => { panelPressed = true; });
  for (const ev of ['pointerup', 'pointercancel']) {
    document.addEventListener(ev, () => {
      if (!panelPressed) return;
      panelPressed = false;
      const again = panelDeferred;
      panelDeferred = null;
      // After the click that this button-up produces.
      if (again) setTimeout(() => { if (!panel.hidden && !panelPressed) again(); }, 0);
    }, true);
  }

  function openPanel(target, build) {
    hideTip();
    const wasOpen = !panel.hidden;
    if (wasOpen && panelPressed) {
      panelDeferred = () => openPanel(target, build);
      return;
    }
    const scroll = wasOpen ? panel.scrollTop : 0;
    panel.textContent = '';
    panel.className = 'glass pop';
    build(panel);
    panel.hidden = false;
    panel.style.animation = wasOpen ? 'none' : '';
    panel.scrollTop = scroll;
    // Ask to be told about clicks elsewhere, for as long as this is open.
    if (!wasOpen) invoke('watch_outside', { on: true });
    placeAbove(panel, target);
    pulse(260);
    // The close timer belongs to the pointer, not to this function: a
    // panel that is merely refreshed while the pointer is away must still
    // close, and one that opens after the pointer left must close too.
    if (pointerInside) {
      clearTimeout(closeTimer);
      closeTimer = 0;
    } else if (!closeTimer) {
      scheduleClose();
    }
  }
  function closePanel() {
    clearTimeout(closeTimer);
    closeTimer = 0;
    panelApp = null;
    panelKind = null;
    panelDeferred = null;
    if (panel.hidden) return;
    panel.hidden = true;
    invoke('watch_outside', { on: false });
    syncRegions();
  }

  // The dock never has keyboard focus and cannot see clicks elsewhere, so
  // a panel closes when the pointer has been away from it for a moment.
  let pointerInside = false; // over the dock or an open panel
  function scheduleClose() {
    clearTimeout(closeTimer);
    // The hidden-icons list stays until a click somewhere else (the
    // backend reports those, see `outside_click`): its icons open menus
    // and windows of other programs, and it should not vanish meanwhile.
    closeTimer = panel.hidden || panelKind === 'tray' ? 0 : setTimeout(closePanel, 650);
  }
  for (const el of [dock, panel]) {
    el.addEventListener('mouseenter', () => {
      pointerInside = true;
      clearTimeout(closeTimer);
      closeTimer = 0;
    });
    el.addEventListener('mouseleave', () => {
      pointerInside = false;
      scheduleClose();
    });
  }

  // An app's windows; with `actions`, also "new window" and "close".
  // Each app's own menu entries (see `get_jump` in dock.rs), as last
  // read. They are asked for again whenever the menu opens: a list of
  // recent tabs or files changes all the time.
  const jumpCache = new Map();
  const jumpKey = (app) => app.launchId || app.id;
  function loadJump(app, el) {
    const key = jumpKey(app);
    const hwnd = app.windows.length ? app.windows[0].hwnd : null;
    invoke('get_jump', { id: key, hwnd }).then((list) => {
      const fresh = Array.isArray(list) ? list : [];
      const changed = JSON.stringify(fresh) !== JSON.stringify(jumpCache.get(key) || []);
      jumpCache.set(key, fresh);
      // Still this app's menu? Then show what arrived.
      const cur = panelApp && view.find((a) => a.id === panelApp.id);
      if (changed && cur && jumpKey(cur) === key && panelKind === 'app' && panelActions && !panel.hidden) {
        openAppPanel(cur, cells.get(cur.id) || el, true, true);
      }
    }).catch(() => {});
  }

  function openAppPanel(app, el, actions, loaded) {
    if (!el) return closePanel();
    if (actions && !loaded) loadJump(app, el);
    panelApp = app;
    panelKind = 'app';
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
      // The app's own entries, as on the Windows taskbar: its tasks
      // first ("New incognito window"), then its lists under their names.
      const jump = jumpCache.get(jumpKey(app)) || [];
      let group = null;
      jump.forEach((entry, index) => {
        if (entry.group !== group) {
          group = entry.group;
          if (index > 0 || app.windows.length) p.appendChild(h('div', 'msep'));
          if (group) p.appendChild(h('div', 'mh sub', group));
        }
        p.appendChild(item(entry.title, () => {
          closePanel();
          invoke('jump_open', { id: jumpKey(app), index });
        }));
      });
      if (app.windows.length || jump.length) p.appendChild(h('div', 'msep'));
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

  // Right-click on the dock itself: a short menu, like the one on the
  // Windows taskbar. The settings live in their own window.
  let menuAnchor = dock;
  function openDockMenu(anchor) {
    menuAnchor = anchor || menuAnchor;
    panelApp = null;
    panelKind = 'menu';
    openPanel(menuAnchor, (p) => {
      p.classList.add('narrow');
      if (updateVersion) {
        const up = item(`Yeni sürüm: ${updateVersion}`, openReleases, 'accent');
        up.appendChild(h('span', 'hint', 'indir'));
        p.appendChild(up);
      }
      p.appendChild(item('Görev Yöneticisi', () => { closePanel(); invoke('shell_action', { name: 'taskmgr' }); }));
      p.appendChild(item('Masaüstünü göster', () => { closePanel(); invoke('shell_action', { name: 'desktop' }); }));
      p.appendChild(h('div', 'msep'));
      p.appendChild(item('GlassBar ayarları', () => { closePanel(); invoke('open_settings'); }));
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
    openDockMenu(anchor);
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
    btn.addEventListener('mouseleave', hideTipSoon);
  }

  let timeFmt = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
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

    if ('volume' in s) applyVolume(s.volume, s.muted);
    if ('net' in s) {
      const net = $('btn-net');
      net.querySelector('.net-wifi').toggleAttribute('hidden', s.net !== 'wifi');
      net.querySelector('.net-eth').toggleAttribute('hidden', s.net !== 'ethernet');
      net.querySelector('.net-none').toggleAttribute('hidden', s.net === 'wifi' || s.net === 'ethernet');
      // Wi-Fi arcs light up with the signal: 5 bars = all three.
      net.querySelector('.w1').classList.toggle('dim', s.net_bars < 1);
      net.querySelector('.w2').classList.toggle('dim', s.net_bars < 3);
      net.querySelector('.w3').classList.toggle('dim', s.net_bars < 4);
      net.dataset.tip = { wifi: 'Wi-Fi bağlı', ethernet: 'Kablolu ağ bağlı' }[s.net] || 'İnternet bağlantısı yok';
    }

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

  // The volume icon: waves fade as the level drops, a cross when muted.
  let volumeLevel = -1;
  function applyVolume(level, muted) {
    volumeLevel = level;
    const btn = $('btn-volume');
    btn.classList.toggle('none', level < 0);
    btn.classList.toggle('muted', !!muted && level >= 0);
    btn.classList.toggle('zero', level === 0);
    btn.classList.toggle('low', level > 0 && level < 50);
    btn.dataset.tip = level < 0 ? 'Ses aygıtı yok' : muted ? 'Ses kapalı' : `Ses: ${level}%`;
  }
  {
    const btn = $('btn-volume');
    // Wheel over the icon changes the volume, right click mutes.
    let pending = 0;
    let busy = false;
    const flush = async () => {
      if (busy || !pending) return;
      busy = true;
      const delta = pending;
      pending = 0;
      try {
        const res = await invoke('volume_step', { delta });
        if (res) {
          applyVolume(res[0], res[1]);
          // Only if the tooltip is still this button's.
          if (!tip.hidden && btn.matches(':hover')) {
            tip.textContent = btn.dataset.tip;
            placeAbove(tip, btn);
            syncRegions();
          }
        }
      } finally {
        busy = false;
        flush();
      }
    };
    btn.addEventListener('wheel', (e) => {
      e.preventDefault();
      pending += e.deltaY < 0 ? 2 : -2;
      flush();
    }, { passive: false });
    btn.addEventListener('contextmenu', async (e) => {
      e.preventDefault();
      e.stopPropagation();
      const res = await invoke('volume_mute');
      if (res) applyVolume(res[0], res[1]);
    });
  }

  function applyWall(p) {
    if (!p) return;
    root.style.setProperty('--wall', p.image ? `url("${p.image}")` : 'none');
    if (p.color) root.style.setProperty('--wall-color', p.color);
    Glass.setWallpaper(p.image, p.color);
  }

  function applySettings(payload) {
    if (!payload || !payload.settings) return;
    settings = payload.settings;
    autostart = !!payload.autostart;
    if (payload.version) version = payload.version;
    document.body.dataset.theme = settings.theme;
    Glass.setTheme(settings.theme);
    applyOptions();
    // The backend restarts its frame numbering whenever capture restarts
    // (live glass toggled, quality changed): never skip its first frame.
    liveSeq = 0;
    if (!liveWanted()) Glass.clearLive(); // back to the wallpaper picture
    syncRegions(); // also tells the backend whether a live picture is wanted
    $('stats').hidden = !settings.show_stats;
    renderClaude();
    render();
  }

  // Look-and-feel options from the settings window (see options.js).
  function applyOptions() {
    const scale = dockScale();
    root.style.setProperty('--dock-zoom', String(scale));
    root.style.setProperty('--strip', `${DOCK_GAP + DOCK_H * scale}px`);
    root.style.setProperty('--radius', `${Math.min(DOCK_H / 2, Math.max(0, Number(opt('ui_radius'))))}px`);
    root.style.setProperty('--align', { left: 'flex-start', right: 'flex-end' }[opt('ui_align')] || 'center');
    root.style.setProperty('--tint-k', String(Math.min(2, Math.max(0, Number(opt('ui_tint')) / 100))));
    // An empty accent means "whatever the theme uses".
    const accent = /^#[0-9a-f]{6}$/i.test(opt('ui_accent')) ? opt('ui_accent') : '';
    if (accent) document.body.style.setProperty('--accent', accent);
    else document.body.style.removeProperty('--accent');
    Glass.setBlurScale(Math.min(3, Math.max(0, Number(opt('ui_blur')) / 100)));

    const visible = {
      'btn-search': 'ui_show_search', 'btn-taskview': 'ui_show_taskview', batt: 'ui_show_battery',
      tray: 'ui_show_tray', 'btn-quick': 'ui_show_quick', 'btn-volume': 'ui_show_volume', 'btn-net': 'ui_show_network', 'btn-bell': 'ui_show_bell', clock: 'ui_show_clock',
    };
    for (const [id, key] of Object.entries(visible)) $(id).classList.toggle('off', !opt(key));
    $('date').classList.toggle('off', !opt('ui_show_date'));

    const clock = { hour: '2-digit', minute: '2-digit' };
    if (opt('ui_clock_seconds')) clock.second = '2-digit';
    if (opt('ui_clock') === '24') clock.hour12 = false;
    if (opt('ui_clock') === '12') clock.hour12 = true;
    timeFmt = new Intl.DateTimeFormat(undefined, clock);
    tick();

    // Only options that move or reshape the dock need a new layout.
    const shape = JSON.stringify([scale, opt('ui_radius'), opt('ui_align'), ...Object.values(visible).map(opt),
      opt('ui_show_date'), opt('ui_clock_seconds'), opt('ui_clock'), opt('ui_group_windows')]);
    if (shape !== optionsShape) {
      optionsShape = shape;
      regionKey = '';
      layoutKey = '';
      queueRender();
      pulse(300);
    }
  }
  let optionsShape = '';

  // ------------------------------------------------------ Claude usage
  // Token counts come from Claude Code's own transcripts on this PC. The
  // backend never touches the Claude sign-in, so there are no plan
  // percentages here: only what was actually used on this machine.

  function fmtTokens(n) {
    if (n < 1000) return String(n);
    if (n < 1e6) return `${(n / 1e3).toFixed(n < 1e4 ? 1 : 0)}K`;
    if (n < 1e9) return `${(n / 1e6).toFixed(n < 1e7 ? 1 : 0)}M`;
    return `${(n / 1e9).toFixed(1)}B`;
  }
  function fmtDuration(secs) {
    const mins = Math.max(1, Math.round(secs / 60));
    const hrs = Math.floor(mins / 60);
    return hrs ? `${hrs} sa ${mins % 60} dk` : `${mins} dk`;
  }
  // "claude-opus-5-5-20261101" -> "Opus 5.5"
  function modelName(id) {
    const parts = String(id).replace(/^claude-/, '').replace(/-\d{8}$/, '').split('-');
    const words = parts.filter((p) => /[a-z]/i.test(p));
    const nums = parts.filter((p) => /^\d+$/.test(p));
    const name = words.map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(' ');
    return [name, nums.join('.')].filter(Boolean).join(' ') || id;
  }
  const clockFmt = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
  const dayFmt = new Intl.DateTimeFormat(undefined, { weekday: 'short', hour: '2-digit', minute: '2-digit' });
  function fmtWhen(unixSecs) {
    const d = new Date(unixSecs * 1000);
    return (d - Date.now() < 20 * 3600 * 1000 ? clockFmt : dayFmt).format(d);
  }

  // Seconds left in the running session / until a hit limit lifts, or 0.
  const sessionLeft = () => (claude ? Math.max(0, claude.session_ends_at - Date.now() / 1000) : 0);
  const limitLeft = () => (claude ? Math.max(0, claude.limit_resets_at - Date.now() / 1000) : 0);

  function renderClaude() {
    const el = $('claude');
    const show = !!(settings.show_claude && claude && claude.available);
    if (el.hidden === show) {
      el.hidden = !show;
      pulse(200);
    }
    if (!show) {
      if (panelKind === 'claude') closePanel();
      return;
    }
    const limited = limitLeft() > 0;
    el.classList.toggle('limited', limited);
    $('cl-session').textContent = limited ? 'limit' : sessionLeft() > 0 ? fmtTokens(claude.session_tokens) : '–';
    $('cl-week').textContent = fmtTokens(claude.week_tokens);
    if (panelKind === 'claude') openClaudePanel();
  }

  function claudeTip() {
    if (limitLeft() > 0) return `Claude limiti doldu · ${fmtWhen(claude.limit_resets_at)} açılır`;
    if (sessionLeft() > 0) return `Claude oturumu ${fmtDuration(sessionLeft())} sonra yenilenir`;
    return 'Claude kullanımı';
  }

  function openClaudePanel() {
    if (!claude) return;
    panelApp = null;
    panelKind = 'claude';
    const kv = (label, value, cls) => {
      const row = h('div', `kv ${cls || ''}`);
      row.appendChild(h('span', null, label));
      row.appendChild(h('span', 'val', value));
      return row;
    };
    openPanel($('claude'), (p) => {
      p.appendChild(h('div', 'mh', 'Claude kullanımı'));
      if (limitLeft() > 0) {
        const kind = { five_hour: '5 saatlik limit doldu', seven_day: 'Haftalık limit doldu' }[claude.limit_type] || 'Limit doldu';
        p.appendChild(kv(kind, `${fmtWhen(claude.limit_resets_at)} açılır`, 'warn'));
      }
      p.appendChild(kv('Oturum (5 saat)', sessionLeft() > 0
        ? `${fmtTokens(claude.session_tokens)} · ${fmtDuration(sessionLeft())} kaldı`
        : 'açık oturum yok'));
      p.appendChild(kv('Bugün', fmtTokens(claude.today_tokens)));
      p.appendChild(kv('Son 7 gün', fmtTokens(claude.week_tokens)));
      if (claude.models.length) {
        p.appendChild(h('div', 'msep'));
        p.appendChild(h('div', 'mh', 'Modeller (7 gün)'));
        for (const m of claude.models.slice(0, 4)) p.appendChild(kv(modelName(m.model), fmtTokens(m.tokens)));
      }
      p.appendChild(h('div', 'msep'));
      p.appendChild(kv('Çıktı / girdi', `${fmtTokens(claude.week_output)} / ${fmtTokens(claude.week_input)}`));
      p.appendChild(kv('Önbellek yazma / okuma', `${fmtTokens(claude.week_cache_write)} / ${fmtTokens(claude.week_cache_read)}`));
      p.appendChild(h('div', 'note', 'Yalnızca bu bilgisayardaki Claude Code oturumları sayılır. Üstteki toplamlara önbellek okumaları dahil değildir.'));
    });
  }

  $('claude').addEventListener('click', () => (panelKind === 'claude' ? closePanel() : openClaudePanel()));
  $('claude').addEventListener('mouseenter', () => showTip($('claude'), claudeTip));
  $('claude').addEventListener('mouseleave', hideTipSoon);

  // ---------------------------------------------- hidden icons (tray)
  // The dock's version of "show hidden icons". The backend receives the
  // real tray icons (tray_host.rs), so a click here is passed on to the
  // program exactly as Windows would: left click does whatever the
  // program does for it, right click opens the program's own menu.

  async function openTrayPanel() {
    panelApp = null;
    panelKind = 'tray';
    let list = [];
    try {
      list = (await invoke('get_tray')) || [];
    } catch (e) {
      invoke('log_js', { msg: `tray list failed: ${e}` });
    }
    if (panelKind !== 'tray') return; // closed or replaced while loading
    const grid = settings.tray_view === 'grid' && list.length > 0;
    openPanel($('tray'), (p) => {
      const title = 'Gizli simgeler';
      const head = h('div', 'mh', title);
      p.appendChild(head);
      if (!list.length) p.appendChild(h('div', 'note', 'Şu an simge alanında bir uygulama yok.'));
      // Icons only, like the Windows tray: the name of the icon under the
      // pointer is shown in the heading instead of next to each icon.
      const box = grid ? h('div', 'tray-grid') : p;
      if (grid) {
        p.classList.add('narrow');
        p.appendChild(box);
      }
      for (const app of list) {
        const row = h('button', grid ? 'cell' : 'mi');
        if (grid) {
          row.addEventListener('mouseenter', () => { head.textContent = app.name; });
          row.addEventListener('mouseleave', () => { head.textContent = title; });
        }
        const ico = h('span', 'ico');
        const letter = h('span', 'letter', (app.name || '?').trim().charAt(0).toUpperCase());
        letter.style.background = letterStyle(app);
        const img = document.createElement('img');
        img.alt = '';
        img.hidden = true;
        ico.append(letter, img);
        if (app.icon) {
          img.onload = () => { img.hidden = false; letter.hidden = true; };
          img.src = app.icon;
        }
        row.append(ico);
        if (!grid) row.append(h('span', 'label', app.name));

        // `live` entries are real tray icons. The others come from a
        // fallback list and can only be started again.
        const send = (kind) => {
          if (app.live) invoke('tray_click', { id: app.id, kind });
          else if (kind !== 'right') invoke('launch_tray', { id: app.id });
        };
        // The second click of a double click is the 'double' below.
        row.addEventListener('click', (e) => { if (e.detail < 2) send('left'); });
        row.addEventListener('dblclick', () => send('double'));
        row.addEventListener('contextmenu', (e) => {
          e.preventDefault();
          e.stopPropagation();
          send('right');
        });
        box.appendChild(row);
      }
    });
  }
  $('tray').addEventListener('click', () => {
    hideTip();
    if (panelKind === 'tray') closePanel();
    else openTrayPanel();
  });
  $('tray').addEventListener('mouseenter', () => showTip($('tray'), () => 'Gizli simgeler'));
  $('tray').addEventListener('mouseleave', hideTipSoon);

  // ------------------------------------------------------ update check
  // The source repo is private, so the dock cannot ask GitHub about
  // releases. It reads one small public file that holds the newest
  // version number (see scripts/publish-version.sh).

  const UPDATE_URL = 'https://gist.githubusercontent.com/memireren/791716722a29bef321b0ef58b7c94351/raw/glassbar-latest.json';

  // True if version string `a` is higher than `b` ("0.10.0" > "0.9.3").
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

  function renderUpdate() {
    const btn = $('update');
    if (btn.hidden === !!updateVersion) {
      btn.hidden = !updateVersion;
      pulse(200);
    }
  }

  async function checkUpdate() {
    if (MOCK) return;
    try {
      const res = await fetch(`${UPDATE_URL}?t=${Date.now()}`, { cache: 'no-store' });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const latest = String((await res.json()).version || '');
      updateVersion = isNewer(latest, version) ? latest : null;
      updateStatus = updateVersion ? 'new' : 'ok';
    } catch (e) {
      updateStatus = 'error';
      invoke('log_js', { msg: `update check failed: ${e}` });
    }
    renderUpdate();
  }

  function openReleases() {
    closePanel();
    hideTip();
    invoke('open_releases');
  }
  $('update').addEventListener('click', openReleases);
  $('update').addEventListener('mouseenter', () => showTip($('update'), () => `Yeni sürüm var: ${updateVersion} · indirmek için tıkla`));
  $('update').addEventListener('mouseleave', hideTipSoon);

  // --------------------------------------------------------------- boot

  async function boot() {
    if (MOCK) ({ invoke, listen } = mockBackend());
    else ({ invoke, listen } = { invoke: TAURI.core.invoke, listen: TAURI.event.listen });

    window.addEventListener('error', (e) => invoke('log_js', { msg: `${e.message} @ ${e.filename}:${e.lineno}` }));
    window.addEventListener('unhandledrejection', (e) => invoke('log_js', { msg: `rejection: ${e.reason}` }));

    // `gl` on <body> switches the CSS wallpaper fallback off; it must be
    // on only while the shader really is drawing.
    Glass.onState = (works) => {
      document.body.classList.toggle('gl', works);
      backdropKey = '';
      syncRegions();
    };
    if (Glass.init($('glass'))) document.body.classList.add('gl');
    // A soft highlight follows the pointer along the glass.
    for (const el of [dock, panel]) {
      el.addEventListener('mousemove', (e) => Glass.setMouse(e.clientX, e.clientY));
      el.addEventListener('mouseleave', () => Glass.setMouse(null));
    }

    tick();
    setInterval(tick, 1000);

    await listen('state', (e) => { if (!SECONDARY) { apps = e.payload; render(); } });
    await listen('icons', loadMissingIcons);
    await listen('sys', (e) => applySys(e.payload));
    await listen('wallpaper', (e) => applyWall(e.payload));
    await listen('geometry', () => { regionKey = ''; pulse(800); });
    await listen('claude', (e) => { claude = e.payload; renderClaude(); });
    await listen('backdrop', pullFrame);
    await listen('settings', (e) => applySettings(e.payload));
    // A mouse button went down somewhere that is not the dock.
    // The message names the dock that was pressed; that one keeps its list
    // open (the press may be on one of the list's own buttons).
    await listen('outside_click', (e) => {
      if (e.payload === MY_LABEL) return;
      // Whatever the backend says, a press this page itself received is
      // not "outside": wait a moment for it to arrive before closing.
      const at = performance.now();
      setTimeout(() => {
        if (lastPressAt >= at - 250) return;
        hideTip();
        closePanel();
      }, 90);
    });

    // From here the backend hides the Windows taskbar and shows the dock.
    applySettings(await invoke('ready'));
    syncRegions();

    // Before the requests below: if one of them fails, the dock must
    // still follow its own size.
    new ResizeObserver(() => syncRegions()).observe(dock);
    new ResizeObserver(queueRender).observe($('widgets'));
    window.addEventListener('resize', queueRender);
    let ticks = 0;
    setInterval(() => {
      // Safety net. Every fifth second the shapes are sent again even if
      // they look unchanged here: the window's scaling may have changed
      // under them (another monitor, another zoom level).
      if (++ticks % 5 === 0) { regionKey = ''; backdropKey = ''; }
      syncRegions();
      checkTip();
    }, 1000);

    const attempt = async (what, fn) => {
      try { await fn(); } catch (e) { invoke('log_js', { msg: `${what} failed: ${e}` }).catch(() => {}); }
    };
    await attempt('get_state', async () => { if (!SECONDARY) apps = (await invoke('get_state')) || []; });
    render();
    await attempt('get_wallpaper', async () => applyWall(await invoke('get_wallpaper')));
    await attempt('get_claude', async () => { claude = (await invoke('get_claude')) || claude; });
    renderClaude();
    setInterval(renderClaude, 30000); // keeps "time left" current

    setTimeout(checkUpdate, 15000);
    setInterval(checkUpdate, 4 * 3600 * 1000);

  }

  // --------------------------------------------- browser-only stand-in

  function mockBackend() {
    document.body.classList.add('mock');
    const handlers = {};
    const emit = (name, payload) => (handlers[name] || []).forEach((fn) => fn({ payload }));

    // A fake desktop: paint some soft shapes, show them sharp behind the
    // page and blurred inside the glass, like the real wallpaper pipeline.
    let wallCanvas = null;
    const paintWall = () => {
      const c = document.createElement('canvas');
      wallCanvas = c;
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
      { id: 'code', name: 'Code', pinned: false, icon: 'code', windows: [{ ...win('dock.rs - glassbar - Visual Studio Code'), count: 3 }] },
      { id: 'noicon', name: 'Notlar', pinned: false, icon: '', windows: [win('Notlar', false, true)] },
    ];
    const extra = [
      { id: 'term', name: 'Terminal', pinned: false, icon: 'term', windows: [{ ...win('PowerShell'), flash: true }] },
      { id: 'music', name: 'Müzik', pinned: false, icon: 'music', windows: [win('Şimdi çalıyor')] },
    ];
    const now = Math.floor(Date.now() / 1000);
    const claudeStats = {
      available: true, session_tokens: 831946, session_ends_at: now + 2 * 3600 + 14 * 60,
      today_tokens: 1829294, week_tokens: 10558390,
      week_input: 2113, week_output: 1561157, week_cache_write: 8990571, week_cache_read: 394159220,
      models: [{ model: 'claude-opus-5-5', tokens: 7345613 }, { model: 'claude-fable-5-2', tokens: 2936842 }, { model: 'claude-haiku-5-5', tokens: 159465 }],
      limit_type: '', limit_resets_at: 0,
    };
    window.__mock = {
      update: (v) => { updateVersion = v; updateStatus = v ? 'new' : 'ok'; renderUpdate(); },
      many: (n) => {
        const names = ['Hesap Makinesi', 'Fotoğraflar', 'Ayarlar', 'Spotify', 'Discord', 'Paint', 'Excel', 'Word', 'Slack', 'Steam', 'OBS', 'Figma', 'Blender', 'Teams', 'Zoom', 'Notepad'];
        for (let i = 0; i < n; i++) {
          const name = names[i % names.length];
          list = [...list, { id: `extra-${i}`, name, pinned: false, icon: '', windows: i % 4 === 3 ? [win(`${name} 1`), win(`${name} 2`)] : [win(`${name} - pencere`)] }];
        }
        emit('state', list);
      },
      // An app with two windows whose titles are very long; `retitle`
      // changes them, as a document being edited does.
      long: () => {
        const t = (n) => `${'Çok uzun bir dosya adı '.repeat(24)}${n}.xlsx - Excel`;
        list = [...list, { id: 'long', name: 'Excel', pinned: false, icon: '', windows: [win(t(1)), win(t(2))] }];
        emit('state', list);
      },
      retitle: () => {
        list = list.map((a) => (a.id === 'long' ? { ...a, windows: a.windows.map((w) => ({ ...w, title: `* ${w.title}` })) } : a));
        emit('state', list);
      },
      limit: () => emit('claude', { ...claudeStats, limit_type: 'five_hour', limit_resets_at: now + 5400 }),
      add: () => { if (extra.length) { list = [...list, extra.shift()]; emit('state', list); } },
      remove: () => { const i = list.findIndex((a) => !a.pinned); if (i >= 0) { extra.push(list[i]); list = list.filter((_, j) => j !== i); emit('state', list); } },
    };

    const state = { settings: { ...settings }, autostart: false };
    const invoke = async (cmd, args = {}) => {
      switch (cmd) {
        case 'ready': return { ...state, strip_h: 48, win_h: 560, version: '0.9.0' };
        case 'get_claude': return claudeStats;
        case 'open_settings': window.open('settings.html', 'glassbar-settings', 'width=440,height=660'); return null;
        case 'get_jump': return args.id === 'edge' ? [
          { title: 'Yeni pencere', group: '' },
          { title: 'Yeni InPrivate penceresi', group: '' },
          { title: 'GitHub', group: 'En çok ziyaret edilenler' },
          { title: 'Haberler', group: 'En çok ziyaret edilenler' },
        ] : [];
        case 'get_tray': return [
          { id: '1a:1', name: 'Discord', icon: iconFor('D', '#5865f2'), live: true },
          { id: '2b:1', name: 'Steam', icon: iconFor('S', '#1b2838'), live: true },
          { id: '3c:1', name: 'OneDrive - Kişisel', icon: null, live: true },
        ];
        case 'get_state': return list;
        case 'get_icon': return icons[args.key] || null;
        case 'get_wallpaper': return { image: paintWall(), color: '#1d2430' };
        case 'set_setting':
          if (args.key === 'autostart') state.autostart = args.value;
          else if (args.key.startsWith('ui_')) state.settings = { ...state.settings, ui: { ...state.settings.ui, [args.key]: args.value } };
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
    setTimeout(() => emit('sys', { cpu: 23, mem: 61, battery_present: true, battery: 82, charging: true, volume: 40, muted: false, net: 'wifi', net_bars: 3 }), 300);

    // A fake window that slides back and forth behind the dock, and a fake
    // "screen capture" of it, to exercise the live glass.
    const fakeWin = document.createElement('div');
    fakeWin.style.cssText = 'position:fixed;width:380px;height:280px;bottom:-70px;left:0;background:#f4f5f7;border-radius:10px;box-shadow:0 10px 40px rgba(0,0,0,.45)';
    fakeWin.innerHTML = '<div style="height:34px;border-bottom:1px solid #d9dce2;font:13px Segoe UI,sans-serif;color:#333;padding:9px 12px">Belge - Not Defteri</div><div style="margin:14px 12px;height:8px;width:70%;background:#c9cdd6;border-radius:4px"></div><div style="margin:10px 12px;height:8px;width:52%;background:#2a6fdb;border-radius:4px"></div><div style="margin:10px 12px;height:8px;width:80%;background:#c9cdd6;border-radius:4px"></div><div style="margin:10px 12px;height:8px;width:38%;background:#e2603f;border-radius:4px"></div><div style="margin:10px 12px;height:8px;width:66%;background:#c9cdd6;border-radius:4px"></div><div style="margin:10px 12px;height:8px;width:58%;background:#3aa76d;border-radius:4px"></div>';
    document.body.insertBefore(fakeWin, document.body.firstChild);
    const shot = document.createElement('canvas');
    const pen = shot.getContext('2d', { willReadFrequently: true });
    const started = performance.now();
    let moving = true;
    let frozenAt = 0;
    const liveTick = () => {
      const W = window.innerWidth, H = window.innerHeight;
      const t = moving ? performance.now() - started : frozenAt;
      const x = (Math.sin(t / 2200) * 0.5 + 0.5) * (W - 380);
      fakeWin.style.left = `${x}px`;
      shot.width = Math.round(W / 2);
      shot.height = Math.round(H / 2);
      if (wallCanvas) pen.drawImage(wallCanvas, 0, 0, shot.width, shot.height);
      // The same window, drawn into the fake capture at half size.
      const top = (H - 210) / 2;
      pen.fillStyle = '#f4f5f7';
      pen.fillRect(x / 2, top, 190, 140);
      const bars = [['#c9cdd6', 0.7], ['#2a6fdb', 0.52], ['#c9cdd6', 0.8], ['#e2603f', 0.38], ['#c9cdd6', 0.66], ['#3aa76d', 0.58]];
      bars.forEach(([col, wide], i) => {
        pen.fillStyle = col;
        pen.fillRect(x / 2 + 6, top + 24 + i * 9, 178 * wide, 4);
      });
      const px = pen.getImageData(0, 0, shot.width, shot.height).data;
      const bgra = new Uint8Array(px.length);
      for (let i = 0; i < px.length; i += 4) {
        bgra[i] = px[i + 2]; bgra[i + 1] = px[i + 1]; bgra[i + 2] = px[i]; bgra[i + 3] = 255;
      }
      if (settings.live_glass) Glass.setLive(shot.width, shot.height, bgra, [0, 0, W, H]);
      setTimeout(liveTick, 33);
    };
    setTimeout(liveTick, 200);
    window.__mock.freeze = (t) => { moving = false; frozenAt = t; };
    window.__mock.set = async (key, value) => applySettings(await invoke('set_setting', { key, value }));
    return { invoke, listen: async (name, fn) => { (handlers[name] = handlers[name] || []).push(fn); } };
  }

  boot();
})();
