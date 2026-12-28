import { beforeAll, describe, expect, test } from "bun:test";
import {
  collectCodeBlocks,
  collectHeadings,
  collectVisibleAnchors,
  getStatusCss,
  headingSlug,
  initNotistHtml,
  isSafeUrl,
  makePrehighlightKey,
  packageComponentTag,
  readAnnotations,
  readAttrDict,
  renderBlock,
  renderDocument,
  renderInline,
  sectionize,
  webComponentTag,
  type BlockWire,
  type InlineWire,
  type RenderManifest,
} from "../dist/index.js";

const DUMMY = { start: 0, end: 0 };

beforeAll(async () => {
  await initNotistHtml();
});

describe("@notist/html-wasm", () => {
  test("renders document with sectionize, deduplicated headings, sourceMap UTF-16, and manifest", () => {
    const encoder = new TextEncoder();
    const byteLen = (s: string) => encoder.encode(s).length;
    const byteIndexOf = (haystack: string, needle: string) => {
      const idx = haystack.indexOf(needle);
      if (idx < 0) throw new Error(`missing needle: ${needle}`);
      return byteLen(haystack.slice(0, idx));
    };

    const source = "# 标题 🚀\n\n段落 [[guide#intro|指南]] 与 ![图](./img.png)。\n\n## 标题 🚀\n";
    const totalBytes = byteLen(source);
    const h1Start = byteIndexOf(source, "# 标题");
    const h1End = byteIndexOf(source, "\n\n段落");
    const pStart = byteIndexOf(source, "段落");
    const pEnd = byteIndexOf(source, "\n\n##");
    const h2Start = byteIndexOf(source, "## 标题");
    const h2End = totalBytes - 1;

    const doc: BlockWire = {
      kind: "document",
      span: { start: 0, end: totalBytes },
      body: {
        kind: "fragment",
        span: { start: 0, end: totalBytes },
        children: [
          {
            kind: "heading",
            level: 1,
            span: { start: h1Start, end: h1End },
            title: { kind: "text", value: "标题 🚀", span: { start: h1Start + 2, end: h1End } },
          },
          {
            kind: "paragraph",
            span: { start: pStart, end: pEnd },
            content: {
              kind: "fragment",
              span: { start: pStart, end: pEnd },
              children: [
                {
                  kind: "wikiLink",
                  target: "guide#intro",
                  span: DUMMY,
                  label: { kind: "text", value: "指南", span: DUMMY },
                },
                {
                  kind: "image",
                  target: "./img.png",
                  alt: "图",
                  span: DUMMY,
                },
              ],
            },
          },
          {
            kind: "heading",
            level: 2,
            span: { start: h2Start, end: h2End },
            title: { kind: "text", value: "标题 🚀", span: { start: h2Start + 3, end: h2End } },
          },
        ],
      },
    };

    const manifest: RenderManifest = {
      wikilinkHrefs: { "guide#intro": "../guide.md#intro" },
      vrootPrefix: "book",
    };

    const res = renderDocument(doc, {
      preset: "preview",
      docPath: "docs/note.md",
      assetBaseUrl: "celestite-file:///vault",
      manifest,
      source,
      sourceMap: true,
    });

    expect(res.headings).toHaveLength(2);
    expect(res.headings[0].id).toBe(headingSlug("标题 🚀"));
    expect(res.headings[1].id).toBe(`${headingSlug("标题 🚀")}-2`);
    expect(res.headings[0].line).toBe(0);
    expect(res.headings[1].line).toBe(4);
    expect(res.html).toContain('href="../guide.md#intro" data-notist-href="../guide.md#intro"');
    expect(res.html).toContain('class="notist-link"');
    expect(res.html).toContain('src="celestite-file:///vault/book/docs/img.png"');
    expect(res.html).toContain('data-notist-asset="book/docs/img.png"');
    expect(res.html).toContain('data-notist-line="0"');
    expect(res.html).toContain('data-notist-line="2"');

    const sectioned = sectionize(doc);
    expect(sectioned.kind).toBe("document");
    const anchors = collectVisibleAnchors(sectioned, source);
    expect(anchors.allIds).toContain(res.headings[0].id);
    expect(anchors.allIds).toContain(res.headings[1].id);
    expect(collectHeadings(sectioned, source)).toHaveLength(2);
  });

  test("supports JS custom annotation handler (slides::Match) and blocks unsafe patches", () => {
    const slidesMod = "path+packages/slides/lib.not";
    const block: BlockWire = {
      kind: "paragraph",
      span: DUMMY,
      attrs: [
        {
          type: "struct",
          module: slidesMod,
          name: "Match",
          structKind: "tuple",
          fields: [{ type: "string", value: "hero" }],
        },
      ],
      content: { kind: "text", value: "Slide hero", span: DUMMY },
    };

    const html = renderBlock(block, {
      hooks: {
        annotations: {
          [`${slidesMod}::Match`]: ({ data }) => {
            if (data.structKind === "tuple" && data.fields[0]?.type === "string") {
              return {
                classes: ["matched"],
                data: {
                  match: data.fields[0].value,
                  "notist-forbidden": "no",
                },
                style: {
                  "text-align": "center",
                  background: "url(javascript:alert(1))",
                },
                attrs: {
                  onclick: "alert(1)",
                },
              };
            }
          },
        },
      },
    });

    expect(html).toContain('data-match="hero"');
    expect(html).toContain('class="matched"');
    expect(html).toContain("text-align:center");
    expect(html).not.toContain("onclick");
    expect(html).not.toContain("javascript:");
    expect(html).not.toContain("data-notist-forbidden");
  });

  test("supports prehighlighted table, sync highlightCode, collectCodeBlocks, renderMath, and webComponentTag hot-reload", () => {
    const doc: BlockWire = {
      kind: "document",
      span: DUMMY,
      body: {
        kind: "fragment",
        span: DUMMY,
        children: [
          { kind: "codeBlock", lang: "rust,no_run", text: "fn a() {}", span: DUMMY },
          { kind: "codeBlock", lang: "ts", text: "const x = 1;", span: DUMMY },
          { kind: "math", expr: "E = mc^2", span: DUMMY },
          {
            kind: "custom",
            module: "ui/card.not",
            name: "Card",
            span: DUMMY,
            props: [
              ["src", { kind: "path", value: { root: "package", package: "git+https://x/p#p", rel: "a.png" } }],
            ],
          },
        ],
      },
    };

    const blocks = collectCodeBlocks(doc);
    expect(blocks.map((b) => b.lang)).toEqual(["rust", "ts"]);

    const res = renderDocument(doc, {
      assetBaseUrl: "celestite-file:///ws",
      manifest: {
        componentTags: { "ui/card.not::Card": "notist-ui-card" },
        verifiedPackageMounts: [
          {
            packageId: "git+https://x/p#p",
            rel: "a.png",
            mountRel: "_notist/pkgs/p-12345678/a.png",
          },
        ],
      },
      prehighlighted: {
        [makePrehighlightKey("rust", "fn a() {}")]: '<span class="hl">fn a() {}</span>',
      },
      collectCodeBlocks: true,
      hooks: {
        highlightCode: (lang, text) =>
          lang === "ts" ? `<span class="ts">${text}</span>` : null,
        renderMath: (expr, isBlock) =>
          `<math data-block="${isBlock}">${expr}</math>`,
        webComponentTag: (mod, name) =>
          mod === "ui/card.not" && name === "Card" ? "notist-ui-card-hmr" : null,
      },
    });

    expect(res.codeBlocks).toHaveLength(2);
    expect(res.html).toContain('<span class="hl">fn a() {}</span>');
    expect(res.html).toContain('<span class="ts">const x = 1;</span>');
    expect(res.html).toContain('<math data-block="true">E = mc^2</math>');
    expect(res.html).toContain('<notist-ui-card-hmr notist-content="block"');
    expect(res.html).toContain(
      'notist-src="celestite-file:///ws/_notist/pkgs/p-12345678/a.png"',
    );
  });

  test("exports inline rendering and utility helpers", () => {
    const inline: InlineWire = {
      kind: "strong",
      span: DUMMY,
      attrs: [
        { type: "dict", entries: [["class", { type: "string", value: "em" }]] },
        { type: "struct", module: "notist/view/lib.not", name: "View", structKind: "unit" },
      ],
      child: { kind: "text", value: "ok", span: DUMMY },
    };

    expect(renderInline(inline)).toBe('<strong class="em">ok</strong>');
    expect(readAttrDict(inline).class).toEqual({ type: "string", value: "em" });
    expect(readAnnotations(inline, "notist/view/lib.not::View")).toHaveLength(1);
    expect(getStatusCss().length).toBeGreaterThan(0);
    expect(webComponentTag("components/badge.not", "Badge")).toBe("notist-components-badge");
    expect(packageComponentTag("ui-12345678", "Card")).toBe("notist-ui-12345678-card");
    expect(isSafeUrl("https://example.com")).toBe(true);
    expect(isSafeUrl("javascript:alert(1)")).toBe(false);
  });
});
