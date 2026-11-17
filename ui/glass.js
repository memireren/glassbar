// The glass itself: one WebGL canvas behind the dock, tooltip and menus.
//
// For every glass shape (a rounded rectangle) the shader samples the
// picture of what lies behind the window, and:
//   - blurs it a little,
//   - bends it near the rim, like the thick edge of a real glass slab,
//   - splits colours slightly where it bends,
//   - adds a bright rim where light would catch the edge.
//
// The picture is the live screen capture when the backend provides one
// (see src-tauri/src/backdrop.rs) and the blurred wallpaper otherwise.
// Tint and hairline borders stay in CSS (.glass::after in style.css).

window.Glass = (() => {
  'use strict';

  const MAX_SHAPES = 4;

  const VERT = `
    attribute vec2 aPos;
    void main() { gl_Position = vec4(aPos, 0.0, 1.0); }
  `;

  const FRAG = `
    precision highp float;

    uniform vec2 uCanvas;        // canvas size in device pixels
    uniform float uDpr;          // device pixels per CSS pixel
    uniform vec4 uShape[${MAX_SHAPES}];   // x, y, w, h in CSS px
    uniform float uRadius[${MAX_SHAPES}];
    uniform int uCount;

    uniform sampler2D uLive;     // live capture (BGRA bytes)
    uniform vec4 uLiveRect;      // area it covers, CSS px
    uniform float uHasLive;
    uniform sampler2D uWall;     // blurred wallpaper (RGBA)
    uniform float uHasWall;
    uniform vec3 uFlat;          // plain colour when there is neither

    uniform float uBlur;         // blur radius, CSS px
    uniform float uBezel;        // width of the bending rim, CSS px
    uniform float uRefract;      // how far the rim bends the picture, CSS px
    uniform float uDim;          // 0..1: tame bright backgrounds (dark glass)
    uniform float uLift;         // 0..1: lift towards white (frosted glass)
    uniform float uSat;
    uniform vec2 uMouse;         // pointer in CSS px, far away when absent

    float roundRect(vec2 p, vec2 halfSize, float r) {
      vec2 q = abs(p) - halfSize + r;
      return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    }

    // Signed distance to the nearest glass shape: negative inside.
    float scene(vec2 p, out float rim) {
      float best = 1e5;
      rim = 1.0;
      for (int i = 0; i < ${MAX_SHAPES}; i++) {
        if (i >= uCount) break;
        vec4 s = uShape[i];
        vec2 halfSize = s.zw * 0.5;
        float d = roundRect(p - (s.xy + halfSize), halfSize, uRadius[i]);
        if (d < best) {
          best = d;
          rim = min(uBezel, min(halfSize.x, halfSize.y));
        }
      }
      return best;
    }

    vec3 backdrop(vec2 p) {
      // Outside the captured area the nearest edge is repeated: a menu
      // that just opened looks like a continuation of what is under the
      // dock until the next live picture covers it.
      if (uHasLive > 0.5) {
        vec2 uv = clamp((p - uLiveRect.xy) / uLiveRect.zw, 0.0, 1.0);
        return texture2D(uLive, uv).bgr;
      }
      if (uHasWall > 0.5) {
        return texture2D(uWall, p * uDpr / uCanvas).rgb;
      }
      return uFlat;
    }

    vec3 blurred(vec2 p) {
      vec3 c = backdrop(p) * 2.0;
      float r = uBlur;
      c += backdrop(p + vec2( 0.92,  0.38) * r);
      c += backdrop(p + vec2(-0.38,  0.92) * r);
      c += backdrop(p + vec2(-0.92, -0.38) * r);
      c += backdrop(p + vec2( 0.38, -0.92) * r);
      c += backdrop(p + vec2( 0.50,  0.20) * r);
      c += backdrop(p + vec2(-0.20,  0.50) * r);
      c += backdrop(p + vec2(-0.50, -0.20) * r);
      c += backdrop(p + vec2( 0.20, -0.50) * r);
      return c / 10.0;
    }

    void main() {
      vec2 p = vec2(gl_FragCoord.x, uCanvas.y - gl_FragCoord.y) / uDpr;
      float rim;
      float d = scene(p, rim);
      if (d > 0.75) { gl_FragColor = vec4(0.0); return; }

      // Which way is "out of the glass" here.
      float unused;
      vec2 e = vec2(1.0, 0.0);
      vec2 n = vec2(scene(p + e.xy, unused) - scene(p - e.xy, unused),
                    scene(p + e.yx, unused) - scene(p - e.yx, unused));
      n = length(n) > 1e-4 ? normalize(n) : vec2(0.0, -1.0);

      // 0 in the flat middle, 1 at the very edge. The cubic curve keeps the
      // middle undistorted and bends hard only close to the rim.
      float edge = clamp(1.0 + d / rim, 0.0, 1.0);
      float bend = edge * edge * edge;

      vec3 col;
      if (bend > 0.002) {
        vec2 off = -n * bend * uRefract;
        col.r = blurred(p + off * 1.16).r;
        col.g = blurred(p + off).g;
        col.b = blurred(p + off * 0.84).b;
      } else {
        col = blurred(p);
      }

      float luma = dot(col, vec3(0.299, 0.587, 0.114));
      col = mix(vec3(luma), col, uSat);
      // Dark glass: pull down bright backgrounds so white text stays
      // readable over a white window, while dark ones are left alone.
      col *= 1.0 - uDim * smoothstep(0.25, 0.95, luma);
      col = mix(col, vec3(1.0), uLift);

      // Light catching the rim: strong from the top left, a faint echo at
      // the bottom right, and a soft glow that follows the pointer.
      float lip = smoothstep(0.55, 1.0, edge);
      float keyLight = pow(max(dot(n, normalize(vec2(-0.5, -1.0))), 0.0), 2.0);
      float fillLight = pow(max(dot(n, normalize(vec2(0.5, 1.0))), 0.0), 3.0);
      float glow = exp(-dot(p - uMouse, p - uMouse) / (2.0 * 70.0 * 70.0));
      col += lip * (keyLight * 0.42 + fillLight * 0.16 + glow * 0.3);
      col += glow * 0.05;

      float alpha = smoothstep(0.75, -0.75, d);
      gl_FragColor = vec4(clamp(col, 0.0, 1.0) * alpha, alpha);
    }
  `;

  const THEMES = {
    glass: { blur: 5.0, bezel: 15.0, refract: 20.0, dim: 0.5, lift: 0.0, sat: 1.25 },
    frost: { blur: 11.0, bezel: 13.0, refract: 13.0, dim: 0.0, lift: 0.3, sat: 1.1 },
  };

  let canvas, gl, prog;
  const u = {};
  let liveTex, wallTex;
  let hasLive = false, hasWall = false;
  let liveRect = [0, 0, 1, 1];
  let flat = [0.11, 0.14, 0.19];
  let shapes = [];
  let shapesKey = '';
  let theme = THEMES.glass;
  let enabled = true;
  let blurScale = 1;
  let mouse = [-1e5, -1e5];
  let queued = false;
  let ok = false;
  let wired = false;      // context-loss listeners attached
  let lastWall = null;    // [src, color] of the wallpaper, to restore it
  let onState = () => {}; // told when the glass starts or stops working

  function compile(type, src) {
    const sh = gl.createShader(type);
    gl.shaderSource(sh, src);
    gl.compileShader(sh);
    if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
      throw new Error(gl.getShaderInfoLog(sh) || 'shader compile failed');
    }
    return sh;
  }

  function makeTexture() {
    const tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return tex;
  }

  // Returns false (and the caller keeps the CSS-only glass) when WebGL is
  // not available.
  function init(el) {
    try {
      canvas = el;
      gl = canvas.getContext('webgl', { alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false });
      if (!gl) return false;
      prog = gl.createProgram();
      gl.attachShader(prog, compile(gl.VERTEX_SHADER, VERT));
      gl.attachShader(prog, compile(gl.FRAGMENT_SHADER, FRAG));
      gl.linkProgram(prog);
      if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(prog));
      gl.useProgram(prog);

      const buf = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, buf);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
      const loc = gl.getAttribLocation(prog, 'aPos');
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);

      for (const name of ['uCanvas', 'uDpr', 'uCount', 'uLive', 'uLiveRect', 'uHasLive', 'uWall', 'uHasWall',
        'uFlat', 'uBlur', 'uBezel', 'uRefract', 'uDim', 'uLift', 'uSat', 'uMouse']) {
        u[name] = gl.getUniformLocation(prog, name);
      }
      u.uShape = gl.getUniformLocation(prog, 'uShape[0]');
      u.uRadius = gl.getUniformLocation(prog, 'uRadius[0]');

      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      liveTex = makeTexture();
      wallTex = makeTexture();
      gl.disable(gl.BLEND);
      gl.clearColor(0, 0, 0, 0);

      if (!wired) {
        wired = true;
        // The graphics driver can drop the context (driver update, sleep,
        // remote desktop). Hand the glass back to CSS meanwhile, and set
        // everything up again when the context returns.
        canvas.addEventListener('webglcontextlost', (e) => {
          e.preventDefault();
          ok = false;
          hasLive = false;
          hasWall = false;
          onState(false);
        });
        canvas.addEventListener('webglcontextrestored', () => {
          const back = init(canvas);
          if (back && lastWall) api.setWallpaper(lastWall[0], lastWall[1]);
          onState(back);
        });
        window.addEventListener('resize', requestDraw);
      }
      ok = true;
      requestDraw();
      return true;
    } catch (err) {
      console.error('glass:', err);
      ok = false;
      return false;
    }
  }

  function resize() {
    // The glass is a blurred picture: drawing it at more than 1.5x gains
    // nothing visible and costs fill rate on high-DPI screens.
    const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
    const w = Math.round(window.innerWidth * dpr);
    const h = Math.round(window.innerHeight * dpr);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
    return dpr;
  }

  function draw() {
    queued = false;
    if (!ok) return;
    const dpr = resize();
    gl.disable(gl.SCISSOR_TEST);
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const list = enabled ? shapes.slice(0, MAX_SHAPES) : [];
    if (!list.length) return;

    // Only touch the pixels around the shapes.
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const s of list) {
      x0 = Math.min(x0, s.x); y0 = Math.min(y0, s.y);
      x1 = Math.max(x1, s.x + s.w); y1 = Math.max(y1, s.y + s.h);
    }
    const sx = Math.max(0, Math.floor((x0 - 2) * dpr));
    const sy = Math.max(0, Math.floor(canvas.height - (y1 + 2) * dpr));
    gl.enable(gl.SCISSOR_TEST);
    gl.scissor(sx, sy, Math.ceil((x1 - x0 + 4) * dpr), Math.ceil((y1 - y0 + 4) * dpr));

    const flatShapes = new Float32Array(MAX_SHAPES * 4);
    const radii = new Float32Array(MAX_SHAPES);
    list.forEach((s, i) => {
      flatShapes.set([s.x, s.y, s.w, s.h], i * 4);
      radii[i] = Math.min(s.r, s.w / 2, s.h / 2);
    });
    gl.uniform2f(u.uCanvas, canvas.width, canvas.height);
    gl.uniform1f(u.uDpr, dpr);
    gl.uniform4fv(u.uShape, flatShapes);
    gl.uniform1fv(u.uRadius, radii);
    gl.uniform1i(u.uCount, list.length);
    gl.uniform4f(u.uLiveRect, liveRect[0], liveRect[1], Math.max(liveRect[2], 1), Math.max(liveRect[3], 1));
    gl.uniform1f(u.uHasLive, hasLive ? 1 : 0);
    gl.uniform1f(u.uHasWall, hasWall ? 1 : 0);
    gl.uniform3f(u.uFlat, flat[0], flat[1], flat[2]);
    gl.uniform1f(u.uBlur, theme.blur * blurScale);
    gl.uniform1f(u.uBezel, theme.bezel);
    gl.uniform1f(u.uRefract, theme.refract);
    gl.uniform1f(u.uDim, theme.dim);
    gl.uniform1f(u.uLift, theme.lift);
    gl.uniform1f(u.uSat, theme.sat);
    gl.uniform2f(u.uMouse, mouse[0], mouse[1]);

    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, liveTex);
    gl.uniform1i(u.uLive, 0);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, wallTex);
    gl.uniform1i(u.uWall, 1);

    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  function requestDraw() {
    if (queued || !ok) return;
    queued = true;
    requestAnimationFrame(draw);
  }

  const api = {
    init,
    // Called with true/false whenever the glass starts or stops working.
    set onState(fn) { onState = fn; },
    get ok() { return ok; },

    // Glass rectangles in CSS px: [{x, y, w, h, r}]
    setShapes(list) {
      const key = list.map((s) => [s.x, s.y, s.w, s.h, s.r].map((v) => v.toFixed(1)).join(',')).join('|');
      if (key === shapesKey) return;
      shapesKey = key;
      shapes = list;
      requestDraw();
    },

    // "glass" and "frost" are drawn here; anything else (the solid
    // "midnight" theme) is left to CSS.
    setTheme(name) {
      enabled = !!THEMES[name];
      theme = THEMES[name] || THEMES.glass;
      requestDraw();
    },

    // A live frame: `pixels` is BGRA, top row first; `rect` is the area it
    // covers in the window, [x, y, w, h] in CSS px.
    setLive(width, height, pixels, rect) {
      if (!ok) return;
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, liveTex);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
      liveRect = rect;
      hasLive = true;
      requestDraw();
    },
    clearLive() {
      if (!hasLive) return;
      hasLive = false;
      requestDraw();
    },

    // The blurred wallpaper covering the whole window, or just a colour.
    setWallpaper(src, color) {
      lastWall = [src, color];
      if (!ok) return;
      const m = /^#?([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(color || '');
      if (m) flat = [1, 2, 3].map((i) => parseInt(m[i], 16) / 255);
      if (!src) {
        hasWall = false;
        return requestDraw();
      }
      const img = new Image();
      img.onload = () => {
        if (!ok) return;
        gl.activeTexture(gl.TEXTURE1);
        gl.bindTexture(gl.TEXTURE_2D, wallTex);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img);
        hasWall = true;
        requestDraw();
      };
      img.src = src;
    },

    // 1 = the theme's own blur, 0 = clear glass, 2 = twice as soft.
    setBlurScale(k) {
      if (k === blurScale) return;
      blurScale = k;
      requestDraw();
    },

    setMouse(x, y) {
      mouse = x == null ? [-1e5, -1e5] : [x, y];
      requestDraw();
    },

    redraw: requestDraw,
  };
  return api;
})();
