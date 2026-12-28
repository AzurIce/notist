#!/usr/bin/env bun
import { mkdir, copyFile, stat, rm, writeFile } from "node:fs/promises";
import { resolve, dirname } from "node:path";

const bindingDir = resolve(dirname(import.meta.path), "..");
const repoRoot = resolve(bindingDir, "..", "..");
const pkgDir = resolve(bindingDir, "pkg");
const distDir = resolve(bindingDir, "dist");
const targetWasm = resolve(
  repoRoot,
  "target",
  "wasm32-unknown-unknown",
  "wasm-release",
  "notist_html.wasm",
);

function run(cmd: string[], cwd: string): void {
  const proc = Bun.spawnSync(cmd, {
    cwd,
    stdout: "inherit",
    stderr: "inherit",
  });
  if (proc.exitCode !== 0) {
    throw new Error(`Command failed (${proc.exitCode}): ${cmd.join(" ")}`);
  }
}

console.log(
  "[1/4] Building notist-html cdylib (wasm32-unknown-unknown, wasm-release, --no-default-features --features wasm)...",
);
run(
  [
    "cargo",
    "rustc",
    "-p",
    "notist-html",
    "--lib",
    "--crate-type",
    "cdylib",
    "--target",
    "wasm32-unknown-unknown",
    "--profile",
    "wasm-release",
    "--no-default-features",
    "--features",
    "wasm",
  ],
  repoRoot,
);

await rm(pkgDir, { recursive: true, force: true });
await rm(distDir, { recursive: true, force: true });
await mkdir(pkgDir, { recursive: true });
await mkdir(distDir, { recursive: true });

console.log("[2/4] Running wasm-bindgen --target web...");
run(
  [
    "wasm-bindgen",
    targetWasm,
    "--out-dir",
    pkgDir,
    "--out-name",
    "notist_html_wasm",
    "--target",
    "web",
    "--typescript",
  ],
  repoRoot,
);

const bgWasm = resolve(pkgDir, "notist_html_wasm_bg.wasm");
console.log("[3/4] Optimizing WASM binary with wasm-opt -Oz...");
run(
  [
    "wasm-opt",
    "-Oz",
    "--strip-debug",
    "--enable-bulk-memory",
    "--enable-nontrapping-float-to-int",
    "--enable-sign-ext",
    "--enable-mutable-globals",
    "--enable-reference-types",
    bgWasm,
    "-o",
    bgWasm,
  ],
  repoRoot,
);

console.log("[4/4] Bundling TypeScript ESM wrapper into dist/...");
const buildResult = await Bun.build({
  entrypoints: [resolve(bindingDir, "src", "index.ts")],
  outdir: distDir,
  target: "browser",
  format: "esm",
  minify: false,
  sourcemap: "external",
});

if (!buildResult.success) {
  for (const log of buildResult.logs) {
    console.error(log);
  }
  throw new Error("Bun.build failed");
}

await copyFile(bgWasm, resolve(distDir, "notist_html_wasm_bg.wasm"));
await copyFile(
  resolve(bindingDir, "src", "types.ts"),
  resolve(distDir, "types.d.ts"),
);

// Emit clean public declaration entrypoint referencing `./types.js`.
const dts = `export * from "./types.js";
import type {
  AttrsWire,
  BlockWire,
  CodeBlockRef,
  DataStructWire,
  DataWire,
  DocumentHeading,
  InlineWire,
  RenderDocumentOptions,
  RenderDocumentResult,
  RenderOptions,
  VisibleAnchors,
} from "./types.js";

export declare function initNotistHtml(
  input?: RequestInfo | URL | Response | BufferSource | WebAssembly.Module,
): Promise<void>;
export declare function makePrehighlightKey(lang: string, text: string): string;
export declare function sectionize(doc: BlockWire | string): BlockWire;
export declare function collectHeadings(
  doc: BlockWire | string,
  source?: string,
): DocumentHeading[];
export declare function collectVisibleAnchors(
  doc: BlockWire | string,
  source?: string,
): VisibleAnchors;
export declare function collectCodeBlocks(
  doc: BlockWire | string,
): CodeBlockRef[];
export declare function renderDocument(
  doc: BlockWire | string,
  options?: RenderDocumentOptions,
): RenderDocumentResult;
export declare function renderBlock(
  block: BlockWire | string,
  options?: RenderOptions,
): string;
export declare function renderInline(
  inline: InlineWire | string,
  options?: RenderOptions,
): string;
export declare function getStatusCss(): string;
export declare function headingSlug(text: string): string;
export declare function webComponentTag(moduleRel: string, name: string): string;
export declare function packageComponentTag(pkgSlug: string, name: string): string;
export declare function isSafeUrl(url: string): boolean;
export declare function readAttrDict(node: {
  attrs?: AttrsWire;
}): Record<string, DataWire>;
export declare function readAnnotations(
  node: { attrs?: AttrsWire },
  typeId?: string,
): DataStructWire[];
`;
await writeFile(resolve(distDir, "index.d.ts"), dts, "utf8");

const wasmSize = (await stat(resolve(distDir, "notist_html_wasm_bg.wasm"))).size;
console.log(`Built @notist/html-wasm: dist/notist_html_wasm_bg.wasm = ${wasmSize} bytes`);
