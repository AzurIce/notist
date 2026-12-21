const $ = (selector) => document.querySelector(selector);
const main = $("main");
const nav = $("nav");
const output = $("output");
const prevBtn = $("#prev");
const nextBtn = $("#next");
const playBtn = $("#play");
const toggleNavBtn = $("#toggle-nav");
const toggleNotesBtn = $("#toggle-notes");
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

function buildPreviewClone(page) {
  const preview = page.cloneNode(true);
  preview.hidden = false;
  preview.inert = true;
  preview
    .querySelectorAll("[notist-content],iframe,video,audio")
    .forEach((host) => {
      const box = document.createElement("div");
      box.className = "placeholder";
      const canonical = activeToCanonical.get(host.localName) || host.localName;
      box.textContent = canonical
        .split("-")
        .slice(-2)
        .join(" ")
        .toUpperCase();
      host.replaceWith(box);
    });
  preview.querySelectorAll("[id]").forEach((el) => el.removeAttribute("id"));
  return preview;
}

function buildThumbnailButton(page, i) {
  const label = slideLabel(page, i);
  const button = document.createElement("button");
  button.type = "button";
  button.setAttribute("aria-label", label);
  button.title = label;
  button.dataset.index = number(i + 1);
  const stage = document.createElement("span");
  stage.className = "thumb-stage";
  stage.append(buildPreviewClone(page));
  button.append(stage);
  button.onclick = () => show(i);
  return button;
}

