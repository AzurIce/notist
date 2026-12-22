const $ = (selector) => document.querySelector(selector);
const main = $("main");
const nav = $("nav");
const output = $("output");
const prevBtn = $("#prev");
const nextBtn = $("#next");
const playBtn = $("#play");
const toggleNavBtn = $("#toggle-nav");
const toggleNotesBtn = $("#toggle-notes");
const viewModeEl = $("#view-mode");
const allowedViewModes = new Set(["preview", "split", "source"]);
if (typeof bootstrap.initialView === "string" && bootstrap.initialView) {
  allowedViewModes.add(bootstrap.initialView);
}
const viewModeListeners = [];
const pageChangeListeners = [];
const deckUpdateListeners = [];

function registerExtraView(mode, onChange) {
  allowedViewModes.add(mode);
  if (typeof onChange === "function") viewModeListeners.push(onChange);
}
const sourcePanelEl = $("#source-panel");
const sourceMetaEl = $("#source-meta");
const sourceScrollEl = $("#source-scroll");
const sourceHeaderBlockEl = $("#source-header-block");
const sourceHeaderMetaEl = $("#source-header-meta");
const sourceHeaderCodeEl = $("#source-header-code");
const sourceHeaderCopyBtn = $("#source-header-copy");
const sourceEmptyEl = $("#source-empty");
const sourcePreEl = $("#source-pre");
const sourceCodeEl = $("#source-code");
const sourceWrapBtn = $("#source-wrap");
const sourceCopyBtn = $("#source-copy");
const notesPanelEl = $("#notes-panel");
const notesBodyEl = $("#notes-body");
const notesPageEl = $("#notes-page");
const notesCloseBtn = $("#notes-close");
const themeToggleBtn = $("#theme-toggle");
const deckTitleEl = $("#deck-title");
const sceneMetaEl = $("#scene-meta");
const emptyStateEl = $("#empty-state");
const deckStylesEl = $("#notist-deck-styles");
const playHud = $("#play-hud");
const hudPrev = $("#hud-prev");
const hudNext = $("#hud-next");
const hudCounter = $("#hud-counter");
const hudExit = $("#hud-exit");

const number = (n) => String(n).padStart(2, "0");

let pages = [...document.querySelectorAll("main > article")];
let thumbnails = [];
let slideNotes = Array.isArray(bootstrap.notes) ? bootstrap.notes.slice() : [];
let sourceAvailable = Boolean(bootstrap.sourceAvailable);
let sourceHeader = bootstrap.sourceHeader || null;
let slideSources = Array.isArray(bootstrap.sources) ? bootstrap.sources.slice() : [];
let viewMode =
  typeof bootstrap.initialView === "string" && bootstrap.initialView
    ? bootstrap.initialView
    : "preview";
let sourceWrap = false;
let sourceInteracting = false;
let renderedSourceKey = null;
let renderedSourceIndex = -1;
let renderedHeaderKey = null;
let notesOpen = false;
let renderedNotesHtml = null;
let renderedNotesIndex = -1;
let current = -1;
let currentRevision = bootstrap.revision || "";
let currentStylesHash = bootstrap.stylesHash || "";
let componentGen = 0;

// Maps canonical custom-element tag -> { hash, activeTag }
const loadedModules = new Map();
// Maps active (possibly versioned in dev) tag -> canonical tag
const activeToCanonical = new Map();
// Maps bundled transition module hash -> transition(ctx) function
const loadedTransitions = new Map();
const transitionHelpers = {
  morphTargets,
  isTextMorphTarget,
  textMorph,
  boxMorph,
};

function slideLabel(page, i) {
  const name = (page.dataset.name || "").trim();
  if (name) return name;
  const heading = page.querySelector("h1,h2,h3,h4,h5,h6");
  const text = heading?.textContent?.trim();
  return text || "第 " + (i + 1) + " 页";
}

function makeFooter(i, total) {
  const footer = document.createElement("footer");
  footer.innerHTML =
    "<span>NOTIST　/　SLIDES</span><span>" +
    number(i + 1) +
    "　/　" +
    number(total) +
    "</span>";
  return footer;
}

function updateFooterNumbers(article, i, total) {
  let footer = article.querySelector(":scope > footer");
  if (!footer) {
    footer = makeFooter(i, total);
    article.append(footer);
  } else {
    const spans = footer.querySelectorAll("span");
    if (spans.length >= 2) {
      spans[1].textContent = number(i + 1) + "　/　" + number(total);
    }
  }
}

const thumbnailViews = new WeakMap();

