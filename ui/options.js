// Look-and-feel options shared by the dock (app.js) and the settings
// window (settings.js). They are stored by the backend in `settings.ui`;
// an option that was never changed is simply absent there and takes the
// default below.

window.GlassOptions = (() => {
  'use strict';

  const DEFAULT_UI = {
    ui_dock_scale: 1,          // 0.9 small, 1 normal, 1.2 large
    ui_align: 'center',        // 'left' | 'center' | 'right'
    ui_accent: '',             // '' = the theme's own accent, else '#rrggbb'
    ui_radius: 14,             // corner radius of the dock, px at normal size
    ui_blur: 100,              // glass blur, percent of the theme's own
    ui_tint: 100,              // glass tint strength, percent
    ui_glass_quality: 'balanced', // 'low' | 'balanced' | 'high'
    ui_clock: 'auto',          // 'auto' (follow Windows) | '24' | '12'
    ui_clock_seconds: false,
    ui_show_date: true,
    ui_show_clock: true,
    ui_show_search: true,
    ui_show_taskview: true,
    ui_show_battery: true,
    ui_show_tray: true,
    ui_show_quick: true,
    ui_show_volume: true,
    ui_show_network: true,
    ui_show_bell: true,
    ui_show_badges: true,      // unread counts and attention marks on app icons
    ui_group_windows: true,    // one icon per app; false = one per window
    ui_monitor: 0,             // which screen: 0 = primary, then left to right
    ui_all_monitors: false,    // a dock without app icons on the other screens too
  };

  const ACCENTS = [
    ['', 'Tema'],
    ['#4cc2ff', 'Mavi'],
    ['#8b7bff', 'Mor'],
    ['#ff7ab8', 'Pembe'],
    ['#ff8a4c', 'Turuncu'],
    ['#5ddc86', 'Yeşil'],
    ['#f2c94c', 'Sarı'],
  ];

  // The value of one option for the given settings object.
  function get(settings, key) {
    const ui = (settings && settings.ui) || {};
    return key in ui ? ui[key] : DEFAULT_UI[key];
  }

  return { DEFAULT_UI, ACCENTS, get };
})();
