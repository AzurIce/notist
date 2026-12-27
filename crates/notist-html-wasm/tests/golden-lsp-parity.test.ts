import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import {
  collectCodeBlocks,
  initNotistHtml,
  makePrehighlightKey,
  readAnnotations,
  renderBlock,
  renderDocument,
  renderInline,
  type BlockWire,
  type InlineWire,
  type RenderManifest,
} from "../dist/index.js";

const repoRoot = resolve(import.meta.dir, "..", "..", "..");
const notistBin =
  process.env.NOTIST_BIN ?? resolve(repoRoot, "target", "debug", "notist");

interface RpcMessage {
  jsonrpc: "2.0";
  id?: number;
  method?: string;
  params?: unknown;
  result?: unknown;
  error?: { code: number; message: string };
}

class BunLspClient {
  private proc: ReturnType<typeof Bun.spawn>;
  private buffer = new Uint8Array(0);
  private reader: ReadableStreamDefaultReader<Uint8Array>;
  private nextId = 1;
  private pending = new Map<number, (msg: RpcMessage) => void>();
  private progressEndResolve: (() => void) | null = null;
  private progressEnded = false;
  private closed = false;

  constructor(workspaceDir: string) {
    this.proc = Bun.spawn([notistBin, "lsp"], {
      cwd: workspaceDir,
      stdin: "pipe",
      stdout: "pipe",
      stderr: "pipe",
    });
    this.reader = (this.proc.stdout as ReadableStream<Uint8Array>).getReader();
    void this.readLoop();
  }

  private async readLoop(): Promise<void> {
    const decoder = new TextDecoder();
    try {
      while (!this.closed) {
        const { value, done } = await this.reader.read();
        if (done || !value) break;
        const merged = new Uint8Array(this.buffer.length + value.length);
        merged.set(this.buffer);
        merged.set(value, this.buffer.length);
        this.buffer = merged;

        while (true) {
          const headerEnd = findHeaderEnd(this.buffer);
          if (headerEnd < 0) break;
          const headerText = decoder.decode(this.buffer.subarray(0, headerEnd));
          const match = /content-length:\s*(\d+)/i.exec(headerText);
          if (!match) {
            throw new Error(`Missing Content-Length header: ${headerText}`);
          }
          const contentLen = Number(match[1]);
          const bodyStart = headerEnd + 4;
          if (this.buffer.length < bodyStart + contentLen) break;
          const bodyBytes = this.buffer.subarray(bodyStart, bodyStart + contentLen);
          this.buffer = this.buffer.subarray(bodyStart + contentLen);
          const msg = JSON.parse(decoder.decode(bodyBytes)) as RpcMessage;
          if (typeof msg.id === "number") {
            if (typeof msg.method === "string") {
              // Server-to-client request (e.g. window/workDoneProgress/create): acknowledge with null.
              this.send({ jsonrpc: "2.0", id: msg.id, result: null });
            } else {
              const resolver = this.pending.get(msg.id);
              if (resolver) {
                this.pending.delete(msg.id);
                resolver(msg);
              }
            }
          } else if (msg.method === "$/progress") {
            const val = (msg.params as { value?: { kind?: string } } | undefined)?.value;
            if (val?.kind === "end") {
              this.progressEnded = true;
              this.progressEndResolve?.();
              this.progressEndResolve = null;
            }
          }
        }
      }
    } catch {
      // Process closed during teardown.
    }
  }

  send(msg: RpcMessage): void {
    const body = Buffer.from(JSON.stringify(msg), "utf8");
    const header = Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, "utf8");
    const stdin = this.proc.stdin as { write(chunk: Uint8Array): void; flush(): void };
    stdin.write(header);
    stdin.write(body);
    stdin.flush();
  }

  request(method: string, params: unknown): Promise<RpcMessage> {
    const id = this.nextId++;
    return new Promise((resolvePromise) => {
      this.pending.set(id, resolvePromise);
      this.send({ jsonrpc: "2.0", id, method, params });
    });
  }

  notify(method: string, params: unknown): void {
    this.send({ jsonrpc: "2.0", method, params });
  }

  async initialize(workspaceDir: string): Promise<RpcMessage> {
    const rootUri = pathToFileURL(workspaceDir).href;
    const resp = await this.request("initialize", {
      processId: process.pid,
      rootUri,
      capabilities: { window: { workDoneProgress: true } },
    });
    this.notify("initialized", {});
    if (!this.progressEnded) {
      await new Promise<void>((resolveEnd) => {
        this.progressEndResolve = resolveEnd;
      });
    }
    return resp;
  }

  async close(): Promise<void> {
    try {
      await Promise.race([
        this.request("shutdown", null),
        new Promise<void>((r) => setTimeout(r, 500)),
      ]);
      this.notify("exit", null);
    } catch {
      // Ignore shutdown errors on exit.
    }
    this.closed = true;
    this.proc.kill();
    await this.proc.exited;
  }
}

