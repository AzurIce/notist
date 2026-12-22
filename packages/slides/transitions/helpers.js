// Shared DOM & Web Animations primitives for Notist slide transitions.
// Exposed on `ctx.helpers` so built-in Morph and custom external transitions
// share the exact same Shadow DOM piercing, grapheme Magic Move, and
// non-distorting container morph primitives.

function ancestorMatchElements(el, stopAt) {
  const ancestors = [];
  let cur = el;
  while (cur && cur !== stopAt) {
    if (cur.assignedSlot) {
      cur = cur.assignedSlot;
    } else if (cur.parentElement) {
      cur = cur.parentElement;
    } else {
      const root = cur.getRootNode?.();
      cur = root instanceof ShadowRoot ? root.host : null;
    }
    if (cur && cur !== stopAt && cur.hasAttribute?.("data-match")) {
      ancestors.push(cur);
    }
  }
  return ancestors;
}

// Measure in 1280x720 canvas pixels relative to `page`, recursively piercing
// open Shadow DOM trees. By default, skips nested `[data-match]` descendants
// for backwards compatibility; pass `{ includeNested: true }` to keep nested
// targets (still skipping same-key descendants) with their `ancestorKeys` for
// transition-level resolution.
export function morphTargets(page, { includeNested = false } = {}) {
  const canvas = page.getBoundingClientRect();
  const scale = canvas.width / page.offsetWidth;
  const targets = new Map();
  if (!scale) return targets;

  const collected = [];
  const byEl = new Map();

  function walk(root) {
    for (const el of root.children) {
      if (el.hasAttribute("data-match")) {
        const key = el.dataset.match;
        if (key && key.trim()) {
          const style = getComputedStyle(el);
          if (style.visibility !== "hidden") {
            const box = el.getBoundingClientRect();
            let rect = box;
            if (el.matches("h1,h2,h3,h4,h5,h6") && el.textContent.trim()) {
              const range = document.createRange();
              range.selectNodeContents(el);
              rect = range.getBoundingClientRect();
            }
            if (rect.width > 0 && rect.height > 0) {
              const left = (rect.left - canvas.left) / scale;
              const top = (rect.top - canvas.top) / scale;
              const width = rect.width / scale;
              const height = rect.height / scale;
              const target = {
                el,
                key,
                left,
                top,
                width,
                height,
                x: left + width / 2,
                y: top + height / 2,
                origin: `${(rect.left + rect.width / 2 - box.left) / scale}px ${(rect.top + rect.height / 2 - box.top) / scale}px`,
              };
              collected.push(target);
              byEl.set(el, target);
            }
          }
        }
      }
      if (el.shadowRoot) {
        walk(el.shadowRoot);
      }
      walk(el);
    }
  }

  walk(page);

  for (const target of collected) {
    const ancestorKeys = [];
    for (const ancestorEl of ancestorMatchElements(target.el, page)) {
      const ancestor = byEl.get(ancestorEl);
      if (ancestor && !ancestorKeys.includes(ancestor.key)) {
        ancestorKeys.push(ancestor.key);
      }
    }
    if (!includeNested) {
      if (ancestorKeys.length > 0) continue;
    } else if (ancestorKeys.includes(target.key)) {
      // Same-key nesting (outer `foo` containing inner `foo`) always skips the inner target.
      continue;
    }
    const { key, ...entry } = target;
    if (includeNested) {
      entry.ancestorKeys = ancestorKeys;
    }
    if (!targets.has(key)) targets.set(key, []);
    targets.get(key).push(entry);
  }

  return targets;
}

export function isTextMorphTarget(el) {
  return (
    el.matches("pre,code,p,blockquote,h1,h2,h3,h4,h5,h6") &&
    !el.querySelector("img,svg,video,canvas,iframe,math") &&
    Boolean(el.textContent)
  );
}

// Prefer contiguous runs among equal-length subsequences. A repeated "#"
// in an inserted import should not steal the start of a preserved heading.
function alignGlyphs(a, b) {
  const stride = b.length + 1;
  const scores = new Uint32Array((a.length + 1) * stride);
  const unit = Math.max(a.length, b.length) + 1;
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      const k = i * stride + j;
      const same = a[i].text === b[j].text;
      const adjacent = a[i + 1]?.text === b[j + 1]?.text;
      scores[k] = Math.max(
        scores[k + stride],
        scores[k + 1],
        same ? scores[k + stride + 1] + unit + Number(adjacent) : 0,
      );
    }
  }
  const matches = new Map();
  for (let i = 0, j = 0; i < a.length && j < b.length; ) {
    const k = i * stride + j;
    const adjacent = a[i + 1]?.text === b[j + 1]?.text;
    if (
      a[i].text === b[j].text &&
      scores[k] === scores[k + stride + 1] + unit + Number(adjacent)
    ) {
      matches.set(b[j++], a[i++]);
    } else if (scores[k] === scores[k + 1]) j++;
    else i++;
  }
  return matches;
}

