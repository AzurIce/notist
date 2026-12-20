// Event-driven live reload client (only embedded in `notist slide dev`).
const devStatusBtn = $("#dev-status");
const devStatusLabel = devStatusBtn?.querySelector(".dev-label");
const devErrorBox = $("#dev-error");
const devErrorBody = $("#dev-error-body");
const devErrorToggle = $("#dev-error-toggle");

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
});

source.addEventListener("open", () => {
  if (devStatusBtn?.dataset.state === "offline") {
    setDevBadge("live", "实时");
  }
});
