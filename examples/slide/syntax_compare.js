const languages = [
  {
    key: "markdown", title: "Markdown", extension: ".md",
    heading: /^#{1,6}\s/,
    tokens: /(?<code>`[^`]+`)|(?<link>\[[^\]]*\]\([^)]+\))|(?<strong>\*\*[^*]+\*\*)|(?<em>\*[^*]+\*)|(?<marker>^[-+>] )/gm,
  },
  {
    key: "org", title: "Org Mode", extension: ".org",
    heading: /^\*+\s/,
    tokens: /(?<code>~[^~]+~)|(?<link>\[\[.*?\]\])|(?<strong>\*[^*]+\*)|(?<em>\/[^/]+\/)|(?<marker>^#\+(?:begin|end)_quote|^- )/gim,
  },
  {
    key: "typst", title: "Typst", extension: ".typ",
    heading: /^=+\s/,
    tokens: /(?<code>`[^`]+`)|(?<link>"[^"]*")|(?<strong>\*[^*]+\*)|(?<em>_[^_]+_)|(?<marker>#(?:quote|link)|^- )|(?<literal>\b(?:true|false)\b)/gm,
  },
];

const template = document.createElement("template");
template.innerHTML = `
<style>
  :host {
    display:block; margin:1em 0; container-type:inline-size; color-scheme:light dark;
    --ink:light-dark(#222e44,#e0e7f5); --rule:light-dark(#dce3ed,#364155);
    --blue:light-dark(#2157ab,#95bbff); --purple:light-dark(#7440a8,#ceadff);
    --green:light-dark(#08685c,#7edcc7); --orange:light-dark(#a14412,#ffb582);
  }
  :host-context([data-theme=dark]) { color-scheme:dark }
  :host-context([data-theme=light]) { color-scheme:light }
  .frame { border:1px solid var(--rule); border-radius:12px; overflow:auto; color:var(--ink);
    background:light-dark(#fff,#171c26) }
  table { border-collapse:collapse; table-layout:fixed; width:100%; min-width:600px; text-align:left }
  th,td { padding:9px clamp(9px,1.4cqi,18px); vertical-align:middle }
  th+th,td+td { border-left:1px solid var(--rule) }
  th { box-sizing:border-box }
  th:first-child { width:30% }
  th:last-child { width:37% }
  th { font:650 14px/1.6 system-ui,sans-serif; background:light-dark(#f5f8fc,#1e2635);
    border-bottom:1px solid var(--rule) }
  small { float:right; font:normal 12px/1.9 monospace; color:light-dark(#52647e,#a1b0c9) }
  td { white-space:pre-wrap; overflow-wrap:anywhere; font:clamp(12px,1.45cqi,15px)/1.65 ui-monospace,monospace }
  tr:last-child td { vertical-align:top }
  tr+tr td { border-top:1px solid color-mix(in srgb,var(--rule) 58%,transparent) }
  tbody tr:hover { background:color-mix(in srgb,var(--blue) 7%,transparent) }
  .heading,.marker { color:var(--blue); font-weight:650 }
  .strong,.em { color:var(--purple) }
  .strong { font-weight:700 }
  .em { font-style:italic }
  .code,.literal { color:var(--orange) }
  .link { color:var(--green) }
</style>
<div class="frame"><table aria-label="三种文档语言的源码对照">
  <thead><tr></tr></thead><tbody></tbody>
</table></div>`;

function highlight(cell, source, language) {
  if (language.heading.test(source)) {
    cell.className = "heading";
    cell.textContent = source;
    return;
  }
  let cursor = 0;
  for (const match of source.matchAll(language.tokens)) {
    const span = document.createElement("span");
    span.className = Object.keys(match.groups).find(key => match.groups[key] != null);
    span.textContent = match[0];
    cell.append(source.slice(cursor, match.index), span);
    cursor = match.index + match[0].length;
  }
  cell.append(source.slice(cursor));
}

export default class SyntaxCompare extends HTMLElement {
  static observedAttributes = languages.map(({key}) => "notist-" + key);

  constructor() {
    super();
    const root = this.attachShadow({mode: "open"});
    root.append(template.content.cloneNode(true));
    for (const {title, extension} of languages) {
      const th = document.createElement("th");
      const ext = document.createElement("small");
      ext.textContent = extension;
      th.scope = "col";
      th.append(title, ext);
      root.querySelector("thead tr").append(th);
    }
  }

  connectedCallback() { this.render(); }
  attributeChangedCallback() { if (this.isConnected) this.render(); }

  render() {
    // Align blank-line-separated blocks, keeping multi-line quotes and lists intact.
    const columns = languages.map(({key}) =>
      (this.getAttribute("notist-" + key) ?? "").trimEnd().split(/\r?\n(?:[ \t]*\r?\n)+/)
    );
    const body = this.shadowRoot.querySelector("tbody");
    body.replaceChildren();
    const count = Math.max(...columns.map(column => column.length));
    for (let i = 0; i < count; i++) {
      const row = body.insertRow();
      languages.forEach((language, j) => highlight(row.insertCell(), columns[j][i] ?? "", language));
    }
  }
}