function textSnapshot(el, page, segmenter) {
  const canvas = page.getBoundingClientRect();
  const scale = canvas.width / page.offsetWidth;
  function position(rect) {
    return {
      left: (rect.left - canvas.left) / scale + "px",
      top: (rect.top - canvas.top) / scale + "px",
      width: rect.width / scale + "px",
      height: rect.height / scale + "px",
    };
  }
  function panel(node) {
    const s = getComputedStyle(node);
    return {
      ...position(node.getBoundingClientRect()),
      backgroundColor: s.backgroundColor,
      backgroundImage: s.backgroundImage,
      borderTop: s.borderTop,
      borderBottom: s.borderBottom,
      borderLeft: s.borderLeft,
      borderRight: s.borderRight,
      borderRadius: s.borderRadius,
      boxShadow: s.boxShadow,
    };
  }
  const panels = [panel(el)];
  // Some themes draw a line-number gutter as a clipped code pseudo-element.
  const code = el.querySelector(":scope > code");
  const before = code && getComputedStyle(code, "::before");
  if (before?.position === "absolute" && before.content.startsWith('"')) {
    panels.push({
      ...position(code.getBoundingClientRect()),
      overflow: "hidden",
      "--gutter": before.content,
      fontFamily: before.fontFamily,
      fontSize: before.fontSize,
      lineHeight: before.lineHeight,
      fontVariantNumeric: before.fontVariantNumeric,
      color: before.color,
      textAlign: before.textAlign,
      "--rule": before.borderRight,
      "--pad": before.paddingRight,
      "--width": before.width,
    });
  }
  for (const node of el.querySelectorAll("strong,em,code")) {
    const s = getComputedStyle(node);
    if (
      s.backgroundColor !== "rgba(0, 0, 0, 0)" ||
      parseFloat(s.borderBottomWidth)
    ) {
      panels.push(panel(node));
    }
  }

  // Segment across syntax spans. Range offsets and Segmenter indices both
  // count UTF-16 code units, even for a cluster spanning several nodes.
  const nodes = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  let node = nodes.nextNode(),
    offset = 0;
  function seek(index) {
    while (index >= offset + node.length && nodes.nextNode()) {
      offset += node.length;
      node = nodes.currentNode;
    }
  }
  const range = new Range();
  const glyphs = [];
  for (const { segment: text, index } of segmenter.segment(el.textContent)) {
    seek(index);
    range.setStart(node, index - offset);
    const s = getComputedStyle(node.parentElement);
    seek(index + text.length - 1);
    range.setEnd(node, index + text.length - offset);
    const rect = range.getBoundingClientRect();
    const glyph = { text };
    glyphs.push(glyph);
    // Invisible spaces and newlines still anchor the alignment. The Range
    // positions of following characters already include tabs and wrapping.
    if (
      !rect.width ||
      !rect.height ||
      /^\s+$/u.test(text) ||
      s.visibility !== "visible"
    )
      continue;
    glyph.x = (rect.left - canvas.left) / scale;
    glyph.y = (rect.top + rect.height / 2 - canvas.top) / scale;
    glyph.size = parseFloat(s.fontSize);
    glyph.style = {
      fontFamily: s.fontFamily,
      fontWeight: s.fontWeight,
      fontStyle: s.fontStyle,
      fontStretch: s.fontStretch,
      fontVariant: s.fontVariant,
      fontFeatureSettings: s.fontFeatureSettings,
      fontVariationSettings: s.fontVariationSettings,
      letterSpacing: s.letterSpacing,
      color: s.color,
      textShadow: s.textShadow,
      textDecoration: s.textDecoration,
      textTransform: s.textTransform,
    };
  }
  return { panels, glyphs };
}