function buildThumbnailButton(page, i) {
  const button = document.createElement("button");
  button.type = "button";
  button.dataset.index = number(i + 1);
  button.onclick = () => show(i);
  const stage = document.createElement("span");
  stage.className = "thumb-stage";
  button.append(stage);
  thumbnailViews.set(button, watchThumbnail(page, stage, i));
  return button;
}

function refreshThumbnail(button, page, i) {
  const label = slideLabel(page, i);
  button.setAttribute("aria-label", label);
  button.title = label;
  thumbnailViews.get(button).render();
}

function setDeckTitle(title) {
  const clean = (title || "").trim();
  if (deckTitleEl) deckTitleEl.textContent = clean;
  document.title = clean ? `${clean} — Notist Slides` : "Notist Slides";
}

function updateSceneMeta(index) {
  if (!sceneMetaEl) return;
  const page = pages[index];
  if (!page) {
    sceneMetaEl.textContent = "16:9";
    return;
  }
  const name = (page.dataset.name || "").trim();
  sceneMetaEl.textContent = name ? `${name} · 16:9` : "16:9";
}

function renderNotes(index, { force = false } = {}) {
  const raw =
    index >= 0 && index < slideNotes.length ? slideNotes[index] || "" : "";
  const hasNotes = raw.trim().length > 0;
  if (toggleNotesBtn) {
    toggleNotesBtn.dataset.hasNotes = String(hasNotes);
    toggleNotesBtn.setAttribute("aria-pressed", String(notesOpen));
  }
  if (notesPageEl) {
    if (index >= 0 && pages.length > 0) {
      const name = (pages[index]?.dataset.name || "").trim();
      const num = number(index + 1) + " / " + number(pages.length);
      notesPageEl.textContent = name ? `${num} · ${name}` : num;
    } else {
      notesPageEl.textContent = "";
    }
  }
  if (!notesBodyEl) return;
  const samePage = index === renderedNotesIndex;
  if (!force && samePage && raw === renderedNotesHtml) return;
  const prevScroll = samePage ? notesBodyEl.scrollTop : 0;
  renderedNotesHtml = raw;
  renderedNotesIndex = index;
  if (hasNotes) {
    notesBodyEl.innerHTML = raw;
    rewriteVersionedTags(notesBodyEl);
  } else {
    notesBodyEl.innerHTML = '<p class="notes-empty">本页无备注</p>';
  }
  notesBodyEl.scrollTop = prevScroll;
}

function setNotesOpen(open) {
  notesOpen = Boolean(open);
  document.body.classList.toggle("notes-open", notesOpen);
  if (notesPanelEl) notesPanelEl.hidden = !notesOpen;
  if (toggleNotesBtn) {
    toggleNotesBtn.setAttribute("aria-pressed", String(notesOpen));
  }
  if (!notesOpen && notesPanelEl?.contains(document.activeElement)) {
    document.activeElement.blur?.();
  }
  fit();
}

function formatLineRange(block) {
  if (!block) return "";
  return block.startLine === block.endLine
    ? `L${block.startLine}`
    : `L${block.startLine}–L${block.endLine}`;
}

function renderSourceLines(codeEl, block) {
  if (!codeEl || !block) return;
  const lines = Array.isArray(block.linesHtml) ? block.linesHtml : [];
  const rawLines = typeof block.raw === "string" ? block.raw.split("\n") : [];
  const start = block.startLine || 1;
  const last = block.endLine || start + Math.max(lines.length - 1, 0);
  const digits = Math.max(2, String(last).length);
  codeEl.style.setProperty("--source-ln-width", `calc(${digits}ch + 28px)`);
  let out = "";
  for (let i = 0; i < lines.length; i++) {
    const lineNo = start + i;
    const body = rawLines[i] === "" ? "<br>" : lines[i];
    out +=
      `<div class="source-line" data-line="${lineNo}">` +
      `<span class="source-ln" aria-hidden="true">${lineNo}</span>` +
      `<span class="source-text">${body}</span>` +
      `</div>`;
  }
  codeEl.innerHTML = out;
}

function syncSourceControls() {
  const active = sourceAvailable && pages.length > 0;
  if (!sourceAvailable && viewMode !== "preview") {
    viewMode = "preview";
  }
  if (viewModeEl) {
    viewModeEl.hidden = !active;
  }
  for (const btn of document.querySelectorAll(".view-mode-btn")) {
    btn.setAttribute("aria-pressed", String(btn.dataset.view === viewMode));
  }
  document.body.dataset.view = active ? viewMode : "preview";
  if (sourcePanelEl) {
    sourcePanelEl.hidden = !active || (viewMode !== "split" && viewMode !== "source");
    sourcePanelEl.classList.toggle("source-wrap", sourceWrap);
  }
  if (sourceWrapBtn) {
    sourceWrapBtn.setAttribute("aria-pressed", String(sourceWrap));
  }
  for (const fn of viewModeListeners) {
    fn(viewMode, active);
  }
}

