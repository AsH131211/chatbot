"use strict";

const get = (id) => document.getElementById(id);
const appShell = get("app-shell");
const promptBox = get("prompt");
const messages = get("messages");
const scrollArea = get("scroll");
const selected = new Set();
const files = new Map();

function safeGet(storage, key, fallback = "") {
  try {
    return storage.getItem(key) ?? fallback;
  } catch (_) {
    return fallback;
  }
}

function safeSet(storage, key, value) {
  try {
    storage.setItem(key, value);
  } catch (_) {
    // Ignore storage restrictions in sandboxed previews.
  }
}

const startInSettings = new URLSearchParams(location.search).has("settings");
const token = location.hash.slice(1);
if (/^[0-9a-f]{64}$/.test(token)) {
  safeSet(sessionStorage, "jarvis-access", token);
  try {
    history.replaceState(null, "", "/");
  } catch (_) {
    // Ignore when running on static file URLs.
  }
}
const access = safeGet(sessionStorage, "jarvis-access", "");

let request = null;
let workspaceMode = "chat";
let speak = false;
let audioGeneration = 0;
let audioPlayer = null;
let speechRequest = null;
let speechQueue = Promise.resolve();
let stickToBottom = true;
let recorder = null;
let recordTimer = null;
let recordTick = null;
let pulseBoost = 0;

const SVG_NS = "http://www.w3.org/2000/svg";

function element(name, className, text) {
  const node = document.createElement(name);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function svgIcon(paths, viewBox = "0 0 24 24") {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", viewBox);
  svg.setAttribute("aria-hidden", "true");
  for (const spec of paths) {
    const child = document.createElementNS(SVG_NS, spec.tag || "path");
    for (const [k, v] of Object.entries(spec)) {
      if (k !== "tag") child.setAttribute(k, String(v));
    }
    svg.append(child);
  }
  return svg;
}

const ICONS = {
  copy: () => svgIcon([
    { tag: "rect", x: 9, y: 9, width: 13, height: 13, rx: 2 },
    { d: "M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" }
  ]),
  speak: () => svgIcon([
    { tag: "polygon", points: "11 5 6 9 2 9 2 15 6 15 11 19 11 5" },
    { d: "M15.54 8.46a5 5 0 0 1 0 7.07" }
  ]),
  chevron: () => svgIcon([{ d: "M6 9l6 6 6-6" }]),
  shield: () => svgIcon([{ d: "M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" }]),
  alert: () => svgIcon([
    { tag: "circle", cx: 12, cy: 12, r: 10 },
    { d: "M12 8v4M12 16h.01" }
  ])
};

/* ---------------- Ambient Zen Particles ---------------- */

(function initParticles() {
  const canvas = get("zen-particles");
  const toggleBtn = get("particles-toggle");
  const ctx = canvas?.getContext("2d");
  if (!canvas || !ctx) return;

  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  let enabled = safeGet(localStorage, "jarvis-particles", "on") !== "off";
  let width = 0;
  let height = 0;
  let dpr = 1;
  let particles = [];
  let rafId = null;
  let pointer = { x: -9999, y: -9999, active: false };

  function seedParticles() {
    const count = Math.max(44, Math.min(92, Math.floor((width * height) / 16500)));
    particles = Array.from({ length: count }, (_, idx) => {
      const baseVx = (Math.random() - 0.5) * 0.16;
      const baseVy = -(0.12 + Math.random() * 0.24);
      return {
        x: Math.random() * width,
        y: Math.random() * height,
        r: 1.0 + Math.random() * 1.35,
        vx: baseVx,
        vy: baseVy,
        baseVx,
        baseVy,
        alpha: 0.24 + Math.random() * 0.34,
        phase: Math.random() * Math.PI * 2,
        tint: idx % 4 === 0 ? "147, 197, 253" : "232, 236, 246"
      };
    });
  }

  function resize() {
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    width = window.innerWidth;
    height = window.innerHeight;
    canvas.width = Math.floor(width * dpr);
    canvas.height = Math.floor(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    seedParticles();
    if (reducedMotion.matches) drawFrame(0);
  }

  function drawFrame(time) {
    ctx.clearRect(0, 0, width, height);
    if (!enabled) return;

    pulseBoost = Math.max(0, pulseBoost * 0.94);
    const energized = Boolean(request || recorder) ? 1 : 0;
    const speedScale = 1 + energized * 0.75 + pulseBoost * 0.6;
    const pointerRadius = 150;
    const pointerRadiusSq = pointerRadius * pointerRadius;

    for (let i = 0; i < particles.length; i++) {
      const p = particles[i];
      let pointerProximity = 0;

      if (!reducedMotion.matches) {
        p.phase += 0.01 * speedScale;
        const targetVx = p.baseVx * speedScale + Math.sin(p.phase) * 0.14;
        const targetVy = p.baseVy * speedScale;

        p.vx += (targetVx - p.vx) * 0.04;
        p.vy += (targetVy - p.vy) * 0.04;

        if (pointer.active) {
          const dx = p.x - pointer.x;
          const dy = p.y - pointer.y;
          const distSq = dx * dx + dy * dy;
          if (distSq > 1 && distSq < pointerRadiusSq) {
            const dist = Math.sqrt(distSq);
            pointerProximity = 1 - dist / pointerRadius;
            const push = pointerProximity * 0.42;
            p.vx += (dx / dist) * push;
            p.vy += (dy / dist) * push;
          }
        }

        const maxVel = 2.6;
        p.vx = Math.max(-maxVel, Math.min(maxVel, p.vx));
        p.vy = Math.max(-maxVel, Math.min(maxVel, p.vy));
        p.x += p.vx;
        p.y += p.vy;

        if (p.y < -14) {
          p.y = height + 14;
          p.x = Math.random() * width;
        } else if (p.y > height + 14) {
          p.y = -14;
          p.x = Math.random() * width;
        }
        if (p.x < -14) p.x = width + 14;
        else if (p.x > width + 14) p.x = -14;
      }

      const twinkle = 0.76 + 0.24 * Math.sin(p.phase * 1.2 + time * 0.0006);
      const a = Math.min(0.85, p.alpha * twinkle + pointerProximity * 0.38 + energized * 0.12);
      const r = p.r + pointerProximity * 1.1;

      if (pointerProximity > 0.1) {
        ctx.beginPath();
        ctx.arc(p.x, p.y, r * 2.6, 0, Math.PI * 2);
        ctx.fillStyle = "rgba(" + p.tint + ", " + (pointerProximity * 0.14).toFixed(3) + ")";
        ctx.fill();
      }

      ctx.beginPath();
      ctx.arc(p.x, p.y, r, 0, Math.PI * 2);
      ctx.fillStyle = "rgba(" + p.tint + ", " + a.toFixed(3) + ")";
      ctx.fill();

      // Draw faint filament links near pointer and close pairs
      if (pointer.active && pointerProximity > 0.05) {
        ctx.beginPath();
        ctx.moveTo(p.x, p.y);
        ctx.lineTo(pointer.x, pointer.y);
        ctx.strokeStyle = "rgba(147, 197, 253, " + (pointerProximity * 0.18).toFixed(3) + ")";
        ctx.lineWidth = 0.7;
        ctx.stroke();
      }

      for (let j = i + 1; j < particles.length; j++) {
        const q = particles[j];
        const dx = p.x - q.x;
        const dy = p.y - q.y;
        const d2 = dx * dx + dy * dy;
        if (d2 < 9600) {
          const lineAlpha = (1 - d2 / 9600) * (0.065 + pointerProximity * 0.12 + energized * 0.04);
          ctx.beginPath();
          ctx.moveTo(p.x, p.y);
          ctx.lineTo(q.x, q.y);
          ctx.strokeStyle = "rgba(210, 224, 248, " + lineAlpha.toFixed(3) + ")";
          ctx.lineWidth = 0.65;
          ctx.stroke();
        }
      }
    }
  }

  function loop(time) {
    if (!enabled || document.hidden || reducedMotion.matches) {
      rafId = null;
      return;
    }
    drawFrame(time);
    rafId = requestAnimationFrame(loop);
  }

  function syncParticlesState() {
    canvas.classList.toggle("off", !enabled);
    toggleBtn?.setAttribute("aria-pressed", String(enabled));
    if (enabled && !reducedMotion.matches && !document.hidden) {
      if (!rafId) rafId = requestAnimationFrame(loop);
    } else {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = null;
      }
      if (enabled && reducedMotion.matches) drawFrame(0);
      else ctx.clearRect(0, 0, width, height);
    }
  }

  toggleBtn?.addEventListener("click", () => {
    enabled = !enabled;
    safeSet(localStorage, "jarvis-particles", enabled ? "on" : "off");
    syncParticlesState();
  });

  window.addEventListener("resize", resize);
  document.addEventListener("visibilitychange", syncParticlesState);
  reducedMotion.addEventListener?.("change", syncParticlesState);

  window.addEventListener("pointermove", (event) => {
    pointer.x = event.clientX;
    pointer.y = event.clientY;
    pointer.active = true;
  }, { passive: true });
  window.addEventListener("pointerleave", () => {
    pointer.active = false;
  });

  resize();
  syncParticlesState();
})();

/* ---------------- Utilities ---------------- */

function formatChars(count) {
  if (count >= 1000) return (count / 1000).toFixed(1).replace(/\.0$/, "") + "k chars";
  return count + " chars";
}

function fileExtension(name) {
  const match = name.match(/\.([a-z0-9]{1,5})$/i);
  return match ? match[1].toUpperCase() : "TXT";
}

function greetingPhrase() {
  const hour = new Date().getHours();
  if (hour < 12) return "Good morning.";
  if (hour < 18) return "Good afternoon.";
  return "Good evening.";
}

async function copyText(text, button, defaultLabel = "Copy") {
  try {
    await navigator.clipboard.writeText(text);
    button.classList.add("copied");
    const label = button.querySelector("span");
    if (label) label.textContent = "Copied";
    setTimeout(() => {
      button.classList.remove("copied");
      if (label) label.textContent = defaultLabel;
    }, 1600);
  } catch (_) {
    get("request-status").textContent = "Clipboard access unavailable.";
  }
}

/* ---------------- API & Session ---------------- */

async function api(path, options = {}) {
  const headers = new Headers(options.headers);
  headers.set("Authorization", "Bearer " + access);
  const response = await fetch(path, { ...options, headers, cache: "no-store" });
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    throw new Error(error.error || (response.status === 401
      ? "Open JARVIS again with ./jarvis.sh to reconnect."
      : "Request failed (" + response.status + ")."));
  }
  return response;
}

