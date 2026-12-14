import styles from "./style.js";

let library;
function load() {
  return library ??= import("https://cdn.jsdelivr.net/npm/pele@1.6.0/dist/pele.js")
    .catch(error => { library = undefined; throw error; });
}

export default class Diagram extends HTMLElement {
  static observedAttributes = ["notist-source", "notist-theme"];
  #revision = 0;
  #renderedRevision = 0;
  #mounted;
  #frame;
  #target;
  #expandButton;
  #dialog;
  #stage;
  #closeButton;
  #media;
  #themeObserver;
  #expanded = false;
  #pointerDownInside = false;
  #updateTheme = () => {
    const requested = this.getAttribute("notist-theme");
    const schemes = this.ownerDocument.defaultView.getComputedStyle(this).colorScheme.split(/\s+/);
    const dark = schemes.includes("dark"), light = schemes.includes("light");
    const automatic = dark !== light ? dark : this.#media.matches;
    this.dataset.peleScheme = (requested === "dark" || (requested !== "light" && automatic)) ? "dark" : "light";
    // Hiding and revealing within one frame may produce no resize notification.
    // Refresh also picks up deferred layouts and inherited font changes.
    this.#mounted?.refresh();
  };
  #syncControls() {
    this.#expandButton.hidden = this.#expanded || !this.renderedSvg;
  }
  #mountOptions(revision) {
    return {
      zoom: this.#expanded ? true : "auto",
      onRender: () => {
        // A hidden container can defer an update until its width is available.
        if (this.isConnected && revision === this.#revision) {
          this.#renderedRevision = revision;
          this.#syncControls();
        }
      },
      onError: () => {
        if (this.isConnected && revision === this.#revision) this.#syncControls();
      },
    };
  }
  #syncMount() {
    if (!this.isConnected || !this.#mounted) return;
    const source = this.getAttribute("notist-source") ?? "";
    this.#mounted.update(source, this.#mountOptions(this.#revision));
    this.#syncControls();
  }
  #restoreInline() {
    this.#expanded = false;
    if (this.#target.parentNode !== this.#frame) this.#frame.prepend(this.#target);
    this.#frame.style.minHeight = "";
    this.#pointerDownInside = false;
  }
  #finishClose() {
    if (!this.#expanded) return;
    this.#restoreInline();
    if (!this.isConnected) return;
    this.#syncMount();
    this.#syncControls();
    if (!this.#expandButton.hidden) this.#expandButton.focus({ preventScroll: true });
  }
  #openLightbox = event => {
    event?.stopPropagation();
    if (!this.isConnected || this.#expanded || !this.renderedSvg) return;
    const { height } = this.#frame.getBoundingClientRect();
    if (height > 0) this.#frame.style.minHeight = `${height}px`;
    this.#expanded = true;
    this.#stage.append(this.#target);
    this.#dialog.showModal();
    this.#syncControls();
    this.#syncMount();
  };
  #closeLightbox = event => {
    event?.stopPropagation();
    if (this.#dialog.open) this.#dialog.close();
    this.#finishClose();
  };
  #onDialogCancel = event => {
    event.preventDefault();
    this.#closeLightbox();
  };
  #onDialogClose = () => {
    this.#finishClose();
  };
  #onDialogPointerDown = event => {
    this.#pointerDownInside = event.target !== this.#dialog;
  };
  #onDialogClick = event => {
    const startedInside = this.#pointerDownInside;
    this.#pointerDownInside = false;
    if (event.target === this.#dialog && !startedInside) this.#closeLightbox(event);
  };
  #onDialogKeyDown = event => {
    // Let native <dialog> cancel close the lightbox on Escape even if the
    // focused diagram is zoomed in, without leaking Escape to host editors.
    if (event.key === "Escape") event.stopPropagation();
  };
  #onDialogWheel = event => {
    // Prevent background document scroll while preserving Pele's ctrl/meta+wheel zoom.
    if (this.#dialog.open && !event.ctrlKey && !event.metaKey) event.preventDefault();
  };
  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    root.innerHTML = `<style>${styles}</style><div class="frame"><div class="diagram"></div><button type="button" class="control expand" aria-label="Expand diagram" title="Expand diagram" hidden></button></div><dialog class="lightbox" aria-label="Expanded diagram"><div class="lightbox-surface"><div class="lightbox-stage"></div><button type="button" class="control close" aria-label="Close diagram" title="Close diagram"></button></div></dialog>`;
    this.#frame = root.querySelector(".frame");
    this.#target = root.querySelector(".diagram");
    this.#expandButton = root.querySelector(".expand");
    this.#dialog = root.querySelector(".lightbox");
    this.#stage = root.querySelector(".lightbox-stage");
    this.#closeButton = root.querySelector(".close");
    this.#expandButton.addEventListener("click", this.#openLightbox);
    this.#closeButton.addEventListener("click", this.#closeLightbox);
    this.#dialog.addEventListener("cancel", this.#onDialogCancel);
    this.#dialog.addEventListener("close", this.#onDialogClose);
    this.#dialog.addEventListener("pointerdown", this.#onDialogPointerDown);
    this.#dialog.addEventListener("click", this.#onDialogClick);
    this.#dialog.addEventListener("keydown", this.#onDialogKeyDown, true);
    this.#dialog.addEventListener("wheel", this.#onDialogWheel, { passive: false });
  }
  connectedCallback() {
    this.#media = this.ownerDocument.defaultView.matchMedia("(prefers-color-scheme: dark)");
    this.#media.addEventListener("change", this.#updateTheme);
    this.#themeObserver = new MutationObserver(this.#updateTheme);
    for (let ancestor = this; ancestor; ancestor = ancestor.parentElement ?? ancestor.getRootNode().host) {
      this.#themeObserver.observe(ancestor, { attributes: true, attributeFilter: ["data-theme", "class", "style"] });
    }
    this.#updateTheme();
    this.update();
  }
  disconnectedCallback() {
    this.#revision++;
    this.#media?.removeEventListener("change", this.#updateTheme);
    this.#themeObserver?.disconnect();
    this.#mounted?.destroy();
    this.#mounted = undefined;
    if (this.#dialog.open) this.#dialog.close();
    this.#restoreInline();
    this.#syncControls();
  }
  attributeChangedCallback(name) {
    if (!this.isConnected || !this.#media) return;
    if (name === "notist-theme") this.#updateTheme();
    else this.update();
  }
  get renderedSvg() {
    return this.isConnected && this.#renderedRevision === this.#revision && this.#mounted?.error === undefined
      ? this.#target.querySelector("svg.pele")
      : null;
  }
  async update() {
    const revision = ++this.#revision;
    const source = this.getAttribute("notist-source") ?? "";
    this.#syncControls();
    try {
      const { mount } = await load();
      if (!this.isConnected || revision !== this.#revision) return;
      // Pele owns resizing, font remeasurement, zoom and source-error recovery.
      // Its mount is synchronous; only the shared library load can become stale.
      const options = this.#mountOptions(revision);
      if (this.#mounted) this.#mounted.update(source, options);
      else this.#mounted = mount(this.#target, source, options);
      this.#syncControls();
    } catch (error) {
      if (!this.isConnected || revision !== this.#revision) return;
      this.#mounted?.destroy();
      this.#mounted = undefined;
      if (this.#dialog.open) this.#dialog.close();
      this.#restoreInline();
      const message = this.ownerDocument.createElement("pre");
      message.className = "load-error";
      message.setAttribute("role", "alert");
      message.textContent = `Diagram error: ${error.message}`;
      this.#target.replaceChildren(message);
      this.#syncControls();
    }
  }
}