export function textMorph({
  layer,
  single,
  branches,
  merging,
  singlePage,
  branchPage,
  play,
  segmenter,
}) {
  const seg =
    segmenter ||
    (typeof Intl.Segmenter === "function"
      ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
      : null);
  if (!seg) return false;

  const singleSnap = textSnapshot(single.el, singlePage, seg);
  const branchSnaps = branches.map((b) => textSnapshot(b.el, branchPage, seg));
  const used = new Set();

  function paint(kind, start, end, duplicate, text = "") {
    const node = document.createElement("span");
    node.className = "morph-" + kind;
    node.style.cssText =
      "position:absolute;left:0;top:0;box-sizing:border-box;white-space:pre;" +
      "transform-origin:0 50%;line-height:normal";
    node.textContent = text;
    if (text) node.style.zIndex = "1";
    layer.append(node);
    // Only animate properties that change. Most glyphs need one transform
    // or opacity track, and stationary text needs no animation at all.
    start = { ...start };
    end = { ...end };
    for (const key of Object.keys(start)) {
      if (start[key] !== end[key] || (duplicate && key === "opacity")) continue;
      if (key.startsWith("--")) node.style.setProperty(key, start[key]);
      else node.style[key] = start[key];
      delete start[key];
      delete end[key];
    }
    if (!duplicate && !Object.keys(start).length && !Object.keys(end).length)
      return;
    const frames = [start, end];
    // Keep only one full-opacity copy while branches coincide.
    if (duplicate) {
      frames[0] = { ...start, opacity: 0 };
      frames.splice(1, 0, { offset: 0.15, opacity: 1 });
    }
    if (merging) {
      frames.reverse();
      if (duplicate) frames[1].offset = 0.85;
    }
    play(node, frames);
  }

  function glyph(a, b, duplicate = false) {
    const base = a || b;
    function frame(g) {
      const { x, y, size, style } = g || base;
      return {
        ...style,
        fontSize: base.size + "px",
        opacity: g ? 1 : 0,
        transform: `translate(${x}px, calc(${y}px - 50%)) scale(${size / base.size})`,
      };
    }
    paint("glyph", frame(a), frame(b), duplicate, base.text);
  }

  for (const [index, branch] of branchSnaps.entries()) {
    for (
      let i = 0;
      i < Math.max(singleSnap.panels.length, branch.panels.length);
      i++
    ) {
      const a = singleSnap.panels[i],
        b = branch.panels[i];
      if (!b && index) continue;
      paint(
        "panel",
        a || { ...b, opacity: 0 },
        b || { ...a, opacity: 0 },
        Boolean(index && a),
      );
    }
    const matches = alignGlyphs(singleSnap.glyphs, branch.glyphs);
    for (const b of branch.glyphs) {
      if (!b.style) continue;
      const a = matches.get(b);
      if (a?.style) {
        glyph(a, b, used.has(a));
        used.add(a);
      } else glyph(null, b);
    }
  }
  for (const a of singleSnap.glyphs) {
    if (a.style && !used.has(a)) glyph(a, null);
  }
  return true;
}

const SNAPSHOT_PROPS = [
  "display",
  "position",
  "top",
  "right",
  "bottom",
  "left",
  "zIndex",
  "flexDirection",
  "flexWrap",
  "justifyContent",
  "alignItems",
  "alignContent",
  "alignSelf",
  "justifySelf",
  "flexGrow",
  "flexShrink",
  "flexBasis",
  "order",
  "gap",
  "rowGap",
  "columnGap",
  "gridTemplateColumns",
  "gridTemplateRows",
  "gridColumn",
  "gridRow",
  "gridAutoFlow",
  "gridAutoColumns",
  "gridAutoRows",
  "placeItems",
  "boxSizing",
  "paddingTop",
  "paddingRight",
  "paddingBottom",
  "paddingLeft",
  "marginTop",
  "marginRight",
  "marginBottom",
  "marginLeft",
  "overflowX",
  "overflowY",
  "textAlign",
  "verticalAlign",
  "whiteSpace",
  "wordBreak",
  "overflowWrap",
  "textOverflow",
  "backgroundColor",
  "backgroundImage",
  "backgroundSize",
  "backgroundPosition",
  "backgroundRepeat",
  "backgroundClip",
  "borderTopWidth",
  "borderRightWidth",
  "borderBottomWidth",
  "borderLeftWidth",
  "borderTopStyle",
  "borderRightStyle",
  "borderBottomStyle",
  "borderLeftStyle",
  "borderTopColor",
  "borderRightColor",
  "borderBottomColor",
  "borderLeftColor",
  "borderRadius",
  "boxShadow",
  "opacity",
  "visibility",
  "color",
  "fontFamily",
  "fontSize",
  "fontWeight",
  "fontStyle",
  "fontStretch",
  "fontVariant",
  "fontVariantNumeric",
  "fontFeatureSettings",
  "lineHeight",
  "letterSpacing",
  "textTransform",
  "textDecoration",
  "textShadow",
  "listStyleType",
  "listStylePosition",
  "borderCollapse",
  "borderSpacing",
  "objectFit",
  "objectPosition",
];

