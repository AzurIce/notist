// Event-driven live reload client (only embedded in `notist slide dev`).
const devStatusBtn = $("#dev-status");
const devStatusLabel = devStatusBtn?.querySelector(".dev-label");
const devErrorBox = $("#dev-error");
const devErrorBody = $("#dev-error-body");
const devErrorToggle = $("#dev-error-toggle");

const devStatusListeners = [];
let settleTimer = 0;
let patchQueue = Promise.resolve();

function setDevBadge(state, text, settleMs = 0) {
  if (!devStatusBtn || !devStatusLabel) return;
  devStatusBtn.hidden = false;
  devStatusBtn.dataset.state = state;
  devStatusLabel.textContent = text;
  clearTimeout(settleTimer);
  if (settleMs > 0) {
    settleTimer = setTimeout(() => {
      if (devStatusBtn.dataset.state === state) {
        devStatusBtn.dataset.state = "live";
        devStatusLabel.textContent = "实时";
      }
    }, settleMs);
  }
}

function showDevError(message) {
  if (!devErrorBox || !devErrorBody) return;
  devErrorBody.textContent = message || "未知编译错误";
  devErrorBox.hidden = false;
  devErrorBox.classList.remove("collapsed");
  if (devErrorToggle) devErrorToggle.textContent = "收起";
  setDevBadge("error", "编译错误");
}

function clearDevError() {
  if (!devErrorBox) return;
  devErrorBox.hidden = true;
}

if (devErrorToggle && devErrorBox) {
  devErrorToggle.onclick = () => {
    const collapsed = devErrorBox.classList.toggle("collapsed");
    devErrorToggle.textContent = collapsed ? "展开" : "收起";
  };
}

if (devStatusBtn && devErrorBox) {
  devStatusBtn.onclick = () => {
    if (devStatusBtn.dataset.state !== "error") return;
    devErrorBox.hidden = false;
    devErrorBox.classList.remove("collapsed");
    if (devErrorToggle) devErrorToggle.textContent = "收起";
  };
}

setDevBadge("live", "实时");
if (bootstrap.initialError) {
  showDevError(bootstrap.initialError);
}

async function fetchAndPatch(event) {
  const res = await fetch("/_notist/deck.json", { cache: "no-store" });
  if (!res.ok) {
    if (res.status === 422) {
      const payload = await res.json().catch(() => null);
      if (payload?.error) showDevError(payload.error);
    }
    return;
  }
  const deck = await res.json();
  clearDevError();
  if (deck.revision !== currentRevision) {
    await applyDeckUpdate(deck);
  }
  const ms = typeof event.buildMs === "number" ? `${event.buildMs}ms` : "";
  if (event.recovered) {
    setDevBadge("recovered", ms ? `已恢复 · ${ms}` : "已恢复", 2600);
  } else {
    setDevBadge("live", ms ? `已更新 · ${ms}` : "已更新", 1600);
  }
}

const source = new EventSource("/events");

source.addEventListener("status", (ev) => {
  let payload;
  try {
    payload = JSON.parse(ev.data);
  } catch {
    return;
  }
  for (const fn of devStatusListeners) fn(payload);
  if (payload.status === "building") {
    setDevBadge("building", "编译中…");
    return;
  }
  if (payload.status === "error") {
    showDevError(payload.error);
    return;
  }
  if (payload.status === "ready") {
    if (payload.revision === currentRevision) {
      clearDevError();
      if (payload.recovered) {
        setDevBadge("recovered", "已恢复", 2200);
      } else {
        setDevBadge("live", "实时");
      }
      return;
    }
    patchQueue = patchQueue
      .then(() => fetchAndPatch(payload))
      .catch((err) => {
        showDevError(err?.message || String(err));
      });
  }
});

source.addEventListener("error", () => {
  setDevBadge("offline", "连接断开 · 重连中");
  for (const fn of devStatusListeners) fn({ status: "offline" });
});

source.addEventListener("open", () => {
  if (devStatusBtn?.dataset.state === "offline") {
    setDevBadge("live", "实时");
  }
});

// A fresh page always starts with synchronization off.
const syncButton = document.createElement("button");
syncButton.type = "button";
syncButton.className = "dev-status";
syncButton.id = "source-sync";
syncButton.setAttribute("aria-label", "同步定位源码与幻灯片");
devStatusBtn.before(syncButton);
let session = "";
let syncing = false;
let flash;