const post = (body, signal) => ({
  method: "POST",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(body),
  signal
});

function setConnectionState(state, text) {
  const pill = get("connection-pill");
  pill.classList.remove("ready", "offline");
  if (state) pill.classList.add(state);
  get("connection").textContent = text;
}

let sessionConnection;
let sessionPageOpen = true;
function connectSession() {
  if (!access || !sessionPageOpen || sessionConnection) return;
  const connection = new AbortController();
  sessionConnection = connection;
  (async () => {
    const response = await api("/api/session", { signal: connection.signal });
    setConnectionState("ready", "Connected");
    const reader = response.body.getReader();
    while (!(await reader.read()).done) continue;
  })().catch(() => {
    if (sessionPageOpen) setConnectionState("offline", "Reconnecting…");
  }).finally(() => {
    if (sessionConnection === connection) {
      sessionConnection = undefined;
      setTimeout(connectSession, 2000);
    }
  });
}

window.addEventListener("pageshow", () => {
  sessionPageOpen = true;
  connectSession();
});
window.addEventListener("pagehide", () => {
  sessionPageOpen = false;
  sessionConnection?.abort();
  sessionConnection = undefined;
});
connectSession();

/* ---------------- Zen Drawer ---------------- */

function setDrawer(open) {
  appShell.classList.toggle("sidebar-open", open);
  get("sidebar-backdrop").hidden = !open;
  get("sidebar").setAttribute("aria-hidden", String(!open));
  get("sidebar-toggle").setAttribute("aria-expanded", String(open));
}

function closeDrawer() {
  setDrawer(false);
}

get("sidebar-toggle").addEventListener("click", (event) => {
  event.stopPropagation();
  setDrawer(!appShell.classList.contains("sidebar-open"));
});
get("sidebar-close").addEventListener("click", closeDrawer);
get("sidebar-backdrop").addEventListener("click", closeDrawer);

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && appShell.classList.contains("sidebar-open")) {
    closeDrawer();
  }
});

/* ---------------- Files & Attachments ---------------- */

function updateAttachmentWarning() {
  const warning = get("attachment-warning");
  const bar = get("attachment-bar");
  const hasSelected = selected.size > 0;
  warning.hidden = !(hasSelected && workspaceMode !== "chat");
  bar.hidden = !hasSelected;
}

function updateFiles() {
  const list = get("file-list");
  const chips = get("selected");
  const empty = get("file-empty");
  list.replaceChildren();
  chips.replaceChildren();
  get("file-count").textContent = files.size ? files.size + "/12" : "";
  empty.hidden = files.size > 0;

  for (const file of files.values()) {
    const isSelected = selected.has(file.id);
    const row = element("div", "file-row" + (isSelected ? " selected" : ""));

    const select = element("button", "file-select");
    select.type = "button";
    select.title = file.name + " · " + file.characters.toLocaleString() + " readable characters";
    select.setAttribute("aria-pressed", String(isSelected));

    const ext = element("span", "file-ext", fileExtension(file.name));
    const meta = element("span", "file-meta");
    meta.append(
      element("span", "file-name", file.name),
      element("span", "file-chars", formatChars(file.characters))
    );
    select.append(ext, meta);

    select.addEventListener("click", () => {
      if (selected.has(file.id)) selected.delete(file.id);
      else if (selected.size < 4) selected.add(file.id);
      else {
        get("upload-status").textContent = "Attach up to four files per message.";
        return;
      }
      updateFiles();
    });

    const remove = element("button", "file-remove", "×");
    remove.type = "button";
    remove.setAttribute("aria-label", "Remove " + file.name);
    remove.addEventListener("click", async () => {
      try {
        await api("/api/uploads/" + file.id, { method: "DELETE" });
        files.delete(file.id);
        selected.delete(file.id);
        updateFiles();
      } catch (error) {
        get("upload-status").textContent = error.message;
      }
    });

    row.append(select, remove);
    list.append(row);

    if (isSelected) {
      const chip = element("button", "", file.name + " ×");
      chip.type = "button";
      chip.title = "Detach " + file.name;
      chip.addEventListener("click", () => {
        selected.delete(file.id);
        updateFiles();
      });
      chips.append(chip);
    }
  }
  updateAttachmentWarning();
}