function renderSource(index, { force = false } = {}) {
  syncSourceControls();
  if (!sourceAvailable || !sourcePanelEl) return;

  if (sourceHeaderBlockEl && sourceHeaderCodeEl) {
    if (sourceHeader && sourceHeader.raw) {
      const headerKey = `${sourceHeader.startLine}:${sourceHeader.raw}`;
      sourceHeaderBlockEl.hidden = false;
      if (sourceHeaderMetaEl) {
        sourceHeaderMetaEl.textContent = formatLineRange(sourceHeader);
      }
      if (force || headerKey !== renderedHeaderKey) {
        renderedHeaderKey = headerKey;
        renderSourceLines(sourceHeaderCodeEl, sourceHeader);
      }
    } else {
      sourceHeaderBlockEl.hidden = true;
      renderedHeaderKey = null;
      sourceHeaderCodeEl.innerHTML = "";
    }
  }

  const block = index >= 0 && index < slideSources.length ? slideSources[index] : null;
  if (sourceMetaEl) {
    if (index >= 0 && pages.length > 0) {
      const num = number(index + 1) + " / " + number(pages.length);
      const range = formatLineRange(block);
      sourceMetaEl.textContent = range ? `${num} · ${range}` : num;
    } else {
      sourceMetaEl.textContent = "";
    }
  }
  if (sourceCopyBtn) {
    sourceCopyBtn.disabled = !block || !block.raw;
  }

  const key = block ? `${index}:${block.startLine}:${block.raw}` : `${index}:empty`;
  const samePage = index === renderedSourceIndex;
  if (!force && samePage && key === renderedSourceKey) return;

  const prevTop = samePage && sourceScrollEl ? sourceScrollEl.scrollTop : 0;
  const prevLeft = samePage && sourceScrollEl ? sourceScrollEl.scrollLeft : 0;
  renderedSourceKey = key;
  renderedSourceIndex = index;

  if (block && Array.isArray(block.linesHtml) && block.linesHtml.length > 0) {
    if (sourceEmptyEl) sourceEmptyEl.hidden = true;
    if (sourcePreEl) sourcePreEl.hidden = false;
    renderSourceLines(sourceCodeEl, block);
  } else {
    if (sourceEmptyEl) sourceEmptyEl.hidden = false;
    if (sourcePreEl) sourcePreEl.hidden = true;
    if (sourceCodeEl) sourceCodeEl.innerHTML = "";
  }

  if (sourceScrollEl) {
    sourceScrollEl.scrollTop = prevTop;
    sourceScrollEl.scrollLeft = prevLeft;
  }
}

function setViewMode(mode) {
  if (!allowedViewModes.has(mode)) return;
  const next = sourceAvailable ? mode : "preview";
  if (next === viewMode && document.body.dataset.view === next) return;
  viewMode = next;
  sourceInteracting = false;
  if (viewMode === "source") {
    stopTransition?.();
  }
  if (viewMode !== "split" && viewMode !== "source" && sourcePanelEl?.contains(document.activeElement)) {
    document.activeElement.blur?.();
  }
  renderSource(current);
  fit();
}

let copyTimers = new WeakMap();
async function copySourceText(text, btn) {
  if (!text) return;
  let ok = false;
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {}
  }
  if (!ok) {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.cssText = "position:fixed;left:-9999px;top:0;opacity:0";
    document.body.append(ta);
    ta.select();
    try {
      ok = document.execCommand("copy");
    } catch {}
    ta.remove();
  }
  if (!ok || !btn) return;
  const label = btn.querySelector(".source-copy-label");
  btn.dataset.copied = "true";
  if (label) label.textContent = "已复制";
  clearTimeout(copyTimers.get(btn));
  copyTimers.set(
    btn,
    setTimeout(() => {
      delete btn.dataset.copied;
      if (label) label.textContent = "复制";
    }, 1500),
  );
}

function selectionInSource() {
  const sel = getSelection();
  if (!sel || sel.isCollapsed || !sourcePanelEl) return false;
  return (
    (sel.anchorNode && sourcePanelEl.contains(sel.anchorNode)) ||
    (sel.focusNode && sourcePanelEl.contains(sel.focusNode))
  );
}

let stopTransition;
window.addEventListener("beforeprint", () => stopTransition?.());