function snapshotTransforms(clone, style, isRoot = false) {
  // The animated box already uses the matched root's transformed bounds.
  // Clear inline transforms left by cloneNode, but preserve descendant layout.
  for (const prop of ["transform", "translate", "scale", "rotate"]) {
    clone.style[prop] = isRoot ? "none" : style[prop];
  }
  if (!isRoot) clone.style.transformOrigin = style.transformOrigin;
}

function snapshotSvg(src, isRoot) {
  const clone = src.cloneNode(true);
  clone.removeAttribute("id");
  const s = getComputedStyle(src);
  snapshotTransforms(clone, s, isRoot);
  clone.style.display = s.display;
  clone.style.width = s.width;
  clone.style.height = s.height;
  clone.style.color = s.color;
  clone.style.flexShrink = s.flexShrink;
  const srcNodes = src.querySelectorAll("*");
  const dstNodes = clone.querySelectorAll("*");
  for (let i = 0; i < srcNodes.length && i < dstNodes.length; i++) {
    const cs = getComputedStyle(srcNodes[i]);
    snapshotTransforms(dstNodes[i], cs);
    dstNodes[i].style.fill = cs.fill;
    dstNodes[i].style.stroke = cs.stroke;
    dstNodes[i].style.strokeWidth = cs.strokeWidth;
    dstNodes[i].style.opacity = cs.opacity;
  }
  return clone;
}

// Build a static, style-resolved snapshot of any DOM subtree (light DOM,
// @scope-styled elements, open Shadow DOM, and nested Web Components) without
// re-invoking custom element lifecycle hooks or losing Shadow DOM stylesheets.
function snapshotSubtree(node, isRoot = false) {
  if (node.nodeType === Node.TEXT_NODE) {
    return document.createTextNode(node.nodeValue || "");
  }
  if (node.nodeType !== Node.ELEMENT_NODE) {
    return null;
  }
  const tag = node.localName;
  if (tag === "style" || tag === "script") {
    return null;
  }
  if (tag === "slot") {
    const frag = document.createDocumentFragment();
    for (const assigned of node.assignedNodes({ flatten: true })) {
      const child = snapshotSubtree(assigned, false);
      if (child) frag.append(child);
    }
    return frag;
  }
  if (node instanceof SVGElement) {
    return snapshotSvg(node, isRoot);
  }

  const clone = tag.includes("-")
    ? document.createElement("div")
    : node.cloneNode(false);
  clone.removeAttribute("id");
  clone.removeAttribute("data-match");

  const s = getComputedStyle(node);
  snapshotTransforms(clone, s, isRoot);
  for (const prop of SNAPSHOT_PROPS) {
    clone.style[prop] = s[prop];
  }
  if (!isRoot) {
    if (s.width !== "auto") clone.style.width = s.width;
    if (s.height !== "auto") clone.style.height = s.height;
    if (s.minWidth !== "0px" && s.minWidth !== "auto")
      clone.style.minWidth = s.minWidth;
    if (s.maxWidth !== "none") clone.style.maxWidth = s.maxWidth;
    if (s.minHeight !== "0px" && s.minHeight !== "auto")
      clone.style.minHeight = s.minHeight;
    if (s.maxHeight !== "none") clone.style.maxHeight = s.maxHeight;
  }

  if (tag === "canvas" && node.width > 0 && node.height > 0) {
    clone.width = node.width;
    clone.height = node.height;
    try {
      clone.getContext("2d")?.drawImage(node, 0, 0);
    } catch {}
    return clone;
  }

  const children = node.shadowRoot
    ? node.shadowRoot.childNodes
    : node.childNodes;
  for (const child of children) {
    const snap = snapshotSubtree(child, false);
    if (snap) clone.append(snap);
  }
  return clone;
}

