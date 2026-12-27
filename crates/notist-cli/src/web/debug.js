// Compiler Pipeline IR Inspector (dev-only; never embedded in offline `slide build`).
(() => {
  if (!bootstrap?.dev) return;

  // ---------------------------------------------------------------------------
  // 1. Mount 4th segmented button (`调试`) into `#view-mode` + `#debug-panel`
  // ---------------------------------------------------------------------------
  const debugModeBtn = document.createElement("button");
  debugModeBtn.type = "button";
  debugModeBtn.className = "view-mode-btn";
  debugModeBtn.id = "view-debug";
  debugModeBtn.dataset.view = "debug";
  debugModeBtn.setAttribute("aria-pressed", "false");
  debugModeBtn.setAttribute("aria-label", "调试模式");
  debugModeBtn.title = "查看 AST、求值前 IR 与求值后 IR";
  debugModeBtn.innerHTML =
    `<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">` +
    `<circle cx="4" cy="3.5" r="1.5" />` +
    `<circle cx="12" cy="7.5" r="1.5" />` +
    `<circle cx="12" cy="12.5" r="1.5" />` +
    `<path d="M4 5v5.5a2 2 0 0 0 2 2h4.5M4 7.5h6.5" />` +
    `</svg>` +
    `<span>调试</span>`;
  viewModeEl?.append(debugModeBtn);

  const hintsEl = document.querySelector("aside .hints");
  if (hintsEl) {
    const hint = document.createElement("span");
    hint.className = "hint debug-hint";
    hint.innerHTML = `<kbd>1</kbd><kbd>2</kbd><kbd>3</kbd> 阶段`;
    hintsEl.append(hint);
  }

  const panel = document.createElement("section");
  panel.id = "debug-panel";
  panel.className = "debug-panel";
  panel.setAttribute("aria-label", "编译管线 IR 检视器");
  panel.hidden = true;
  panel.innerHTML = `
    <div class="debug-head">
      <div class="debug-head-left">
        <div class="debug-stage-group" role="group" aria-label="编译阶段">
          <button type="button" class="debug-stage-btn" data-stage="ast" aria-pressed="true" title="语法树 BlockPiece (快捷键 1)">AST</button>
          <button type="button" class="debug-stage-btn" data-stage="lowered" aria-pressed="false" title="类型检查后 CheckedExpr (快捷键 2)">求值前 IR</button>
          <button type="button" class="debug-stage-btn" data-stage="evaluated" aria-pressed="false" title="求值后 Content IR Block (快捷键 3)">求值后 IR</button>
        </div>
        <span id="debug-count" class="debug-count" role="status"></span>
      </div>
      <div class="debug-actions">
        <button id="debug-raw-toggle" class="source-action-btn" type="button" aria-pressed="false" title="切换原始 JSON 结构视图">
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M5.5 3.5c-1 0-1.5.5-1.5 1.5v1.6c0 .7-.4 1.2-1 1.4.6.2 1 .7 1 1.4V11c0 1 .5 1.5 1.5 1.5M10.5 3.5c1 0 1.5.5 1.5 1.5v1.6c0 .7.4 1.2 1 1.4-.6.2-1 .7-1 1.4V11c0 1-.5 1.5-1.5 1.5" />
          </svg>
          <span>JSON</span>
        </button>
        <button id="debug-copy" class="source-action-btn" type="button" aria-label="复制当前阶段 JSON" title="复制当前阶段完整原始 JSON">
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <rect x="5.5" y="5.5" width="8" height="8" rx="1.5" />
            <path d="M10.5 5.5V4a1.5 1.5 0 0 0-1.5-1.5H4A1.5 1.5 0 0 0 2.5 4v5A1.5 1.5 0 0 0 4 10.5h1.5" />
          </svg>
          <span class="source-copy-label">复制</span>
        </button>
      </div>
    </div>
    <div class="debug-toolbar">
      <div class="debug-search-wrap">
        <svg class="debug-search-icon" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
          <circle cx="7" cy="7" r="4.5" />
          <path d="M10.5 10.5L13.8 13.8" />
        </svg>
        <input id="debug-search" class="debug-search" type="search" placeholder="筛选节点、@注解或文本…  (/)" aria-label="筛选编译树节点" autocomplete="off" spellcheck="false" />
        <button id="debug-search-clear" class="debug-search-clear" type="button" aria-label="清空筛选" hidden>×</button>
      </div>
      <div class="debug-depth-group" role="group" aria-label="展开深度">
        <button id="debug-fold" class="debug-tool-btn" type="button" title="全部折叠">折叠</button>
        <button id="debug-depth-2" class="debug-tool-btn" type="button" aria-pressed="true" title="智能展开默认层级">2层</button>
        <button id="debug-expand-all" class="debug-tool-btn" type="button" title="全部展开">全展</button>
      </div>
    </div>
    <div id="debug-shared-notice" class="debug-notice" hidden>
      <span class="debug-notice-dot" aria-hidden="true"></span>
      <span id="debug-shared-text"></span>
    </div>
    <div id="debug-state-banner" class="debug-notice" role="alert" hidden>
      <span class="debug-notice-dot" aria-hidden="true"></span>
      <span id="debug-state-text"></span>
    </div>
    <div id="debug-scroll" class="debug-scroll">
      <div id="debug-tree"></div>
    </div>
  `;
  (sourcePanelEl || main).after(panel);

  const stageBtns = [...panel.querySelectorAll(".debug-stage-btn")];
  const countEl = panel.querySelector("#debug-count");
  const rawToggleBtn = panel.querySelector("#debug-raw-toggle");
  const copyBtn = panel.querySelector("#debug-copy");
  const searchInput = panel.querySelector("#debug-search");
  const searchClearBtn = panel.querySelector("#debug-search-clear");
  const foldBtn = panel.querySelector("#debug-fold");
  const depth2Btn = panel.querySelector("#debug-depth-2");
  const expandAllBtn = panel.querySelector("#debug-expand-all");
  const sharedNoticeEl = panel.querySelector("#debug-shared-notice");
  const sharedTextEl = panel.querySelector("#debug-shared-text");
  const stateBannerEl = panel.querySelector("#debug-state-banner");
  const stateTextEl = panel.querySelector("#debug-state-text");
  const scrollEl = panel.querySelector("#debug-scroll");
  const treeEl = panel.querySelector("#debug-tree");

  // ---------------------------------------------------------------------------
  // 2. State
  // ---------------------------------------------------------------------------
  let debugData = null;
  let stage = "ast"; // "ast" | "lowered" | "evaluated"
  let rawMode = false;
  let depthPreset = "smart"; // "fold" | "smart" | "all"
  let searchQuery = "";
  let selectedBlockIndex = 0;
  let selectedSpan = null;
  let inFlightController = null;
  let inFlightSeq = 0;
  let loadedPage = -1;
  let loadedRevision = "";
  let loadingTimer = 0;

  // ---------------------------------------------------------------------------
  // 3. Utilities (JSON i64-preserving parse, Span -> Line, Type shortening)
  // ---------------------------------------------------------------------------
  function el(tag, text, cls) {
    const node = document.createElement(tag);
    if (text != null) node.textContent = text;
    if (cls) node.className = cls;
    return node;
  }

  function parsePreservingBigInts(text) {
    return JSON.parse(text, (key, value, context) =>
      JSON.rawJSON && context?.source && Number.isInteger(value) && !Number.isSafeInteger(value)
        ? JSON.rawJSON(context.source)
        : value,
    );
  }

  function rawScalarText(v) {
    if (JSON.isRawJSON?.(v)) return v.rawJSON;
    return String(v);
  }

  function shortModulePath(mod) {
    if (!mod || typeof mod !== "string") return "";
    const extract = (s) => {
      const stripped = s
        .replace(/\/(?:lib|mod)\.not$/, "")
        .replace(/\.(?:not|md)$/, "")
        .replace(/\/+$/, "");
      let seg = stripped.split("/").pop() || "";
      seg = seg.replace(/^path\+/, "");
      if (!seg || seg === "." || seg === ".." || seg === "lib" || seg === "mod") return "";
      return seg;
    };
    const hashIdx = mod.lastIndexOf("#");
    if (hashIdx !== -1) {
      return extract(mod.slice(hashIdx + 1)) || extract(mod.slice(0, hashIdx));
    }
    return extract(mod);
  }

  function fullTypeId(typeId) {
    if (!typeId) return "";
    if (typeof typeId === "string") return typeId;
    if (typeof typeId === "object" && typeId.name) {
      return typeId.module ? `${typeId.module}::${typeId.name}` : typeId.name;
    }
    return String(typeId);
  }

  function shortTypeId(typeId) {
    if (!typeId) return "";
    if (typeof typeId === "object" && typeId.name) {
      const mod = shortModulePath(typeId.module);
      return mod ? `${mod}::${typeId.name}` : typeId.name;
    }
    if (typeof typeId !== "string") return "";
    const idx = typeId.lastIndexOf("::");
    if (idx === -1) return typeId;
    const mod = shortModulePath(typeId.slice(0, idx));
    const name = typeId.slice(idx + 2);
    return mod ? `${mod}::${name}` : name;
  }

  function spanToLocation(span) {
    if (!span || typeof span.start !== "number" || typeof span.end !== "number") return null;
    if (span.start === 0 && span.end === 0) return null;
    const ranges = debugData?.lineByteRanges;
    const maxLen = debugData?.sourceByteLen || 0;
    if (!Array.isArray(ranges) || ranges.length === 0 || (maxLen > 0 && span.end > maxLen)) {
      return {
        label: `[${span.start}, ${span.end})`,
        startLine: null,
        endLine: null,
        start: span.start,
        end: span.end,
      };
    }
    const findLine = (offset) => {
      let lo = 0;
      let hi = ranges.length - 1;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (ranges[mid][0] <= offset) lo = mid;
        else hi = mid - 1;
      }
      return lo + 1;
    };
    const startLine = findLine(span.start);
    const endOffset = span.end > span.start ? span.end - 1 : span.start;
    const endLine = findLine(endOffset);
    return {
      label: startLine === endLine ? `L${startLine}` : `L${startLine}–${endLine}`,
      startLine,
      endLine,
      start: span.start,
      end: span.end,
    };
  }

  function previewText(str, max = 52) {
    if (typeof str !== "string") return "";
    const flat = str.replace(/\r?\n/g, " ↵ ").replace(/\s+/g, " ").trim();
    if (flat.length <= max) return flat;
    return flat.slice(0, max - 1) + "…";
  }

  function symbolNameFor(fnId) {
    const key = rawScalarText(fnId);
    return debugData?.symbols?.[key] || null;
  }

  function isSpanObj(v) {
    return v && typeof v === "object" && !Array.isArray(v) && typeof v.start === "number" && typeof v.end === "number" && Object.keys(v).length === 2;
  }

  // ---------------------------------------------------------------------------
  // 4. Semantic IR Node Model
  //
  // Normalized node shape:
  // {
  //   key?: string,          // optional field prefix (e.g. "slot", "cond", "body")
  //   kind: string,          // primary constructor/tag (e.g. "Heading(2)", "Call", "Custom")
  //   kindStyle?: "block" | "inline" | "call" | "custom" | "kw" | "muted",
  //   kindTitle?: string,    // tooltip for kind (e.g. full TypeId or module path)
  //   summary?: Array<{ text: string, cls: string, title?: string }>,
  //   attrs?: Array<{ label: string, title?: string }>,
  //   span?: { start: number, end: number } | null,
  //   longText?: string,     // optional collapsible multiline text payload
  //   children?: Node[],     // child semantic nodes
  //   blockIndex?: number,   // top-level block index for cross-stage focus sync
  // }
  // ---------------------------------------------------------------------------

  // --- Shared helpers for AST expressions & attributes ---
  function astPlainInlines(inlines) {
    if (!Array.isArray(inlines)) return "";
    let out = "";
    for (const item of inlines) {
      if (!item || typeof item !== "object") continue;
      if (item.Text) out += item.Text[0] || "";
      else if (item.Raw) out += "`" + (item.Raw[0] || "") + "`";
      else if (item.Math) out += "$" + (item.Math[0] || "") + "$";
      else if (item.Strong) out += astPlainInlines(item.Strong[0]);
      else if (item.Emph) out += astPlainInlines(item.Emph[0]);
      else if (item.Strike) out += astPlainInlines(item.Strike[0]);
      else if (item.Link) out += astPlainInlines(item.Link.label) || item.Link.target || "";
      else if (item.Image) out += item.Image.alt || item.Image.target || "";
      else if (item.Attributed) out += astPlainInlines([item.Attributed.target]);
      else if (item.Expr) out += "#" + astExprInline(item.Expr[0]);
    }
    return out;
  }

  function astExprInline(expr) {
    if (!expr || typeof expr !== "object") return String(expr ?? "");
    const k = expr.kind;
    if (k === "Unit" || k === "EmptyParen") return "()";
    if (!k || typeof k !== "object") return String(k ?? "");
    if ("Name" in k) return k.Name;
    if ("Bool" in k) return String(k.Bool);
    if ("Int" in k) return rawScalarText(k.Int);
    if ("Float" in k) return String(k.Float);
    if ("String" in k) return JSON.stringify(previewText(k.String, 24));
    if ("Path" in k) return `p"${previewText(k.Path, 24)}"`;
    if ("Member" in k) return `${astExprInline(k.Member[0])}.${k.Member[1]}`;
    if ("Call" in k) {
      const [callee, args] = k.Call;
      const argStr = (args || []).map(astExprInline).join(", ");
      return `${astExprInline(callee)}(${argStr})`;
    }
    if ("MethodCall" in k) {
      const [recv, method, args] = k.MethodCall;
      const argStr = (args || []).map(astExprInline).join(", ");
      return `${astExprInline(recv)}.${method}(${argStr})`;
    }
    if ("StructLiteral" in k) {
      const target = astExprInline(k.StructLiteral.target);
      const fs = k.StructLiteral.fields || [];
      if (!fs.length) return `${target} {}`;
      const parts = fs.slice(0, 3).map((f) => `${f.name}: ${astExprInline(f.value)}`);
      return `${target} { ${parts.join(", ")}${fs.length > 3 ? ", …" : ""} }`;
    }
    if ("BlockLiteral" in k) return `[${k.BlockLiteral.length} 块]`;
    if ("InlineLiteral" in k) return JSON.stringify(previewText(astPlainInlines(k.InlineLiteral), 24));
    if ("ListLiteral" in k) return `[${k.ListLiteral.map(astExprInline).join(", ")}]`;
    if ("AttachAttrs" in k) return astExprInline(k.AttachAttrs[1]);
    if ("Unary" in k) return `${k.Unary[0]}(${astExprInline(k.Unary[1])})`;
    if ("Binary" in k) return `${astExprInline(k.Binary[1])} ${k.Binary[0]} ${astExprInline(k.Binary[2])}`;
    return Object.keys(k)[0] || "Expr";
  }

  function astAttrBadge(attr) {
    const expr = attr?.expr;
    const k = expr?.kind;
    if (!k || typeof k !== "object") return { label: "@attr" };
    if ("Name" in k) return { label: `@${k.Name}`, title: `@${k.Name}` };
    if ("StructLiteral" in k) {
      const target = astExprInline(k.StructLiteral.target);
      const full = `@${astExprInline(expr)}`;
      const firstStr = (k.StructLiteral.fields || []).find((f) => f.name === "name" && f.value?.kind?.String);
      const label = firstStr
        ? `@${target}(${previewText(firstStr.value.kind.String, 18)})`
        : `@${target}`;
      return { label, title: full };
    }
    if ("Call" in k) {
      const full = `@${astExprInline(expr)}`;
      return { label: full.length > 28 ? `@${astExprInline(k.Call[0])}(…)` : full, title: full };
    }
    const full = `@${astExprInline(expr)}`;
    return { label: previewText(full, 26), title: full };
  }

  function adaptAstAttrNode(attr) {
    const badge = astAttrBadge(attr);
    const k = attr?.expr?.kind;
    const children = [];
    if (k && typeof k === "object" && "StructLiteral" in k) {
      for (const f of k.StructLiteral.fields || []) {
        children.push(adaptAstExpr(f.value, f.name));
      }
    } else if (k && typeof k === "object" && "Call" in k) {
      for (const [i, arg] of (k.Call[1] || []).entries()) {
        children.push(adaptAstExpr(arg, `arg${i}`));
      }
    }
    return {
      kind: badge.label,
      kindStyle: "muted",
      kindTitle: badge.title,
      span: attr?.span || attr?.expr?.span || null,
      children,
    };
  }

  function adaptAstInline(piece, key) {
    if (!piece || typeof piece !== "object") return { key, kind: String(piece), kindStyle: "muted" };
    if ("Text" in piece) {
      const [txt, span] = piece.Text;
      return {
        key,
        kind: "Text",
        kindStyle: "inline",
        summary: [{ text: JSON.stringify(previewText(txt, 60)), cls: "ir-str", title: txt }],
        span,
      };
    }
    if ("Raw" in piece) {
      const [txt, span] = piece.Raw;
      return {
        key,
        kind: "Raw",
        kindStyle: "inline",
        summary: [{ text: "`" + previewText(txt, 48) + "`", cls: "ir-str", title: txt }],
        span,
      };
    }
    if ("Math" in piece) {
      const [txt, span] = piece.Math;
      return {
        key,
        kind: "Math",
        kindStyle: "inline",
        summary: [{ text: `$${previewText(txt, 48)}$`, cls: "ir-lit", title: txt }],
        span,
      };
    }
    for (const tag of ["Strong", "Emph", "Strike"]) {
      if (tag in piece) {
        const [items, span] = piece[tag];
        const flat = astPlainInlines(items);
        if (items.length === 1 && items[0]?.Text) {
          return {
            key,
            kind: tag,
            kindStyle: "inline",
            summary: [{ text: JSON.stringify(previewText(items[0].Text[0], 50)), cls: "ir-str", title: items[0].Text[0] }],
            span,
          };
        }
        return {
          key,
          kind: tag,
          kindStyle: "inline",
          summary: flat ? [{ text: JSON.stringify(previewText(flat, 44)), cls: "ir-str" }] : [],
          span,
          children: items.map((c) => adaptAstInline(c)),
        };
      }
    }
    if ("Link" in piece) {
      const { target, label, kind, span } = piece.Link;
      const lbl = astPlainInlines(label);
      return {
        key,
        kind: kind === "WikiLink" ? "WikiLink" : "Link",
        kindStyle: "inline",
        summary: [
          ...(lbl ? [{ text: JSON.stringify(previewText(lbl, 30)), cls: "ir-str" }] : []),
          { text: `→ ${previewText(target, 32)}`, cls: "ir-meta", title: target },
        ],
        span,
        children: label.length > 1 || (label[0] && !label[0].Text) ? label.map((c) => adaptAstInline(c)) : [],
      };
    }
    if ("Image" in piece) {
      const { target, alt, span } = piece.Image;
      return {
        key,
        kind: "Image",
        kindStyle: "inline",
        summary: [
          ...(alt ? [{ text: JSON.stringify(previewText(alt, 28)), cls: "ir-str" }] : []),
          { text: previewText(target, 34), cls: "ir-meta", title: target },
        ],
        span,
      };
    }
    if ("Expr" in piece) {
      const [expr, span] = piece.Expr;
      return adaptAstExpr(expr, key, span);
    }
    if ("Attributed" in piece) {
      const { attrs, target, span } = piece.Attributed;
      const inner = adaptAstInline(target, key);
      inner.attrs = [...(attrs || []).map(astAttrBadge), ...(inner.attrs || [])];
      if (!inner.span) inner.span = span;
      return inner;
    }
    const variant = Object.keys(piece)[0];
    return { key, kind: variant || "Inline", kindStyle: "inline" };
  }

  function adaptAstExpr(expr, key, fallbackSpan) {
    if (!expr || typeof expr !== "object") {
      return { key, kind: String(expr), kindStyle: "muted" };
    }
    const k = expr.kind;
    const span = expr.span || fallbackSpan || null;
    if (k === "Unit" || k === "EmptyParen") {
      return { key, kind: "Unit", kindStyle: "muted", summary: [{ text: "()", cls: "ir-meta" }], span };
    }
    if (!k || typeof k !== "object") {
      return { key, kind: String(k), kindStyle: "muted", span };
    }
    if ("String" in k) {
      const s = k.String;
      const long = s.length > 84 || s.includes("\n");
      return {
        key,
        kind: "String",
        kindStyle: "muted",
        summary: long ? [] : [{ text: JSON.stringify(s), cls: "ir-str" }],
        longText: long ? s : undefined,
        span,
      };
    }
    if ("Int" in k) {
      return { key, kind: "Int", kindStyle: "muted", summary: [{ text: rawScalarText(k.Int), cls: "ir-lit" }], span };
    }
    if ("Float" in k) {
      return { key, kind: "Float", kindStyle: "muted", summary: [{ text: String(k.Float), cls: "ir-lit" }], span };
    }
    if ("Bool" in k) {
      return { key, kind: "Bool", kindStyle: "muted", summary: [{ text: String(k.Bool), cls: "ir-kw" }], span };
    }
    if ("Path" in k) {
      return { key, kind: "Path", kindStyle: "muted", summary: [{ text: `p"${k.Path}"`, cls: "ir-str" }], span };
    }
    if ("Name" in k) {
      return { key, kind: "Name", kindStyle: "muted", summary: [{ text: k.Name, cls: "ir-prop" }], span };
    }
    if ("Member" in k) {
      return { key, kind: "Member", kindStyle: "muted", summary: [{ text: astExprInline(expr), cls: "ir-prop" }], span };
    }
    if ("Call" in k || "MethodCall" in k) {
      const isMethod = "MethodCall" in k;
      const calleeText = isMethod
        ? `${astExprInline(k.MethodCall[0])}.${k.MethodCall[1]}`
        : astExprInline(k.Call[0]);
      const args = isMethod ? k.MethodCall[2] : k.Call[1];
      const slot = isMethod ? k.MethodCall[3] : k.Call[2];
      const argPreview = (args || []).map(astExprInline).join(", ");
      const children = [];
      for (const [i, a] of (args || []).entries()) {
        children.push(adaptAstExpr(a, `arg${i}`));
      }
      if (slot) {
        children.push(adaptAstExpr(slot, "slot"));
      }
      return {
        key,
        kind: calleeText,
        kindStyle: "call",
        summary: argPreview ? [{ text: `(${previewText(argPreview, 40)})`, cls: "ir-prop", title: `(${argPreview})` }] : [{ text: "()", cls: "ir-meta" }],
        span,
        children,
      };
    }
    if ("BlockLiteral" in k) {
      const pieces = k.BlockLiteral || [];
      return {
        key,
        kind: "BlockLiteral",
        kindStyle: "block",
        summary: [{ text: `${pieces.length} 块`, cls: "ir-meta" }],
        span,
        children: pieces.map((b) => adaptAstBlock(b)),
      };
    }
    if ("InlineLiteral" in k) {
      const pieces = k.InlineLiteral || [];
      const flat = astPlainInlines(pieces);
      return {
        key,
        kind: "InlineLiteral",
        kindStyle: "inline",
        summary: flat ? [{ text: JSON.stringify(previewText(flat, 44)), cls: "ir-str" }] : [{ text: `${pieces.length}`, cls: "ir-meta" }],
        span,
        children: pieces.map((c) => adaptAstInline(c)),
      };
    }
    if ("StructLiteral" in k) {
      const target = astExprInline(k.StructLiteral.target);
      const fields = k.StructLiteral.fields || [];
      return {
        key,
        kind: target,
        kindStyle: "custom",
        summary: [{ text: `{ ${fields.length} 字段 }`, cls: "ir-meta" }],
        span,
        children: fields.map((f) => adaptAstExpr(f.value, f.name)),
      };
    }
    if ("ListLiteral" in k) {
      const items = k.ListLiteral || [];
      return {
        key,
        kind: "List",
        kindStyle: "muted",
        summary: [{ text: `[${items.length}]`, cls: "ir-meta" }],
        span,
        children: items.map((it, i) => adaptAstExpr(it, `[${i}]`)),
      };
    }
    if ("AttachAttrs" in k) {
      const [attrs, inner] = k.AttachAttrs;
      const adapted = adaptAstExpr(inner, key, span);
      adapted.attrs = [...(attrs || []).map(astAttrBadge), ...(adapted.attrs || [])];
      return adapted;
    }
    const variant = Object.keys(k)[0];
    return {
      key,
      kind: variant || "Expr",
      kindStyle: "kw",
      summary: [{ text: previewText(astExprInline(expr), 46), cls: "ir-meta" }],
      span,
    };
  }

  function adaptAstBlock(piece, blockIndex) {
    if (!piece || typeof piece !== "object") return { kind: String(piece), kindStyle: "muted", blockIndex };
    const variant = Object.keys(piece)[0];
    const body = piece[variant];
    const attrs = Array.isArray(body?.attrs) ? body.attrs : [];
    const attrBadges = attrs.map(astAttrBadge);
    const span = body?.span || null;
    const attrChildren = attrs.length
      ? [{ kind: "@attrs", kindStyle: "muted", summary: [{ text: `${attrs.length}`, cls: "ir-meta" }], children: attrs.map(adaptAstAttrNode) }]
      : [];

    if (variant === "Heading") {
      const flat = astPlainInlines(body.title);
      const inlineChildren = (body.title || []).map((c) => adaptAstInline(c));
      const singlePlainText = inlineChildren.length === 1 && body.title?.[0]?.Text != null;
      return {
        kind: `Heading(${body.level})`,
        kindStyle: "block",
        summary: flat ? [{ text: JSON.stringify(previewText(flat, 46)), cls: "ir-str", title: flat }] : [],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...(singlePlainText ? [] : inlineChildren)],
      };
    }
    if (variant === "Paragraph") {
      const flat = astPlainInlines(body.inlines);
      const inlineChildren = (body.inlines || []).map((c) => adaptAstInline(c));
      return {
        kind: "Paragraph",
        kindStyle: "block",
        summary: flat ? [{ text: JSON.stringify(previewText(flat, 48)), cls: "ir-str", title: flat }] : [],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...(inlineChildren.length === 1 && !attrChildren.length && body.inlines[0]?.Text ? [] : inlineChildren)],
      };
    }
    if (variant === "Quote") {
      const subBlocks = (body.body || []).map((b) => adaptAstBlock(b));
      const firstPreview = subBlocks[0]?.summary?.[0]?.text;
      return {
        kind: "Quote",
        kindStyle: "block",
        summary: firstPreview
          ? [{ text: firstPreview, cls: "ir-str" }, ...(subBlocks.length > 1 ? [{ text: `+${subBlocks.length - 1}`, cls: "ir-meta" }] : [])]
          : [{ text: `${subBlocks.length} 块`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...subBlocks],
      };
    }
    if (variant === "CodeBlock") {
      const lang = body.lang || "";
      const text = body.text || "";
      const long = text.length > 72 || text.includes("\n");
      return {
        kind: lang ? `CodeBlock(${lang})` : "CodeBlock",
        kindStyle: "block",
        summary: long ? [] : [{ text: JSON.stringify(text), cls: "ir-str" }],
        longText: long ? text : undefined,
        attrs: attrBadges,
        span,
        blockIndex,
        children: attrChildren,
      };
    }
    if (variant === "List") {
      const items = (body.items || []).map((item, i) => {
        const blocks = Array.isArray(item) ? item : item?.blocks || [];
        const itemAttrs = Array.isArray(item?.attrs) ? item.attrs : [];
        const itemAttrBadges = itemAttrs.map(astAttrBadge);
        const itemAttrChildren = itemAttrs.length
          ? [{ kind: "@attrs", kindStyle: "muted", summary: [{ text: `${itemAttrs.length}`, cls: "ir-meta" }], children: itemAttrs.map(adaptAstAttrNode) }]
          : [];
        const itemSpan = item?.span || null;
        if (blocks.length === 1 && itemAttrs.length === 0) {
          const single = adaptAstBlock(blocks[0]);
          single.key = `[${i}]`;
          return single;
        }
        return {
          kind: `Item[${i}]`,
          kindStyle: "muted",
          attrs: itemAttrBadges,
          span: itemSpan,
          children: [...itemAttrChildren, ...blocks.map((b) => adaptAstBlock(b))],
        };
      });
      return {
        kind: body.ordered ? `List(ordered, ${body.start})` : "List",
        kindStyle: "block",
        summary: [{ text: `${items.length} 项`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...items],
      };
    }
    if (variant === "Table") {
      const cols = (body.headers || []).length;
      const rows = (body.rows || []).length;
      return {
        kind: "Table",
        kindStyle: "block",
        summary: [{ text: `${cols} 列 × ${rows} 行`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [
          ...attrChildren,
          {
            kind: "headers",
            kindStyle: "muted",
            summary: [{ text: `${cols}`, cls: "ir-meta" }],
            children: (body.headers || []).map((cell, i) => ({
              key: `[${i}]`,
              kind: "Cell",
              kindStyle: "inline",
              summary: [{ text: JSON.stringify(previewText(astPlainInlines(cell), 32)), cls: "ir-str" }],
              children: cell.map((c) => adaptAstInline(c)),
            })),
          },
          {
            kind: "rows",
            kindStyle: "muted",
            summary: [{ text: `${rows}`, cls: "ir-meta" }],
            children: (body.rows || []).map((row, r) => ({
              kind: `Row[${r}]`,
              kindStyle: "muted",
              children: row.map((cell, c) => ({
                key: `[${c}]`,
                kind: "Cell",
                kindStyle: "inline",
                summary: [{ text: JSON.stringify(previewText(astPlainInlines(cell), 30)), cls: "ir-str" }],
                children: cell.map((x) => adaptAstInline(x)),
              })),
            })),
          },
        ],
      };
    }
    if (variant === "Divider") {
      return {
        kind: "Divider",
        kindStyle: "kw",
        summary: [{ text: "---", cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: attrChildren,
      };
    }
    if (variant === "Math") {
      const text = body.text || "";
      const long = text.length > 72 || text.includes("\n");
      return {
        kind: "MathBlock",
        kindStyle: "block",
        summary: long ? [] : [{ text: `$$${text}$$`, cls: "ir-lit" }],
        longText: long ? text : undefined,
        attrs: attrBadges,
        span,
        blockIndex,
        children: attrChildren,
      };
    }
    if (variant === "Expr") {
      const inner = adaptAstExpr(body.expr, undefined, span);
      inner.attrs = [...attrBadges, ...(inner.attrs || [])];
      if (attrChildren.length) inner.children = [...attrChildren, ...(inner.children || [])];
      inner.blockIndex = blockIndex;
      return inner;
    }
    return { kind: variant || "Block", kindStyle: "block", attrs: attrBadges, span, blockIndex, children: attrChildren };
  }

  function adaptAstDecl(decl) {
    if (!decl || typeof decl !== "object") return { kind: String(decl), kindStyle: "muted" };
    if ("Import" in decl) {
      const imp = decl.Import;
      let detail = "";
      if (imp.kind === "Default") detail = "";
      else if (imp.kind?.Alias) detail = ` as ${imp.kind.Alias.alias}`;
      else if (imp.kind?.Members) {
        const names = imp.kind.Members.map((m) => (m.alias !== m.name ? `${m.name} as ${m.alias}` : m.name));
        detail = `: ${names.join(", ")}`;
      } else if (imp.kind?.Wildcard) detail = ": *";
      return {
        kind: "Import",
        kindStyle: "kw",
        summary: [
          { text: JSON.stringify(imp.path), cls: "ir-str" },
          ...(detail ? [{ text: previewText(detail, 42), cls: "ir-prop", title: detail }] : []),
        ],
        span: imp.span,
      };
    }
    if ("Function" in decl) {
      const f = decl.Function;
      return { kind: `fn ${f.name}`, kindStyle: "call", span: f.span };
    }
    if ("Struct" in decl) {
      const s = decl.Struct;
      return { kind: `struct ${s.name}`, kindStyle: "custom", span: s.span };
    }
    if ("Constant" in decl) {
      const c = decl.Constant;
      return { kind: `const ${c.name}`, kindStyle: "kw", span: c.span };
    }
    const tag = Object.keys(decl)[0];
    return { kind: tag || "Decl", kindStyle: "muted" };
  }

  // --- Stage 2: Lowered IR (`CheckedExpr`) Adapter ---
  function loweredInlineValue(expr) {
    if (expr === "Unit") return "()";
    if (!expr || typeof expr !== "object") return String(expr ?? "");
    if ("Int" in expr) return rawScalarText(expr.Int);
    if ("Float" in expr) return String(expr.Float);
    if ("Bool" in expr) return String(expr.Bool);
    if ("String" in expr) return JSON.stringify(previewText(expr.String, 26));
    if ("Local" in expr) return `local#${expr.Local}`;
    if ("Path" in expr) {
      const p = expr.Path;
      return typeof p === "string" ? `p"${p}"` : `p"${p.package}/${p.path}"`;
    }
    if ("Function" in expr) {
      const sym = symbolNameFor(expr.Function);
      return sym || `fn#${rawScalarText(expr.Function)}`;
    }
    if ("Builtin" in expr) return `Builtin::${expr.Builtin[0]}`;
    if ("StructUnit" in expr) return shortTypeId(expr.StructUnit);
    if ("StructTuple" in expr) {
      const [tid, fields] = expr.StructTuple;
      return `${shortTypeId(tid)}(${(fields || []).map(loweredInlineValue).join(", ")})`;
    }
    if ("StructNamed" in expr) {
      const [tid, fields] = expr.StructNamed;
      const first = (fields || []).slice(0, 2).map(([k, v]) => `${k}: ${loweredInlineValue(v)}`).join(", ");
      return first ? `${shortTypeId(tid)} { ${first}${fields.length > 2 ? ", …" : ""} }` : `${shortTypeId(tid)} {}`;
    }
    return null;
  }

  function loweredAttrBadge(expr) {
    if (!expr || typeof expr !== "object") return { label: "@attr" };
    if ("StructUnit" in expr) {
      const s = shortTypeId(expr.StructUnit);
      return { label: `@${s}`, title: fullTypeId(expr.StructUnit) };
    }
    if ("StructTuple" in expr) {
      const [tid, fields] = expr.StructTuple;
      const s = shortTypeId(tid);
      const vals = (fields || []).map(loweredInlineValue).filter(Boolean).join(", ");
      const full = vals ? `@${s}(${vals})` : `@${s}`;
      return { label: previewText(full, 28), title: `${fullTypeId(tid)}(${vals})` };
    }
    if ("StructNamed" in expr) {
      const [tid, fields] = expr.StructNamed;
      const s = shortTypeId(tid);
      const nameField = (fields || []).find(([k, v]) => k === "name" && v && typeof v === "object" && "String" in v);
      const label = nameField ? `@${s}(${previewText(nameField[1].String, 16)})` : `@${s}`;
      return { label, title: fullTypeId(tid) };
    }
    if ("DataDict" in expr) {
      const keys = (expr.DataDict || []).map(([k]) => k).join(", ");
      return { label: `@{ ${previewText(keys, 20)} }`, title: `DataDict { ${keys} }` };
    }
    return { label: `@${Object.keys(expr)[0] || "attr"}` };
  }

  function extractLoweredText(expr) {
    if (!expr || typeof expr !== "object") return "";
    if ("String" in expr) return expr.String;
    if ("InlineFragment" in expr) {
      return (expr.InlineFragment[0] || []).map(extractLoweredText).join("");
    }
    if ("Call" in expr) {
      const [callee, args, slot] = expr.Call;
      if (callee?.Builtin) {
        const b = callee.Builtin[0];
        if (b === "Text" && args?.[0]?.String != null) return args[0].String;
        if (b === "Raw" && args?.[0]?.String != null) return "`" + args[0].String + "`";
        if (slot) return extractLoweredText(slot);
        if (args?.length) return args.map(extractLoweredText).join("");
      }
    }
    if ("AttachAttrs" in expr) return extractLoweredText(expr.AttachAttrs[0]);
    return "";
  }

  function extractLoweredSpan(expr) {
    if (!expr || typeof expr !== "object") return null;
    if ("Call" in expr) return expr.Call[3] || null;
    if ("Builtin" in expr) return expr.Builtin[1] || null;
    if ("InlineFragment" in expr) return expr.InlineFragment[2] || null;
    if ("BlockFragment" in expr) return expr.BlockFragment[2] || null;
    if ("Document" in expr) return expr.Document[2] || null;
    if ("BlockTable" in expr) return expr.BlockTable.span || null;
    if ("CustomNode" in expr) return expr.CustomNode.span || null;
    if ("AttachAttrs" in expr) return extractLoweredSpan(expr.AttachAttrs[0]);
    return null;
  }

  function adaptLowered(expr, key, blockIndex) {
    if (expr === "Unit") {
      return { key, kind: "Unit", kindStyle: "muted", summary: [{ text: "()", cls: "ir-meta" }], blockIndex };
    }
    if (!expr || typeof expr !== "object") {
      return { key, kind: String(expr), kindStyle: "muted", blockIndex };
    }

    // Atomic values -> single-line leaves!
    if ("Int" in expr) {
      return { key, kind: "Int", kindStyle: "muted", summary: [{ text: rawScalarText(expr.Int), cls: "ir-lit" }], blockIndex };
    }
    if ("Float" in expr) {
      return { key, kind: "Float", kindStyle: "muted", summary: [{ text: String(expr.Float), cls: "ir-lit" }], blockIndex };
    }
    if ("Bool" in expr) {
      return { key, kind: "Bool", kindStyle: "muted", summary: [{ text: String(expr.Bool), cls: "ir-kw" }], blockIndex };
    }
    if ("String" in expr) {
      const s = expr.String;
      const long = s.length > 84 || s.includes("\n");
      return {
        key,
        kind: "String",
        kindStyle: "muted",
        summary: long ? [] : [{ text: JSON.stringify(s), cls: "ir-str" }],
        longText: long ? s : undefined,
        blockIndex,
      };
    }
    if ("Path" in expr) {
      const p = expr.Path;
      const text = typeof p === "string" ? `p"${p}"` : `p"${p.package}/${p.path}"`;
      return { key, kind: "Path", kindStyle: "muted", summary: [{ text, cls: "ir-str" }], blockIndex };
    }
    if ("Local" in expr) {
      return { key, kind: "Local", kindStyle: "muted", summary: [{ text: `#${expr.Local}`, cls: "ir-lit" }], blockIndex };
    }
    if ("Function" in expr) {
      const idText = rawScalarText(expr.Function);
      const sym = symbolNameFor(expr.Function);
      return {
        key,
        kind: sym ? `Fn ${sym}` : `Function(${idText})`,
        kindStyle: "call",
        summary: sym ? [{ text: `#${idText}`, cls: "ir-sym-id" }] : [],
        blockIndex,
      };
    }
    if ("Builtin" in expr) {
      const [name, span] = expr.Builtin;
      return { key, kind: `Builtin::${name}`, kindStyle: "call", span, blockIndex };
    }

    if ("AttachAttrs" in expr) {
      const [receiver, attrExprs] = expr.AttachAttrs;
      const adaptedRecv = adaptLowered(receiver, undefined, blockIndex);
      const badges = (attrExprs || []).map(loweredAttrBadge);
      const attrChildren = (attrExprs || []).map((a, i) => adaptLowered(a, `@[${i}]`));
      // Lift AttachAttrs cleanly: show receiver summary + attached @badges, with `@attrs` and receiver children underneath!
      return {
        key,
        kind: adaptedRecv.kind,
        kindStyle: adaptedRecv.kindStyle,
        kindTitle: adaptedRecv.kindTitle,
        summary: adaptedRecv.summary,
        longText: adaptedRecv.longText,
        attrs: [...badges, ...(adaptedRecv.attrs || [])],
        span: adaptedRecv.span,
        blockIndex,
        children: [
          {
            kind: "AttachAttrs",
            kindStyle: "kw",
            summary: [{ text: `${attrChildren.length}`, cls: "ir-meta" }],
            children: attrChildren,
          },
          ...(adaptedRecv.children || []),
        ],
      };
    }

    if ("Call" in expr) {
      const [callee, args, slot, span] = expr.Call;
      const isBuiltin = callee && typeof callee === "object" && "Builtin" in callee;
      const isFn = callee && typeof callee === "object" && "Function" in callee;

      // Collapse trivial Builtin::Text("...") / Builtin::Raw("...") / Builtin::Math("...") into crisp single-line leaf!
      if (isBuiltin && !slot && args?.length === 1 && args[0] && typeof args[0] === "object" && "String" in args[0]) {
        const bName = callee.Builtin[0];
        if (bName === "Text" || bName === "Raw" || bName === "Math") {
          const s = args[0].String;
          const long = s.length > 84 || s.includes("\n");
          return {
            key,
            kind: `Builtin::${bName}`,
            kindStyle: "inline",
            summary: long ? [] : [{ text: JSON.stringify(s), cls: "ir-str" }],
            longText: long ? s : undefined,
            span,
            blockIndex,
          };
        }
      }
      if (isBuiltin && !slot && (!args || args.length === 0) && callee.Builtin[0] === "Divider") {
        return {
          key,
          kind: "Builtin::Divider",
          kindStyle: "kw",
          summary: [{ text: "---", cls: "ir-meta" }],
          span,
          blockIndex,
        };
      }

      let kindLabel = "Call";
      let kindStyle = "call";
      const summary = [];
      if (isBuiltin) {
        const bName = callee.Builtin[0];
        const simpleArgs = (args || []).map(loweredInlineValue);
        if (simpleArgs.length > 0 && simpleArgs.every((a) => a != null && a.length <= 24)) {
          kindLabel = `Builtin::${bName}(${simpleArgs.join(", ")})`;
        } else {
          kindLabel = `Builtin::${bName}`;
        }
        if (slot) {
          const slotTxt = extractLoweredText(slot);
          if (slotTxt) {
            summary.push({ text: JSON.stringify(previewText(slotTxt, 42)), cls: "ir-str", title: slotTxt });
          }
        }
      } else if (isFn) {
        const fnId = rawScalarText(callee.Function);
        const sym = symbolNameFor(callee.Function);
        kindLabel = sym ? `Call ${sym}` : `Call fn#${fnId}`;
        kindStyle = sym && sym.includes("::") && !sym.startsWith("notist::") ? "custom" : "call";
        const simpleArgs = (args || []).map(loweredInlineValue).filter((a) => a != null);
        if (simpleArgs.length) {
          summary.push({ text: `(${previewText(simpleArgs.join(", "), 34)})`, cls: "ir-prop" });
        }
        if (sym) {
          summary.push({ text: `#${fnId}`, cls: "ir-sym-id", title: `FunctionId(${fnId})` });
        }
      } else {
        kindLabel = "Call";
      }

      const children = [];
      if (!isBuiltin && !isFn) {
        children.push(adaptLowered(callee, "callee"));
      }
      // Show args unless already fully displayed inline on Builtin::Heading(2)
      const argsAllSimpleBuiltin =
        isBuiltin &&
        (args || []).length > 0 &&
        (args || []).every((a) => {
          const s = loweredInlineValue(a);
          return s != null && s.length <= 24;
        });
      if (!argsAllSimpleBuiltin) {
        for (const [i, a] of (args || []).entries()) {
          children.push(adaptLowered(a, `arg${i}`));
        }
      }
      if (slot) {
        if (slot.InlineFragment && (!slot.InlineFragment[1] || slot.InlineFragment[1].length === 0)) {
          const items = slot.InlineFragment[0] || [];
          const singleText =
            isBuiltin &&
            items.length === 1 &&
            items[0]?.Call?.[0]?.Builtin?.[0] === "Text" &&
            items[0]?.Call?.[1]?.[0]?.String != null;
          if (!singleText) {
            for (const item of items) {
              children.push(adaptLowered(item));
            }
          }
        } else {
          children.push(adaptLowered(slot, "slot"));
        }
      }

      return {
        key,
        kind: kindLabel,
        kindStyle,
        summary,
        span,
        blockIndex,
        children,
      };
    }

    if ("BlockFragment" in expr) {
      const [items, attrs, span] = expr.BlockFragment;
      return {
        key,
        kind: "BlockFragment",
        kindStyle: "block",
        summary: [{ text: `${(items || []).length} 块`, cls: "ir-meta" }],
        attrs: extractEvalAttrs(attrs),
        span,
        blockIndex,
        children: (items || []).map((it) => adaptLowered(it)),
      };
    }

    if ("InlineFragment" in expr) {
      const [items, attrs, span] = expr.InlineFragment;
      const flat = extractLoweredText(expr);
      return {
        key,
        kind: "InlineFragment",
        kindStyle: "inline",
        summary: flat
          ? [{ text: JSON.stringify(previewText(flat, 44)), cls: "ir-str" }]
          : [{ text: `${(items || []).length}`, cls: "ir-meta" }],
        attrs: extractEvalAttrs(attrs),
        span,
        blockIndex,
        children: (items || []).map((it) => adaptLowered(it)),
      };
    }

    if ("StructUnit" in expr) {
      const tid = expr.StructUnit;
      return { key, kind: shortTypeId(tid), kindStyle: "custom", kindTitle: fullTypeId(tid), blockIndex };
    }
    if ("StructTuple" in expr) {
      const [tid, fields] = expr.StructTuple;
      const inlineVals = (fields || []).map(loweredInlineValue);
      if (inlineVals.length <= 2 && inlineVals.every((v) => v != null && v.length <= 28)) {
        return {
          key,
          kind: shortTypeId(tid),
          kindStyle: "custom",
          kindTitle: fullTypeId(tid),
          summary: [{ text: `(${inlineVals.join(", ")})`, cls: "ir-prop" }],
          blockIndex,
        };
      }
      return {
        key,
        kind: shortTypeId(tid),
        kindStyle: "custom",
        kindTitle: fullTypeId(tid),
        summary: [{ text: `(${(fields || []).length})`, cls: "ir-meta" }],
        children: (fields || []).map((f, i) => adaptLowered(f, `[${i}]`)),
        blockIndex,
      };
    }
    if ("StructNamed" in expr) {
      const [tid, fields] = expr.StructNamed;
      return {
        key,
        kind: shortTypeId(tid),
        kindStyle: "custom",
        kindTitle: fullTypeId(tid),
        summary: [{ text: `{ ${(fields || []).length} 字段 }`, cls: "ir-meta" }],
        children: (fields || []).map(([k, v]) => adaptLowered(v, k)),
        blockIndex,
      };
    }
    if ("DataDict" in expr) {
      const fields = expr.DataDict || [];
      return {
        key,
        kind: "DataDict",
        kindStyle: "muted",
        summary: [{ text: `{ ${fields.length} }`, cls: "ir-meta" }],
        children: fields.map(([k, v]) => adaptLowered(v, k)),
        blockIndex,
      };
    }
    if ("List" in expr) {
      const items = expr.List || [];
      return {
        key,
        kind: "List",
        kindStyle: "muted",
        summary: [{ text: `[${items.length}]`, cls: "ir-meta" }],
        children: items.map((it, i) => adaptLowered(it, `[${i}]`)),
        blockIndex,
      };
    }
    if ("CustomNode" in expr) {
      const c = expr.CustomNode;
      const shortMod = shortModulePath(c.module);
      const qname = shortMod ? `${shortMod}::${c.name}` : c.name;
      const children = (c.props || []).map(([k, v]) => adaptLowered(v, k));
      if (c.default_slot) children.push(adaptLowered(c.default_slot[0], "slot"));
      return {
        key,
        kind: `Custom ${qname}`,
        kindStyle: "custom",
        kindTitle: `${c.module}::${c.name}`,
        span: c.span,
        children,
        blockIndex,
      };
    }
    if ("BlockTable" in expr) {
      const t = expr.BlockTable;
      return {
        key,
        kind: "BlockTable",
        kindStyle: "block",
        summary: [{ text: `${(t.headers || []).length} 列 × ${(t.rows || []).length} 行`, cls: "ir-meta" }],
        span: t.span,
        blockIndex,
        children: [
          ...(t.headers || []).map((h, i) => adaptLowered(h, `header[${i}]`)),
          ...(t.rows || []).map((row, r) => ({
            kind: `Row[${r}]`,
            kindStyle: "muted",
            children: row.map((cell, c) => adaptLowered(cell, `[${c}]`)),
          })),
        ],
      };
    }
    if ("Let" in expr) {
      return {
        key,
        kind: "Let",
        kindStyle: "kw",
        children: [adaptLowered(expr.Let[0], "val"), adaptLowered(expr.Let[1], "in")],
        blockIndex,
      };
    }
    if ("If" in expr) {
      return {
        key,
        kind: "If",
        kindStyle: "kw",
        children: [
          adaptLowered(expr.If[0], "cond"),
          adaptLowered(expr.If[1], "then"),
          adaptLowered(expr.If[2], "else"),
        ],
        blockIndex,
      };
    }
    if ("For" in expr) {
      return {
        key,
        kind: "For",
        kindStyle: "kw",
        children: [adaptLowered(expr.For[0], "iter"), adaptLowered(expr.For[1], "body")],
        blockIndex,
      };
    }
    if ("Seq" in expr) {
      return {
        key,
        kind: "Seq",
        kindStyle: "kw",
        children: [adaptLowered(expr.Seq[0], "first"), adaptLowered(expr.Seq[1], "next")],
        blockIndex,
      };
    }
    if ("Binary" in expr) {
      return {
        key,
        kind: `Binary(${expr.Binary[0]})`,
        kindStyle: "kw",
        children: [adaptLowered(expr.Binary[1], "lhs"), adaptLowered(expr.Binary[2], "rhs")],
        blockIndex,
      };
    }
    if ("Unary" in expr) {
      return {
        key,
        kind: `Unary(${expr.Unary[0]})`,
        kindStyle: "kw",
        children: [adaptLowered(expr.Unary[1], "expr")],
        blockIndex,
      };
    }
    if ("ToData" in expr) {
      return adaptLowered(expr.ToData, key || "ToData", blockIndex);
    }

    const variant = Object.keys(expr)[0];
    return {
      key,
      kind: variant || "CheckedExpr",
      kindStyle: "kw",
      span: extractLoweredSpan(expr),
      blockIndex,
    };
  }

  // --- Stage 3: Evaluated IR (`Block` / `Inline` / `Data`) Adapter ---
  function formatEvalDataShort(v) {
    if (v === null || v === undefined) return "()";
    if (JSON.isRawJSON?.(v)) return v.rawJSON;
    if (typeof v === "boolean" || typeof v === "number") return String(v);
    if (typeof v === "string") return JSON.stringify(previewText(v, 28));
    if (Array.isArray(v)) return `[${v.length}]`;
    if (typeof v === "object") {
      if (typeof v.$type === "string") {
        const s = shortTypeId(v.$type);
        if (v.kind === "unit") return s;
        if (v.kind === "tuple" && Array.isArray(v.fields)) {
          return `${s}(${v.fields.map(formatEvalDataShort).join(", ")})`;
        }
        if (v.kind === "named" && v.fields && typeof v.fields === "object") {
          const entries = Object.entries(v.fields);
          const nameEntry = entries.find(([k, val]) => k === "name" && typeof val === "string");
          if (nameEntry) return `${s}(${previewText(nameEntry[1], 18)})`;
          return `${s} { ${entries.length} }`;
        }
        return s;
      }
      if ("package" in v && "path" in v) return `p"${v.package}/${v.path}"`;
      const keys = Object.keys(v);
      return `{ ${keys.slice(0, 3).join(", ")}${keys.length > 3 ? ", …" : ""} }`;
    }
    return String(v);
  }

  function extractEvalAttrs(attrs) {
    if (!Array.isArray(attrs) || attrs.length === 0) return [];
    const out = [];
    for (const item of attrs) {
      if (!item || typeof item !== "object") continue;
      if (typeof item.$type === "string") {
        const s = shortTypeId(item.$type);
        let label = `@${s}`;
        if (item.kind === "tuple" && Array.isArray(item.fields) && item.fields.length) {
          label = previewText(`@${s}(${item.fields.map(formatEvalDataShort).join(", ")})`, 28);
        } else if (item.kind === "named" && item.fields && typeof item.fields.name === "string") {
          label = `@${s}(${previewText(item.fields.name, 16)})`;
        }
        out.push({ label, title: item.$type });
      } else {
        const keys = Object.keys(item);
        out.push({ label: `@{ ${previewText(keys.join(", "), 20)} }`, title: JSON.stringify(item).slice(0, 140) });
      }
    }
    return out;
  }

  function adaptEvalData(val, key) {
    if (val === null || val === undefined) {
      return { key, kind: "null", kindStyle: "muted" };
    }
    if (JSON.isRawJSON?.(val)) {
      return { key, kind: "", kindStyle: "muted", summary: [{ text: val.rawJSON, cls: "ir-lit" }] };
    }
    if (typeof val === "boolean") {
      return { key, kind: "", kindStyle: "muted", summary: [{ text: String(val), cls: "ir-kw" }] };
    }
    if (typeof val === "number") {
      return { key, kind: "", kindStyle: "muted", summary: [{ text: String(val), cls: "ir-lit" }] };
    }
    if (typeof val === "string") {
      const long = val.length > 84 || val.includes("\n");
      return {
        key,
        kind: "",
        kindStyle: "muted",
        summary: long ? [] : [{ text: JSON.stringify(val), cls: "ir-str" }],
        longText: long ? val : undefined,
      };
    }
    if (Array.isArray(val)) {
      return {
        key,
        kind: "List",
        kindStyle: "muted",
        summary: [{ text: `[${val.length}]`, cls: "ir-meta" }],
        children: val.map((it, i) => adaptEvalData(it, `[${i}]`)),
      };
    }
    if (typeof val === "object") {
      if (typeof val.$type === "string") {
        const s = shortTypeId(val.$type);
        if (val.kind === "unit") {
          return { key, kind: s, kindStyle: "custom", kindTitle: val.$type };
        }
        if (val.kind === "tuple" && Array.isArray(val.fields)) {
          const allPrim = val.fields.length <= 2 && val.fields.every((f) => typeof f !== "object" || f === null);
          if (allPrim) {
            return {
              key,
              kind: s,
              kindStyle: "custom",
              kindTitle: val.$type,
              summary: [{ text: `(${val.fields.map(formatEvalDataShort).join(", ")})`, cls: "ir-prop" }],
            };
          }
          return {
            key,
            kind: s,
            kindStyle: "custom",
            kindTitle: val.$type,
            children: val.fields.map((f, i) => adaptEvalData(f, `[${i}]`)),
          };
        }
        if (val.kind === "named" && val.fields && typeof val.fields === "object") {
          const entries = Object.entries(val.fields);
          return {
            key,
            kind: s,
            kindStyle: "custom",
            kindTitle: val.$type,
            summary: [{ text: `{ ${entries.length} 字段 }`, cls: "ir-meta" }],
            children: entries.map(([k, v]) => adaptEvalData(v, k)),
          };
        }
      }
      if ("package" in val && "path" in val && Object.keys(val).length === 2) {
        return { key, kind: "Path", kindStyle: "muted", summary: [{ text: `p"${val.package}/${val.path}"`, cls: "ir-str" }] };
      }
      const entries = Object.entries(val);
      return {
        key,
        kind: "Dict",
        kindStyle: "muted",
        summary: [{ text: `{ ${entries.length} }`, cls: "ir-meta" }],
        children: entries.map(([k, v]) => adaptEvalData(v, k)),
      };
    }
    return { key, kind: String(val), kindStyle: "muted" };
  }

  function evalPlainInline(node) {
    if (!node || typeof node !== "object" || !node.kind) return "";
    const k = node.kind;
    if (typeof k === "string") return "";
    if ("Text" in k) return k.Text || "";
    if ("Raw" in k) return "`" + (k.Raw || "") + "`";
    if ("Math" in k) return "$" + (k.Math || "") + "$";
    if ("Fragment" in k) return (k.Fragment || []).map(evalPlainInline).join("");
    for (const tag of ["Strong", "Emph", "Strike", "Underline"]) {
      if (tag in k) return evalPlainInline(k[tag]);
    }
    if ("Link" in k) return evalPlainInline(k.Link.label) || k.Link.target || "";
    if ("WikiLink" in k) return evalPlainInline(k.WikiLink.label) || k.WikiLink.target || "";
    if ("LinkPath" in k) return evalPlainInline(k.LinkPath.label) || "";
    if ("Image" in k) return k.Image.alt || k.Image.target || "";
    if ("Custom" in k) return `#${k.Custom.name}`;
    return "";
  }

  function adaptEvalCustomValue(cv, key) {
    if (cv === "Unit" || cv == null) return { key, kind: "Unit", kindStyle: "muted", summary: [{ text: "()", cls: "ir-meta" }] };
    if (typeof cv !== "object") return { key, kind: String(cv), kindStyle: "muted" };
    if ("String" in cv) {
      const s = cv.String;
      const long = s.length > 84 || s.includes("\n");
      return { key, kind: "", kindStyle: "muted", summary: long ? [] : [{ text: JSON.stringify(s), cls: "ir-str" }], longText: long ? s : undefined };
    }
    if ("Int" in cv) return { key, kind: "", kindStyle: "muted", summary: [{ text: rawScalarText(cv.Int), cls: "ir-lit" }] };
    if ("Float" in cv) return { key, kind: "", kindStyle: "muted", summary: [{ text: String(cv.Float), cls: "ir-lit" }] };
    if ("Bool" in cv) return { key, kind: "", kindStyle: "muted", summary: [{ text: String(cv.Bool), cls: "ir-kw" }] };
    if ("Path" in cv) {
      const p = cv.Path;
      const t = typeof p === "string" ? `p"${p}"` : `p"${p.package}/${p.path}"`;
      return { key, kind: "Path", kindStyle: "muted", summary: [{ text: t, cls: "ir-str" }] };
    }
    if ("Block" in cv) return adaptEvalBlock(cv.Block, undefined, key);
    if ("Inline" in cv) return adaptEvalInline(cv.Inline, key);
    if ("Data" in cv) return adaptEvalData(cv.Data, key);
    if ("List" in cv) {
      return {
        key,
        kind: "List",
        kindStyle: "muted",
        summary: [{ text: `[${cv.List.length}]`, cls: "ir-meta" }],
        children: cv.List.map((it, i) => adaptEvalCustomValue(it, `[${i}]`)),
      };
    }
    return adaptEvalData(cv, key);
  }

  function customValueInlinePreview(cv) {
    if (cv === "Unit" || cv == null) return "()";
    if (typeof cv !== "object") return String(cv);
    if ("String" in cv) return JSON.stringify(previewText(cv.String, 22));
    if ("Int" in cv) return rawScalarText(cv.Int);
    if ("Float" in cv) return String(cv.Float);
    if ("Bool" in cv) return String(cv.Bool);
    if ("Path" in cv) return typeof cv.Path === "string" ? `p"${previewText(cv.Path, 20)}"` : `p"${cv.Path.path}"`;
    if ("Block" in cv) {
      const bk = cv.Block?.kind;
      if (bk && typeof bk === "object") {
        const tag = Object.keys(bk)[0];
        if (tag === "CodeBlock") return `CodeBlock(${bk.CodeBlock.lang || ""})`;
        return tag;
      }
      return typeof bk === "string" ? bk : "Block";
    }
    if ("Inline" in cv) return JSON.stringify(previewText(evalPlainInline(cv.Inline), 22));
    if ("Data" in cv) return formatEvalDataShort(cv.Data);
    return null;
  }

  function adaptEvalInline(node, key) {
    if (!node || typeof node !== "object") return { key, kind: String(node), kindStyle: "inline" };
    const k = node.kind;
    const attrs = Array.isArray(node.attrs) ? node.attrs : [];
    const attrBadges = extractEvalAttrs(attrs);
    const span = node.span || null;
    const attrChildren = attrs.length
      ? [{ kind: "@attrs", kindStyle: "muted", summary: [{ text: `${attrs.length}`, cls: "ir-meta" }], children: attrs.map((a) => adaptEvalData(a)) }]
      : [];

    if (!k || typeof k !== "object") {
      return { key, kind: String(k || "Inline"), kindStyle: "inline", attrs: attrBadges, span, children: attrChildren };
    }
    if ("Text" in k) {
      const s = k.Text || "";
      const long = s.length > 84 || s.includes("\n");
      return {
        key,
        kind: "Text",
        kindStyle: "inline",
        summary: long ? [] : [{ text: JSON.stringify(s), cls: "ir-str" }],
        longText: long ? s : undefined,
        attrs: attrBadges,
        span,
        children: attrChildren,
      };
    }
    if ("Raw" in k) {
      return {
        key,
        kind: "Raw",
        kindStyle: "inline",
        summary: [{ text: "`" + previewText(k.Raw, 46) + "`", cls: "ir-str", title: k.Raw }],
        attrs: attrBadges,
        span,
        children: attrChildren,
      };
    }
    if ("Math" in k) {
      return {
        key,
        kind: "Math",
        kindStyle: "inline",
        summary: [{ text: `$${previewText(k.Math, 46)}$`, cls: "ir-lit", title: k.Math }],
        attrs: attrBadges,
        span,
        children: attrChildren,
      };
    }
    if ("Fragment" in k) {
      const items = k.Fragment || [];
      const flat = evalPlainInline(node);
      return {
        key,
        kind: "InlineFragment",
        kindStyle: "inline",
        summary: flat ? [{ text: JSON.stringify(previewText(flat, 44)), cls: "ir-str" }] : [{ text: `${items.length}`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        children: [...attrChildren, ...items.map((c) => adaptEvalInline(c))],
      };
    }
    for (const tag of ["Strong", "Emph", "Strike", "Underline"]) {
      if (tag in k) {
        const inner = k[tag];
        const flat = evalPlainInline(inner);
        const simpleText = inner?.kind?.Text != null && (!inner.attrs || inner.attrs.length === 0);
        return {
          key,
          kind: tag,
          kindStyle: "inline",
          summary: flat ? [{ text: JSON.stringify(previewText(flat, 46)), cls: "ir-str", title: flat }] : [],
          attrs: attrBadges,
          span,
          children: [...attrChildren, ...(simpleText ? [] : [adaptEvalInline(inner)])],
        };
      }
    }
    if ("Link" in k || "WikiLink" in k || "LinkPath" in k) {
      const tag = "Link" in k ? "Link" : "WikiLink" in k ? "WikiLink" : "LinkPath";
      const val = k[tag];
      const targetStr = typeof val.target === "string" ? val.target : `p"${val.target.package}/${val.target.path}"`;
      const lbl = evalPlainInline(val.label);
      return {
        key,
        kind: tag,
        kindStyle: "inline",
        summary: [
          ...(lbl ? [{ text: JSON.stringify(previewText(lbl, 28)), cls: "ir-str" }] : []),
          { text: `→ ${previewText(targetStr, 30)}`, cls: "ir-meta", title: targetStr },
        ],
        attrs: attrBadges,
        span,
        children: [...attrChildren, ...(val.label?.kind?.Text != null ? [] : [adaptEvalInline(val.label, "label")])],
      };
    }
    if ("Image" in k || "ImagePath" in k) {
      const tag = "Image" in k ? "Image" : "ImagePath";
      const val = k[tag];
      const targetStr = typeof val.target === "string" ? val.target : `p"${val.target.package}/${val.target.path}"`;
      return {
        key,
        kind: tag,
        kindStyle: "inline",
        summary: [
          ...(val.alt ? [{ text: JSON.stringify(previewText(val.alt, 26)), cls: "ir-str" }] : []),
          { text: previewText(targetStr, 34), cls: "ir-meta", title: targetStr },
        ],
        attrs: attrBadges,
        span,
        children: attrChildren,
      };
    }
    if ("Custom" in k) {
      return adaptEvalCustomNode(k.Custom, true, attrBadges, attrChildren, span, undefined, key);
    }
    const tag = Object.keys(k)[0];
    return { key, kind: tag || "Inline", kindStyle: "inline", attrs: attrBadges, span, children: attrChildren };
  }

  function adaptEvalCustomNode(c, isInline, attrBadges, attrChildren, span, blockIndex, key) {
    const shortMod = shortModulePath(c.module);
    const qname = shortMod ? `${shortMod}::${c.name}` : c.name;
    const summary = [];
    const children = [...attrChildren];
    for (const [pk, pv] of c.props || []) {
      const shortVal = customValueInlinePreview(pv);
      if (shortVal && shortVal !== '""' && summary.length < 2) {
        summary.push({ text: `${pk}=${shortVal}`, cls: "ir-prop" });
      }
      children.push(adaptEvalCustomValue(pv, pk));
    }
    if (c.default_slot) {
      const slotPreview = customValueInlinePreview(c.default_slot);
      if (slotPreview) {
        summary.push({ text: `slot=${slotPreview}`, cls: "ir-meta" });
      }
      children.push(adaptEvalCustomValue(c.default_slot, "slot"));
    }
    return {
      key,
      kind: isInline ? `CustomInline ${qname}` : `Custom ${qname}`,
      kindStyle: "custom",
      kindTitle: `${c.module}::${c.name}`,
      summary,
      attrs: attrBadges,
      span,
      blockIndex,
      children,
    };
  }

  function adaptEvalBlock(node, blockIndex, key) {
    if (!node || typeof node !== "object") return { key, kind: String(node), kindStyle: "block", blockIndex };
    const k = node.kind;
    const attrs = Array.isArray(node.attrs) ? node.attrs : [];
    const attrBadges = extractEvalAttrs(attrs);
    const span = node.span || null;
    const attrChildren = attrs.length
      ? [{ kind: "@attrs", kindStyle: "muted", summary: [{ text: `${attrs.length}`, cls: "ir-meta" }], children: attrs.map((a) => adaptEvalData(a)) }]
      : [];

    if (k === "Divider") {
      return {
        key,
        kind: "Divider",
        kindStyle: "kw",
        summary: [{ text: "---", cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: attrChildren,
      };
    }
    if (!k || typeof k !== "object") {
      return { key, kind: String(k || "Block"), kindStyle: "block", attrs: attrBadges, span, blockIndex, children: attrChildren };
    }

    if ("Heading" in k) {
      const { level, title } = k.Heading;
      const flat = evalPlainInline(title);
      const titleChildren = title?.kind?.Fragment
        ? title.kind.Fragment.map((c) => adaptEvalInline(c))
        : title?.kind?.Text != null && (!title.attrs || title.attrs.length === 0)
          ? []
          : [adaptEvalInline(title, "title")];
      return {
        key,
        kind: `Heading(${level})`,
        kindStyle: "block",
        summary: flat ? [{ text: JSON.stringify(previewText(flat, 46)), cls: "ir-str", title: flat }] : [],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...titleChildren],
      };
    }
    if ("Paragraph" in k) {
      const inline = k.Paragraph;
      const flat = evalPlainInline(inline);
      const inlineChildren = inline?.kind?.Fragment
        ? inline.kind.Fragment.map((c) => adaptEvalInline(c))
        : inline?.kind?.Text != null && (!inline.attrs || inline.attrs.length === 0)
          ? []
          : [adaptEvalInline(inline)];
      return {
        key,
        kind: "Paragraph",
        kindStyle: "block",
        summary: flat ? [{ text: JSON.stringify(previewText(flat, 48)), cls: "ir-str", title: flat }] : [],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...inlineChildren],
      };
    }
    if ("Quote" in k) {
      const inner = k.Quote;
      const subBlocks = inner?.kind?.Fragment
        ? inner.kind.Fragment.map((b) => adaptEvalBlock(b))
        : [adaptEvalBlock(inner)];
      const firstPreview = subBlocks[0]?.summary?.[0]?.text;
      return {
        key,
        kind: "Quote",
        kindStyle: "block",
        summary: firstPreview
          ? [{ text: firstPreview, cls: "ir-str" }, ...(subBlocks.length > 1 ? [{ text: `+${subBlocks.length - 1}`, cls: "ir-meta" }] : [])]
          : [{ text: `${subBlocks.length} 块`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...subBlocks],
      };
    }
    if ("CodeBlock" in k) {
      const { lang, text } = k.CodeBlock;
      const long = text.length > 72 || text.includes("\n");
      return {
        key,
        kind: lang ? `CodeBlock(${lang})` : "CodeBlock",
        kindStyle: "block",
        summary: long ? [] : [{ text: JSON.stringify(text), cls: "ir-str" }],
        longText: long ? text : undefined,
        attrs: attrBadges,
        span,
        blockIndex,
        children: attrChildren,
      };
    }
    if ("List" in k) {
      const { ordered, start, items } = k.List;
      return {
        key,
        kind: ordered ? `List(ordered, ${start})` : "List",
        kindStyle: "block",
        summary: [{ text: `${(items || []).length} 项`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [
          ...attrChildren,
          ...(items || []).map((it, i) => adaptEvalBlock(it, undefined, `[${i}]`)),
        ],
      };
    }
    if ("ListItem" in k) {
      return {
        key,
        kind: "ListItem",
        kindStyle: "block",
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...adaptEvalChildren(k.ListItem)],
      };
    }
    if ("Table" in k) {
      const { headers, rows } = k.Table;
      return {
        key,
        kind: "Table",
        kindStyle: "block",
        summary: [{ text: `${(headers || []).length} 列 × ${(rows || []).length} 行`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [
          ...attrChildren,
          {
            kind: "headers",
            kindStyle: "muted",
            summary: [{ text: `${(headers || []).length}`, cls: "ir-meta" }],
            children: (headers || []).map((h, i) => adaptEvalInline(h, `[${i}]`)),
          },
          {
            kind: "rows",
            kindStyle: "muted",
            summary: [{ text: `${(rows || []).length}`, cls: "ir-meta" }],
            children: (rows || []).map((row, r) => ({
              kind: `Row[${r}]`,
              kindStyle: "muted",
              children: row.map((cell, c) => adaptEvalInline(cell, `[${c}]`)),
            })),
          },
        ],
      };
    }
    if ("Math" in k) {
      const text = k.Math || "";
      const long = text.length > 72 || text.includes("\n");
      return {
        key,
        kind: "MathBlock",
        kindStyle: "block",
        summary: long ? [] : [{ text: `$$${text}$$`, cls: "ir-lit" }],
        longText: long ? text : undefined,
        attrs: attrBadges,
        span,
        blockIndex,
        children: attrChildren,
      };
    }
    if ("Custom" in k) {
      return adaptEvalCustomNode(k.Custom, false, attrBadges, attrChildren, span, blockIndex, key);
    }
    if ("Fragment" in k) {
      const items = k.Fragment || [];
      return {
        key,
        kind: "BlockFragment",
        kindStyle: "block",
        summary: [{ text: `${items.length} 块`, cls: "ir-meta" }],
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, ...items.map((b) => adaptEvalBlock(b))],
      };
    }
    if ("Callout" in k) {
      return {
        key,
        kind: `Callout(${k.Callout.kind})`,
        kindStyle: "block",
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, adaptEvalBlock(k.Callout.body)],
      };
    }
    if ("Div" in k || "SectionBox" in k) {
      const tag = "Div" in k ? "Div" : "SectionBox";
      return {
        key,
        kind: tag,
        kindStyle: "block",
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, adaptEvalBlock(k[tag])],
      };
    }
    if ("Section" in k) {
      return {
        key,
        kind: "Section",
        kindStyle: "block",
        attrs: attrBadges,
        span,
        blockIndex,
        children: [...attrChildren, adaptEvalBlock(k.Section.heading, undefined, "heading"), adaptEvalBlock(k.Section.body, undefined, "body")],
      };
    }
    const tag = Object.keys(k)[0];
    return { key, kind: tag || "Block", kindStyle: "block", attrs: attrBadges, span, blockIndex, children: attrChildren };
  }

  // ---------------------------------------------------------------------------
  // 5. Semantic Tree DOM Renderer (with search filter, smart depth & focus sync)
  // ---------------------------------------------------------------------------
  function nodeSearchText(node) {
    const parts = [node.key, node.kind, node.kindTitle, node.longText];
    for (const s of node.summary || []) parts.push(s.text, s.title);
    for (const a of node.attrs || []) parts.push(a.label, a.title);
    return parts.filter(Boolean).join(" ").toLowerCase();
  }

  function annotateSearch(node, needle) {
    if (!needle) {
      node._selfMatch = false;
      node._branchMatch = true;
      for (const c of node.children || []) annotateSearch(c, needle);
      return true;
    }
    const selfMatch = nodeSearchText(node).includes(needle);
    let anyChild = false;
    for (const c of node.children || []) {
      if (annotateSearch(c, needle)) anyChild = true;
    }
    node._selfMatch = selfMatch;
    node._branchMatch = selfMatch || anyChild;
    return node._branchMatch;
  }

  function spanMatchScore(nodeSpan, targetSpan) {
    if (!nodeSpan || !targetSpan) return -1;
    if (nodeSpan.start === targetSpan.start && nodeSpan.end === targetSpan.end) return 1_000_000;
    if (nodeSpan.start <= targetSpan.start && nodeSpan.end >= targetSpan.end) {
      const excess = (nodeSpan.end - nodeSpan.start) - (targetSpan.end - targetSpan.start);
      return Math.max(100, 100_000 - excess);
    }
    const overlapStart = Math.max(nodeSpan.start, targetSpan.start);
    const overlapEnd = Math.min(nodeSpan.end, targetSpan.end);
    if (overlapEnd > overlapStart) {
      return overlapEnd - overlapStart;
    }
    return -1;
  }

  function findFocusTarget(roots) {
    let bestNode = null;
    let bestScore = -1;
    let bestAncestors = [];
    if (selectedSpan) {
      const walk = (node, ancestors) => {
        const sc = spanMatchScore(node.span, selectedSpan);
        if (sc > bestScore) {
          bestScore = sc;
          bestNode = node;
          bestAncestors = ancestors.slice();
        }
        for (const c of node.children || []) {
          ancestors.push(node);
          walk(c, ancestors);
          ancestors.pop();
        }
      };
      for (const r of roots) walk(r, []);
    }
    if (!bestNode && roots.length > 0) {
      const idx = Math.min(roots.length - 1, Math.max(0, selectedBlockIndex));
      bestNode = roots[idx];
      bestAncestors = [];
    }
    return { target: bestNode, ancestors: new Set(bestAncestors) };
  }

  function renderSemanticTree(tree) {
    const frag = document.createDocumentFragment();
    const needle = searchQuery.trim().toLowerCase();

    // 1) Collapsible document header (preamble attrs + AST declarations)
    const docAttrs = Array.isArray(tree.attrs) ? tree.attrs : [];
    const docDecls = Array.isArray(tree.declarations) ? tree.declarations : [];
    if (docAttrs.length > 0 || docDecls.length > 0) {
      const preDetails = document.createElement("details");
      preDetails.className = "debug-preamble";
      const summary = document.createElement("summary");
      summary.className = "debug-preamble-head";
      summary.innerHTML =
        `<svg class="debug-preamble-chevron" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 3.5L10.5 8 6 12.5" /></svg>` +
        `<span>${docDecls.length > 0 ? "文档头" : "文档注解"}</span>`;

      const metaParts = [];
      if (docAttrs.length > 0) {
        const badges =
          stage === "ast"
            ? docAttrs.map(astAttrBadge).map((b) => b.label.replace(/^@/, "@!"))
            : stage === "lowered"
              ? docAttrs.map(loweredAttrBadge).map((b) => b.label.replace(/^@/, "@!"))
              : extractEvalAttrs(docAttrs).map((b) => b.label.replace(/^@/, "@!"));
        metaParts.push(badges.join(" "));
      }
      if (docDecls.length > 0) {
        metaParts.push(`${docDecls.length} 声明`);
      }
      summary.append(el("span", metaParts.join(" · "), "debug-preamble-summary"));
      preDetails.append(summary);

      const preBody = el("div", null, "debug-preamble-body");
      const preNodes = [
        ...docAttrs.map((a) =>
          stage === "ast"
            ? adaptAstAttrNode(a)
            : stage === "lowered"
              ? adaptLowered(a)
              : adaptEvalData(a),
        ),
        ...docDecls.map(adaptAstDecl),
      ];
      let preHasMatch = false;
      for (const n of preNodes) {
        if (annotateSearch(n, needle)) preHasMatch = true;
      }
      if (needle && preHasMatch) preDetails.open = true;
      const ul = el("ul", null, "ir-tree");
      for (const n of preNodes) {
        if (!needle || n._branchMatch) ul.append(renderSemanticItem(n, 0, -1, new Set(), null, needle));
      }
      preBody.append(ul);
      preDetails.append(preBody);
      frag.append(preDetails);
    }

    // 2) Main slide blocks
    const rawBlocks = Array.isArray(tree.blocks) ? tree.blocks : [];
    const blockNodes = rawBlocks.map((b, i) => {
      if (stage === "ast") return adaptAstBlock(b, i);
      if (stage === "lowered") return adaptLowered(b, undefined, i);
      return adaptEvalBlock(b, i);
    });

    for (const n of blockNodes) annotateSearch(n, needle);
    const visibleBlocks = needle ? blockNodes.filter((n) => n._branchMatch) : blockNodes;

    if (visibleBlocks.length === 0) {
      frag.append(el("div", needle ? `未找到匹配 “${searchQuery.trim()}” 的节点` : "本页无可显示的 IR 节点", "debug-empty"));
      return { frag, focusedRow: null };
    }

    const { target: focusTarget, ancestors: focusAncestors } = findFocusTarget(visibleBlocks);
    let focusedRow = null;
    const ul = el("ul", null, "ir-tree");
    for (const n of visibleBlocks) {
      const li = renderSemanticItem(n, 0, n.blockIndex ?? 0, focusAncestors, focusTarget, needle, (row) => {
        focusedRow = row;
      });
      ul.append(li);
    }
    frag.append(ul);
    return { frag, focusedRow };
  }

  function shouldExpandByDefault(node, depth, focusAncestors, focusTarget, needle) {
    const children = node.children || [];
    if (children.length === 0) return false;
    if (needle) return true;
    if (depthPreset === "fold") return false;
    if (depthPreset === "all") return true;
    if (focusAncestors.has(node) || node === focusTarget) return true;
    // Smart 2-level default: expand top-level blocks with modest child counts, keep @attrs collapsed unless targeted
    if (node.kind === "@attrs" || node.kind === "AttachAttrs") return false;
    if (depth === 0 && children.length <= 12) return true;
    return false;
  }

  function renderSemanticItem(node, depth, rootBlockIndex, focusAncestors, focusTarget, needle, onFocused) {
    const li = el("li", null, "ir-item");
    const row = el("div", null, "ir-row");
    const children = (node.children || []).filter((c) => !needle || c._branchMatch);
    const hasChildren = children.length > 0;
    const isFocused = node === focusTarget;
    if (isFocused) {
      row.classList.add("selected");
      onFocused?.(row);
    }
    if (needle && node._selfMatch) {
      row.classList.add("match");
    }

    let expanded = shouldExpandByDefault(node, depth, focusAncestors, focusTarget, needle);
    let childList = null;
    let toggleBtn = null;

    const ensureChildList = () => {
      if (childList) return childList;
      childList = el("ul", null, "ir-tree");
      for (const c of children) {
        childList.append(renderSemanticItem(c, depth + 1, rootBlockIndex, focusAncestors, focusTarget, needle, onFocused));
      }
      li.append(childList);
      return childList;
    };

    const setExpanded = (next) => {
      if (!hasChildren) return;
      expanded = next;
      if (toggleBtn) {
        toggleBtn.textContent = expanded ? "▾" : "▸";
        toggleBtn.setAttribute("aria-expanded", String(expanded));
      }
      if (expanded) {
        ensureChildList().hidden = false;
      } else if (childList) {
        childList.hidden = true;
      }
    };

    if (hasChildren) {
      toggleBtn = el("button", expanded ? "▾" : "▸", "ir-toggle");
      toggleBtn.type = "button";
      toggleBtn.setAttribute("aria-label", `折叠或展开 ${node.kind}`);
      toggleBtn.setAttribute("aria-expanded", String(expanded));
      toggleBtn.onclick = (event) => {
        event.stopPropagation();
        setExpanded(!expanded);
        toggleBtn.blur();
      };
      row.append(toggleBtn);
    } else {
      row.append(el("span", "", "ir-spacer"));
    }

    const mainSpan = el("span", null, "ir-main");
    if (node.key) {
      mainSpan.append(el("span", node.key, "ir-key"));
    }
    if (node.kind) {
      const kindCls = node.kindStyle && node.kindStyle !== "block" ? `ir-kind ${node.kindStyle}` : "ir-kind";
      const kindEl = el("span", node.kind, kindCls);
      if (node.kindTitle) kindEl.title = node.kindTitle;
      mainSpan.append(kindEl);
    }

    for (const part of node.summary || []) {
      const s = el("span", part.text, part.cls);
      if (part.title) s.title = part.title;
      mainSpan.append(s);
    }

    // Collapsible long multiline text (e.g. inline CSS or multi-line CodeBlock)
    let longPre = null;
    if (typeof node.longText === "string") {
      const lineCount = node.longText.split("\n").length;
      const longBtn = el("button", null, "ir-long-toggle");
      longBtn.type = "button";
      longBtn.append(
        el("span", JSON.stringify(previewText(node.longText, 36))),
        el("span", lineCount > 1 ? `${lineCount} 行` : `${node.longText.length} 字`, "ir-long-badge"),
      );
      longBtn.title = "点击展开或收起完整内容";
      longBtn.onclick = (event) => {
        event.stopPropagation();
        if (!longPre) {
          longPre = el("pre", node.longText, "ir-long-pre");
          row.after(longPre);
        } else {
          longPre.hidden = !longPre.hidden;
        }
        longBtn.blur();
      };
      mainSpan.append(longBtn);
    }

    for (const a of node.attrs || []) {
      const pill = el("span", a.label, "ir-attr");
      if (a.title) pill.title = a.title;
      mainSpan.append(pill);
    }

    row.append(mainSpan);

    // Right-aligned line chip (`L35–37`), click jumps straight to `split` source & highlights!
    const loc = spanToLocation(node.span);
    if (loc) {
      const locBtn = el("button", loc.label, "ir-loc");
      locBtn.type = "button";
      locBtn.title = loc.startLine
        ? `${loc.label} · [${loc.start}, ${loc.end}) · 点击定位源码`
        : `[${loc.start}, ${loc.end})`;
      locBtn.onclick = (event) => {
        event.stopPropagation();
        locBtn.blur();
        if (loc.startLine != null) {
          jumpToSourceLines(loc.startLine, loc.endLine ?? loc.startLine);
        }
      };
      row.append(locBtn);
    }

    row.onclick = () => {
      treeEl.querySelector(".ir-row.selected")?.classList.remove("selected");
      row.classList.add("selected");
      if (rootBlockIndex >= 0) selectedBlockIndex = rootBlockIndex;
      selectedSpan = node.span ? { start: node.span.start, end: node.span.end } : null;
      if (hasChildren) {
        setExpanded(!expanded);
      }
    };

    li.append(row);
    if (hasChildren && expanded) {
      ensureChildList();
    }
    return li;
  }

  function jumpToSourceLines(startLine, endLine) {
    setViewMode("split");
    requestAnimationFrame(() => {
      highlightSourceLine(startLine, endLine);
    });
  }

  // ---------------------------------------------------------------------------
  // 6. Raw JSON Escape-Hatch Renderer (preserves exact `i64` rawJSON values)
  // ---------------------------------------------------------------------------
  const loweredTupleFields = {
    Call: ["callee", "args", "default_slot", "span"],
    Builtin: ["name", "span"],
    AttachAttrs: ["receiver", "attrs"],
    InlineFragment: ["children", "attrs", "span"],
    BlockFragment: ["children", "attrs", "span"],
    StructTuple: ["type_id", "fields"],
    StructNamed: ["type_id", "fields"],
  };

  function renderRawBranch(key, value, depth = 0) {
    const wrap = el("div", null, "raw-node");
    const isRaw = JSON.isRawJSON?.(value);
    const isObj = value !== null && typeof value === "object" && !isRaw;

    if (!isObj && !(typeof value === "string" && (value.length > 120 || value.includes("\n")))) {
      const leaf = el("div", null, "raw-leaf");
      leaf.append(el("span", `${key}: `, "raw-key"));
      if (isRaw) {
        leaf.append(el("span", value.rawJSON, "raw-num"));
      } else if (typeof value === "string") {
        leaf.append(el("span", JSON.stringify(value), "raw-str"));
      } else if (typeof value === "number") {
        leaf.append(el("span", String(value), "raw-num"));
      } else if (typeof value === "boolean") {
        leaf.append(el("span", String(value), "raw-bool"));
      } else {
        leaf.append(el("span", String(value), "raw-null"));
      }
      wrap.append(leaf);
      return wrap;
    }

    const details = document.createElement("details");
    const summary = document.createElement("summary");
    const isArr = Array.isArray(value);
    const keys = isObj && !isArr ? Object.keys(value) : null;
    const size = keys ? keys.length : value.length;
    const variant = keys?.length === 1 ? keys[0] : null;
    const kindTag = value.kind && typeof value.kind === "object" ? Object.keys(value.kind)[0] : null;
    const typeLabel = value.$type ? shortTypeId(value.$type) : kindTag || variant || (isArr ? "Array" : isObj ? "Object" : "String");
    summary.append(
      el("span", `${key}`, "raw-key"),
      el("span", typeLabel, "raw-type"),
      el("span", `· ${size}`, "ir-meta"),
    );

    const inner = variant ? value[variant] : value;
    const span = inner?.span ?? (Array.isArray(inner) ? inner.at(-1) : inner);
    if (isSpanObj(span)) {
      const loc = spanToLocation(span);
      if (loc) summary.append(el("span", loc.label, "ir-meta"));
    }
    details.append(summary);

    const body = el("div", null, "raw-children");
    let populated = false;
    const populate = () => {
      if (populated || !details.open) return;
      populated = true;
      if (!isObj) {
        body.append(el("pre", value, "ir-long-pre"));
        return;
      }
      let i = 0;
      const more = el("button", "展开更多", "ir-more-btn");
      more.type = "button";
      const batch = () => {
        more.remove();
        const end = Math.min(size, i + 60);
        for (; i < end; i++) {
          const field = isArr ? i : keys[i];
          const slotName = stage === "lowered" && isArr ? loweredTupleFields[key]?.[i] : null;
          body.append(renderRawBranch(slotName || (isArr ? `[${i}]` : field), value[field], depth + 1));
        }
        if (i < size) body.append(more);
      };
      more.onclick = batch;
      batch();
    };
    details.ontoggle = populate;
    details.append(body);

    const shouldOpen =
      depthPreset === "all" ||
      (depthPreset !== "fold" &&
        (key === "blocks" || (depth === 1 && key === "[0]") || (depth === 2 && key !== "attrs" && key !== "span")));
    if (shouldOpen && size > 0 && size <= 60 && isObj) {
      details.open = true;
      populate();
    }
    wrap.append(details);
    return wrap;
  }

  function renderRawTree(tree) {
    const root = el("div", null, "raw-json-root");
    for (const [k, v] of Object.entries(tree)) {
      root.append(renderRawBranch(k, v, 0));
    }
    return root;
  }

  // ---------------------------------------------------------------------------
  // 7. Render & State Coordination
  // ---------------------------------------------------------------------------
  function syncToolbarUi() {
    for (const btn of stageBtns) {
      btn.setAttribute("aria-pressed", String(btn.dataset.stage === stage));
    }
    rawToggleBtn.setAttribute("aria-pressed", String(rawMode));
    foldBtn.setAttribute("aria-pressed", String(depthPreset === "fold"));
    depth2Btn.setAttribute("aria-pressed", String(depthPreset === "smart"));
    expandAllBtn.setAttribute("aria-pressed", String(depthPreset === "all"));
    searchClearBtn.hidden = searchQuery.length === 0;
  }

  function setStateBanner(message, isError = false) {
    if (!message) {
      stateBannerEl.hidden = true;
      stateBannerEl.classList.remove("is-error");
      stateTextEl.textContent = "";
      return;
    }
    stateTextEl.textContent = message;
    stateBannerEl.classList.toggle("is-error", isError);
    stateBannerEl.hidden = false;
  }

  function renderInspector({ preserveScroll = false, scrollFocus = false } = {}) {
    syncToolbarUi();
    if (!debugData || !debugData.trees?.[stage]) {
      countEl.textContent = "";
      copyBtn.disabled = true;
      return;
    }

    const prevScroll = preserveScroll ? scrollEl.scrollTop : 0;
    const tree = debugData.trees[stage];
    const blockCount = Array.isArray(tree.blocks) ? tree.blocks.length : 0;
    countEl.textContent = `${blockCount} 块`;
    copyBtn.disabled = false;

    const shared = debugData.trees.shared;
    if (Array.isArray(shared) && shared.length > 1) {
      sharedTextEl.textContent = `第 ${shared.join("、")} 页共享源码段与前两阶段树，求值后 IR 逐页独立`;
      sharedNoticeEl.hidden = false;
    } else {
      sharedNoticeEl.hidden = true;
      sharedTextEl.textContent = "";
    }

    if (rawMode) {
      treeEl.replaceChildren(renderRawTree(tree));
      scrollEl.scrollTop = prevScroll;
    } else {
      const { frag, focusedRow } = renderSemanticTree(tree);
      treeEl.replaceChildren(frag);
      if (preserveScroll) {
        scrollEl.scrollTop = prevScroll;
      } else if (scrollFocus && focusedRow) {
        focusedRow.scrollIntoView({ block: "nearest", inline: "nearest" });
      } else {
        scrollEl.scrollTop = 0;
      }
    }
  }

  // ---------------------------------------------------------------------------
  // 8. Lazy Fetching (0 requests outside `debug` mode, zero white flash!)
  // ---------------------------------------------------------------------------
  async function loadDebugForCurrentPage({ force = false, preserveScroll = false } = {}) {
    if (viewMode !== "debug" || pages.length === 0 || current < 0) return;
    const targetPage = current + 1;
    inFlightController?.abort();
    inFlightController = null;
    const seq = ++inFlightSeq;
    clearTimeout(loadingTimer);

    if (!force && targetPage === loadedPage && currentRevision === loadedRevision && debugData) {
      return;
    }

    const controller = new AbortController();
    inFlightController = controller;

    loadingTimer = setTimeout(() => {
      if (seq === inFlightSeq) countEl.textContent = "加载中…";
    }, 150);

    try {
      const response = await fetch(`/_notist/debug/${targetPage}`, {
        signal: controller.signal,
        cache: "no-store",
      });
      const text = await response.text();
      if (controller.signal.aborted || seq !== inFlightSeq) return;
      clearTimeout(loadingTimer);

      const result = parsePreservingBigInts(text);
      const status = result.status;
      if (!response.ok) {
        setStateBanner(result.error || status?.error || "调试数据加载失败", true);
        return;
      }
      if (status?.status === "building") {
        setStateBanner("编译中…", false);
        return;
      }
      if (status?.empty) {
        debugData = null;
        loadedPage = -1;
        treeEl.replaceChildren(el("div", "文稿为空，等待保存…", "debug-empty"));
        setStateBanner("");
        return;
      }

      const samePage = loadedPage === result.page;
      debugData = result;
      loadedPage = result.page;
      loadedRevision = currentRevision;
      panel.dataset.page = String(result.page);
      if (!samePage) {
        selectedBlockIndex = 0;
        selectedSpan = null;
      }
      setStateBanner("");
      renderInspector({ preserveScroll: preserveScroll || samePage, scrollFocus: false });
    } catch (err) {
      clearTimeout(loadingTimer);
      if (controller.signal.aborted || seq !== inFlightSeq) return;
      setStateBanner(err?.message || "加载调试数据失败", true);
    }
  }

  // ---------------------------------------------------------------------------
  // 9. Controls & Keyboard Wiring
  // ---------------------------------------------------------------------------
  function switchStage(nextStage) {
    if (!["ast", "lowered", "evaluated"].includes(nextStage) || nextStage === stage) return;
    stage = nextStage;
    renderInspector({ preserveScroll: false, scrollFocus: true });
  }

  for (const btn of stageBtns) {
    btn.onclick = () => {
      switchStage(btn.dataset.stage);
      btn.blur();
    };
  }

  rawToggleBtn.onclick = () => {
    rawMode = !rawMode;
    renderInspector({ preserveScroll: false, scrollFocus: false });
    rawToggleBtn.blur();
  };

  copyBtn.onclick = () => {
    if (!debugData?.trees?.[stage]) return;
    copySourceText(JSON.stringify(debugData.trees[stage], null, 2), copyBtn);
    copyBtn.blur();
  };

  foldBtn.onclick = () => {
    depthPreset = "fold";
    renderInspector({ preserveScroll: false, scrollFocus: false });
    foldBtn.blur();
  };

  depth2Btn.onclick = () => {
    depthPreset = "smart";
    renderInspector({ preserveScroll: false, scrollFocus: false });
    depth2Btn.blur();
  };

  expandAllBtn.onclick = () => {
    depthPreset = "all";
    renderInspector({ preserveScroll: false, scrollFocus: false });
    expandAllBtn.blur();
  };

  searchInput.addEventListener("input", () => {
    searchQuery = searchInput.value;
    renderInspector({ preserveScroll: false, scrollFocus: false });
  });

  searchInput.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (searchInput.value) {
        searchInput.value = "";
        searchQuery = "";
        renderInspector({ preserveScroll: false, scrollFocus: false });
      } else {
        searchInput.blur();
      }
    }
  });

  searchClearBtn.onclick = () => {
    searchInput.value = "";
    searchQuery = "";
    renderInspector({ preserveScroll: false, scrollFocus: false });
    searchInput.focus();
  };

  document.addEventListener("keydown", (event) => {
    if (viewMode !== "debug" || document.body.classList.contains("playing")) return;
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
    const tag = event.target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || event.target?.isContentEditable) return;

    if (event.key === "1") {
      event.preventDefault();
      switchStage("ast");
    } else if (event.key === "2") {
      event.preventDefault();
      switchStage("lowered");
    } else if (event.key === "3") {
      event.preventDefault();
      switchStage("evaluated");
    } else if (event.key === "/") {
      event.preventDefault();
      searchInput.focus();
      searchInput.select();
    }
  });

  // ---------------------------------------------------------------------------
  // 10. Hook into App Shell & Dev Live Reload
  // ---------------------------------------------------------------------------
  registerExtraView("debug", (mode, active) => {
    const visible = active && mode === "debug";
    panel.hidden = !visible;
    if (visible) {
      loadDebugForCurrentPage();
    } else if (panel.contains(document.activeElement)) {
      document.activeElement.blur?.();
    }
  });

  pageChangeListeners.push(() => {
    if (viewMode === "debug") {
      loadDebugForCurrentPage();
    }
  });

  deckUpdateListeners.push((deck) => {
    if (deck.empty || !deck.slides?.length) {
      debugData = null;
      loadedPage = -1;
      loadedRevision = "";
      return;
    }
    if (viewMode === "debug") {
      loadDebugForCurrentPage({ force: true, preserveScroll: true });
    }
  });

  devStatusListeners.push((payload) => {
    if (viewMode !== "debug") return;
    if (payload.status === "building") {
      setStateBanner("编译中…", false);
    } else if (payload.status === "error") {
      setStateBanner(payload.error || "编译错误", true);
    } else if (payload.status === "offline") {
      setStateBanner("连接断开，正在重连…", false);
    } else if (payload.status === "ready") {
      setStateBanner("");
      if (pages.length > 0 && payload.revision === currentRevision) {
        loadDebugForCurrentPage({ force: true, preserveScroll: true });
      }
    }
  });

  // Deep-link `/debug#N` or `bootstrap.initialView === "debug"`
  if (bootstrap.initialView === "debug" || location.pathname === "/debug") {
    viewMode = "debug";
    if (pages.length > 0) {
      syncSourceControls();
      fit();
    }
  }
})();