function runTransition(oldPage, nextPage, hash, duration, direction) {
  if (
    !hash ||
    !nextPage.animate ||
    matchMedia("(prefers-reduced-motion: reduce)").matches
  ) {
    return;
  }
  const fn = loadedTransitions.get(hash);
  if (typeof fn !== "function") return;

  oldPage.hidden = false;
  oldPage.inert = true;
  main.dataset.transition = hash;

  const defaultTiming = { duration, easing: "ease-in-out", fill: "both" };
  const animations = [];
  const layer = document.createElement("div");
  layer.inert = true;
  layer.className = "transition-layer";
  layer.style.cssText =
    "position:absolute;inset:50% auto auto 50%;width:1280px;height:720px;" +
    "transform:translate(-50%,-50%) scale(var(--scale,0.5));overflow:hidden;z-index:2;pointer-events:none";

  const play = (node, keyframes, opts) => {
    const timing =
      typeof opts === "number"
        ? { ...defaultTiming, duration: opts }
        : opts
          ? { ...defaultTiming, ...opts }
          : defaultTiming;
    const animation = node.animate(keyframes, timing);
    animations.push(animation);
    return animation;
  };

  const cleanup = () => {
    layer.remove();
    delete main.dataset.transition;
    oldPage.hidden = true;
    oldPage.inert = false;
    for (const animation of animations) animation.cancel();
  };

  try {
    fn({
      oldPage,
      nextPage,
      direction,
      duration,
      layer,
      play,
      helpers: transitionHelpers,
    });
  } catch (err) {
    cleanup();
    throw err;
  }

  if (animations.length === 0) {
    cleanup();
    return;
  }

  if (layer.childNodes.length > 0) {
    main.append(layer);
  }

  const finish = () => {
    if (stopTransition !== finish) return;
    stopTransition = null;
    cleanup();
  };
  stopTransition = finish;
  Promise.allSettled(animations.map((a) => a.finished)).then(finish);
}

function show(index, { animate = true, syncHash = true, scrollNav = true, force = false } = {}) {
  if (pages.length === 0) {
    stopTransition?.();
    current = -1;
    output.textContent = "00 / 00";
    if (hudCounter) hudCounter.textContent = "00 / 00";
    prevBtn.disabled = true;
    nextBtn.disabled = true;
    if (hudPrev) hudPrev.disabled = true;
    if (hudNext) hudNext.disabled = true;
    updateSceneMeta(-1);
    renderNotes(-1);
    renderSource(-1);
    for (const fn of pageChangeListeners) fn(-1, 0);
    return;
  }
  const clamped = Math.min(pages.length - 1, Math.max(0, index));
  if (clamped === current && !force) return;
  stopTransition?.();
  const old = current >= 0 && current < pages.length ? pages[current] : null;
  const direction = old ? (clamped > current ? 1 : -1) : 1;
  // A transition belongs to the edge entering a scene in reading order.
  const edgePage = old ? pages[Math.max(current, clamped)] : pages[clamped];
  const transitionHash = edgePage.dataset.transition || "";
  const transitionDuration = Number(edgePage.dataset.duration) || 0;
  current = clamped;

  pages.forEach((page, i) => {
    page.hidden = i !== clamped;
    if (thumbnails[i]) {
      thumbnails[i].setAttribute("aria-current", String(i === clamped));
    }
  });

  if (
    animate &&
    old &&
    old !== pages[clamped] &&
    (document.body.classList.contains("playing") || viewMode !== "source")
  ) {
    runTransition(old, pages[clamped], transitionHash, transitionDuration, direction);
  }

  const label = number(clamped + 1) + " / " + number(pages.length);
  output.textContent = label;
  if (hudCounter) hudCounter.textContent = label;
  const atStart = clamped === 0;
  const atEnd = clamped === pages.length - 1;
  prevBtn.disabled = atStart;
  nextBtn.disabled = atEnd;
  if (hudPrev) hudPrev.disabled = atStart;
  if (hudNext) hudNext.disabled = atEnd;
  updateSceneMeta(clamped);
  renderNotes(clamped);
  renderSource(clamped);
  for (const fn of pageChangeListeners) fn(clamped, pages.length);

  if (scrollNav && thumbnails[clamped]) {
    thumbnails[clamped].scrollIntoView({ block: "nearest" });
  }
  if (syncHash) {
    const targetHash = "#" + (clamped + 1);
    if (location.hash !== targetHash) {
      location.replace(targetHash);
    }
  }
}

function fit() {
  if (main.clientWidth > 0 && main.clientHeight > 0) {
    main.style.setProperty(
      "--scale",
      Math.min(main.clientWidth / 1280, main.clientHeight / 720),
    );
  }
  if (nav.clientWidth > 0 && thumbnails[0]?.clientWidth > 0) {
    nav.style.setProperty("--scale", thumbnails[0].clientWidth / 1280);
  }
}

