中文 | [English](README.en.md)

# Notist

Notist 是一个以静态类型内容树 IR 为核心的文档工具链：用扩展后的 Markdown（`.md`）写正文，用纯声明式的 `.not` 模块定义类型化注解、组合内容函数与原子组件，再统一输出为单页 HTML、静态站点（SSG）或离线幻灯片（Slides）。

## 最小闭环：`.not` → `.md` → HTML → Web Component

**1. 在 `.not` 中声明原子组件、类型化注解与组合函数：**

```notist
// ui.not
struct Draft;

// 无函数体：声明外部原子内容组件，求值产出 CustomNode
fn card(title: String, highlight: Bool = false)[body: Block = blocks(())] -> Block;

// 有函数体：纯函数组合内容树
fn callout_card(title: String)[body: Block] -> Block {
    card(title, true)[
        #body
    ]
}
```

**2. 在 `.md` 中保持声明式写作：**

```markdown
#import "./ui.not" as ui

@ui.Draft
#ui.callout_card("架构边界")[
  文档保持易读，逻辑与组件契约留在 `.not` 模块里。
]
```

**3. `notist-html` 渲染为标准 Light DOM Slot ABI（配合 `components/card.js`）：**

```html
<notist-ui-card notist-content="block" notist-title="架构边界" notist-highlight>
  <p>文档保持易读，逻辑与组件契约留在 <code>.not</code> 模块里。</p>
</notist-ui-card>
```

**4. 浏览器端原生 Web Component 消费属性与 `<slot>`：**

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

## 三大能力支柱

| 区域 | 定位与核心特性 | 入口文档 |
| :--- | :--- | :--- |
| **Core（核心语言与工具链）** | Markdown 扩展（数学、WikiLink、`%%` 注释、`#[...]`）、静态类型 `.not` 模块、类型化元数据 `@` / `@!`、通用 `layout` 排版、去中心化 `path`/`git` 包与 `Notist.lock`、编译期 IR 声明替换 `[[extensions]]`、单页 HTML + 内嵌 Rust Rolldown 离线组件打包、多项目隔离 `notist lsp` | [手册首页](docs/index.md) · [快速开始](docs/getting-started.md) · [CLI 与 LSP](docs/core/cli.md) |
| **SSG（静态站点生成）** | `notist ssg build` / `notist ssg serve`、正交构建原语（`base_url` / `directory_urls` / `bundle`）与 `--portable` 离线直开模式、Workspace 多站点、内置 `builtins.book` 主题与 `SUMMARY.md`、`@!Page` 元数据、Tera 模板与 Sass、`before_compile` / `before_template` 外部命令扩展、全站链接与 `#anchor` 校验 | [SSG 概览与 CLI](docs/ssg/README.md) · [站点配置](docs/ssg/configuration.md) |
| **Slides（幻灯片）** | `notist slide dev` / `notist slide build`、顶层 `---` 分页、六种布局常量与可复用主题包、`@Note` 演讲备注、字素级 Morph 转场、单文件离线 HTML（支持 `file://` 直接打开）、与 Celestite 编辑器双向源码同步 | [Slides 概览](docs/slides/README.md) · [转场与 Morph](docs/slides/morph.md) |

> 官方富交互组件包（`pele`、`grammar`、`katex`、`mermaid`、`shader`、`typst` 等）托管在 [`AzurIce/notist-components`](https://github.com/AzurIce/notist-components)，通过 `Notist.toml` 按需引入。

## 快速上手

从 GitHub `dev` 预发布下载单文件二进制，或在仓库中用 Cargo / Nix 构建运行：

```sh
# 准备工作区 Git 依赖
notist fetch

# Core：静态检查与单页 HTML 导出
notist check docs/
notist html examples/slide/talk.md --out-dir dist/page

# SSG：构建 Web 站点、离线直开便携版或热重载预览（支持 -p <package> 与 --workspace）
notist ssg build
notist ssg build --portable --out-dir notist-output/notist-docs-portable
notist ssg serve

# Slides：预览或导出单文件离线幻灯片
notist slide dev examples/slide/river.md 0
notist slide build examples/slide/river.md dist/river.html

# LSP：通过 stdio 启动语言服务器
notist lsp
```

在源码仓库未安装到 `PATH` 时，将上述 `notist` 替换为 `cargo run -p notist-cli --`（或 `nix develop -c cargo run -p notist-cli --`）。

## 嵌入与绑定

- **Rust / WASM**：依赖根 crate `notist`（纯内存与 `wasm32-unknown-unknown` 设 `default-features = false`），详见[架构与调用路径](docs/reference/architecture.md)。
- **Node.js / Bun**：原生 [Node-API 绑定（`@notist/node`）](bindings/node/README.md) 直接读取求值后的文档树、分块 HTML、组件与资源。
