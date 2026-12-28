import initWasm, {
  collect_code_blocks_json,
  collect_headings_json,
  collect_visible_anchors_json,
  get_status_css,
  heading_slug,
  is_safe_url_str,
  package_component_tag,
  render_block_json,
  render_document_json,
  render_inline_json,
  sectionize_json,
  web_component_tag,
} from "../pkg/notist_html_wasm.js";

import type {
  AnnotationContext,
  AttrsWire,
  BlockWire,
  CodeBlockRef,
  DataStructWire,
  DataWire,
  DocumentHeading,
  InlineWire,
  JsRenderHooks,
  RenderDocumentOptions,
  RenderDocumentResult,
  RenderOptions,
  ResourcePathWire,
  VisibleAnchors,
} from "./types.js";

export * from "./types.js";

let initialized = false;
let initPromise: Promise<void> | null = null;

/**
 * Initialize the underlying `notist-html` WASM module (idempotent).
 *
 * Accepts an explicit URL, `Response`, `BufferSource`, or `WebAssembly.Module`.
 * When omitted, resolves the bundled `notist_html_wasm_bg.wasm` next to this
 * module (supporting both browser `fetch` and Bun local file loading).
 */
export async function initNotistHtml(
  input?: RequestInfo | URL | Response | BufferSource | WebAssembly.Module,
): Promise<void> {
  if (initialized) return;
  if (!initPromise) {
    initPromise = (async () => {
      let resolved = input;
      if (resolved === undefined) {
        const wasmUrl = new URL("./notist_html_wasm_bg.wasm", import.meta.url);
        const bunGlobal = (globalThis as { Bun?: { file(path: URL): { arrayBuffer(): Promise<ArrayBuffer> } } }).Bun;
        if (bunGlobal && wasmUrl.protocol === "file:") {
          resolved = await bunGlobal.file(wasmUrl).arrayBuffer();
        } else {
          resolved = wasmUrl;
        }
      }
      await initWasm({ module_or_path: resolved });
      initialized = true;
    })().catch((err) => {
      initPromise = null;
      throw err;
    });
  }
  await initPromise;
}

function ensureInit(): void {
  if (!initialized) {
    throw new Error(
      "@notist/html-wasm is not initialized; await initNotistHtml() first",
    );
  }
}

function toJsonString(value: unknown): string {
  return typeof value === "string" ? value : JSON.stringify(value);
}

function serializeOptions(options?: RenderDocumentOptions | RenderOptions): string {
  if (!options) return "{}";
  const { hooks: _hooks, ...rest } = options;
  return JSON.stringify(rest);
}

function bridgeCallbacks(hooks?: JsRenderHooks): Record<string, unknown> | null {
  if (!hooks) return null;
  const out: Record<string, unknown> = {};
  let hasAny = false;

  if (hooks.annotations) {
    const wrapped: Record<string, (ctxJson: string) => string | null> = {};
    for (const [typeId, handler] of Object.entries(hooks.annotations)) {
      if (typeof handler !== "function") continue;
      wrapped[typeId] = (ctxJson: string) => {
        const ctx = JSON.parse(ctxJson) as AnnotationContext;
        const patch = handler(ctx);
        return patch ? JSON.stringify(patch) : null;
      };
      hasAny = true;
    }
    if (Object.keys(wrapped).length > 0) {
      out.annotations = wrapped;
    }
  }

  if (hooks.highlightCode) {
    out.highlightCode = hooks.highlightCode;
    hasAny = true;
  }
  if (hooks.renderMath) {
    out.renderMath = hooks.renderMath;
    hasAny = true;
  }
  if (hooks.resolvePath) {
    const fn = hooks.resolvePath;
    out.resolvePath = (pathJson: string) =>
      fn(JSON.parse(pathJson) as ResourcePathWire);
    hasAny = true;
  }
  if (hooks.isSafeResolvedUrl) {
    out.isSafeResolvedUrl = hooks.isSafeResolvedUrl;
    hasAny = true;
  }
  if (hooks.webComponentTag) {
    out.webComponentTag = hooks.webComponentTag;
    hasAny = true;
  }
  if (hooks.resolveWikiLink) {
    out.resolveWikiLink = hooks.resolveWikiLink;
    hasAny = true;
  }

  return hasAny ? out : null;
}