const observer = new ResizeObserver(fit);
observer.observe(main);
observer.observe(nav);

// ============================================================================
// Theme Toggle & Sidebar Toggle
// ============================================================================

function resolvedUiTheme() {
  const explicit = document.documentElement.dataset.uiTheme;
  if (explicit === "light" || explicit === "dark") return explicit;
  return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

if (themeToggleBtn) {
  themeToggleBtn.onclick = () => {
    const next = resolvedUiTheme() === "dark" ? "light" : "dark";
    document.documentElement.dataset.uiTheme = next;
    try {
      localStorage.setItem("notist-slides-ui-theme", next);
    } catch {}
  };
}

window.addEventListener("storage", (event) => {
  if (event.key !== "notist-slides-ui-theme") return;
  if (event.newValue === "light" || event.newValue === "dark") {
    document.documentElement.dataset.uiTheme = event.newValue;
  } else {
    delete document.documentElement.dataset.uiTheme;
  }
});

window.addEventListener("hashchange", () => {
  if (pages.length === 0) return;
  const target =
    Math.min(pages.length, Math.max(1, parseInt(location.hash.slice(1), 10) || 1)) - 1;
  if (target !== current) {
    show(target, { animate: false, syncHash: true, scrollNav: true });
  }
});

if (toggleNavBtn) {
  toggleNavBtn.onclick = () => {
    const collapsed = document.body.classList.toggle("nav-collapsed");
    toggleNavBtn.setAttribute("aria-pressed", String(!collapsed));
    fit();
  };
}

if (toggleNotesBtn) {
  toggleNotesBtn.onclick = () => {
    setNotesOpen(!notesOpen);
  };
}

if (notesCloseBtn) {
  notesCloseBtn.onclick = () => {
    setNotesOpen(false);
  };
}

if (viewModeEl) {
  viewModeEl.addEventListener("click", (event) => {
    const btn = event.target.closest(".view-mode-btn");
    if (btn?.dataset.view) setViewMode(btn.dataset.view);
  });
}

if (sourceWrapBtn) {
  sourceWrapBtn.onclick = () => {
    sourceWrap = !sourceWrap;
    syncSourceControls();
  };
}

if (sourceCopyBtn) {
  sourceCopyBtn.onclick = () => {
    const block = current >= 0 ? slideSources[current] : null;
    if (block?.raw) copySourceText(block.raw, sourceCopyBtn);
  };
}

if (sourceHeaderCopyBtn) {
  sourceHeaderCopyBtn.onclick = (event) => {
    event.preventDefault();
    event.stopPropagation();
    if (sourceHeader?.raw) copySourceText(sourceHeader.raw, sourceHeaderCopyBtn);
  };
}

if (sourceScrollEl) {
  sourceScrollEl.addEventListener("pointerdown", () => {
    sourceInteracting = true;
  });
  sourceScrollEl.addEventListener(
    "wheel",
    () => {
      sourceInteracting = true;
    },
    { passive: true },
  );
}

document.addEventListener("pointerdown", (event) => {
  if (sourceInteracting && sourcePanelEl && !sourcePanelEl.contains(event.target)) {
    sourceInteracting = false;
  }
});

// ============================================================================
// Playing Mode & Auto-Hiding HUD
// ============================================================================

let hudTimer = 0;

function showHudTemporarily() {
  if (!document.body.classList.contains("playing") || !playHud) return;
  playHud.classList.add("visible");
  playHud.setAttribute("aria-hidden", "false");
  clearTimeout(hudTimer);
  hudTimer = setTimeout(() => {
    playHud.classList.remove("visible");
    playHud.setAttribute("aria-hidden", "true");
  }, 1600);
}

function hideHud() {
  clearTimeout(hudTimer);
  if (!playHud) return;
  playHud.classList.remove("visible");
  playHud.setAttribute("aria-hidden", "true");
}

async function enterPlaying() {
  if (pages.length === 0) return;
  document.body.classList.add("playing");
  hideHud();
  fit();
  try {
    await document.documentElement.requestFullscreen();
  } catch {
    /* Keep windowed presentation when fullscreen is unavailable. */
  }
}

function exitPlaying() {
  hideHud();
  if (document.fullscreenElement) {
    document.exitFullscreen().catch(() => {
      document.body.classList.remove("playing");
      renderSource(current);
      fit();
    });
  } else {
    document.body.classList.remove("playing");
    renderSource(current);
    fit();
  }
}

prevBtn.onclick = () => show(current - 1);
nextBtn.onclick = () => show(current + 1);
if (hudPrev) hudPrev.onclick = (e) => { e.stopPropagation(); show(current - 1); showHudTemporarily(); };
if (hudNext) hudNext.onclick = (e) => { e.stopPropagation(); show(current + 1); showHudTemporarily(); };
if (hudExit) hudExit.onclick = (e) => { e.stopPropagation(); exitPlaying(); };
playBtn.onclick = () => enterPlaying();

document.addEventListener("fullscreenchange", () => {
  const isFs = !!document.fullscreenElement;
  document.body.classList.toggle("playing", isFs);
  if (!isFs) {
    hideHud();
    renderSource(current);
  }
  fit();
  if (!isFs && thumbnails[current]) {
    thumbnails[current].scrollIntoView({ block: "nearest" });
  }
});

document.addEventListener("pointermove", (event) => {
  if (!document.body.classList.contains("playing")) return;
  if (event.movementX === 0 && event.movementY === 0) return;
  showHudTemporarily();
});

function interactive(event) {
  return event
    .composedPath()
    .some(
      (el) =>
        el instanceof Element &&
        el.matches(
          "[notist-content],a,button,input,textarea,select,summary,video,audio,[contenteditable],#play-hud,#dev-error,#source-panel",
        ),
    );
}

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    if (document.fullscreenElement || document.body.classList.contains("playing")) {
      event.preventDefault();
      exitPlaying();
    }
    return;
  }
  if (
    event.defaultPrevented ||
    event.altKey ||
    event.ctrlKey ||
    event.metaKey ||
    interactive(event) ||
    selectionInSource()
  ) {
    return;
  }
  if (sourceInteracting && sourcePanelEl && !sourcePanelEl.hidden && sourceScrollEl) {
    const scrollDelta = {
      ArrowDown: [0, 48],
      ArrowUp: [0, -48],
      PageDown: [0, Math.max(120, sourceScrollEl.clientHeight * 0.85)],
      PageUp: [0, -Math.max(120, sourceScrollEl.clientHeight * 0.85)],
      " ": [0, Math.max(120, sourceScrollEl.clientHeight * 0.85)],
      ArrowRight: [64, 0],
      ArrowLeft: [-64, 0],
    }[event.key];
    if (scrollDelta) {
      event.preventDefault();
      sourceScrollEl.scrollBy(scrollDelta[0], scrollDelta[1]);
      return;
    }
    if (event.key === "Home") {
      event.preventDefault();
      sourceScrollEl.scrollTop = 0;
      return;
    }
    if (event.key === "End") {
      event.preventDefault();
      sourceScrollEl.scrollTop = sourceScrollEl.scrollHeight;
      return;
    }
  }
  if (pages.length === 0) return;

  if (event.key === "f" || event.key === "F") {
    event.preventDefault();
    if (document.body.classList.contains("playing")) exitPlaying();
    else enterPlaying();
    return;
  }
  if (event.key === "Home") {
    event.preventDefault();
    show(0);
    return;
  }
  if (event.key === "End") {
    event.preventDefault();
    show(pages.length - 1);
    return;
  }
  const step = {
    ArrowLeft: -1,
    ArrowUp: -1,
    PageUp: -1,
    ArrowRight: 1,
    ArrowDown: 1,
    PageDown: 1,
    " ": 1,
  }[event.key];
  if (step) {
    event.preventDefault();
    show(current + step);
  }
});

