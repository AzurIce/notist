import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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
  type CliEvaluateDocumentResponse,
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

describe("Golden parity: LSP evaluateDocument + @notist/html-wasm vs native Rust notist-html", () => {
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
      "#[",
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

  test("evaluateDocument, evalWidgets, L4 readPackageAsset, sourceMap, custom annotations, and renderDocument sunset", async () => {
    const assetBaseUrl = "celestite-file:///vault";

    const evalClient = new BunLspClient(tmpDir);
    try {
      const init = await evalClient.initialize(tmpDir);
      const notistCaps = (init.result as { capabilities: { experimental: { notist: Record<string, unknown> } } })
        .capabilities.experimental.notist;
      expect(notistCaps.evaluateDocument).toBe(true);
      expect(notistCaps.evalWidgets).toBe(true);
      expect(notistCaps.evalWidgetsIr).toBeUndefined();
      expect(notistCaps.renderDocument).toBeUndefined();

      evalClient.notify("textDocument/didOpen", {
        textDocument: { uri: docUri, languageId: "markdown", version: 1, text: docSource },
      });

      // Verify removed `notist/renderDocument` returns JSON-RPC Method Not Found (-32601).
      const removedResp = await evalClient.request("notist/renderDocument", {
        uri: docUri,
      });
      expect(removedResp.error?.code).toBe(-32601);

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
      expect(evalResult.title).toBe("Golden Parity Doc");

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

      // Verify manifest components & packageAssets
      const compNames = (evalResult.manifest.components ?? []).map((c) => c.name);
      expect(compNames).toContain("card");
      expect(compNames).toContain("ghost");
      expect(compNames).toContain("badge");
      const cardComp = evalResult.manifest.components!.find((c) => c.name === "card")!;
      expect(cardComp.entryPath).toBe("components/card.js");
      const ghostComp = evalResult.manifest.components!.find((c) => c.name === "ghost")!;
      expect(ghostComp.entryPath).toBeNull();
      const badgeComp = evalResult.manifest.components!.find((c) => c.name === "badge")!;
      expect(badgeComp.entryPath).toContain("/badge.js");
      expect(evalResult.manifest.packageAssets ?? []).toContain(iconMount!.mountRel);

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

      // Exact headings (with dedup & 0-based sourceMap line numbers)
      const wasmHeadingsComparable = wasmRender.headings.map(
        ({ level, id, text, line }) => ({ level, id, text, line }),
      );
      expect(wasmHeadingsComparable).toEqual([
        { level: 1, id: "章节", text: "章节 🚀", line: 10 },
        { level: 2, id: "章节-2", text: "章节 🚀", line: 14 },
      ]);

      // Verify full-syntax preview HTML output
      expect(wasmRender.html).toContain('data-notist-line="10"');
      expect(wasmRender.html).toContain("data-notist-start=");
      expect(wasmRender.html).toContain("data-notist-end=");
      expect(wasmRender.html).toContain('href="../notes/target.md#deep-anchor"');
      expect(wasmRender.html).toContain('href="#章节"');
      expect(wasmRender.html).toContain(`${assetBaseUrl}/${iconMount!.mountRel}`);
      expect(wasmRender.html).toContain("notist-center");
      expect(wasmRender.html).toContain("notist-columns");
      expect(wasmRender.html).toContain(
        "grid-template-columns:minmax(0,2fr) minmax(0,1fr)",
      );
      expect(wasmRender.html).toContain(`src="${assetBaseUrl}/docs/img.png"`);
      expect(wasmRender.html).toContain(`<video controls preload="metadata" playsinline src="${assetBaseUrl}/docs/clip.mp4"`);
      expect(wasmRender.html).toContain(`<audio controls preload="metadata" src="${assetBaseUrl}/docs/voice.mp3"`);
      expect(wasmRender.html).toContain(`<${cardComp.tag} `);
      expect(wasmRender.html).toContain('class="notist-component notist-ghost"');
      expect(wasmRender.html).toContain(`<${badgeComp.tag} `);
      expect(wasmRender.html).toContain("text-align:left");
      expect(wasmRender.html).toContain("text-align:center");
      expect(wasmRender.html).toContain("text-align:right");
      expect(wasmRender.html).toContain('data-math-block="true"');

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

      // Verify `notist/evalWidgets` returns per-slot wire IR + merged manifest
      // (without legacy top-level `components` mirror or `html` fields).
      const widgetsIrResp = await evalClient.request("notist/evalWidgets", {
        uri: docUri,
      });
      const widgetsIr = widgetsIrResp.result as {
        irVersion: number;
        components?: unknown;
        widgets: Array<{
          slotId: number;
          from: number;
          to: number;
          html?: unknown;
          ir?: { level: "block"; value: BlockWire } | { level: "inline"; value: InlineWire };
          error: string | null;
        }>;
        manifest: RenderManifest;
      };
      expect(widgetsIr.irVersion).toBe(1);
      expect(widgetsIr.components).toBeUndefined();
      expect(widgetsIr.widgets.length).toBeGreaterThan(0);
      const renderedSlots: string[] = [];
      for (const slot of widgetsIr.widgets) {
        expect(slot.html).toBeUndefined();
        expect(slot.error).toBeNull();
        expect(slot.ir).toBeDefined();
        const opts = {
          preset: "preview" as const,
          docPath: "docs/full.md",
          assetBaseUrl,
          manifest: widgetsIr.manifest,
          mathMode: "raw" as const,
        };
        renderedSlots.push(
          slot.ir!.level === "block"
            ? renderBlock(slot.ir!.value, opts)
            : renderInline(slot.ir!.value, opts),
        );
      }
      const joined = renderedSlots.join("\n");
      expect(joined).toContain(`<${cardComp.tag} `);
      expect(joined).toContain('class="notist-component notist-ghost"');
      expect(joined).toContain(`<${badgeComp.tag} `);
      expect(joined).toContain(`<video controls preload="metadata" playsinline src="${assetBaseUrl}/docs/clip.mp4"`);
      expect(joined).toContain(`<audio controls preload="metadata" src="${assetBaseUrl}/docs/voice.mp3"`);
      expect(joined).toContain('data-math-block="true"');
    } finally {
      await evalClient.close();
    }
  });

  test("byte-for-byte HTML parity against native Rust `notist html` (`notist-html`)", async () => {
    const outDir = join(tmpDir, "native-html-out");
    const htmlProc = Bun.spawnSync(
      [notistBin, "html", "--offline", docPath, "--out-dir", outDir],
      { cwd: tmpDir, stderr: "pipe", stdout: "pipe" },
    );
    expect(htmlProc.exitCode).toBe(0);
    const nativeIndexHtml = readFileSync(join(outDir, "index.html"), "utf8");
    const mainMatch = /<main>([\s\S]*)<\/main>/.exec(nativeIndexHtml);
    expect(mainMatch).not.toBeNull();
    const nativeMainHtml = mainMatch![1];

    const evalClient = new BunLspClient(tmpDir);
    try {
      await evalClient.initialize(tmpDir);
      evalClient.notify("textDocument/didOpen", {
        textDocument: { uri: docUri, languageId: "markdown", version: 1, text: docSource },
      });
      const evalResp = await evalClient.request("notist/evaluateDocument", {
        uri: docUri,
      });
      const evalResult = evalResp.result as {
        ir: BlockWire;
        manifest: RenderManifest;
        error: string | null;
      };
      expect(evalResult.error).toBeNull();

      // Match `notist html`'s exact `resolve_path` behavior (relative URLs without `assetBaseUrl`)
      // and omit LSP `wikilinkHrefs` (since `notist html` uses `DefaultRenderHooks::render_wikilink`).
      const mountMap = new Map<string, string>();
      for (const m of evalResult.manifest.verifiedPackageMounts ?? []) {
        mountMap.set(`${m.packageId}::${m.rel}`, m.mountRel);
      }
      const standardManifest: RenderManifest = {
        ...evalResult.manifest,
        wikilinkHrefs: {},
      };
      const wasmStandard = renderDocument(evalResult.ir, {
        preset: "standard",
        docPath: "docs/full.md",
        manifest: standardManifest,
        mathMode: "html",
        hooks: {
          resolvePath: (resPath) => {
            if (resPath.root === "workspace") {
              return resPath.rel;
            }
            return mountMap.get(`${resPath.package}::${resPath.rel}`) ?? null;
          },
        },
      });

      expect(wasmStandard.html).toBe(nativeMainHtml);
    } finally {
      await evalClient.close();
    }
  });

  test("CLI `notist eval` feeds { ir, manifest } directly into @notist/html-wasm renderDocument with LSP parity", async () => {
    const assetBaseUrl = "celestite-file:///vault";

    const evalProc = Bun.spawnSync(
      [notistBin, "eval", "--offline", docPath],
      { cwd: tmpDir, stderr: "pipe", stdout: "pipe" },
    );
    expect(evalProc.exitCode).toBe(0);

    const cliEval = JSON.parse(
      new TextDecoder().decode(evalProc.stdout),
    ) as CliEvaluateDocumentResponse;

    expect(cliEval.error).toBeNull();
    expect(cliEval.irVersion).toBe(1);
    expect(cliEval.ir).not.toBeNull();
    expect(cliEval.title).toBe("Golden Parity Doc");
    expect(cliEval.files.docRelPath).toBe("docs/full.md");

    // Verify all mapped disk files exist and are readable
    for (const [mountRel, diskPath] of Object.entries(cliEval.files.packageMounts)) {
      expect(existsSync(diskPath)).toBe(true);
      expect(readFileSync(diskPath).length).toBeGreaterThan(0);
      expect(mountRel.startsWith("_notist/pkgs/")).toBe(true);
    }
    for (const [, diskPath] of Object.entries(cliEval.files.componentEntries)) {
      expect(existsSync(diskPath)).toBe(true);
      expect(readFileSync(diskPath, "utf8").length).toBeGreaterThan(0);
    }

    const cliRender = renderDocument(cliEval.ir!, {
      preset: "preview",
      docPath: cliEval.files.docRelPath,
      assetBaseUrl,
      manifest: cliEval.manifest,
      source: docSource,
      sourceMap: true,
      mathMode: "raw",
      collectCodeBlocks: true,
    });

    expect(cliRender.html).toContain('href="../notes/target.md#deep-anchor"');
    expect(cliRender.html).toContain('href="#章节"');
    expect(cliRender.html).toContain("notist-center");
    expect(cliRender.html).toContain("notist-columns");
    expect(cliRender.html).toContain('class="notist-component notist-ghost"');
    expect(cliRender.headings).toHaveLength(2);

    // Compare rendered HTML & manifest directly against LSP `notist/evaluateDocument`.
    const evalClient = new BunLspClient(tmpDir);
    try {
      await evalClient.initialize(tmpDir);
      evalClient.notify("textDocument/didOpen", {
        textDocument: { uri: docUri, languageId: "markdown", version: 1, text: docSource },
      });
      const lspResp = await evalClient.request("notist/evaluateDocument", {
        uri: docUri,
      });
      const lspEval = lspResp.result as {
        ir: BlockWire;
        manifest: RenderManifest;
        title: string | null;
      };
      expect(cliEval.title).toBe(lspEval.title);
      expect(cliEval.manifest).toEqual(lspEval.manifest);
      expect(cliEval.ir).toEqual(lspEval.ir);

      const lspRender = renderDocument(lspEval.ir, {
        preset: "preview",
        docPath: "docs/full.md",
        assetBaseUrl,
        manifest: lspEval.manifest,
        source: docSource,
        sourceMap: true,
        mathMode: "raw",
        collectCodeBlocks: true,
      });
      expect(cliRender).toEqual(lspRender);
    } finally {
      await evalClient.close();
    }
  });
});