function boxStyleFrame(target) {
  const s = getComputedStyle(target.el);
  return {
    left: target.left + "px",
    top: target.top + "px",
    width: target.width + "px",
    height: target.height + "px",
    backgroundColor: s.backgroundColor,
    backgroundImage: s.backgroundImage,
    borderTopWidth: s.borderTopWidth,
    borderRightWidth: s.borderRightWidth,
    borderBottomWidth: s.borderBottomWidth,
    borderLeftWidth: s.borderLeftWidth,
    borderTopStyle: s.borderTopStyle,
    borderRightStyle: s.borderRightStyle,
    borderBottomStyle: s.borderBottomStyle,
    borderLeftStyle: s.borderLeftStyle,
    borderTopColor: s.borderTopColor,
    borderRightColor: s.borderRightColor,
    borderBottomColor: s.borderBottomColor,
    borderLeftColor: s.borderLeftColor,
    borderRadius: s.borderRadius,
    boxShadow: s.boxShadow,
  };
}

function isStandaloneMedia(el) {
  return el.matches("img,video,canvas");
}

function createBoxFace(target, standaloneMedia) {
  if (standaloneMedia) {
    const snap = snapshotSubtree(target.el, true);
    snap.className = "morph-box-media";
    snap.style.position = "absolute";
    snap.style.inset = "0";
    snap.style.margin = "0";
    snap.style.width = "100%";
    snap.style.height = "100%";
    snap.style.background = "transparent";
    snap.style.borderColor = "transparent";
    snap.style.boxShadow = "none";
    return snap;
  }

  const s = getComputedStyle(target.el);
  const bl = parseFloat(s.borderLeftWidth) || 0;
  const br = parseFloat(s.borderRightWidth) || 0;
  const bt = parseFloat(s.borderTopWidth) || 0;
  const bb = parseFloat(s.borderBottomWidth) || 0;

  const face = document.createElement("div");
  face.className = "morph-box-face";
  face.style.width = target.width + "px";
  face.style.height = target.height + "px";
  if (br !== bl) face.style.marginLeft = (br - bl) / 2 + "px";
  if (bb !== bt) face.style.marginTop = (bb - bt) / 2 + "px";

  const snap = snapshotSubtree(target.el, true);
  snap.style.position = "relative";
  snap.style.top = "auto";
  snap.style.right = "auto";
  snap.style.bottom = "auto";
  snap.style.left = "auto";
  snap.style.margin = "0";
  snap.style.width = "100%";
  snap.style.height = "100%";
  snap.style.boxSizing = "border-box";
  snap.style.backgroundColor = "transparent";
  snap.style.backgroundImage = "none";
  snap.style.borderColor = "transparent";
  snap.style.boxShadow = "none";
  face.append(snap);
  return face;
}

// Non-distorting container/card Morph: interpolates the outer box geometry and
// chrome on `layer` (`overflow: hidden`) while crossfading unstretched scale-1
// source/destination snapshots so inner text never squashes.
export function boxMorph({ layer, sources, destinations, play }) {
  if (
    !sources.length ||
    !destinations.length ||
    (sources.length > 1 && destinations.length > 1)
  ) {
    return false;
  }

  const standaloneMedia =
    sources.every((s) => isStandaloneMedia(s.el)) &&
    destinations.every((d) => isStandaloneMedia(d.el));

  function animatePair(fromTarget, toTarget, duplicate, merging) {
    const box = document.createElement("div");
    box.className = "morph-box";

    const start = boxStyleFrame(fromTarget);
    const end = boxStyleFrame(toTarget);
    const animStart = {};
    const animEnd = {};

    for (const key of Object.keys(start)) {
      if (start[key] === end[key]) {
        box.style[key] = start[key];
      } else {
        animStart[key] = start[key];
        animEnd[key] = end[key];
      }
    }

    const fromFace = createBoxFace(fromTarget, standaloneMedia);
    const toFace = createBoxFace(toTarget, standaloneMedia);
    box.append(fromFace, toFace);
    layer.append(box);

    if (duplicate) {
      const frames = merging
        ? [
            { ...animStart, opacity: 1 },
            { offset: 0.85, opacity: 1 },
            { ...animEnd, opacity: 0 },
          ]
        : [
            { ...animStart, opacity: 0 },
            { offset: 0.15, opacity: 1 },
            { ...animEnd, opacity: 1 },
          ];
      play(box, frames);
    } else if (Object.keys(animStart).length > 0) {
      play(box, [animStart, animEnd]);
    }

    play(fromFace, { opacity: [1, 0] });
    play(toFace, { opacity: [0, 1] });
  }

  if (sources.length === 1) {
    for (const [index, dest] of destinations.entries()) {
      animatePair(sources[0], dest, index > 0, false);
    }
  } else {
    for (const [index, src] of sources.entries()) {
      animatePair(src, destinations[0], index > 0, true);
    }
  }

  return true;
}