function findHeaderEnd(buf: Uint8Array): number {
  for (let i = 0; i + 3 < buf.length; i++) {
    if (
      buf[i] === 13 &&
      buf[i + 1] === 10 &&
      buf[i + 2] === 13 &&
      buf[i + 3] === 10
    ) {
      return i;
    }
  }
  return -1;
}

describe("Golden parity: LSP renderDocument vs evaluateDocument + @notist/html-wasm", () => {
  let tmpDir: string;
  let docPath: string;
  let docUri: string;
  let docSource: string;

  beforeAll(async () => {
    await initNotistHtml();

    tmpDir = mkdtempSync(join(tmpdir(), "notist-golden-parity-"));

    // 1. Local layout package providing Columns / Column / Center
    const layoutPkg = join(tmpDir, "packages", "layout");
    mkdirSync(layoutPkg, { recursive: true });
    writeFileSync(
      join(layoutPkg, "Notist.toml"),
      '[package]\nname = "layout"\n',
    );
    writeFileSync(
      join(layoutPkg, "lib.not"),
      [
        'struct Columns { widths: String = "", gap: String = "1em" }',
        'struct Column { width: String = "1fr" }',
        "struct Center;",
      ].join("\n") + "\n",
    );

    // 2. Local slides package providing Match(String)
    const slidesPkg = join(tmpDir, "packages", "slides");
    mkdirSync(slidesPkg, { recursive: true });
    writeFileSync(
      join(slidesPkg, "Notist.toml"),
      '[package]\nname = "slides"\n',
    );
    writeFileSync(join(slidesPkg, "lib.not"), "struct Match(String);\n");

    // 3. Local media package providing a Web Component + verified package asset + unauthorized secret
    const mediaPkg = join(tmpDir, "packages", "media");
    mkdirSync(join(mediaPkg, "assets"), { recursive: true });
    writeFileSync(
      join(mediaPkg, "Notist.toml"),
      '[package]\nname = "media"\n\n[[component]]\nname = "badge"\npath = "badge.js"\n',
    );
    writeFileSync(
      join(mediaPkg, "lib.not"),
      [
        "fn badge(label: String, icon: Path) -> Block;",
        'fn icon() -> Inline { image(p"./assets/icon.svg", "Pkg Icon") }',
      ].join("\n") + "\n",
    );
    writeFileSync(
      join(mediaPkg, "badge.js"),
      "export default class Badge extends HTMLElement {}\n",
    );
    writeFileSync(join(mediaPkg, "assets", "icon.svg"), "<svg/>");
    writeFileSync(join(mediaPkg, "assets", "secret.txt"), "UNAUTHORIZED");

    // 4. Root Notist.toml
    writeFileSync(
      join(tmpDir, "Notist.toml"),
      [
        "[package]",
        'name = "golden"',
        "",
        "[dependencies]",
        'layout = { path = "packages/layout" }',
        'slides = { path = "packages/slides" }',
        'media = { path = "packages/media" }',
      ].join("\n") + "\n",
    );

    // 5. Local components: one with real JS entry, one missing JS (fallback)
    mkdirSync(join(tmpDir, "components"), { recursive: true });
    writeFileSync(
      join(tmpDir, "components", "card.not"),
      "fn card(title: String, cover: Path)[body: Inline] -> Block;\n",
    );
    writeFileSync(
      join(tmpDir, "components", "card.js"),
      "export default class Card extends HTMLElement {}\n",
    );
    writeFileSync(
      join(tmpDir, "components", "ghost.not"),
      "fn ghost(note: String) -> Block;\n",
    );

    // 6. Cross-doc WikiLink target with explicit anchor and duplicate heading
    mkdirSync(join(tmpDir, "notes"), { recursive: true });
    writeFileSync(
      join(tmpDir, "notes", "target.md"),
      '# Target Doc\n\n@{ id: "deep-anchor" }\n## Deep Section\n',
    );

    // 7. Full-syntax document
    mkdirSync(join(tmpDir, "docs", "dist"), { recursive: true });
    writeFileSync(join(tmpDir, "docs", "dist", "slides.js"), "export default {};\n");
    writeFileSync(join(tmpDir, "docs", "cover.png"), "png");
    writeFileSync(join(tmpDir, "docs", "img.png"), "png");
    writeFileSync(join(tmpDir, "docs", "clip.mp4"), "mp4");
    writeFileSync(join(tmpDir, "docs", "voice.mp3"), "mp3");
    docPath = join(tmpDir, "docs", "full.md");
    docSource = [
      '#import "notist/ssg": Page',
      '#import "notist/view": View',
      '#import "layout": Columns, Column, Center',
      '#import "slides": Match',
      '#import "media" as media',
      '#import "../components/card.not": card',
      '#import "../components/ghost.not": ghost',
      '@!Page { title: "Golden Parity Doc" }',
      '@!View { id: "deck", title: "Slides", entry: p"./dist/slides.js" }',
      "",
      "# 章节 🚀",
      "",
      "第一段包含 [[target#deep-anchor|目标锚点]]、同页 [[#章节 🚀]] 与 #media.icon()。",
      "",
      "## 章节 🚀",
      "",
      "@Match(\"hero\")",
      "@Center",
      "居中且带自定义注解的段落。",
      "",
      "@Columns { gap: \"16px\" }",
      "[",
      "@Column { width: \"2fr\" }",
      "左栏正文",
      "",
      "@Column { width: \"1fr\" }",
      "右栏正文",
      "]",
      "",
      "![静态图](./img.png) ![视频演示](./clip.mp4) ![音频片段](./voice.mp3)",
      "",
      '#card("Local", p"./cover.png")[插槽 **加粗** 文本]',
      "",
      '#ghost("missing script fallback")',
      "",
      '#media.badge("Pkg", p"./cover.png")',
      "",
      "```plaintext",
      "plain code line 1",
      "plain code line 2 <escaped>",
      "```",
      "",
      "| 列A | 列B | 列C |",
      "| :--- | :---: | ---: |",
      "| 1 | 2 | 3 |",
      "",
      "$$",
      "a^2 + b^2 = c^2",
      "$$",
      "",
    ].join("\n");
    writeFileSync(docPath, docSource);
    docUri = pathToFileURL(docPath).href;
  });

  afterAll(() => {
    if (tmpDir) rmSync(tmpDir, { recursive: true, force: true });
  });

  test("byte-for-byte HTML, headings, title, components, and L4 readPackageAsset parity", async () => {
    const assetBaseUrl = "celestite-file:///vault";

    // Session A: call ONLY `notist/evaluateDocument` to verify L4 readPackageAsset works without renderDocument.
    const evalClient = new BunLspClient(tmpDir);
    try {
      const init = await evalClient.initialize(tmpDir);
      const notistCaps = (init.result as { capabilities: { experimental: { notist: Record<string, unknown> } } })
        .capabilities.experimental.notist;
      expect(notistCaps.evaluateDocument).toBe(true);
      expect(notistCaps.evalWidgetsIr).toBe(true);

      evalClient.notify("textDocument/didOpen", {
        textDocument: { uri: docUri, languageId: "markdown", version: 1, text: docSource },
      });

      const evalResp = await evalClient.request("notist/evaluateDocument", {
        uri: docUri,
      });
      const evalResult = evalResp.result as {
        version: number | null;
        irVersion: number;
        ir: BlockWire;
        title: string | null;
        manifest: RenderManifest;
        error: string | null;
      };
      expect(evalResult.error).toBeNull();
      expect(evalResult.irVersion).toBe(1);
      expect(evalResult.version).toBe(1);

      // Verify @!View survived losslessly in wire IR
      const viewAnns = readAnnotations(evalResult.ir, "notist/view/lib.not::View");
      expect(viewAnns).toHaveLength(1);
      expect(viewAnns[0].structKind).toBe("named");

      // Verify L4 `notist/readPackageAsset` authorization directly after `evaluateDocument`
      const iconMount = evalResult.manifest.verifiedPackageMounts?.find(
        (m) => m.rel === "assets/icon.svg",
      );
      expect(iconMount).toBeDefined();
      const assetOk = await evalClient.request("notist/readPackageAsset", {
        uri: docUri,
        assetPath: iconMount!.mountRel,
      });
      expect((assetOk.result as { mimeType: string }).mimeType).toBe("image/svg+xml");

      const secretPath = iconMount!.mountRel.replace("assets/icon.svg", "assets/secret.txt");
      const assetDenied = await evalClient.request("notist/readPackageAsset", {
        uri: docUri,
        assetPath: secretPath,
      });
      expect(assetDenied.error).toBeDefined();

      // Now call `notist/renderDocument` and compare byte-for-byte against `@notist/html-wasm`
      const renderResp = await evalClient.request("notist/renderDocument", {
        uri: docUri,
        sourceMap: true,
        render: { assetBaseUrl, mathMode: "raw" },
      });
      const lspRender = renderResp.result as {
        html: string;
        title: string | null;
        headings: Array<{ level: number; id: string; text: string; line?: number }>;
        components: unknown[];
        packageAssets: string[];
        error: string | null;
      };
      expect(lspRender.error).toBeNull();

      const wasmRender = renderDocument(evalResult.ir, {
        preset: "preview",
        docPath: "docs/full.md",
        assetBaseUrl,
        manifest: evalResult.manifest,
        source: docSource,
        sourceMap: true,
        mathMode: "raw",
        collectCodeBlocks: true,
      });

      // Exact byte-for-byte HTML parity!
      expect(wasmRender.html).toBe(lspRender.html);

      // Exact headings parity (level, id, text, line)
      const wasmHeadingsComparable = wasmRender.headings.map(
        ({ level, id, text, line }) => ({ level, id, text, line }),
      );
      expect(wasmHeadingsComparable).toEqual(lspRender.headings);

      // Exact title, components, and packageAssets parity
      expect(evalResult.title).toBe(lspRender.title);
      expect(evalResult.manifest.components).toEqual(lspRender.components);
      expect(evalResult.manifest.packageAssets).toEqual(lspRender.packageAssets);

      // Code blocks collected accurately + custom prehighlight works cleanly
      expect(wasmRender.codeBlocks).toHaveLength(1);
      expect(wasmRender.codeBlocks![0].lang).toBe("plaintext");
      const withHl = renderDocument(evalResult.ir, {
        preset: "preview",
        docPath: "docs/full.md",
        assetBaseUrl,
        manifest: evalResult.manifest,
        prehighlighted: {
          [makePrehighlightKey(
            "plaintext",
            wasmRender.codeBlocks![0].text,
          )]: '<span class="custom-hl">OK</span>',
        },
      });
      expect(withHl.html).toContain('<span class="custom-hl">OK</span>');

      // Custom JS annotation handler (`slides::Match`) works on the real evaluated IR!
      const slidesMod = evalResult.manifest.dependencies?.["slides"];
      expect(slidesMod).toBeTruthy();
      const withMatch = renderDocument(evalResult.ir, {
        preset: "preview",
        docPath: "docs/full.md",
        assetBaseUrl,
        manifest: evalResult.manifest,
        hooks: {
          annotations: {
            [`${slidesMod}::Match`]: ({ data }) => {
              if (data.structKind === "tuple" && data.fields[0]?.type === "string") {
                return { data: { match: data.fields[0].value } };
              }
            },
          },
        },
      });
      expect(withMatch.html).toContain('data-match="hero"');
      expect(withMatch.html).toContain("notist-center");

      // Verify `evalWidgets(format: "ir")` + WASM matches `evalWidgets(format: "html")` per slot!
      const widgetsIrResp = await evalClient.request("notist/evalWidgets", {
        uri: docUri,
        format: "ir",
      });
      const widgetsHtmlResp = await evalClient.request("notist/evalWidgets", {
        uri: docUri,
        format: "html",
        render: { assetBaseUrl, mathMode: "raw" },
      });

      const widgetsIr = widgetsIrResp.result as {
        widgets: Array<{
          slotId: number;
          from: number;
          to: number;
          ir?: { level: "block"; value: BlockWire } | { level: "inline"; value: InlineWire };
          error: string | null;
        }>;
        manifest: RenderManifest;
      };
      const widgetsHtml = widgetsHtmlResp.result as {
        widgets: Array<{
          slotId: number;
          from: number;
          to: number;
          html: string | null;
          error: string | null;
        }>;
      };

      expect(widgetsIr.widgets.length).toBe(widgetsHtml.widgets.length);
      for (let i = 0; i < widgetsIr.widgets.length; i++) {
        const irSlot = widgetsIr.widgets[i];
        const htmlSlot = widgetsHtml.widgets[i];
        expect(irSlot.slotId).toBe(htmlSlot.slotId);
        expect(irSlot.from).toBe(htmlSlot.from);
        expect(irSlot.to).toBe(htmlSlot.to);
        expect(irSlot.error).toBe(htmlSlot.error);
        if (irSlot.ir) {
          const opts = {
            preset: "preview" as const,
            docPath: "docs/full.md",
            assetBaseUrl,
            manifest: widgetsIr.manifest,
            mathMode: "raw" as const,
          };
          const rendered =
            irSlot.ir.level === "block"
              ? renderBlock(irSlot.ir.value, opts)
              : renderInline(irSlot.ir.value, opts);
          expect(rendered).toBe(htmlSlot.html!);
        }
      }
    } finally {
      await evalClient.close();
    }
  });
});
