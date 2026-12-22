// Never clone/import a live tree: even a detached clone can run constructors.
// Keep shadow trees separate so :host, slots and tree-local SVG ids still work.
function snapshotPage(page, observe, pending, index) {
  const prefix = "notist-thumb-" + index + "-";
  const ids = new Map(
    Array.from(page.querySelectorAll("[id]"), (el) => [el.id, prefix + el.id]),
  );
  const fragment = (value) =>
    value.startsWith("#") && ids.has(value.slice(1))
      ? "#" + ids.get(value.slice(1))
      : value;
  const urls = (value) =>
    value.replace(
      /url\(\s*(['"]?)(#[^)'"]+)\1\s*\)/gi,
      (_, quote, ref) => "url(" + quote + fragment(ref) + quote + ")",
    );

  function copyChildren(source, target, scoped) {
    for (const child of source.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        target.append(
          !scoped && source.localName === "style"
            ? urls(child.data)
            : child.data,
        );
      } else if (child.nodeType === Node.ELEMENT_NODE) {
        const copy = snapshot(child, scoped);
        if (copy) target.append(copy);
      }
    }
  }

  function snapshot(el, scoped) {
    const tag = el.localName;
    if (
      /^(script|base|meta|template|noscript|animate|animateMotion|animateTransform|set)$/.test(
        tag,
      )
    )
      return;
    if (tag === "link" && el.rel !== "stylesheet") return;
    const custom = el instanceof HTMLElement && tag.includes("-");
    // Failed inline renderers can append lengthy diagnostics to the source.
    // Keep those on the live slide, where they are readable.
    const inlineFallback =
      custom &&
      el.matches('[notist-content="inline"][notist-text]') &&
      el.shadowRoot
        ?.querySelector('[role="status"],[role="alert"]')
        ?.textContent.trim();
    const media = /^(iframe|object|embed|audio|video)$/.test(tag);
    const node =
      custom || media
        ? document.createElement("span")
        : document.createElementNS(el.namespaceURI, tag);
    for (const attr of el.attributes) {
      const name = attr.localName;
      if (
        /^(on.*|is|autofocus|tabindex|accesskey|contenteditable|autoplay|form|srcdoc|popover)$/i.test(
          name,
        )
      )
        continue;
      if (media && /^(src|data|allow|name)$/.test(name)) continue;
      if (name === "name" && el instanceof HTMLInputElement) continue;
      let value = attr.value;
      if (name === "href" && el instanceof HTMLAnchorElement) continue;
      if (!scoped) {
        if (name === "id") value = ids.get(value);
        else if (name === "href") value = fragment(value);
        else if (value.includes("url(")) value = urls(value);
      }
      // Parsed HTML can contain attribute names rejected by setAttribute.
      const copy = attr.cloneNode();
      copy.value = value;
      node.setAttributeNodeNS(copy);
    }
    if (custom || media) {
      const style = getComputedStyle(el);
      node.style.display = style.display;
      if (custom && !el.shadowRoot) pending.push(el);
      if (inlineFallback) {
        observe(el.shadowRoot);
        node.textContent = el.getAttribute("notist-text");
        return node;
      }
      if (media || (!el.shadowRoot && !el.hasChildNodes())) {
        node.textContent =
          el.getAttribute("notist-text") ||
          el.title ||
          el.getAttribute("aria-label") ||
          "…";
        if (style.display !== "inline") {
          node.style.width = style.width;
          node.style.height = style.height;
          node.style.overflow = "hidden";
        }
        return node;
      }
    }
    copyChildren(el, node, scoped);
    if (el.shadowRoot) {
      const root = node.attachShadow({ mode: "open" });
      root.adoptedStyleSheets = el.shadowRoot.adoptedStyleSheets;
      observe(el.shadowRoot);
      copyChildren(el.shadowRoot, root, true);
    }
    if (el instanceof HTMLTextAreaElement) node.value = el.value;
    if (el instanceof HTMLInputElement) {
      if (!["file", "password"].includes(el.type)) node.value = el.value;
      node.checked = el.checked;
    }
    if (el instanceof HTMLCanvasElement) {
      try {
        node.getContext("2d").drawImage(el, 0, 0);
      } catch {}
    }
    return node;
  }

  observe(page.firstElementChild);
  const preview = snapshot(page, false);
  preview.hidden = false;
  preview.inert = true;
  return preview;
}

// The stage itself is the cache. Watch only live content (including open
// roots), never transition attributes, slide visibility or the snapshot.
function watchThumbnail(page, stage, index) {
  let timer, probe;
  const observer = new MutationObserver(schedule);
  let listeners;
  function observe(root) {
    observer.observe(root, {
      subtree: true,
      childList: true,
      attributes: true,
      characterData: true,
    });
    for (const type of ["load", "error", "input", "change"]) {
      root.addEventListener(type, schedule, {
        capture: true,
        signal: listeners.signal,
      });
    }
  }
  function schedule() {
    clearTimeout(timer);
    timer = setTimeout(render, 100);
  }
  function render() {
    clearTimeout(timer);
    clearTimeout(probe);
    observer.disconnect();
    listeners?.abort();
    listeners = new AbortController();
    const pending = [];
    stage.replaceChildren(snapshotPage(page, observe, pending, index));
    // attachShadow alone produces no mutation. Probe unresolved hosts only.
    let delay = 100;
    function check() {
      if (pending.some((el) => el.shadowRoot)) render();
      else if (delay < 3200) {
        delay *= 2;
        probe = setTimeout(check, delay);
      }
    }
    if (pending.length) probe = setTimeout(check, delay);
  }
  return {
    render,
    dispose() {
      observer.disconnect();
      listeners?.abort();
      clearTimeout(timer);
      clearTimeout(probe);
    },
  };
}