document.addEventListener("click", (event) => {
  // Only blur pointer clicks on chrome so keyboard focus rings remain intact.
  if (event.detail > 0 && event.target.closest("nav,header,.notes-head,.source-head")) {
    document.activeElement?.blur?.();
  }
  if (
    document.body.classList.contains("playing") &&
    !interactive(event) &&
    !getSelection().toString()
  ) {
    show(current + 1);
  }
});

// ============================================================================
// Surgical Incremental Patching Engine (used by dev.js)
// ============================================================================

function attrSignature(el) {
  return [...el.attributes]
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((a) => `${a.name}=${a.value}`)
    .join("\0");
}

function rewriteVersionedTags(root) {
  for (const oldEl of root.querySelectorAll("*")) {
    const canonical = activeToCanonical.get(oldEl.localName);
    const activeTag = loadedModules.get(canonical)?.activeTag;
    if (!activeTag || activeTag === oldEl.localName) continue;
    const replacement = oldEl.ownerDocument.createElement(activeTag);
    for (const attr of oldEl.attributes) {
      replacement.setAttribute(attr.name, attr.value);
    }
    replacement.append(...oldEl.childNodes);
    oldEl.replaceWith(replacement);
  }
}

function hasCanonicalTag(root, tagSet) {
  for (const el of root.querySelectorAll("*")) {
    if (!el.localName.includes("-")) continue;
    const canonical = activeToCanonical.get(el.localName) || el.localName;
    if (tagSet.has(canonical)) return true;
  }
  return false;
}