async function refreshFiles() {
  const data = await (await api("/api/uploads")).json();
  files.clear();
  for (const file of data) files.set(file.id, file);
  for (const id of selected) if (!files.has(id)) selected.delete(id);
  updateFiles();
}

async function upload(input) {
  const status = get("upload-status");
  for (const file of input) {
    status.textContent = "Reading " + file.name + "…";
    try {
      if (file.size > 4 * 1024 * 1024) throw new Error("File exceeds 4 MiB.");
      const result = await (await api("/api/uploads?" + new URLSearchParams({ name: file.name }), {
        method: "POST",
        headers: { "Content-Type": "application/octet-stream" },
        body: file
      })).json();
      files.set(result.id, result);
      chooseWorkspace("chat");
      if (selected.size < 4) selected.add(result.id);
      status.textContent = file.name + " added";
      updateFiles();
    } catch (error) {
      status.textContent = file.name + " · " + error.message;
    }
  }
}

get("switch-to-chat-btn").addEventListener("click", () => chooseWorkspace("chat"));
get("detach-all-btn").addEventListener("click", () => {
  selected.clear();
  updateFiles();
});

/* ---------------- Scroll Management ---------------- */

function updateScrollButton() {
  const distance = scrollArea.scrollHeight - scrollArea.scrollTop - scrollArea.clientHeight;
  stickToBottom = distance < 72;
  get("scroll-bottom-btn").hidden = distance < 140;
}

scrollArea.addEventListener("scroll", updateScrollButton, { passive: true });
get("scroll-bottom-btn").addEventListener("click", () => {
  stickToBottom = true;
  scrollArea.scrollTop = scrollArea.scrollHeight;
  get("scroll-bottom-btn").hidden = true;
});

function scrollBottom(force = false) {
  if (force) stickToBottom = true;
  if (stickToBottom) {
    scrollArea.scrollTop = scrollArea.scrollHeight;
  }
  updateScrollButton();
}

/* ---------------- Safe Markdown & Syntax Highlighter ---------------- */

function safeHttpUrl(raw) {
  try {
    const parsed = new URL(raw);
    return ["http:", "https:"].includes(parsed.protocol) ? parsed : null;
  } catch (_) {
    return null;
  }
}

function highlightSource(targetMessage, sourceId, active) {
  if (!targetMessage) return;
  const card = targetMessage.querySelector('.source-card[data-source-id="' + sourceId + '"]');
  if (card) card.classList.toggle("highlight", active);
}

function appendInline(parent, text, sources, targetMessage) {
  const pattern = /(`[^`\n]+`|\*\*[^*\n]+\*\*|\*[^*\n]+\*|\[[^\]\n]+\]\(https?:\/\/[^\s)]+\)|\[\d+\])/g;
  let cursor = 0;
  let match;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > cursor) {
      parent.append(document.createTextNode(text.slice(cursor, match.index)));
    }
    const tokenText = match[0];
    if (tokenText.startsWith("`") && tokenText.endsWith("`")) {
      parent.append(element("code", "inline-code", tokenText.slice(1, -1)));
    } else if (tokenText.startsWith("**") && tokenText.endsWith("**")) {
      const strong = element("strong");
      appendInline(strong, tokenText.slice(2, -2), sources, targetMessage);
      parent.append(strong);
    } else if (tokenText.startsWith("*") && tokenText.endsWith("*")) {
      const em = element("em");
      appendInline(em, tokenText.slice(1, -1), sources, targetMessage);
      parent.append(em);
    } else if (tokenText.startsWith("[") && tokenText.includes("](")) {
      const splitIdx = tokenText.indexOf("](");
      const label = tokenText.slice(1, splitIdx);
      const url = safeHttpUrl(tokenText.slice(splitIdx + 2, -1));
      if (url) {
        const link = element("a", "md-link", label);
        link.href = url.href;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        parent.append(link);
      } else {
        parent.append(document.createTextNode(tokenText));
      }
    } else if (/^\[\d+\]$/.test(tokenText)) {
      const id = Number(tokenText.slice(1, -1));
      if (sources && sources.has(id)) {
        const src = sources.get(id);
        const link = element("a", "citation", String(id));
        link.href = src.url;
        link.title = src.title;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        link.addEventListener("mouseenter", () => highlightSource(targetMessage, id, true));
        link.addEventListener("mouseleave", () => highlightSource(targetMessage, id, false));
        parent.append(link);
      } else {
        parent.append(element("span", "citation", String(id)));
      }
    } else {
      parent.append(document.createTextNode(tokenText));
    }
    cursor = pattern.lastIndex;
  }
  if (cursor < text.length) {
    parent.append(document.createTextNode(text.slice(cursor)));
  }
}

function appendHighlightedCode(container, codeText) {
  const tokenPattern = /(\/\/[^\n]*|\/\*[\s\S]*?\*\/|#[^\n]*|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`|\b(?:const|let|var|fn|pub|struct|enum|impl|use|mod|async|await|def|class|return|if|else|elif|for|while|loop|match|switch|case|break|continue|import|from|export|default|try|catch|throw|new|true|false|null|nil|None|True|False|self|Self|mut|ref|type|interface)\b|\b\d+(?:\.\d+)?\b)/g;
  let cursor = 0;
  let match;
  while ((match = tokenPattern.exec(codeText)) !== null) {
    if (match.index > cursor) {
      container.append(document.createTextNode(codeText.slice(cursor, match.index)));
    }
    const tok = match[0];
    let cls = "tok-kw";
    if (tok.startsWith("//") || tok.startsWith("/*") || tok.startsWith("#")) cls = "tok-com";
    else if (tok.startsWith('"') || tok.startsWith("'") || tok.startsWith("`")) cls = "tok-str";
    else if (/^\d/.test(tok)) cls = "tok-num";
    container.append(element("span", cls, tok));
    cursor = tokenPattern.lastIndex;
  }
  if (cursor < codeText.length) {
    container.append(document.createTextNode(codeText.slice(cursor)));
  }
}

function createCodeBlock(lang, codeText) {
  const wrapper = element("div", "code-block");
  const head = element("div", "code-head");
  head.append(element("span", "code-lang", lang || "code"));

  const copy = element("button", "copy-btn");
  copy.type = "button";
  copy.append(ICONS.copy(), element("span", "", "Copy"));
  copy.addEventListener("click", () => copyText(codeText, copy));
  head.append(copy);

  const pre = element("pre");
  const code = element("code");
  appendHighlightedCode(code, codeText);
  pre.append(code);
  wrapper.append(head, pre);
  return wrapper;
}

