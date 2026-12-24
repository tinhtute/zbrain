(() => {
  "use strict";
  const toggle = document.querySelector("#nav-toggle");
  if (toggle) {
    const nav = document.querySelector("#nav-links");
    const setOpen = open => {
      toggle.setAttribute("aria-expanded", String(open));
      nav.hidden = !open;
    };
    toggle.hidden = false;
    setOpen(false);
    toggle.onclick = () => setOpen(nav.hidden);
    document.addEventListener("click", e => {
      if (!e.target.closest(".nav-mast")) setOpen(false);
    });
    document.addEventListener("keydown", e => {
      if (e.key === "Escape" && !nav.hidden) {
        setOpen(false);
        toggle.focus();
      }
    });
    for (const link of nav.querySelectorAll("a")) {
      if (link.pathname === location.pathname) link.setAttribute("aria-current", "page");
    }
  }

  for (const title of document.querySelectorAll("h2")) {
    const name = title.textContent.trim();
    const section = title.closest("section");
    const target = section?.id ? section : title;
    if (!target.id) target.id = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/-$/, "");
    const anchor = document.createElement("a");
    anchor.href = "#" + target.id;
    anchor.setAttribute("aria-label", "Link to " + name);
    anchor.textContent = "#";
    title.append(anchor);
  }

  function copyAction(button, value) {
    const label = button.textContent;
    let timeout;
    button.hidden = false;
    button.setAttribute("aria-live", "polite");
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(value);
        button.textContent = "Copied";
      } catch {
        window.prompt("Copy this text", value);
      }
      clearTimeout(timeout);
      timeout = setTimeout(() => { button.textContent = label; }, 1800);
    };
  }

  const promptButton = document.querySelector("#prompt");
  if (promptButton) {
    copyAction(promptButton, "Use the zbrain MCP tool memory_ask to look up the deployment decision in the current workspace. Cite approved claims and their sources. If the status is gap or blocked, explain what is missing or conflicting. Do not modify the workspace or approve claims.");
    const switcher = document.querySelector(".switcher");
    switcher.hidden = false;
    const buttons = switcher.querySelectorAll("button");
    for (const button of buttons) {
      button.onclick = () => {
        for (const item of buttons) {
          item.setAttribute("aria-pressed", String(button === item));
          const panel = document.getElementById(item.dataset.show);
          panel.closest(".snippet").hidden = item !== button;
        }
      };
    }
  }

  for (const pre of document.querySelectorAll("pre")) {
    const wrapper = document.createElement("div");
    wrapper.className = "snippet";
    pre.before(wrapper);
    const button = document.createElement("button");
    button.className = "copy";
    button.setAttribute("aria-label", "Copy code");
    button.title = "Copy code";
    wrapper.append(pre, button);
    copyAction(button, pre.textContent);
  }
  document.querySelector(".switcher button")?.click();

  // Static ordered dithering. Fade the field before it reaches the text column.
  const canvas = document.querySelector("#dither");
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const bayer = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
  function draw() {
    const w = document.documentElement.clientWidth;
    const h = innerHeight;
    const scale = Math.min(devicePixelRatio, 2);
    canvas.width = w * scale;
    canvas.height = h * scale;
    canvas.style.width = w + "px";
    canvas.style.height = h + "px";
    ctx.scale(scale, scale);
    ctx.font = "10px monospace";
    ctx.fillStyle = "#242424";
    const glyphs = "  ..:;=+*#@";
    for (let j = 0; j * 12 < h + 12; j++) {
      for (let i = 0; i * 8 < w; i++) {
        const x = i * 8, y = j * 12;
        const edge = Math.min(x, w - x);
        const fade = Math.max(0, 1 - edge / Math.max(16, w / 2 - 318));
        const top = Math.max(0, 1 - y / (w < 680 ? 48 : 96));
        if (!fade && !top) continue;
        const wave = Math.sin(x / 95 + Math.sin(y / 83) * 2.4) + Math.cos(y / 110 - x / 64);
        const density = .48 + .23 * wave + .12 * Math.cos(x / 21 + y / 35);
        const threshold = bayer[(i % 4) + 4 * (j % 4)] / 16;
        const index = Math.min(10, Math.max(0, Math.floor(density * 9 + threshold)));
        ctx.globalAlpha = .22 * Math.max(fade * fade, .52 * top);
        ctx.fillText(glyphs[index], x, y);
      }
    }
  }
  draw();
  let frame;
  window.addEventListener("resize", () => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(draw);
  });
})();