function morphSlideContent(contentEl, newHtml, updatedTags) {
  const tpl = document.createElement("template");
  tpl.innerHTML = newHtml;
  rewriteVersionedTags(tpl.content);

  // Preserve live interactive Web Components whose tag & attributes did not change.
  const reusable = new Map();
  for (const existingEl of contentEl.querySelectorAll("*")) {
    if (!existingEl.localName.includes("-")) continue;
    const canonical = activeToCanonical.get(existingEl.localName) || existingEl.localName;
    if (updatedTags.has(canonical)) continue;
    const key = canonical + "\0" + attrSignature(existingEl);
    if (!reusable.has(key)) reusable.set(key, []);
    reusable.get(key).push(existingEl);
  }

  const reusedNodes = new Set();
  for (const nextEl of [...tpl.content.querySelectorAll("*")]) {
    if (!nextEl.localName.includes("-")) continue;
    const canonical = activeToCanonical.get(nextEl.localName) || nextEl.localName;
    if (updatedTags.has(canonical)) continue;
    const key = canonical + "\0" + attrSignature(nextEl);
    const pool = reusable.get(key);
    if (pool && pool.length > 0) {
      const liveNode = pool.shift();
      reusedNodes.add(liveNode);
      nextEl.replaceWith(liveNode);
    }
  }

  // Reconcile top-level children in-place so untouched top-level interactive widgets never even disconnect.
  const desired = [...tpl.content.childNodes];
  for (const child of [...contentEl.childNodes]) {
    if (!reusedNodes.has(child)) {
      child.remove();
    }
  }
  let cursor = contentEl.firstChild;
  for (const node of desired) {
    if (node === cursor) {
      cursor = cursor.nextSibling;
    } else {
      contentEl.insertBefore(node, cursor);
    }
  }
}

async function syncModules(nextModules) {
  const updatedTags = new Set();
  const toRegisterFresh = [];

  for (const item of nextModules) {
    const existing = loadedModules.get(item.tag);
    if (existing && existing.hash === item.hash) {
      continue;
    }
    const mod = await import(item.module);
    const ctor = mod.default;

    if (!customElements.get(item.tag)) {
      toRegisterFresh.push({ tag: item.tag, module: item.module });
      loadedModules.set(item.tag, { hash: item.hash, activeTag: item.tag });
      activeToCanonical.set(item.tag, item.tag);
    } else {
      const activeTag = `${item.tag}-r${++componentGen}`;
      customElements.define(activeTag, class extends ctor {});
      loadedModules.set(item.tag, { hash: item.hash, activeTag });
      activeToCanonical.set(activeTag, item.tag);
      updatedTags.add(item.tag);
    }
  }

  if (toRegisterFresh.length > 0) {
    await registerComponents(toRegisterFresh);
  }
  return updatedTags;
}

async function syncTransitions(nextTransitions) {
  for (const item of nextTransitions) {
    if (!item?.hash || loadedTransitions.has(item.hash)) continue;
    const mod = await import(item.module);
    if (typeof mod.default !== "function") {
      throw new Error(`Transition module ${item.hash} must export a default function`);
    }
    loadedTransitions.set(item.hash, mod.default);
  }
}

function createSlideArticle(slide, total) {
  const article = document.createElement("article");
  article.dataset.transition = slide.transition || "";
  article.dataset.duration = String(slide.duration ?? 0);
  article.dataset.name = slide.name;
  article.dataset.layout = String(slide.layout);
  article.dataset.hash = slide.hash;
  const content = document.createElement("div");
  content.className = "content";
  morphSlideContent(content, slide.contentHtml, new Set());
  article.append(content, makeFooter(slide.index, total));
  return article;
}