function renderMarkdownBlocks(container, text, sources, targetMessage) {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    if (!line.trim()) {
      i++;
      continue;
    }

    const headingMatch = line.match(/^(#{1,4})\s+(.*)$/);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const heading = element("h" + level);
      appendInline(heading, headingMatch[2].trim(), sources, targetMessage);
      container.append(heading);
      i++;
      continue;
    }

    if (/^\s*(?:---+|\*\*\*+|___+)\s*$/.test(line)) {
      container.append(element("hr"));
      i++;
      continue;
    }

    if (/^\s*>\s?/.test(line)) {
      const quoteLines = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        quoteLines.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      const quote = element("blockquote");
      renderMarkdownBlocks(quote, quoteLines.join("\n"), sources, targetMessage);
      container.append(quote);
      continue;
    }

    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?(?:\s*:?-+:?\s*\|)+\s*:?-+:?\s*\|?\s*$/.test(lines[i + 1])
    ) {
      const splitRow = (row) => row.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
      const headers = splitRow(line);
      i += 2;
      const wrap = element("div", "table-wrap");
      const table = element("table");
      const thead = element("thead");
      const headTr = element("tr");
      for (const h of headers) {
        const th = element("th");
        appendInline(th, h, sources, targetMessage);
        headTr.append(th);
      }
      thead.append(headTr);
      table.append(thead);

      const tbody = element("tbody");
      while (i < lines.length && lines[i].includes("|") && lines[i].trim()) {
        const cols = splitRow(lines[i]);
        const tr = element("tr");
        for (let c = 0; c < headers.length; c++) {
          const td = element("td");
          appendInline(td, cols[c] || "", sources, targetMessage);
          tr.append(td);
        }
        tbody.append(tr);
        i++;
      }
      table.append(tbody);
      wrap.append(table);
      container.append(wrap);
      continue;
    }

    const ulMatch = line.match(/^\s*[-*+]\s+(.*)$/);
    const olMatch = line.match(/^\s*\d+\.\s+(.*)$/);
    if (ulMatch || olMatch) {
      const ordered = Boolean(olMatch);
      const list = element(ordered ? "ol" : "ul");
      const itemPattern = ordered ? /^\s*\d+\.\s+(.*)$/ : /^\s*[-*+]\s+(.*)$/;
      while (i < lines.length) {
        const match = lines[i].match(itemPattern);
        if (!match) break;
        const li = element("li");
        appendInline(li, match[1], sources, targetMessage);
        list.append(li);
        i++;
      }
      container.append(list);
      continue;
    }

    const paraLines = [];
    while (
      i < lines.length &&
      lines[i].trim() &&
      !/^(#{1,4})\s+/.test(lines[i]) &&
      !/^\s*(?:---+|\*\*\*+|___+)\s*$/.test(lines[i]) &&
      !/^\s*>\s?/.test(lines[i]) &&
      !/^\s*[-*+]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i])
    ) {
      paraLines.push(lines[i]);
      i++;
    }
    const p = element("p");
    paraLines.forEach((pLine, idx) => {
      if (idx > 0) p.append(element("br"));
      appendInline(p, pLine, sources, targetMessage);
    });
    container.append(p);
  }
}

function renderMarkdown(container, rawText, sources, targetMessage) {
  container.replaceChildren();
  const segments = rawText.split("```");
  for (let idx = 0; idx < segments.length; idx++) {
    const segment = segments[idx];
    if (idx % 2 === 1) {
      const firstNewline = segment.indexOf("\n");
      const lang = firstNewline === -1 ? "" : segment.slice(0, firstNewline).trim();
      const code = (firstNewline === -1 ? segment : segment.slice(firstNewline + 1)).replace(/\n$/, "");
      container.append(createCodeBlock(lang, code));
    } else if (segment) {
      renderMarkdownBlocks(container, segment, sources, targetMessage);
    }
  }
}

/* ---------------- Messages, Activity, Sources & Confirmations ---------------- */

function addUserMessage(text, attachedIds = []) {
  get("welcome").hidden = true;
  const item = element("article", "message user");

  if (attachedIds.length) {
    const attachRow = element("div", "user-attachments");
    for (const id of attachedIds) {
      const file = files.get(id);
      if (file) attachRow.append(element("span", "user-file-chip", file.name));
    }
    if (attachRow.childElementCount) item.append(attachRow);
  }

  item.append(element("div", "body", text));
  messages.append(item);
  scrollBottom(true);
  return item;
}

function createAssistantTurn(modeLabel) {
  get("welcome").hidden = true;
  const item = element("article", "message assistant streaming");

  const head = element("div", "assistant-head");
  const dot = element("span", "assistant-dot");
  dot.setAttribute("aria-hidden", "true");

  const statusBadge = element("span", "streaming-badge", "Thinking…");
  head.append(dot, element("span", "role-name", "JARVIS"));
  if (modeLabel && modeLabel !== "Chat") {
    head.append(element("span", "msg-mode", "· " + modeLabel));
  }
  head.append(statusBadge);

  const shell = element("div", "assistant-shell");
  const body = element("div", "body");
  shell.append(body);
  item.append(head, shell);
  messages.append(item);
  scrollBottom(true);

  return {
    item,
    shell,
    body,
    statusBadge,
    rawText: "",
    cardText: "",
    sources: new Map(),
    activityPanel: null,
    activitySteps: null,
    activitySummaryText: null,
    stepCount: 0,
    rafPending: false
  };
}

function addActivity(turn, title, detail) {
  if (!turn.activityPanel) {
    const details = element("details", "activity-panel live");
    details.open = true;
    const summary = element("summary", "activity-summary");
    const dot = element("span", "activity-dot");
    dot.setAttribute("aria-hidden", "true");
    const summaryText = element("span", "", title);
    const chevron = ICONS.chevron();
    chevron.classList.add("activity-chevron");
    summary.append(dot, summaryText, chevron);

    const steps = element("div", "activity-steps");
    details.append(summary, steps);
    turn.shell.insertBefore(details, turn.body);

    turn.activityPanel = details;
    turn.activitySteps = steps;
    turn.activitySummaryText = summaryText;
  }

  turn.stepCount++;
  turn.activitySummaryText.textContent = title + " · " + turn.stepCount + (turn.stepCount === 1 ? " step" : " steps");
  const step = element("div", "activity-step");
  step.append(element("strong", "", title));
  if (detail) step.append(element("span", "", detail));
  turn.activitySteps.append(step);
}

function finalizeActivity(turn, collapsed) {
  if (!turn.activityPanel) return;
  turn.activityPanel.classList.remove("live");
  turn.activitySummaryText.textContent =
    "Steps · " + turn.stepCount + (turn.stepCount === 1 ? " step" : " steps");
  if (collapsed) turn.activityPanel.open = false;
}

function appendSources(turn, sourcesList) {
  const box = element("section", "sources");
  const links = new Map();
  const grid = element("div", "sources-grid");

  sourcesList.forEach((source, index) => {
    const parsed = safeHttpUrl(source.url);
    if (!parsed) return;
    const id = source.id ?? index + 1;
    const host = parsed.hostname.replace(/^www\./, "");
    links.set(id, { title: source.title, url: parsed.href });

    const card = element("a", "source-card");
    card.href = parsed.href;
    card.target = "_blank";
    card.rel = "noopener noreferrer";
    card.dataset.sourceId = String(id);

    const top = element("div", "source-top");
    const domain = element("span", "source-domain");
    domain.append(
      element("span", "source-avatar", host.slice(0, 1)),
      element("span", "source-host", host)
    );
    top.append(domain, element("span", "source-num", String(id)));

    card.append(top, element("div", "source-title", source.title || host));
    grid.append(card);
  });

  if (links.size) {
    box.append(element("div", "sources-head", "Sources · " + links.size), grid);
    turn.shell.append(box);
  }
  return links;
}

