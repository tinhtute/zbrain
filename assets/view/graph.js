// Draws the graph of a workspace. The page already holds every node as an
// article and every relation as a link between them, so this script fetches
// nothing: it reads those links, lays the nodes out, and shows one article at
// a time beside the canvas.
(() => {
  'use strict';

  const $ = (id) => document.getElementById(id);
  const root = document.documentElement;
  const items = Array.from(document.querySelectorAll('#nodes > li'));
  const canvas = $('canvas');
  const ctx = canvas.getContext('2d');
  if (!items.length || !ctx) return;

  const PAPER = 234;
  const INK = '26,26,25';
  const ALERT = '160,40,30';
  const MONO = 'ui-monospace, "SF Mono", Menlo, "Cascadia Mono", "DejaVu Sans Mono", monospace';
  const PANEL = 480;
  const SHEET_TOP = 380;
  const NARROW = 900;
  const OVERVIEW = 2.6;
  const CLOSE_UP = 1.25;
  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const mix = (a, b, t) => a + (b - a) * t;

  // ---------------------------------------------------------------- the data

  const nodes = items.map((item, at) => {
    const title = item.querySelector('h2').textContent.trim();
    return {
      at, item, title,
      id: item.id,
      source: item.dataset.kind === 'source',
      name: title.toLowerCase(),
      label: (title.length > 28 ? title.slice(0, 27).trimEnd() + '…' : title).toUpperCase(),
      near: new Set(),
      x: 0, y: 0, z: 0, r: 0,
      shade: 0,
      // Eased on every frame: how dark, how visible, how enlarged, how labelled.
      dark: 0, show: 0, big: 0, text: 0,
      sx: 0, sy: 0, sr: 0, depth: 1,
    };
  });
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const edges = [];
  const seen = new Set();
  for (const a of nodes) {
    for (const link of a.item.querySelectorAll('a[data-relation]')) {
      const b = byId.get(link.hash.slice(1));
      if (!b || a === b) continue;
      const relation = link.dataset.relation;
      const key = `${Math.min(a.at, b.at)}:${Math.max(a.at, b.at)}:${relation}`;
      if (seen.has(key)) continue;
      seen.add(key);
      edges.push({ a, b, conflict: relation === 'conflicts', show: 0 });
      a.near.add(b);
      b.near.add(a);
    }
  }

  // -------------------------------------------------------------- the layout

  // Fixed seed: the same claims always give the same picture.
  let seed = 20260;
  const random = () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  (function layOut() {
    const ranked = nodes.slice().sort((a, b) => b.near.size - a.near.size || a.at - b.at);
    const most = Math.max(1, ranked[0].near.size);
    ranked.forEach((node, rank) => {
      const shell = Math.cbrt((rank + 0.5) / nodes.length);
      const up = random() * 2 - 1;
      const turn = random() * Math.PI * 2;
      const flat = Math.sqrt(1 - up * up);
      node.shell = shell;
      node.x = Math.cos(turn) * flat * shell;
      node.y = up * shell;
      node.z = Math.sin(turn) * flat * shell;
      node.r = 0.012 + 0.036 * Math.sqrt(node.near.size / most) + random() * 0.005;
      node.shade = random() * 0.3;
    });
    const steps = Math.round(clamp(9e6 / (nodes.length * nodes.length), 24, 220));
    const gap = 1.55 / Math.cbrt(nodes.length);
    for (let step = 0; step < steps; step++) {
      const heat = 0.09 * (1 - step / steps) + 0.01;
      for (let i = 0; i < nodes.length; i++) {
        const a = nodes[i];
        for (let j = i + 1; j < nodes.length; j++) {
          const b = nodes[j];
          const dx = a.x - b.x, dy = a.y - b.y, dz = a.z - b.z;
          const d = Math.hypot(dx, dy, dz) || 1e-4;
          if (d > gap * 1.6) continue;
          const push = (heat * (gap * 1.6 - d)) / d;
          a.x += dx * push; a.y += dy * push; a.z += dz * push;
          b.x -= dx * push; b.y -= dy * push; b.z -= dz * push;
        }
      }
      for (const { a, b } of edges) {
        const dx = b.x - a.x, dy = b.y - a.y, dz = b.z - a.z;
        const d = Math.hypot(dx, dy, dz) || 1e-4;
        const pull = (heat * 0.4 * (d - gap)) / d;
        if (pull <= 0) continue;
        a.x += dx * pull; a.y += dy * pull; a.z += dz * pull;
        b.x -= dx * pull; b.y -= dy * pull; b.z -= dz * pull;
      }
      for (const node of nodes) {
        const d = Math.hypot(node.x, node.y, node.z) || 1e-4;
        const fit = mix(1, node.shell / d, 0.12);
        node.x *= fit; node.y *= fit; node.z *= fit;
      }
    }
  })();

  // --------------------------------------------------------------- the state

  const still = matchMedia('(prefers-reduced-motion: reduce)');
  let paused = still.matches;
  let active = null;
  let hover = null;
  let matches = null; // Set of nodes while a search is typed
  let zoom = 1;
  let opened = 0; // when the active node was opened, for the wave
  let spinX = 0, spinY = 0;
  let width = 0, height = 0, dpr = 1;
  let top = 0, left = 0; // where the canvas sits in the window, below the bar
  const camera = { x: 0, y: 0, z: 0, yaw: 0.5, pitch: 0.18, far: OVERVIEW * 1.25, cx: 0, cy: 0 };
  const aim = { x: 0, y: 0, z: 0, yaw: 0.5, pitch: 0.18, far: OVERVIEW, cx: 0, cy: 0 };

  const narrow = () => width < NARROW;

  function takeAim(turn) {
    const panel = active !== null;
    aim.cx = panel && !narrow() ? (width - PANEL) / 2 : width / 2;
    aim.cy = panel ? (narrow() ? Math.max(40, SHEET_TOP - top) / 2 + 18 : height / 2 - 10) : height / 2;
    if (active) {
      aim.x = active.x; aim.y = active.y; aim.z = active.z;
      // Near enough to read, far enough to keep the related nodes in view.
      const reach = Math.max(0, ...Array.from(active.near, (node) =>
        Math.hypot(node.x - active.x, node.y - active.y, node.z - active.z)));
      aim.far = clamp(reach * (narrow() ? 2 : 2.3), CLOSE_UP, 2.4);
      if (turn) {
        // Turn the shortest way until the node is on the near side.
        const yaw = -Math.atan2(active.x, active.z);
        const lap = Math.PI * 2;
        aim.yaw = camera.yaw + ((((yaw - camera.yaw + Math.PI) % lap) + lap) % lap) - Math.PI;
        aim.pitch = clamp(Math.atan2(active.y, Math.hypot(active.x, active.z)), -0.9, 0.9);
      }
    } else if (matches && matches.size) {
      const found = Array.from(matches);
      for (const axis of ['x', 'y', 'z']) {
        aim[axis] = found.reduce((sum, node) => sum + node[axis], 0) / found.length;
      }
      const reach = Math.max(...found.map((node) =>
        Math.hypot(node.x - aim.x, node.y - aim.y, node.z - aim.z)));
      aim.far = clamp(reach * 2.5 + 0.5, 1.3, OVERVIEW);
    } else {
      aim.x = aim.y = aim.z = 0;
      aim.far = OVERVIEW;
    }
    wake();
  }

  // ------------------------------------------------------------- the drawing

  const grain = [0, 1, 2, 3].map(() => {
    const tile = document.createElement('canvas');
    tile.width = tile.height = 192;
    const pen = tile.getContext('2d');
    const image = pen.createImageData(192, 192);
    for (let i = 0; i < image.data.length; i += 4) {
      const tone = random() < 0.5 ? 0 : 255;
      image.data[i] = image.data[i + 1] = image.data[i + 2] = tone;
      image.data[i + 3] = random() * (tone ? 56 : 15);
    }
    pen.putImageData(image, 0, 0);
    return ctx.createPattern(tile, 'repeat');
  });

  function resize() {
    // The list hides the canvas, which then has no size: measure it once shown.
    if (root.classList.contains('list')) return;
    const box = canvas.getBoundingClientRect();
    top = box.top;
    left = box.left;
    width = box.width || innerWidth;
    height = box.height || innerHeight;
    dpr = Math.min(devicePixelRatio || 1, 2);
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    takeAim(false);
    camera.cx = aim.cx;
    camera.cy = aim.cy;
  }

  const gray = (tone) => { const t = Math.round(tone); return `rgb(${t},${t},${t - 1})`; };

  function place() {
    const cosY = Math.cos(camera.yaw), sinY = Math.sin(camera.yaw);
    const cosP = Math.cos(camera.pitch), sinP = Math.sin(camera.pitch);
    const lens = 960 * (clamp(width * 1.08, height * 0.72, height) / 900);
    for (const node of nodes) {
      const x = node.x - camera.x, y = node.y - camera.y, z = node.z - camera.z;
      const turned = x * cosY + z * sinY;
      const back = z * cosY - x * sinY;
      const up = y * cosP - back * sinP;
      node.depth = camera.far - (y * sinP + back * cosP);
      const scale = lens / Math.max(node.depth, 0.12);
      node.sx = camera.cx + turned * scale;
      node.sy = camera.cy - up * scale;
      node.sr = mix(node.r * scale, 33, node.big);
      // Nodes that pass the lens dissolve instead of filling the screen.
      node.clear = clamp((node.depth - 0.3) / 0.35, 0, 1);
      node.fog = clamp((node.depth - camera.far + 1) / 2, 0, 1);
    }
  }

  function line(edge, now) {
    const { a, b } = edge;
    const alpha = edge.show * Math.min(a.show, b.show) * Math.min(a.clear, b.clear);
    if (alpha < 0.01) return;
    const color = edge.conflict ? ALERT : INK;
    const dx = b.sx - a.sx, dy = b.sy - a.sy;
    const length = Math.hypot(dx, dy) || 1;
    const age = (now - opened) / 1000;
    const touched = active && (a === active || b === active);
    const wave = touched && !paused ? 13 * Math.exp(-age * 2.4) : 0;
    const point = (u) => {
      const from = a === active ? u : 1 - u;
      const off = wave * Math.sin(Math.PI * u) * Math.sin(from * 11 - age * 13);
      return [a.sx + dx * u - (dy / length) * off, a.sy + dy * u + (dx / length) * off];
    };
    ctx.strokeStyle = `rgba(${color},${alpha * (edge.conflict ? 0.85 : 0.3)})`;
    ctx.lineWidth = 1;
    ctx.setLineDash(edge.conflict ? [5, 4] : []);
    ctx.beginPath();
    ctx.moveTo(a.sx, a.sy);
    if (wave > 0.15) {
      for (let i = 1; i < 28; i++) ctx.lineTo(...point(i / 28));
    }
    ctx.lineTo(b.sx, b.sy);
    ctx.stroke();
    ctx.setLineDash([]);
    if (!touched) return;
    // Dots run from the claim to what it supports, or to the source it cites.
    const dots = clamp(Math.round(length / 46), 2, 9);
    const run = paused ? 0.5 : (now / 5200) % 1;
    ctx.fillStyle = `rgba(${color},${alpha * 0.8})`;
    for (let i = 0; i < dots; i++) {
      const [x, y] = point((i + run) / dots);
      ctx.beginPath();
      ctx.arc(x, y, 1.6, 0, 7);
      ctx.fill();
    }
  }

  function disc(node) {
    const focused = active || matches;
    // Beside a focus the rest thins out with distance, so the paper shows through.
    const solid = focused ? mix(mix(0.95, 0.35, node.fog), 1, node.dark) : 1;
    const alpha = node.show * node.clear * solid;
    if (alpha < 0.01 || node.sr <= 0) return;
    ctx.globalAlpha = alpha;
    const far = mix(51, 206, clamp(node.fog * 0.95 + node.shade - 0.12, 0, 1));
    const tone = focused ? mix(mix(198, 212, node.fog), mix(36, 158, node.fog), node.dark) : mix(far, 40, node.dark);
    ctx.fillStyle = gray(tone);
    ctx.beginPath();
    ctx.arc(node.sx, node.sy, node.sr, 0, 7);
    ctx.fill();
    if (node.source) {
      ctx.fillStyle = gray(PAPER);
      ctx.beginPath();
      ctx.arc(node.sx, node.sy, Math.max(1.2, node.sr * 0.32), 0, 7);
      ctx.fill();
    }
    if (node === hover || node.big > 0.02) {
      ctx.globalAlpha = alpha * (node === hover ? 1 : node.big);
      ctx.strokeStyle = gray(60);
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.arc(node.sx, node.sy, node.sr + 5, 0, 7);
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
  }

  function wantsLabel(node) {
    if (node.show < 0.3) return false;
    if (node === hover || node === active) return true;
    if (active) return active.near.has(node) || node.fog < 0.8;
    if (matches) return matches.has(node);
    return node.fog < 0.62;
  }

  function labels(ease) {
    const taken = [];
    const near = (node) => active !== null && active.near.has(node);
    const order = nodes.slice().sort((a, b) =>
      (b === hover) - (a === hover) || (b === active) - (a === active) || near(b) - near(a) || a.depth - b.depth);
    // Beside a focus a few other names stay, faint, where nothing is in the way.
    let spare = narrow() ? 3 : 10;
    if (active) {
      for (const node of nodes) {
        if (node !== active && !near(node)) continue;
        taken.push([node.sx - node.sr, node.sx + node.sr, node.sy - node.sr, node.sy + node.sr, true]);
      }
    }
    ctx.textAlign = 'center';
    ctx.textBaseline = 'alphabetic';
    ctx.lineJoin = 'round';
    for (const node of order) {
      const related = node === active || near(node);
      const aside = active !== null && !related && node !== hover;
      const size = node === active ? 15 : clamp((active ? 19 : 17) / Math.max(node.depth, 0.4), 8, aside ? 9.5 : active ? 15 : 11);
      const x = node.sx, y = node.sy - node.sr - (node === active ? 14 : 7);
      const half = node.label.length * size * 0.31 + 3;
      let want = wantsLabel(node) ? 1 : 0;
      if (want) {
        const hit = (aside && !spare) || taken.some((box) => (aside || !box[4]) &&
          x - half < box[1] && x + half > box[0] && y - size < box[3] && y + 2 > box[2]);
        if (hit && node !== hover && node !== active) want = 0;
        else {
          taken.push([x - half, x + half, y - size, y + 2]);
          if (aside) spare--;
        }
      }
      if (want && aside) want = mix(0.42, 0.16, node.fog);
      else if (want && !related && node !== hover && !matches) want = clamp((0.72 - node.fog) / 0.5, 0.2, 0.8);
      else if (want && node !== active && node !== hover) want = clamp(1.15 - node.fog * 0.75, 0.5, 0.9);
      node.text += (want - node.text) * ease;
      const alpha = node.text * node.show * node.clear;
      if (alpha < 0.02) continue;
      ctx.font = `500 ${size.toFixed(1)}px ${MONO}`;
      ctx.globalAlpha = alpha;
      ctx.lineWidth = 3;
      ctx.strokeStyle = gray(PAPER);
      ctx.strokeText(node.label, x, y);
      ctx.fillStyle = `rgb(${INK})`;
      ctx.fillText(node.label, x, y);
      ctx.globalAlpha = 1;
    }
  }

  let frame = 0;
  let before = 0;
  let unrest = 1;
  const started = performance.now();

  function wake() {
    unrest = 1;
    if (!frame) frame = requestAnimationFrame(draw);
  }

  function draw(now) {
    frame = 0;
    const step = Math.min(0.05, Math.max(0.001, (now - (before || now - 16)) / 1000));
    before = now;
    const ease = still.matches ? 1 : 1 - Math.exp(-step * 4.6);
    const quick = still.matches ? 1 : 1 - Math.exp(-step * 9);

    if (!held.size) {
      aim.yaw += spinX; aim.pitch = clamp(aim.pitch + spinY, -1.35, 1.35);
      spinX *= Math.exp(-step * 5); spinY *= Math.exp(-step * 5);
      if (!paused && !active && !matches && !hover) aim.yaw += step * 0.045;
    }
    let moved = Math.abs(spinX) + Math.abs(spinY);
    for (const key of Object.keys(camera)) {
      const goal = key === 'far' ? aim.far * zoom : aim[key];
      const gap = goal - camera[key];
      moved += Math.abs(gap) / (key === 'cx' || key === 'cy' ? 400 : 1);
      camera[key] += gap * (held.size && (key === 'yaw' || key === 'pitch') ? 0.5 : ease);
    }

    const arriving = (now - started) / 1000;
    for (const node of nodes) {
      const related = node === active || (active && active.near.has(node));
      const shown = matches && !active ? matches.has(node) : true;
      const due = entered || arriving > 0.5 + node.shell * 0.9;
      const dark = active ? related || node === hover : matches ? true : node === hover;
      const targets = [['dark', dark ? 1 : 0], ['show', shown && due ? 1 : 0], ['big', node === active ? 1 : 0]];
      for (const [key, goal] of targets) {
        moved += Math.abs(goal - node[key]) * 0.2;
        node[key] += (goal - node[key]) * quick;
      }
    }
    for (const edge of edges) {
      const at = active || hover;
      const on = at && (edge.a === at || edge.b === at);
      const goal = on ? 1 : matches && !active ? 0.8 : active ? 0 : 0.12;
      edge.show += (goal - edge.show) * quick;
    }

    place();
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = gray(PAPER);
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = grain[paused ? 0 : Math.floor(now / 90) % grain.length];
    ctx.fillRect(0, 0, width, height);
    for (const edge of edges) line(edge, now);
    const back = nodes.slice().sort((a, b) =>
      (a === active) - (b === active) || a.dark - b.dark > 0.5 || b.depth - a.depth);
    for (const node of back) disc(node);
    labels(quick);

    unrest = unrest * 0.9 + (moved > 0.002 ? 0.1 : 0);
    if (!paused || unrest > 0.01) frame = requestAnimationFrame(draw);
    else before = 0;
  }

  // --------------------------------------------------------- opening a node

  const panel = $('nodes');
  const pager = $('pager');
  const close = $('close');

  function show(node, moveFocus) {
    if (active === node) return;
    if (active) active.item.classList.remove('on');
    const last = active;
    active = node;
    hover = null;
    zoom = 1;
    spinX = spinY = 0;
    root.classList.toggle('open', node !== null);
    pager.hidden = close.hidden = node === null;
    if (node) {
      closeSearch();
      toggleInfo(false);
      node.item.classList.add('on');
      panel.scrollTop = 0;
      opened = performance.now();
      $('prev').querySelector('b').textContent = beside(-1).title;
      $('next').querySelector('b').textContent = beside(1).title;
      if (moveFocus) node.item.querySelector('h2').focus({ preventScroll: true });
    } else if (last && moveFocus) {
      $('find-open').focus({ preventScroll: true });
    }
    takeAim(true);
  }

  const beside = (way) => nodes[(active ? active.at + way + nodes.length : way > 0 ? 0 : nodes.length - 1) % nodes.length];

  // ---------------------------------------------------------------- history

  // Every view gets its own entry in the browser history: the open node, and
  // the angle and zoom it was left at. Back and Forward, in the browser or on
  // the page, bring that view back. `at` counts the entries this page made;
  // the page's own buttons never go below the first one or past the last one
  // it knows, so they never leave the graph. A state is read only when it
  // was written for this address. Its place is kept even when its node is
  // no longer drawn (revoked or superseded since): that view opens on the
  // whole graph.
  const here = location.pathname;
  let step = 0;   // index of the current entry
  let last = 0;   // the furthest entry Forward can reach
  let moving = false; // a Back or Forward asked for and not yet arrived
  let address = location.href; // the address of the current entry
  const backButton = $('go-back');
  const forwardButton = $('go-forward');

  const finite = (value, low, high, fallback) =>
    typeof value === 'number' && Number.isFinite(value) ? clamp(value, low, high) : fallback;

  function snapshot(node = active) {
    return {
      zbrain: 'graph', path: here, at: step,
      node: node ? node.id : null,
      yaw: aim.yaw, pitch: aim.pitch, zoom,
    };
  }

  function read(state) {
    if (!state || typeof state !== 'object' || state.zbrain !== 'graph' || state.path !== here) return null;
    const at = Number.isInteger(state.at) && state.at >= 0 ? state.at : null;
    if (at === null) return null;
    const node = typeof state.node === 'string' ? byId.get(state.node) || null : null;
    return {
      at, node,
      yaw: finite(state.yaw, -1e6, 1e6, null),
      pitch: finite(state.pitch, -1.35, 1.35, null),
      zoom: finite(state.zoom, 0.45, 2.2, 1),
    };
  }

  function buttons() {
    backButton.disabled = moving || step <= 0;
    forwardButton.disabled = moving || step >= last;
  }

  // Writes the current view into the current entry, once motion has settled.
  // The list shows no view, so it writes nothing.
  let saving = 0;
  function save() {
    clearTimeout(saving);
    saving = 0;
    if (root.classList.contains('list')) return;
    history.replaceState(snapshot(), '', location.href);
  }
  function saveSoon() {
    clearTimeout(saving);
    saving = setTimeout(save, 250);
  }

  // Shows a view read from the history: its node, then its angle and zoom,
  // which `show` would otherwise reset.
  function restore(view) {
    step = view.at;
    last = Math.max(last, step);
    buttons();
    if (root.classList.contains('list')) return;
    show(view.node, true);
    if (view.yaw !== null) aim.yaw = view.yaw;
    if (view.pitch !== null) aim.pitch = view.pitch;
    zoom = view.zoom;
    spinX = spinY = 0;
    wake();
  }

  // The address names the open node, so Back, reload and sharing a tab work.
  // A new view after going back drops the views that were ahead of it.
  function go(node) {
    if (node === active) return;
    save();
    show(node, true);
    step += 1;
    last = step;
    history.pushState(snapshot(), '', node ? `#${node.id}` : here);
    address = location.href;
    buttons();
  }

  // A history move. An entry without a state of ours is a fragment that was
  // typed or followed outside the script: it becomes a new view after the
  // one shown, like any other. Following a link to the address already
  // shown replaces the entry instead of adding one, so it keeps its place.
  function follow(event) {
    clearTimeout(saving); // the entry it was meant for is no longer current
    moving = false;
    const same = location.href === address;
    address = location.href;
    const view = read(event && event.state);
    if (view) { restore(view); return; }
    const node = byId.get(location.hash.slice(1)) || null;
    if (!same) {
      step += 1;
      last = step;
    }
    if (!root.classList.contains('list')) show(node, true);
    history.replaceState(snapshot(node), '', location.href);
    buttons();
  }

  // Back and Forward move one entry and wait for it: a second press before
  // the first arrives would step past the graph's own entries.
  function move(way) {
    if (moving || (way < 0 ? step <= 0 : step >= last)) return;
    save();
    moving = true;
    buttons();
    if (way < 0) history.back();
    else history.forward();
  }

  // ----------------------------------------------------------------- search

  const find = $('find');
  const bar = $('bar'); // the page's own links: arrows there are left to the browser
  const term = $('term');
  const found = $('found');

  function openSearch() {
    if (active) go(null);
    toggleInfo(false);
    find.classList.add('on');
    $('find-open').setAttribute('aria-expanded', 'true');
    term.tabIndex = 0;
    term.focus();
    search();
  }

  function closeSearch() {
    find.classList.remove('on');
    $('find-open').setAttribute('aria-expanded', 'false');
    term.tabIndex = -1;
    term.value = '';
    search();
  }

  function search() {
    const text = term.value.trim().toLowerCase();
    matches = text ? new Set(nodes.filter((node) => node.name.includes(text))) : null;
    const total = matches ? matches.size : nodes.length;
    found.textContent = total === 0 ? 'No title matches' : `${total} ${total === 1 ? 'item' : 'items'}`;
    hover = null;
    zoom = 1;
    takeAim(false);
  }

  function toggleInfo(on) {
    $('info').hidden = !on;
    $('info-open').setAttribute('aria-expanded', String(on));
  }

  // ---------------------------------------------------------------- pointer

  const held = new Map();
  let pressed = null;
  let dragged = false;
  let spread = 0;

  function at(clientX, clientY) {
    const x = clientX - left, y = clientY - top;
    let best = null;
    for (const node of nodes) {
      if (node.show < 0.5 || node.clear < 0.5) continue;
      const reach = Math.max(node.sr * 1.3, 11);
      if (Math.hypot(node.sx - x, node.sy - y) > reach) continue;
      if (!best || node.depth < best.depth) best = node;
    }
    return best;
  }

  const gapOf = () => {
    const [a, b] = Array.from(held.values());
    return Math.hypot(a.x - b.x, a.y - b.y);
  };

  canvas.addEventListener('pointerdown', (event) => {
    if (event.button) return;
    canvas.setPointerCapture(event.pointerId);
    held.set(event.pointerId, { x: event.clientX, y: event.clientY });
    pressed = { x: event.clientX, y: event.clientY };
    dragged = held.size > 1;
    spinX = spinY = 0;
    if (held.size === 2) spread = gapOf();
  });

  canvas.addEventListener('pointermove', (event) => {
    const last = held.get(event.pointerId);
    if (!last) {
      const over = at(event.clientX, event.clientY);
      if (over !== hover) { hover = over; wake(); }
      canvas.style.cursor = over ? 'pointer' : 'grab';
      return;
    }
    const dx = event.clientX - last.x, dy = event.clientY - last.y;
    last.x = event.clientX;
    last.y = event.clientY;
    if (held.size === 2) {
      const now = gapOf();
      if (spread > 0) zoom = clamp((zoom * spread) / Math.max(now, 1), 0.45, 2.2);
      spread = now;
      wake();
      return;
    }
    if (!dragged && Math.hypot(last.x - pressed.x, last.y - pressed.y) < 6) return;
    dragged = true;
    hover = null;
    canvas.style.cursor = 'grabbing';
    spinX = dx * 0.005;
    spinY = dy * 0.005;
    aim.yaw += spinX;
    aim.pitch = clamp(aim.pitch + spinY, -1.35, 1.35);
    wake();
  });

  function release(event) {
    if (!held.delete(event.pointerId)) return;
    canvas.style.cursor = 'grab';
    if (still.matches) spinX = spinY = 0;
    if (event.type === 'pointerup' && !dragged) {
      const node = at(event.clientX, event.clientY);
      if (node) go(node);
      else if (active) go(null);
      else if (matches) closeSearch();
      toggleInfo(false);
    } else if (dragged) {
      saveSoon();
    }
    wake();
  }
  canvas.addEventListener('pointerup', release);
  canvas.addEventListener('pointercancel', release);
  canvas.addEventListener('pointerleave', () => { if (hover) { hover = null; wake(); } });

  canvas.addEventListener('wheel', (event) => {
    event.preventDefault();
    const lines = event.deltaMode === 1 ? 16 : 1;
    zoom = clamp(zoom * Math.exp(event.deltaY * lines * 0.0012), 0.45, 2.2);
    wake();
    saveSoon();
  }, { passive: false });

  // --------------------------------------------------- keyboard and buttons

  document.addEventListener('keydown', (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey || root.classList.contains('list')) return;
    const typing = event.target === term;
    if (event.key === 'Escape') {
      if (!$('info').hidden) { toggleInfo(false); $('info-open').focus(); }
      else if (find.classList.contains('on')) { closeSearch(); $('find-open').focus(); }
      else if (active) go(null);
    } else if (typing) {
      return;
    } else if (event.key === '/') {
      event.preventDefault();
      openSearch();
    } else if ((event.key === 'ArrowRight' || event.key === 'ArrowLeft') && !bar.contains(event.target)) {
      event.preventDefault();
      go(beside(event.key === 'ArrowRight' ? 1 : -1));
    }
  });

  find.addEventListener('submit', (event) => {
    event.preventDefault();
    const first = matches && nodes.find((node) => matches.has(node));
    if (first) go(first);
  });
  term.addEventListener('input', search);
  $('find-open').addEventListener('click', () => {
    if (find.classList.contains('on')) closeSearch();
    else openSearch();
  });
  $('info-open').addEventListener('click', () => toggleInfo($('info').hidden));
  $('prev').addEventListener('click', () => go(beside(-1)));
  $('next').addEventListener('click', () => go(beside(1)));
  close.addEventListener('click', () => go(null));
  backButton.addEventListener('click', () => move(-1));
  forwardButton.addEventListener('click', () => move(1));

  // Links between nodes open the node in place, as a new view.
  panel.addEventListener('click', (event) => {
    if (root.classList.contains('list') || event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    const link = event.target.closest && event.target.closest('a[data-relation]');
    const node = link && byId.get(link.hash.slice(1));
    if (!node) return;
    event.preventDefault();
    go(node);
  });

  const pause = $('pause');
  function setPaused(on) {
    paused = on;
    pause.setAttribute('aria-pressed', String(on));
    wake();
  }
  pause.addEventListener('click', () => setPaused(!paused));
  still.addEventListener('change', () => setPaused(still.matches));

  $('as-list').addEventListener('click', () => {
    const on = root.classList.toggle('list');
    $('as-list').setAttribute('aria-pressed', String(on));
    if (on) {
      closeSearch();
      toggleInfo(false);
      if (active) active.item.scrollIntoView();
    } else {
      scrollTo(0, 0);
      resize();
      const view = read(history.state);
      if (view) restore(view);
    }
  });

  addEventListener('resize', resize);
  addEventListener('popstate', follow);
  addEventListener('pagehide', save);
  // Back from another page can bring this one out of the cache as it was;
  // the entries ahead of it may be gone, so Forward knows none of them.
  addEventListener('pageshow', (event) => {
    if (!event.persisted) return;
    const view = read(history.state);
    if (view) step = view.at;
    last = step;
    address = location.href;
    moving = false;
    buttons();
  });

  // ------------------------------------------------------------------ start

  root.classList.add('js');
  $('chrome').hidden = false;
  scrollTo(0, 0);
  const kept = read(history.state);
  const landing = kept ? kept.node : byId.get(location.hash.slice(1)) || null;
  let entered = Boolean(landing) || Boolean(kept) || still.matches;
  if (entered) {
    $('intro').remove();
    for (const node of nodes) node.show = 1;
  } else {
    root.classList.add('entering');
    setTimeout(() => { entered = true; root.classList.remove('entering'); wake(); }, 1700);
    setTimeout(() => $('intro').remove(), 2600);
  }
  resize();
  found.textContent = `${nodes.length} ${nodes.length === 1 ? 'item' : 'items'}`;
  setPaused(paused);
  if (kept) {
    // A reload, or a return from another page: the entry keeps its place
    // in the history, but Forward knows only the entries seen from here.
    step = last = kept.at;
    show(landing, false);
    if (kept.yaw !== null) aim.yaw = kept.yaw;
    if (kept.pitch !== null) aim.pitch = kept.pitch;
    zoom = kept.zoom;
  } else if (landing) {
    show(landing, false);
  }
  if (landing || kept) {
    for (const key of Object.keys(camera)) camera[key] = key === 'far' ? aim.far * zoom : aim[key];
    if (landing) landing.big = 1;
  }
  history.replaceState(snapshot(), '', location.href);
  buttons();
})();
