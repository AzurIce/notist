export default class Columns extends HTMLElement {
  static notistLayout = true;

  connectedCallback() {
    if (this.shadowRoot) return;
    this.attachShadow({ mode: "open" }).innerHTML = `
      <style>
        :host { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); }
        ::slotted(*) { min-width: 0; overflow-wrap: anywhere; }
      </style>
      <slot name="items"></slot>`;
    this.style.gridTemplateColumns = this.getAttribute("notist-widths");
    this.style.gap = this.getAttribute("notist-gap");
  }
}