function confirmAction(turn, data) {
  const card = element("div", "confirmation");
  const head = element("div", "confirmation-head");
  head.append(ICONS.shield(), element("span", "", "Approval required"));

  const pre = element("pre", "", data.description);
  const actions = element("div", "confirmation-actions");

  const yes = element("button", "btn-approve", "Approve & run");
  const no = element("button", "btn-secondary compact", "Dismiss");
  const status = element("span", "confirmation-status");
  yes.type = no.type = "button";

  async function decide(path, body, label) {
    if (request) return;
    yes.disabled = no.disabled = true;
    status.textContent = label;
    await requestReply(path, body, createAssistantTurn("Agent"), false);
  }

  yes.addEventListener("click", () => decide("/api/confirm", { id: data.id }, "Approved"));
  no.addEventListener("click", () => decide("/api/cancel", {}, "Dismissed"));

  actions.append(yes, no, status);
  card.append(head, pre, actions);
  turn.shell.append(card);
}

function appendAssistantFooter(turn) {
  const content = (turn.rawText || turn.cardText || "").trim();
  if (!content) return;
  const actions = element("div", "message-actions");

  const copy = element("button", "msg-action-btn");
  copy.type = "button";
  copy.append(ICONS.copy(), element("span", "", "Copy"));
  copy.addEventListener("click", () => copyText(content, copy));

  const speakBtn = element("button", "msg-action-btn");
  speakBtn.type = "button";
  speakBtn.append(ICONS.speak(), element("span", "", "Speak"));
  speakBtn.addEventListener("click", () => {
    stopSpeech();
    queueSpeech(content.slice(0, 360), true);
  });

  actions.append(copy, speakBtn);
  turn.shell.append(actions);
}

function scheduleMarkdownRender(turn) {
  if (turn.rafPending) return;
  turn.rafPending = true;
  requestAnimationFrame(() => {
    turn.rafPending = false;
    renderMarkdown(turn.body, turn.rawText, turn.sources, turn.item);
    scrollBottom();
  });
}

/* ---------------- Speech ---------------- */

function stopSpeech() {
  audioGeneration++;
  speechRequest?.abort();
  if (audioPlayer) {
    audioPlayer.pause();
    audioPlayer.dispatchEvent(new Event("ended"));
  }
  speechQueue = Promise.resolve();
  if (!request) get("stop").hidden = true;
}