async function applyDeckUpdate(deck) {
  const [updatedTags] = await Promise.all([
    syncModules(deck.modules || []),
    syncTransitions(deck.transitions || []),
  ]);

  const stylesChanged = deck.stylesHash !== currentStylesHash;
  if (stylesChanged && deckStylesEl) {
    deckStylesEl.textContent = deck.styles || "";
    currentStylesHash = deck.stylesHash || "";
  }
  setDeckTitle(deck.title);

  if (deck.empty || !deck.slides || deck.slides.length === 0) {
    document.body.dataset.empty = "true";
    delete document.body.dataset.ready;
    if (emptyStateEl) emptyStateEl.hidden = false;
    if (document.body.classList.contains("playing")) exitPlaying();
    main.replaceChildren();
    thumbnails.forEach(button => thumbnailViews.get(button).dispose());
    nav.replaceChildren();
    pages = [];
    thumbnails = [];
    slideNotes = [];
    sourceAvailable = Boolean(deck.sourceAvailable);
    sourceHeader = null;
    slideSources = [];
    current = -1;
    currentRevision = deck.revision || "";
    show(-1, { animate: false, syncHash: false, scrollNav: false, force: true });
    for (const fn of deckUpdateListeners) fn(deck);
    return;
  }

  delete document.body.dataset.empty;
  if (emptyStateEl) emptyStateEl.hidden = true;

  const prevNavScroll = nav.scrollTop;
  const total = deck.slides.length;
  stopTransition?.();
  const totalChanged = pages.length !== total;
  slideNotes = deck.slides.map((s) => s.notesHtml || "");
  sourceAvailable = Boolean(deck.sourceAvailable);
  sourceHeader = deck.sourceHeader || null;
  slideSources = deck.slides.map((s) => s.source || null);

  for (let i = 0; i < total; i++) {
    const slide = deck.slides[i];
    if (i < pages.length) {
      const existing = pages[i];
      const needsComponentSwap = updatedTags.size > 0 && hasCanonicalTag(existing, updatedTags);
      if (existing.dataset.hash === slide.hash) {
        // A module-only edit must not reconnect unrelated live components.
        if (needsComponentSwap) rewriteVersionedTags(existing.firstElementChild);
        if (totalChanged) {
          updateFooterNumbers(existing, i, total);
        }
        if (totalChanged || stylesChanged || needsComponentSwap) {
          refreshThumbnail(thumbnails[i], existing, i);
        }
        continue;
      }
      existing.dataset.transition = slide.transition || "";
      existing.dataset.duration = String(slide.duration ?? 0);
      existing.dataset.name = slide.name;
      existing.dataset.layout = String(slide.layout);
      existing.dataset.hash = slide.hash;
      const contentEl = existing.firstElementChild;
      morphSlideContent(contentEl, slide.contentHtml, updatedTags);
      updateFooterNumbers(existing, i, total);
      refreshThumbnail(thumbnails[i], existing, i);
    } else {
      const article = createSlideArticle(slide, total);
      article.hidden = true;
      main.append(article);
      pages.push(article);
      const btn = buildThumbnailButton(article, i);
      nav.append(btn);
      thumbnails.push(btn);
      refreshThumbnail(btn, article, i);
    }
  }

  while (pages.length > total) {
    pages.pop().remove();
    const button = thumbnails.pop();
    thumbnailViews.get(button).dispose();
    button.remove();
  }

  nav.scrollTop = prevNavScroll;
  const targetIndex =
    current < 0
      ? Math.min(total, Math.max(1, parseInt(location.hash.slice(1), 10) || 1)) - 1
      : Math.min(current, total - 1);
  currentRevision = deck.revision || "";
  show(targetIndex, { animate: false, syncHash: true, scrollNav: false, force: true });
  if (updatedTags.size > 0 && notesBodyEl && hasCanonicalTag(notesBodyEl, updatedTags)) {
    renderNotes(targetIndex, { force: true });
  }
  fit();
  document.body.dataset.ready = "true";
  for (const fn of deckUpdateListeners) fn(deck);
}

// ============================================================================
// Initial Bootstrap (synchronous scale + layout before async component load)
// ============================================================================

setDeckTitle(bootstrap.title);

if (bootstrap.empty || pages.length === 0) {
  document.body.dataset.empty = "true";
  if (emptyStateEl) emptyStateEl.hidden = false;
  show(-1, { animate: false, syncHash: false, scrollNav: false, force: true });
} else {
  if (emptyStateEl) emptyStateEl.hidden = true;
  // Determine initial slide synchronously so there is zero unscaled flash.
  const initialIndex =
    Math.min(pages.length, Math.max(1, parseInt(location.hash.slice(1), 10) || 1)) - 1;
  pages.forEach((page, i) => {
    page.hidden = i !== initialIndex;
    updateFooterNumbers(page, i, pages.length);
  });
  fit();

  for (const item of modules) {
    loadedModules.set(item.tag, {
      hash: item.hash || item.module,
      activeTag: item.tag,
    });
    activeToCanonical.set(item.tag, item.tag);
  }

  thumbnails = pages.map((page, i) => {
    const btn = buildThumbnailButton(page, i);
    nav.append(btn);
    return btn;
  });

  show(initialIndex, { animate: false, syncHash: true, scrollNav: true, force: true });
  fit();
  await Promise.all([registerComponents(modules), syncTransitions(transitions)]);
  pages.forEach((page, i) => refreshThumbnail(thumbnails[i], page, i));
  document.body.dataset.ready = "true";
}
