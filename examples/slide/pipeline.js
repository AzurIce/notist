export default class Pipeline extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const root = this.attachShadow({ mode: "open" });
    root.innerHTML = `<style>
      :host{display:block;margin-top:38px}
      div{display:flex;gap:14px}
      button{flex:1;font:600 23px/60px system-ui;color:#275056;background:#edf4f4;border:none;border-radius:8px;cursor:pointer}
      button[aria-pressed=true]{color:white;background:#096c67}
      pre{background:#f6f8fa;border:1px solid #dde5eb;padding:28px 34px;border-radius:10px;font:22px/1.5 monospace;white-space:pre-wrap;overflow-wrap:anywhere}
    </style><div></div><pre aria-live="polite"></pre>`;
    const source = this.getAttribute("notist-source").trimEnd();
    const stages = [
      [
        "01　调用",
        '#syntax_compare(\n    read_text(p"./example.md"),\n    read_text(p"./example.org"),\n    read_text(p"./example.typ")\n)',
      ],
      [
        "02　类型检查",
        "fn syntax_compare(\n    markdown: String,\n    org: String,\n    typst: String\n) -> Block;",
      ],
      [
        "03　求值结果示意",
        "Block · Custom\n  name      syntax_compare\n  markdown  " +
          JSON.stringify(source) +
          "\n  org       …\n  typst     …",
      ],
    ];
    for (const [title, value] of stages) {
      const button = document.createElement("button");
      button.textContent = title;
      button.onclick = () => {
        root
          .querySelectorAll("button")
          .forEach((b) => b.setAttribute("aria-pressed", String(button === b)));
        root.querySelector("pre").textContent = value;
      };
      root.querySelector("div").append(button);
    }
    root.querySelector("button").click();
  }
}