function queueSpeech(text, force = false) {
  text = text.replace(/(?:https?:\/\/\S+|\[\d+\]|[*#`])/g, "").trim();
  if ((!speak && !force) || !text) return;
  const generation = audioGeneration;
  speechQueue = speechQueue.then(async () => {
    if ((!speak && !force) || generation !== audioGeneration) return;
    const current = new AbortController();
    speechRequest = current;
    get("stop").hidden = false;
    try {
      const response = await api("/api/speech", post({ text: text.slice(0, 360) }, current.signal));
      const blob = await response.blob();
      if (generation !== audioGeneration) return;
      const url = URL.createObjectURL(blob);
      const player = new Audio(url);
      audioPlayer = player;
      try {
        const ended = new Promise((resolve) => {
          player.addEventListener("ended", resolve, { once: true });
          player.addEventListener("error", resolve, { once: true });
        });
        await player.play();
        await ended;
      } finally {
        if (audioPlayer === player) audioPlayer = null;
        URL.revokeObjectURL(url);
      }
    } catch (error) {
      if (error.name !== "AbortError" && generation === audioGeneration) {
        get("request-status").textContent = "Speech · " + error.message;
      }
    } finally {
      if (speechRequest === current) speechRequest = null;
      if (!request && !audioPlayer && !speechRequest) get("stop").hidden = true;
    }
  });
}

/* ---------------- Streaming Request Engine ---------------- */

async function readEvents(response, callback) {
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      pending += decoder.decode(value, { stream: true });
      const lines = pending.split("\n");
      pending = lines.pop();
      for (const line of lines) if (line) callback(JSON.parse(line));
    }
  } finally {
    reader.releaseLock();
  }
}

function showError(turn, message) {
  const box = element("div", "error");
  box.append(ICONS.alert(), element("span", "", message));
  turn.shell.append(box);
}

function syncSendButton() {
  get("send").disabled = Boolean(request) || !promptBox.value.trim();
}

async function requestReply(path, data, turn, allowCardSpeech) {
  if (request) return;
  const controller = new AbortController();
  request = controller;
  stopSpeech();
  syncSendButton();
  get("stop").hidden = false;
  get("request-status").textContent = "Thinking…";

  let buffered = "";
  let complete = false;
  let failed = false;
  let hasConfirmation = false;

  try {
    const response = await api(path, post(data, controller.signal));
    await readEvents(response, (event) => {
      switch (event.event) {
        case "activity": {
          const title = event.data?.title || "Working";
          const detail = event.data?.detail || "";
          turn.statusBadge.textContent = title;
          get("request-status").textContent = title + "…";
          addActivity(turn, title, detail);
          break;
        }
        case "text": {
          turn.statusBadge.textContent = "";
          turn.rawText += event.data;
          scheduleMarkdownRender(turn);
          if (speak) {
            buffered += event.data;
            const split = buffered.match(/^(.{12,220}?[.!?](?:\s|$)|.{95,180}\s)/s);
            if (split) {
              queueSpeech(split[0]);
              buffered = buffered.slice(split[0].length);
            }
          } else {
            buffered = "";
          }
          break;
        }
        case "card": {
          turn.cardText = event.data;
          turn.body.replaceChildren();
          turn.body.append(element("div", "card-output", event.data));
          if (allowCardSpeech && event.data.length <= 240) queueSpeech(event.data);
          break;
        }
        case "sources": {
          turn.sources = appendSources(turn, event.data);
          break;
        }
        case "confirmation": {
          hasConfirmation = true;
          confirmAction(turn, event.data);
          break;
        }
        case "error": {
          failed = true;
          showError(turn, event.data);
          break;
        }
        case "done": {
          complete = true;
          break;
        }
      }
      scrollBottom();
    });

    if (!failed && !complete) throw new Error("The response ended before completion.");
    if (!failed && complete) {
      if (turn.rawText) {
        renderMarkdown(turn.body, turn.rawText, turn.sources, turn.item);
      }
      queueSpeech(buffered);
    }
    get("request-status").textContent = "";
  } catch (error) {
    if (error.name === "AbortError") {
      get("request-status").textContent = "Stopped";
    } else {
      failed = true;
      showError(turn, error.message);
      get("request-status").textContent = "";
    }
  } finally {
    request = null;
    turn.item.classList.remove("streaming");
    turn.statusBadge.remove();
    finalizeActivity(turn, !failed && !hasConfirmation && Boolean(turn.rawText || turn.cardText));
    appendAssistantFooter(turn);
    syncSendButton();
    get("stop").hidden = !audioPlayer && !speechRequest;
    scrollBottom();
  }
}

/* ---------------- Composer, Auto-resize & Slash Commands ---------------- */

const SLASH_COMMANDS = [
  { cmd: "/web ", desc: "Search the web and cite sources", submit: false },
  { cmd: "/agent ", desc: "Execute a task using enabled tools", submit: false },
  { cmd: "/read ", desc: "Read a file inside the workspace", submit: false },
  { cmd: "/terminal ", desc: "Run a read-only sandbox command", submit: false },
  { cmd: "/forget", desc: "Clear memory and reset conversation", submit: true }
];

let slashIndex = 0;

function resizePrompt() {
  promptBox.style.height = "auto";
  promptBox.style.height = Math.min(promptBox.scrollHeight, 200) + "px";
  const len = promptBox.value.length;
  const counter = get("char-count");
  if (len > 2000) {
    counter.hidden = false;
    counter.textContent = len.toLocaleString() + " / 8,192";
  } else {
    counter.hidden = true;
  }
  syncSendButton();
}

function getFilteredSlashCommands() {
  const val = promptBox.value;
  if (!val.startsWith("/") || /\s/.test(val)) return [];
  const query = val.toLowerCase();
  return SLASH_COMMANDS.filter((item) => item.cmd.toLowerCase().startsWith(query));
}

function renderSlashMenu(forceShow = false) {
  const menu = get("slash-menu");
  const items = forceShow ? SLASH_COMMANDS : getFilteredSlashCommands();
  if (!items.length) {
    menu.hidden = true;
    menu.replaceChildren();
    return;
  }
  slashIndex = Math.max(0, Math.min(slashIndex, items.length - 1));
  menu.replaceChildren();
  items.forEach((item, idx) => {
    const btn = element("button", "slash-item" + (idx === slashIndex ? " active" : ""));
    btn.type = "button";
    btn.setAttribute("role", "option");
    btn.setAttribute("aria-selected", String(idx === slashIndex));
    btn.append(
      element("span", "slash-cmd", item.cmd.trim()),
      element("span", "slash-desc", item.desc)
    );
    btn.addEventListener("click", () => applySlashCommand(item));
    menu.append(btn);
  });
  menu.hidden = false;
}

function applySlashCommand(item) {
  get("slash-menu").hidden = true;
  if (item.submit && item.cmd === "/forget") {
    get("new-chat").click();
    promptBox.value = "";
    resizePrompt();
    return;
  }
  promptBox.value = item.cmd;
  resizePrompt();
  promptBox.focus();
}

promptBox.addEventListener("input", () => {
  pulseBoost = 1;
  resizePrompt();
  slashIndex = 0;
  renderSlashMenu(false);
});

get("slash-trigger").addEventListener("click", () => {
  const menu = get("slash-menu");
  if (!menu.hidden) {
    menu.hidden = true;
  } else {
    slashIndex = 0;
    renderSlashMenu(true);
    promptBox.focus();
  }
});

document.addEventListener("click", (event) => {
  const menu = get("slash-menu");
  if (!menu.hidden && !menu.contains(event.target) && event.target !== get("slash-trigger") && !get("slash-trigger").contains(event.target)) {
    menu.hidden = true;
  }
});

get("compose").addEventListener("submit", (event) => {
  event.preventDefault();
  get("slash-menu").hidden = true;
  const message = promptBox.value.trim();
  if (!message || request) return;
  if ((message.startsWith("/") || workspaceMode !== "chat") && selected.size) {
    get("request-status").textContent = "Use Chat for selected files, or detach them to run tools.";
    return;
  }
  const attachedIds = Array.from(selected);
  addUserMessage(message, attachedIds);
  promptBox.value = "";
  resizePrompt();
  const prefix = workspaceMode === "agent" ? "/agent " : workspaceMode === "research" ? "/web " : "";
  const task = message.startsWith("/") ? message : prefix + message;
  const modeLabel = message.startsWith("/web")
    ? "Research"
    : message.startsWith("/agent")
      ? "Agent"
      : modes[workspaceMode].title;
  requestReply("/api/chat", { message: task, attachments: attachedIds }, createAssistantTurn(modeLabel), !task.startsWith("/"));
});

promptBox.addEventListener("keydown", (event) => {
  const menu = get("slash-menu");
  if (!menu.hidden) {
    const items = menu.querySelectorAll(".slash-item");
    if (event.key === "ArrowDown") {
      event.preventDefault();
      slashIndex = (slashIndex + 1) % items.length;
      renderSlashMenu(promptBox.value === "" || promptBox.value === "/");
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      slashIndex = (slashIndex - 1 + items.length) % items.length;
      renderSlashMenu(promptBox.value === "" || promptBox.value === "/");
      return;
    }
    if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) {
      const list = promptBox.value.startsWith("/") ? getFilteredSlashCommands() : SLASH_COMMANDS;
      if (list[slashIndex]) {
        event.preventDefault();
        applySlashCommand(list[slashIndex]);
        return;
      }
    }
    if (event.key === "Escape") {
      event.preventDefault();
      menu.hidden = true;
      return;
    }
  }

  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    get("compose").requestSubmit();
  }
});

get("stop").addEventListener("click", () => {
  request?.abort();
  stopSpeech();
});

get("voice").addEventListener("click", () => {
  speak = !speak;
  get("voice").setAttribute("aria-pressed", String(speak));
  if (!speak) stopSpeech();
});

async function resetConversation() {
  if (request) return;
  try {
    stopSpeech();
    const response = await api("/api/reset", post({}));
    await readEvents(response, (event) => {
      if (event.event === "error") throw new Error(event.data);
    });
    messages.replaceChildren();
    selected.clear();
    updateFiles();
    get("welcome-heading").textContent = modes[workspaceMode].heading();
    get("welcome").hidden = false;
    closeDrawer();
    promptBox.focus();
  } catch (error) {
    get("request-status").textContent = error.message;
  }
}

get("new-chat").addEventListener("click", resetConversation);
get("topbar-new-chat").addEventListener("click", resetConversation);

for (const selector of ["attach", "browse"]) {
  get(selector).addEventListener("click", () => get("file-input").click());
}

get("file-input").addEventListener("change", (event) => {
  upload(Array.from(event.target.files));
  event.target.value = "";
});

/* ---------------- Drag & Drop ---------------- */

let dragDepth = 0;
const workspace = get("workspace");
workspace.addEventListener("dragenter", (event) => {
  if (!event.dataTransfer.types.includes("Files")) return;
  event.preventDefault();
  dragDepth++;
  get("drop-overlay").hidden = false;
});
workspace.addEventListener("dragover", (event) => {
  if (event.dataTransfer.types.includes("Files")) event.preventDefault();
});
workspace.addEventListener("dragleave", () => {
  dragDepth = Math.max(0, dragDepth - 1);
  if (!dragDepth) get("drop-overlay").hidden = true;
});
workspace.addEventListener("drop", (event) => {
  event.preventDefault();
  dragDepth = 0;
  get("drop-overlay").hidden = true;
  upload(Array.from(event.dataTransfer.files));
});

/* ---------------- Workspace Modes ---------------- */

const modes = {
  chat: {
    title: "Chat",
    heading: greetingPhrase,
    description: "Quiet, private intelligence on your machine.",
    placeholder: "Ask anything…"
  },
  agent: {
    title: "Agent",
    heading: () => "Quiet execution.",
    description: "Describe a task. JARVIS selects enabled tools and pauses for your approval.",
    placeholder: "Describe a task…"
  },
  research: {
    title: "Research",
    heading: () => "Deep research.",
    description: "Synthesize live web sources with inline citations.",
    placeholder: "What would you like to explore?"
  }
};