function updateSync(enabled) {
  syncing = enabled && !!session;
  syncButton.disabled = !session;
  syncButton.setAttribute("aria-pressed", String(syncing));
  syncButton.textContent = syncing ? "同步开" : "同步关";
  syncButton.title = session
    ? "双向定位源码与幻灯片 · Enter 或空格切换"
    : "未连接编辑器，请从 Celestite 启动 Slides";
  syncButton.style.color = syncing ? "var(--ui-accent)" : "";
  syncButton.style.borderColor = syncing ? "currentColor" : "";
  document.body.dataset.syncActive = String(syncing);
  if (!syncing) flash?.cancel();
}
updateSync(false);
syncButton.onclick = () => updateSync(!syncing);
source.addEventListener("editor", (event) => {
  session = event.data;
  updateSync(false);
});
source.addEventListener("error", () => {
  session = "";
  updateSync(false);
});

function canSync() {
  return syncing && !document.body.classList.contains("playing") &&
    !["error", "building", "offline"].includes(devStatusBtn.dataset.state);
}

let sourceFlashTimer = 0;
function highlightSourceLine(startLine, endLine = startLine) {
  if (!sourcePanelEl || sourcePanelEl.hidden) return;
  const from = Math.min(startLine, endLine);
  const to = Math.max(startLine, endLine);
  sourcePanelEl.querySelectorAll(".source-line-flash").forEach((el) =>
    el.classList.remove("source-line-flash"),
  );
  let firstRow = null;
  for (let lineNo = from; lineNo <= to; lineNo++) {
    let row = sourceCodeEl?.querySelector(`.source-line[data-line="${lineNo}"]`);
    if (!row && sourceHeaderCodeEl && sourceHeaderBlockEl && !sourceHeaderBlockEl.hidden) {
      row = sourceHeaderCodeEl.querySelector(`.source-line[data-line="${lineNo}"]`);
      if (row) sourceHeaderBlockEl.open = true;
    }
    if (!row) continue;
    if (!firstRow) firstRow = row;
    row.classList.add("source-line-flash");
  }
  if (!firstRow) return;
  firstRow.scrollIntoView({ block: "center", inline: "nearest" });
  clearTimeout(sourceFlashTimer);
  sourceFlashTimer = setTimeout(() => {
    sourcePanelEl.querySelectorAll(".source-line-flash").forEach((el) =>
      el.classList.remove("source-line-flash"),
    );
  }, 1600);
}

async function postEditorCursor(line) {
  if (!Number.isSafeInteger(line) || line < 0) return;
  try {
    const response = await fetch(`/_notist/cursor?${currentRevision}/${line}`, {
      method: "POST", headers: { "X-Notist-Session": session },
    });
    if (response.status === 403) updateSync(false);
  } catch {
    updateSync(false);
  }
}

source.addEventListener("cursor", (event) => {
  const { revision, line } = JSON.parse(event.data);
  if (!canSync() || revision !== currentRevision) return;
  // Prefer the smallest enclosing block, then the nearest edge for gaps.
  let best;
  for (const [index, page] of pages.entries()) {
    for (const block of page.querySelectorAll(".content [data-notist-line]")) {
      const start = Number(block.dataset.notistLine);
      const end = Number(block.dataset.notistLineEnd);
      const distance = Math.max(start - line, line - end, 0);
      const size = end - start;
      if (!best || distance < best.distance ||
          (distance === best.distance && size <= best.size)) {
        best = { block, index, distance, size };
      }
    }
  }
  if (!best) return;
  show(best.index, { animate: false });
  if (viewMode !== "source") {
    best.block.scrollIntoView({ block: "center", inline: "nearest" });
    flash?.cancel();
    flash = best.block.animate([
      { backgroundColor: "rgba(80,155,255,.28)", outline: "3px solid #509bff" },
      { backgroundColor: "transparent", outline: "3px solid transparent" },
    ], 1450);
  }
  highlightSourceLine(line + 1);
});

let press;
main.addEventListener("pointerdown", (event) => { press = event; });
main.addEventListener("pointermove", (event) => {
  if (press && Math.hypot(event.clientX - press.clientX, event.clientY - press.clientY) > 4) {
    press = null;
  }
});
main.addEventListener("click", async (event) => {
  const down = press;
  press = null;
  if (!canSync() || !down || event.defaultPrevented || event.button ||
      event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
      Math.hypot(event.clientX - down.clientX, event.clientY - down.clientY) > 4 ||
      !getSelection()?.isCollapsed || interactive(event) ||
      event.composedPath().some(el => el instanceof Element &&
        (el.localName.includes("-") || el.matches("[role=button],[role=link],[tabindex],.notist-component")))) return;
  const block = event.target.closest("[data-notist-line]");
  if (!block || !pages[current]?.contains(block)) return;
  await postEditorCursor(Number(block.dataset.notistLine));
});

if (sourcePanelEl) {
  sourcePanelEl.addEventListener("click", async (event) => {
    if (!canSync() || event.defaultPrevented || event.button ||
        event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
        !getSelection()?.isCollapsed) return;
    const gutter = event.target.closest(".source-ln");
    const row = gutter?.closest(".source-line");
    if (!row) return;
    await postEditorCursor(Number(row.dataset.line) - 1);
  });
}
