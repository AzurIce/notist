const expandIcon = `url("data:image/svg+xml,${encodeURIComponent(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"/></svg>',
)}")`;

const closeIcon = `url("data:image/svg+xml,${encodeURIComponent(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18M6 6l12 12"/></svg>',
)}")`;

export default `
  :host {
    display: block;
    min-width: 0;
    --_bg: #faf8f4;
    --_fg: #30332f;
    --_muted: #686e64;
    --_line: #e1e2d9;
    --_surface: #f5f4ee;
    --_surface-alt: #f0f1eb;
    --_accent: #3d6655;
    --_backdrop: rgba(20, 24, 21, 0.48);
    --_shadow: 0 24px 64px -16px rgba(0, 0, 0, 0.28), 0 4px 16px -4px rgba(0, 0, 0, 0.12);
    --pele-bg: var(--bg, var(--_bg));
    --pele-fg: var(--fg, var(--_fg));
    --pele-muted: var(--muted, var(--_muted));
    --pele-line: var(--muted, var(--_muted));
    --pele-border: var(--line, var(--_line));
    --pele-surface: var(--surface, var(--_surface));
    --pele-surface-alt: var(--code, var(--_surface-alt));
    --pele-accent: var(--accent, var(--_accent));
    --pele-font: var(--font-ui, sans-serif);
    --pele-font-mono: var(--font-code, monospace);
  }
  :host([data-pele-scheme="dark"]) {
    --_bg: #1c211e;
    --_fg: #dedfd5;
    --_muted: #a3aba0;
    --_line: #363e36;
    --_surface: #222923;
    --_surface-alt: #252d27;
    --_accent: #a5c7ad;
    --_backdrop: rgba(8, 10, 9, 0.72);
    --_shadow: 0 28px 72px -12px rgba(0, 0, 0, 0.65), 0 4px 18px -4px rgba(0, 0, 0, 0.4);
  }
  :host([notist-theme="light"]), :host([notist-theme="dark"]) {
    --pele-bg: var(--_bg);
    --pele-fg: var(--_fg);
    --pele-muted: var(--_muted);
    --pele-line: var(--_muted);
    --pele-border: var(--_line);
    --pele-surface: var(--_surface);
    --pele-surface-alt: var(--_surface-alt);
    --pele-accent: var(--_accent);
  }
  :host([data-pele-scheme="light"]) dialog.lightbox {
    color-scheme: light;
  }
  :host([data-pele-scheme="dark"]) dialog.lightbox {
    color-scheme: dark;
  }
  .frame {
    position: relative;
    min-width: 0;
    background: var(--pele-bg);
    border-radius: var(--pele-radius, 4px);
  }
  .diagram {
    position: relative;
    min-width: 0;
    background: var(--pele-bg);
    border-radius: var(--pele-radius, 4px);
    --pele-zoom-top: auto;
    --pele-zoom-right: 44px;
    --pele-zoom-bottom: 8px;
    --pele-zoom-left: auto;
  }
  .diagram > svg {
    display: block;
    max-width: 100%;
    height: auto;
    margin-inline: auto;
  }
  .load-error {
    margin: 0;
    color: var(--pele-error, #b44241);
    white-space: pre-wrap;
    font: inherit;
  }
  .control {
    appearance: none;
    position: absolute;
    z-index: 2;
    display: grid;
    place-items: center;
    box-sizing: border-box;
    width: 30px;
    height: 30px;
    margin: 0;
    padding: 0;
    border: 1px solid var(--pele-border);
    border-radius: var(--pele-radius, 4px);
    background: var(--pele-bg);
    color: var(--pele-muted);
    cursor: pointer;
  }
  .control[hidden] {
    display: none;
  }
  .control::before {
    content: "";
    width: 16px;
    height: 16px;
    background-color: currentColor;
    -webkit-mask: var(--_icon) center / contain no-repeat;
    mask: var(--_icon) center / contain no-repeat;
  }
  .control:hover {
    color: var(--pele-fg);
    background: var(--pele-surface-alt);
  }
  .control:focus-visible {
    color: var(--pele-fg);
    outline: 2px solid var(--pele-accent);
    outline-offset: 2px;
  }
  .expand {
    --_icon: ${expandIcon};
    right: 8px;
    bottom: 8px;
  }
  .close {
    --_icon: ${closeIcon};
    top: 12px;
    right: 12px;
  }
  dialog.lightbox {
    box-sizing: border-box;
    width: min(94vw, 1800px);
    height: min(88vh, 1100px);
    height: min(88dvh, 1100px);
    max-width: none;
    max-height: none;
    margin: auto;
    padding: 0;
    border: 1px solid var(--pele-border);
    border-radius: calc(var(--pele-radius, 4px) + 6px);
    background: var(--pele-bg);
    color: var(--pele-fg);
    box-shadow: var(--_shadow);
    overflow: hidden;
    overscroll-behavior: contain;
  }
  dialog.lightbox[open] {
    display: flex;
    flex-direction: column;
  }
  dialog.lightbox::backdrop {
    background: var(--_backdrop);
    backdrop-filter: blur(3px);
  }
  .lightbox-surface {
    position: relative;
    display: flex;
    flex-direction: column;
    flex: 1;
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }
  .lightbox-stage {
    display: flex;
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .lightbox-stage > .diagram {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    width: 100%;
    height: 100%;
    padding: 24px 56px;
    border-radius: 0;
    overflow: hidden;
    --pele-zoom-top: auto;
    --pele-zoom-right: 12px;
    --pele-zoom-bottom: 12px;
    --pele-zoom-left: auto;
  }
  .lightbox-stage > .diagram > svg {
    width: auto;
    max-width: 100%;
    max-height: 100%;
  }
  .lightbox-stage > .diagram > svg[style*="max-width: none"] {
    flex-shrink: 0;
    max-height: none;
  }
  @media (max-width: 600px) {
    dialog.lightbox {
      width: min(96vw, 1800px);
      height: min(90vh, 1100px);
      height: min(90dvh, 1100px);
    }
    .lightbox-stage > .diagram {
      padding: 48px 16px 52px;
    }
  }
`;