function chooseWorkspace(mode) {
  if (!modes[mode]) return;
  workspaceMode = mode;
  const view = modes[mode];
  get("mode-title").textContent = view.title;
  get("welcome-heading").textContent = view.heading();
  get("mode-description").textContent = view.description;
  promptBox.placeholder = view.placeholder;
  for (const button of document.querySelectorAll("[data-workspace]")) {
    button.setAttribute("aria-pressed", String(button.dataset.workspace === mode));
  }
  updateAttachmentWarning();
}

for (const button of document.querySelectorAll("[data-workspace]")) {
  button.addEventListener("click", () => chooseWorkspace(button.dataset.workspace));
}

chooseWorkspace("chat");

/* ---------------- Dialog Helpers ---------------- */

for (const button of document.querySelectorAll("[data-close]")) {
  button.addEventListener("click", () => get(button.dataset.close).close());
}

for (const dialog of document.querySelectorAll("dialog")) {
  dialog.addEventListener("click", (event) => {
    if (event.target === dialog) dialog.close();
  });
}

/* ---------------- Settings, Tools, MCP & Models ---------------- */

async function loadSettings() {
  return (await api("/api/settings")).json();
}

function syncSidebarBadges(config) {
  if (!config) return;
  get("tools-badge").textContent = Array.isArray(config.agent_tools) ? String(config.agent_tools.length) : "";
  get("mcp-badge").textContent = Array.isArray(config.mcp_connections) && config.mcp_connections.length
    ? String(config.mcp_connections.length)
    : "";
  const label = get("active-model-label");
  if (config.main_server_port) {
    label.textContent = "llama.cpp :" + config.main_server_port;
  } else if (config.main_model) {
    const parts = config.main_model.split("/");
    label.textContent = parts[parts.length - 1] || "Local GGUF";
  } else {
    label.textContent = "Configure model";
  }
}

async function saveSettings(config) {
  const response = await api("/api/settings", { ...post(config), method: "PUT" });
  let complete = false;
  await readEvents(response, (event) => {
    if (event.event === "error") throw new Error(event.data);
    if (event.event === "done") complete = true;
  });
  if (!complete) throw new Error("The daemon closed before applying changes.");
  syncSidebarBadges(config);
}

function switchCard(name, title, description, approval, isSelected) {
  const label = element("label", "tool-card");
  const copy = element("span", "tool-copy");
  copy.append(element("strong", "", title), element("small", "", description));
  if (approval) copy.append(element("small", "risk", "Requires confirmation"));

  const switchWrap = element("span", "switch-wrap");
  const input = element("input");
  input.type = "checkbox";
  input.value = name;
  input.checked = isSelected;
  switchWrap.append(input, element("span", "switch-track"));

  label.append(copy, switchWrap);
  return label;
}

function selectedTools(container) {
  return [...container.querySelectorAll("input:checked")].map((input) => input.value);
}

get("open-tools").addEventListener("click", async () => {
  closeDrawer();
  get("tools-dialog").showModal();
  get("tool-status").textContent = "Loading…";
  try {
    const [config, tools] = await Promise.all([
      loadSettings(),
      api("/api/tools").then((response) => response.json())
    ]);
    get("tool-grid").replaceChildren(...tools.map((tool) =>
      switchCard(tool.name, tool.title, tool.description, tool.approval, config.agent_tools.includes(tool.name))
    ));
    get("tool-status").textContent = "";
  } catch (error) {
    get("tool-status").textContent = error.message;
  }
});

get("tools-select-all").addEventListener("click", () => {
  for (const input of get("tool-grid").querySelectorAll("input[type='checkbox']")) input.checked = true;
});
get("tools-select-none").addEventListener("click", () => {
  for (const input of get("tool-grid").querySelectorAll("input[type='checkbox']")) input.checked = false;
});

get("tools-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const config = await loadSettings();
    config.agent_tools = selectedTools(get("tool-grid"));
    await saveSettings(config);
    get("tool-status").textContent = "Tools saved.";
  } catch (error) {
    get("tool-status").textContent = error.message;
  }
});

async function discover(connection) {
  return (await api("/api/mcp/discover", post(connection))).json();
}

async function loadMcp() {
  const config = await loadSettings();
  const list = get("mcp-list");
  list.replaceChildren();
  if (!config.mcp_connections.length) {
    list.append(element("p", "dialog-guide", "No MCP servers connected yet. Add a Streamable HTTP MCP URL below."));
  }
  for (const connection of config.mcp_connections) {
    const row = element("div", "mcp-row");
    const copy = element("div");
    copy.append(
      element("strong", "", connection.name),
      element("small", "", connection.url + " · " + connection.enabled_tools.length + " enabled")
    );
    const edit = element("button", "btn-secondary compact", "Tools");
    edit.type = "button";
    edit.addEventListener("click", () => editMcp(connection));
    const remove = element("button", "btn-secondary compact", "Remove");
    remove.type = "button";
    remove.addEventListener("click", async () => {
      try {
        const latest = await loadSettings();
        latest.mcp_connections = latest.mcp_connections.filter((item) => item.name !== connection.name);
        await saveSettings(latest);
        get("mcp-draft").replaceChildren();
        await loadMcp();
        get("mcp-status").textContent = "Connection removed.";
      } catch (error) {
        get("mcp-status").textContent = error.message;
      }
    });
    row.append(copy, edit, remove);
    list.append(row);
  }
}

async function editMcp(connection) {
  const status = get("mcp-status");
  const draft = get("mcp-draft");
  draft.replaceChildren();
  status.textContent = "Discovering tools…";
  try {
    const tools = await discover(connection);
    const form = element("form");
    const grid = element("div", "tool-grid");
    const hint = element("p", "dialog-guide", "Choose tools for " + connection.name + ".");
    for (const tool of tools) {
      const card = element("div", "mcp-tool");
      card.append(switchCard(
        tool.name,
        tool.name,
        tool.description || "MCP tool",
        true,
        connection.enabled_tools.includes(tool.name)
      ));
      if (connection.enabled_tools.includes(tool.name)) {
        const run = element("button", "btn-secondary compact", "Run tool");
        run.type = "button";
        run.addEventListener("click", () => showMcpRunner(connection, tool));
        card.append(run);
      }
      grid.append(card);
    }
    const actions = element("div", "dialog-foot");
    const save = element("button", "btn-primary", "Save connection");
    save.type = "submit";
    actions.append(element("span", "status-msg", tools.length + " tools available"), save);
    form.append(hint, grid, actions);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      try {
        const config = await loadSettings();
        const updated = { ...connection, enabled_tools: selectedTools(grid) };
        const index = config.mcp_connections.findIndex((item) => item.name === connection.name);
        if (index === -1) config.mcp_connections.push(updated);
        else config.mcp_connections[index] = updated;
        await saveSettings(config);
        draft.replaceChildren();
        get("mcp-connect").reset();
        await loadMcp();
        status.textContent = "Connection saved.";
      } catch (error) {
        status.textContent = error.message;
      }
    });
    draft.append(form);
    status.textContent = tools.length ? tools.length + " tools discovered." : "This server exposed no compatible tools.";
  } catch (error) {
    status.textContent = error.message;
  }
}

