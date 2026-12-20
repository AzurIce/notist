export type ResourcePath = string | { package: string; path: string };
export type Annotation = { $type: string } & (
  | { kind: "unit"; fields: null }
  | { kind: "tuple"; fields: unknown[] }
  | { kind: "named"; fields: Record<string, unknown> }
);
export interface Content {
  level: "block" | "inline";
  ctor: string;
  attrs: Record<string, unknown>;
  annotations?: Annotation[];
  span: { start: number; end: number };
  text: string;
  children?: Content[];
  heading_level?: number;
  module?: string;
  function?: string;
  props?: Record<string, unknown>;
  default_slot?: unknown;
  [field: string]: unknown;
}
export interface Component {
  module: string;
  name: string;
  file: string;
  tag: string;
}
export type Diagnostic = { message: string } & (
  | { phase: "syntax" | "type"; module: string; start: number; end: number }
  | { phase: "eval" | "host" }
);
export type Compilation =
  | { ok: false; diagnostics: Diagnostic[] }
  | {
      ok: true;
      diagnostics: [];
      ir: Content & { level: "block" };
      root: string;
      entry: string;
      components: Component[];
      resources: { path: ResourcePath; url: string }[];
      blocks: { ir: Content & { level: "block" }; html: string }[];
    };
export function compile(entry: string): Compilation;
export const componentProtocol: string;