/** Build the lookup key used by `RenderOptions.prehighlighted`. */
export function makePrehighlightKey(lang: string, text: string): string {
  return `${lang}\0${text}`;
}

export function sectionize(doc: BlockWire | string): BlockWire {
  ensureInit();
  return JSON.parse(sectionize_json(toJsonString(doc))) as BlockWire;
}

export function collectHeadings(
  doc: BlockWire | string,
  source?: string,
): DocumentHeading[] {
  ensureInit();
  return JSON.parse(
    collect_headings_json(toJsonString(doc), source),
  ) as DocumentHeading[];
}

export function collectVisibleAnchors(
  doc: BlockWire | string,
  source?: string,
): VisibleAnchors {
  ensureInit();
  return JSON.parse(
    collect_visible_anchors_json(toJsonString(doc), source),
  ) as VisibleAnchors;
}

export function collectCodeBlocks(doc: BlockWire | string): CodeBlockRef[] {
  ensureInit();
  return JSON.parse(
    collect_code_blocks_json(toJsonString(doc)),
  ) as CodeBlockRef[];
}

export function renderDocument(
  doc: BlockWire | string,
  options?: RenderDocumentOptions,
): RenderDocumentResult {
  ensureInit();
  const res = render_document_json(
    toJsonString(doc),
    serializeOptions(options),
    bridgeCallbacks(options?.hooks),
  );
  return JSON.parse(res) as RenderDocumentResult;
}

export function renderBlock(
  block: BlockWire | string,
  options?: RenderOptions,
): string {
  ensureInit();
  return render_block_json(
    toJsonString(block),
    serializeOptions(options),
    bridgeCallbacks(options?.hooks),
  );
}

export function renderInline(
  inline: InlineWire | string,
  options?: RenderOptions,
): string {
  ensureInit();
  return render_inline_json(
    toJsonString(inline),
    serializeOptions(options),
    bridgeCallbacks(options?.hooks),
  );
}

export function getStatusCss(): string {
  ensureInit();
  return get_status_css();
}

export function headingSlug(text: string): string {
  ensureInit();
  return heading_slug(text);
}

export function webComponentTag(moduleRel: string, name: string): string {
  ensureInit();
  return web_component_tag(moduleRel, name);
}

export function packageComponentTag(pkgSlug: string, name: string): string {
  ensureInit();
  return package_component_tag(pkgSlug, name);
}

export function isSafeUrl(url: string): boolean {
  ensureInit();
  return is_safe_url_str(url);
}

/**
 * Merge anonymous dictionary annotations on a wire node (last write wins),
 * matching `notist_core::Attrs::dict_entries()`.
 */
export function readAttrDict(node: {
  attrs?: AttrsWire;
}): Record<string, DataWire> {
  const out: Record<string, DataWire> = {};
  if (!node.attrs) return out;
  for (const item of node.attrs) {
    if (item.type === "dict") {
      for (const [k, v] of item.entries) {
        out[k] = v;
      }
    }
  }
  return out;
}

/**
 * Extract nominal `Data::Struct` annotations on a wire node in attachment order,
 * optionally filtered by canonical `TypeId` (`"<module>::<Name>"`).
 */
export function readAnnotations(
  node: { attrs?: AttrsWire },
  typeId?: string,
): DataStructWire[] {
  if (!node.attrs) return [];
  const out: DataStructWire[] = [];
  for (const item of node.attrs) {
    if (item.type !== "struct") continue;
    if (typeId !== undefined && `${item.module}::${item.name}` !== typeId) {
      continue;
    }
    out.push(item);
  }
  return out;
}