function showMcpRunner(connection, tool) {
  get("mcp-runner")?.remove();
  const runner = element("form", "mcp-runner");
  runner.id = "mcp-runner";
  const label = element("label", "", tool.name + " arguments (JSON)");
  const args = element("textarea");
  args.rows = 4;
  args.value = JSON.stringify(Object.fromEntries((tool.inputSchema?.required || []).map((name) =>
    [name, tool.inputSchema?.properties?.[name]?.type === "number" ? 0 : ""])), null, 2);
  label.append(args);
  const run = element("button", "btn-primary", "Request approval");
  run.type = "submit";
  runner.append(label, run);
  runner.addEventListener("submit", (event) => {
    event.preventDefault();
    try {
      if (request) throw new Error("Wait until the active request finishes.");
      const value = JSON.parse(args.value);
      if (!value || Array.isArray(value) || typeof value !== "object") throw new Error("Arguments must be a JSON object.");
      const command = "/tool " + JSON.stringify({ action: "mcp", server: connection.name, tool: tool.name, arguments: value });
      get("mcp-dialog").close();
      chooseWorkspace("agent");
      addUserMessage("Run " + connection.name + " · " + tool.name);
      requestReply("/api/chat", { message: command }, createAssistantTurn("Agent"), false);
    } catch (error) {
      get("mcp-status").textContent = error.message;
    }
  });
  get("mcp-draft").append(runner);
}

get("open-mcp").addEventListener("click", () => {
  closeDrawer();
  get("mcp-dialog").showModal();
  get("mcp-status").textContent = "";
  loadMcp().catch((error) => {
    get("mcp-status").textContent = error.message;
  });
});

get("mcp-connect").addEventListener("submit", (event) => {
  event.preventDefault();
  editMcp({ name: get("mcp-name").value.trim(), url: get("mcp-url").value.trim(), enabled_tools: [] });
});

function updateModelMode() {
  const server = get("model-mode").value === "server";
  get("model-server").hidden = !server;
  get("model-file").hidden = server;
  get("model-port").disabled = !server;
  get("model-path").disabled = get("model-gpu").disabled = server;
  get("model-path").required = !server;
}

get("model-mode").addEventListener("change", updateModelMode);

async function openModelsDialog() {
  closeDrawer();
  get("models-dialog").showModal();
  const status = get("model-status");
  status.textContent = "Loading…";
  try {
    const config = await loadSettings();
    get("model-mode").value = config.main_model && !config.main_server_port ? "file" : "server";
    get("model-path").value = config.main_model || "";
    get("model-port").value = config.main_server_port || 8080;
    get("model-gpu").value = config.gpu_layers;
    get("model-router").value = config.command_model || "";
    updateModelMode();
    status.textContent = "";
  } catch (error) {
    status.textContent = error.message;
  }
}

get("open-models").addEventListener("click", openModelsDialog);
get("active-model-btn").addEventListener("click", openModelsDialog);

get("model-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const status = get("model-status");
  try {
    const config = await loadSettings();
    const server = get("model-mode").value === "server";
    config.main_server_port = server ? get("model-port").valueAsNumber : null;
    config.main_model = get("model-path").value.trim();
    config.gpu_layers = get("model-gpu").valueAsNumber || 0;
    config.command_model = get("model-router").value.trim() || null;
    await saveSettings(config);
    status.textContent = "Model settings applied.";
  } catch (error) {
    status.textContent = error.message;
  }
});

async function openSettingsDialog() {
  closeDrawer();
  get("settings-dialog").showModal();
  get("settings-status").textContent = "Loading…";
  try {
    const config = await loadSettings();
    get("config").value = JSON.stringify(config, null, 2);
    get("settings-status").textContent = "";
  } catch (error) {
    get("settings-status").textContent = error.message;
  }
}

get("settings").addEventListener("click", openSettingsDialog);
get("open-settings-side").addEventListener("click", openSettingsDialog);
get("close-settings").addEventListener("click", () => get("settings-dialog").close());
if (startInSettings) openSettingsDialog();

get("format-config").addEventListener("click", () => {
  try {
    const parsed = JSON.parse(get("config").value);
    get("config").value = JSON.stringify(parsed, null, 2);
    get("settings-status").textContent = "JSON valid.";
  } catch (error) {
    get("settings-status").textContent = "Invalid JSON · " + error.message;
  }
});

get("settings-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const body = JSON.parse(get("config").value);
    await saveSettings(body);
    get("settings-status").textContent = "Saved and reloaded.";
  } catch (error) {
    get("settings-status").textContent = error.message;
  }
});

/* ---------------- Initial Bootstrap ---------------- */

Promise.all([refreshFiles(), loadSettings().catch(() => null)])
  .then(([, config]) => {
    setConnectionState("ready", "Connected");
    if (config) syncSidebarBadges(config);
  })
  .catch((error) => {
    setConnectionState("offline", "Session unavailable");
    get("request-status").textContent = error.message;
  });

/* ---------------- Voice Dictation ---------------- */

get("record").addEventListener("click", async () => {
  if (recorder) {
    if (recorder.state === "recording") recorder.stop();
    return;
  }
  if (!navigator.mediaDevices?.getUserMedia || !window.MediaRecorder) {
    get("request-status").textContent = "Microphone recording is unavailable in this browser.";
    return;
  }
  const button = get("record");
  const label = get("record-label");
  button.disabled = true;
  let capture;
  try {
    stopSpeech();
    capture = await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 }
    });
    const chunks = [];
    recorder = new MediaRecorder(capture);
    recorder.addEventListener("dataavailable", (event) => {
      if (event.data.size) chunks.push(event.data);
    });
    recorder.addEventListener("stop", async () => {
      clearTimeout(recordTimer);
      clearInterval(recordTick);
      capture.getTracks().forEach((track) => track.stop());
      const type = recorder.mimeType;
      recorder = null;
      label.textContent = "";
      button.setAttribute("aria-pressed", "false");
      button.disabled = true;
      get("request-status").textContent = "Transcribing locally…";
      try {
        const response = await api("/api/transcribe", {
          method: "POST",
          headers: { "Content-Type": "application/octet-stream" },
          body: new Blob(chunks, { type })
        });
        const result = await response.json();
        promptBox.value = [promptBox.value.trim(), result.text].filter(Boolean).join(" ");
        resizePrompt();
        promptBox.focus();
        get("request-status").textContent = "";
      } catch (error) {
        get("request-status").textContent = error.message;
      } finally {
        button.disabled = false;
      }
    }, { once: true });

    let seconds = 0;
    recorder.start();
    recordTimer = setTimeout(() => {
      if (recorder?.state === "recording") recorder.stop();
    }, 15000);
    recordTick = setInterval(() => {
      seconds++;
      label.textContent = seconds + "s";
    }, 1000);
    label.textContent = "0s";
    button.setAttribute("aria-pressed", "true");
    get("request-status").textContent = "Listening…";
  } catch (error) {
    clearInterval(recordTick);
    capture?.getTracks().forEach((track) => track.stop());
    recorder = null;
    get("request-status").textContent = "Microphone · " + error.message;
  } finally {
    button.disabled = false;
  }
});
