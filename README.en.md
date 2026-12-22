[中文](README.md) | English

# Notist

Notist is a document toolchain built around a statically typed, frontend-agnostic Content IR. Write prose in extended Markdown (`.md`), define typed metadata, composable content functions, and atomic components in declarative `.not` modules, and emit single-page HTML, static sites (SSG), or self-contained offline slide decks (Slides).

## Minimal End-to-End Loop: `.not` → `.md` → HTML → Web Component

**1. Declare an atomic component, a typed annotation, and a composable function in `.not`:**

```notist
// ui.not
struct Draft;

// Bodyless declaration: emits a CustomNode in the Content IR
fn card(title: String, highlight: Bool = false)[body: Block = blocks(())] -> Block;

// Composable content function
fn callout_card(title: String)[body: Block] -> Block {
    card(title, true)[
        #body
    ]
}
```

**2. Keep `.md` documents purely declarative:**

```markdown
#import "./ui.not" as ui

@ui.Draft
#ui.callout_card("Architecture Boundary")[
  Prose stays readable; logic and component contracts live in `.not` modules.
]
```

**3. `notist-html` renders standard Light DOM Slot ABI (paired with `components/card.js`):**

```html
<notist-ui-card notist-content="block" notist-title="Architecture Boundary" notist-highlight>
  <p>Prose stays readable; logic and component contracts live in <code>.not</code> modules.</p>
</notist-ui-card>
```

**4. Consume attributes and `<slot>` with a native Web Component:**

```js
export default class Card extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: "open" }).innerHTML = `
      <section><slot></slot></section>
    `;
  }
}
```

## Three Pillars

| Area | Capabilities | Documentation |
| :--- | :--- | :--- |
| **Core (Language & Toolchain)** | Extended Markdown (math, WikiLinks, `%%` comments, `#[...]`), statically typed `.not` modules, typed `@` / `@!` annotations, cross-target `layout` package, decentralized `path`/`git` packages with `Notist.lock`, compile-time IR replacements (`[[extensions]]`), single-page HTML with embedded Rust Rolldown component bundling, multi-project `notist lsp` | [Manual Home](docs/index.md) · [Getting Started](docs/getting-started.md) · [CLI & LSP](docs/core/cli.md) |
| **SSG (Static Site Generator)** | `notist ssg build` / `notist ssg serve`, orthogonal build primitives (`base_url` / `directory_urls` / `bundle`) & `--portable` offline `file://` mode, multi-site workspaces, built-in `builtins.book` theme & `SUMMARY.md`, `@!Page` metadata, Tera templates & Sass, `before_compile` / `before_template` command extensions, site-wide link & `#anchor` validation | [SSG Overview & CLI](docs/ssg/README.md) · [Site Configuration](docs/ssg/configuration.md) |
| **Slides (Presentations)** | `notist slide dev` / `notist slide build`, top-level `---` pagination, six built-in layout constants & reusable theme packages, `@Note` speaker notes, grapheme-level Morph transitions, single-file offline HTML (`file://`-ready), bidirectional source sync with Celestite | [Slides Overview](docs/slides/README.md) · [Transitions & Morph](docs/slides/morph.md) |

> Official interactive component packages (`pele`, `grammar`, `katex`, `mermaid`, `shader`, `typst`, etc.) live in [`AzurIce/notist-components`](https://github.com/AzurIce/notist-components) and are imported via `Notist.toml`.

## Quick Start

Download a prebuilt binary from the GitHub `dev` pre-release, or build and run from source with Cargo or Nix:

```sh
# Fetch workspace Git dependencies
notist fetch

# Core: static check and single-page HTML export
notist check docs/
notist html examples/slide/talk.md --out-dir dist/page

# SSG: build web sites, file://-ready portable sites, or live-preview (supports -p <package> and --workspace)
notist ssg build
notist ssg build --portable --out-dir notist-output/notist-docs-portable
notist ssg serve

# Slides: live-preview or export a standalone offline slide deck
notist slide dev examples/slide/river.md 0
notist slide build examples/slide/river.md dist/river.html

# LSP: start the language server over stdio
notist lsp
```

When running directly from a source checkout without `notist` on `PATH`, replace `notist` with `cargo run -p notist-cli --` (or `nix develop -c cargo run -p notist-cli --`).

## Embedding & Bindings

- **Rust / WASM**: Depend on the root `notist` facade crate (use `default-features = false` for pure in-memory / `wasm32-unknown-unknown` builds); see [Architecture & Call Paths](docs/reference/architecture.md).
- **Node.js / Bun**: Native [Node-API bindings (`@notist/node`)](bindings/node/README.md) expose evaluated document IR, chunked HTML, components, and resources.