function refreshThumbnail(button, page, i) {
  const label = slideLabel(page, i);
  button.setAttribute("aria-label", label);
  button.title = label;
  button.dataset.index = number(i + 1);
  button.onclick = () => show(i);
  let stage = button.querySelector(":scope > .thumb-stage");
  if (!stage) {
    stage = document.createElement("span");
    stage.className = "thumb-stage";
    button.replaceChildren(stage);
  }
  stage.replaceChildren(buildPreviewClone(page));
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

// Measure in canvas pixels. Headings often span the entire row even when
// their text doesn't. Keep each endpoint's line breaks and inline styling.
function morphTargets(page) {
  const scale = page.getBoundingClientRect().width / page.offsetWidth;
  const targets = new Map();
  for (const el of page.querySelectorAll("[data-morph]")) {
    if (el.parentElement.closest("[data-morph]")) continue;
    const box = el.getBoundingClientRect();
    let rect = box;
    if (el.matches("h1,h2,h3,h4,h5,h6") && el.textContent.trim()) {
      const range = document.createRange();
      range.selectNodeContents(el);
      rect = range.getBoundingClientRect();
    }
    if (!scale || !rect.width || !rect.height) continue;
    const x = rect.x + rect.width / 2;
    const y = rect.y + rect.height / 2;
    const key = el.dataset.morph;
    if (!targets.has(key)) targets.set(key, []);
    targets.get(key).push({
      el, x: x / scale, y: y / scale,
      width: rect.width / scale, height: rect.height / scale,
      origin: `${(x - box.x) / scale}px ${(y - box.y) / scale}px`,
    });
  }
  return targets;
}

let stopTransition;
window.addEventListener("beforeprint", () => stopTransition?.());

function transition(old, next, effect) {
  if (effect === "cut" || !next.animate ||
      matchMedia("(prefers-reduced-motion: reduce)").matches) return;

  // The opaque outgoing page backs the entire dissolve, including the
  // moving elements. Only the incoming page changes opacity.
  old.hidden = false;
  old.inert = true;
  const morph = effect === "morph";
  const timing = { duration: morph ? 500 : 300, easing: "ease-in-out", fill: "both" };
  const fade = next.animate({ opacity: [0, 1], zIndex: [1, 1] }, timing);
  const animations = [fade];
  const finish = () => {
    if (stopTransition !== finish) return;
    stopTransition = null;
    old.hidden = true;
    old.inert = false;
    for (const animation of animations) animation.cancel();
  };
  stopTransition = finish;
  fade.onfinish = fade.oncancel = finish;
  if (!morph) return;

  const from = morphTargets(old);
  const to = morphTargets(next);
  function move(a, b, reverse) {
    if (["x", "y", "width", "height"].every(k => Math.abs(a[k] - b[k]) < 0.1)) return;
    const transform = `translate(${b.x - a.x}px, ${b.y - a.y}px) scale(${b.width / a.width}, ${b.height / a.height})`;
    animations.push(a.el.animate({
      transformOrigin: [a.origin, a.origin],
      transform: reverse ? [transform, "none"] : ["none", transform],
    }, timing));
  }
  // Move the many side in its own layout. The singleton is painted just
  // once by the page dissolve, even when all moving boxes coincide.
  // For 1:1 both loops run. Ambiguous many-to-many groups just dissolve.
  for (const [key, sources] of from) {
    const destinations = to.get(key);
    if (!destinations) continue;
    if (destinations.length === 1) {
      for (const source of sources) move(source, destinations[0], false);
    }
    if (sources.length === 1) {
      for (const destination of destinations) move(destination, sources[0], true);
    }
  }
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
    return;
  }
  const clamped = Math.min(pages.length - 1, Math.max(0, index));
  if (clamped === current && !force) return;
  stopTransition?.();
  const old = current >= 0 ? pages[current] : null;
  // A transition belongs to the edge entering a scene in reading order.
  const effect = pages[Math.max(current, clamped)].dataset.effect;
  current = clamped;

  pages.forEach((page, i) => {
    page.hidden = i !== clamped;
    if (thumbnails[i]) {
      thumbnails[i].setAttribute("aria-current", String(i === clamped));
    }
  });

  if (animate && old && old !== pages[clamped]) {
    transition(old, pages[clamped], effect);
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
      fit();
    });
  } else {
    document.body.classList.remove("playing");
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
  if (!isFs) hideHud();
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
          "[notist-content],a,button,input,textarea,select,summary,video,audio,[contenteditable],#play-hud,#dev-error",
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
    interactive(event)
  ) {
    return;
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
  if (event.detail > 0 && event.target.closest("nav,header,.notes-head")) {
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
  const rewrites = [];
  for (const [canonical, info] of loadedModules.entries()) {
    if (info.activeTag !== canonical) {
      rewrites.push([canonical, info.activeTag]);
    }
  }
  if (rewrites.length === 0) return;
  for (const [canonical, activeTag] of rewrites) {
    for (const oldEl of [...root.querySelectorAll(canonical)]) {
      const replacement = document.createElement(activeTag);
      for (const attr of oldEl.attributes) {
        replacement.setAttribute(attr.name, attr.value);
      }
      replacement.append(...oldEl.childNodes);
      oldEl.replaceWith(replacement);
    }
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

function createSlideArticle(slide, total) {
  const article = document.createElement("article");
  article.dataset.effect = slide.effect;
  article.dataset.name = slide.name;
  article.dataset.layout = String(slide.layout);
  article.dataset.hash = slide.hash;
  const content = document.createElement("div");
  content.className = "content";
  content.innerHTML = slide.contentHtml;
  rewriteVersionedTags(content);
  article.append(content, makeFooter(slide.index, total));
  return article;
}

async function applyDeckUpdate(deck) {
  const updatedTags = await syncModules(deck.modules || []);

  if (deck.stylesHash !== currentStylesHash && deckStylesEl) {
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
    nav.replaceChildren();
    pages = [];
    thumbnails = [];
    slideNotes = [];
    current = -1;
    currentRevision = deck.revision || "";
    show(-1, { animate: false, syncHash: false, scrollNav: false, force: true });
    return;
  }

  delete document.body.dataset.empty;
  if (emptyStateEl) emptyStateEl.hidden = true;

  const prevNavScroll = nav.scrollTop;
  const total = deck.slides.length;
  stopTransition?.();
  const totalChanged = pages.length !== total;
  slideNotes = deck.slides.map((s) => s.notesHtml || "");

  for (let i = 0; i < total; i++) {
    const slide = deck.slides[i];
    if (i < pages.length) {
      const existing = pages[i];
      const needsComponentSwap = updatedTags.size > 0 && hasCanonicalTag(existing, updatedTags);
      if (existing.dataset.hash === slide.hash && !needsComponentSwap) {
        if (totalChanged) {
          updateFooterNumbers(existing, i, total);
          refreshThumbnail(thumbnails[i], existing, i);
        }
        continue;
      }
      existing.dataset.effect = slide.effect;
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
    }
  }

  while (pages.length > total) {
    pages.pop().remove();
    thumbnails.pop().remove();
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
  await registerComponents(modules);
  document.body.dataset.ready = "true";
}
