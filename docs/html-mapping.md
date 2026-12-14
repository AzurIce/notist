#import "pele" as pele

# `notist-html`：Content 树到 HTML 的映射规范

`notist-html` 负责把 `notist-core` 产出的 `Block` / `Inline` Content IR 渲染为安全、确定性的 HTML 字符串（核心实现位于 `crates/notist-html/src/render.rs`）。它本身不依赖文件系统，也不绑定任何特定 SSG 或 Web 框架，通过 `RenderHooks` trait 允许不同宿主定制路由、代码高亮、源码位置映射与 Web Component 标签映射。

---

## 1. 渲染管线与宿主扩展点

独立文档渲染入口 `render_document_with_components(block, web_components)` 的完整流程如下：

#pele.diagram(r#"""
flowchart LR
    ir["Block (Content IR)"] --> sec["1. block.sectionize()\n保留 Document 边界并折叠标题为 Section"]
    sec --> ids["2. collect_document_headings\n收集显式 id 并前序生成去重 slug"]
    ids --> walk["3. render_block_to / render_inline_to\n配合 RenderHooks 递归序列化"]
    walk --> html["HTML 片段字符串"]
"""#)

### 标题 ID 生成规则

1. 先扫描文档中已有的显式匿名 `@{ id: "..." }`（穿透 `Document` 与 `CustomNode` 内部）加入已用集合 `used`。
2. 按前序遍历每个 `Section`（优先读取提升到 `Section` 上的 `id`，再回退检查内层 `heading`）及独立 `Heading`：
   - 若节点已有显式匿名 `id` 字符串属性，直接使用；
   - 否则将标题 `plain_text()` 转为小写 slug（保留字母数字与 `_`，其余字符折叠为 `-`，为空时回退 `"section"`）；
   - 若 slug 已存在于 `used`，依次追加 `-2`、`-3`……直至唯一。

### `RenderHooks` 宿主钩子

| 钩子方法 | 默认行为 | 典型宿主用途 |
| :--- | :--- | :--- |
| `next_heading_id()` | 返回 `None` | 按前序喂入去重后的标题/章节 `id` |
| `web_component_tag(custom)` | 返回 `None`（走语义回退标签） | 映射 `(module, name)` 到自定义元素标签名（如 `notist-pele-diagram`） |
| `resolve_path(path)` | 返回 `None`（不泄露内部逻辑路径） | 将 `ResourcePath`（`Workspace` 与 `Package`）解析为宿主公开 URL：SSG 对 Workspace 路径按 `directory_urls` 解析 `.md` 路由或 `content/` 静态资源相对 URL（拒绝 `content/` 外私有文件），对 Package 路径按需发布至 `_notist/pkgs/<pkg-slug>/<rel>` 并计算相对 URL；`notist html` 与 LSP/Celestite 同样将 Package 路径映射至 `_notist/pkgs/<pkg-slug>/<rel>` |
| `is_safe_resolved_url(url)` | 默认调用 `is_safe_url(url)` | 校验 `resolve_path` 返回值安全性；桌面预览宿主可显式放行自身可信协议（如 `celestite-file://`）并仍拒绝 `javascript:`/`vbscript:`/`data:` |
| `render_link(target, label, attrs, out)` | 经 `is_safe_url` 校验后输出 `<a href="...">` | SSG 内部 `.md` 路由改写、相对路径计算 |
| `render_link_path(target, label, attrs, out)` | 经 `resolve_path` 与安全校验后输出 `<a href="...">`；未映射时仅渲染 `label` | `link(p"...")[...]` 类型化路径链接改写 |
| `render_image(target, alt, attrs, out)` | 经 `is_safe_url` 校验后输出 `<img ... loading="lazy" decoding="async">` | SSG/Vite 静态资源路径改写 |
| `render_image_path(target, alt, attrs, out)` | 经 `resolve_path` 与安全校验后输出 `<img ... loading="lazy" decoding="async">`；未映射时跳过 | `image(p"...", alt)` 类型化路径图片改写 |
| `render_math(expr, is_block, attrs, out)` | 输出 `<div/span class="notist-math">` | 编辑器或 KaTeX/MathML 自定义渲染 |
| `render_block_math(expr, attrs, span, out)` | 默认转发给 `render_math(..., true, ...)` | 编辑器块级数学源码 span 同步 |
| `write_block_span_attrs(span, out)` | 空实现 | 编辑器预览输出 `data-notist-line` / `data-notist-start` 同步锚点 |
| `highlight_code(lang, text)` | 启用 `highlight` feature 时调用 syntect 高亮 | 构建期语法高亮输出 `<span class="z-...">` |

---

## 2. 选择性 HTML 属性投影与安全规则

`Attrs(Arc<[Data]>)` 严格区分**业务/语义注解**与 **DOM 属性**，`notist-html` 采用显式白名单做选择性投影，绝不把所有注解裸露到 HTML 上：

- **`write_common_attrs` / `has_html_wrapper_attrs` 显式白名单**：仅检查**匿名 `Data::Dict` 条目**中值为 `Data::String` 且键名属于以下三类的属性：
  - `id`（若外层 `Section` / `Heading` 已经输出 `id`，则通过 `skip_id = true` 跳过防重复）
  - `class`
  - `aria-*` 与 `data-*`
- **类型化 `Data::Struct` 永不泄漏**：无论结构体名称或字段名是什么（即使某个 `struct Agent` 恰好定义了名为 `id` 或 `class` 的 `String` 字段），`Data::Struct` 注解**永远不会**被自动投影为 HTML 属性。
- **文档级 `@!` 元数据永不产出 DOM 包装**：`BlockKind::Document(body)` 节点上的 `attrs` 仅作为页面级元数据供 SSG / 宿主消费，渲染时直接透传渲染 `body`，绝不会因为 `@!{ id: "...", class: "..." }` 生成外层 `<div>`。
- **其余匿名键与非 `String` 值不写入 HTML**：如 `title`、`draft`、`tags`、`collapsed` 等语义属性，以及 `Bool` / `Int` / `List` 类型值均不自动写入 HTML 标签。
- **转义与 URL 安全**：
  - 文本内容转义 `&`、`<`、`>`；属性值额外转义 `"`、`'`。
  - `is_safe_url` 过滤 `javascript:`、`vbscript:`、`data:` 等危险协议（含空白/控制字符混淆规避）；不安全的链接仅渲染其 `label` 文本，不安全的图片被跳过。

---

## 3. `BlockKind` → HTML 映射表

| `BlockKind` | HTML 输出 | 细节说明 |
| :--- | :--- | :--- |
| `Document(body)` | 直接渲染 `body` | 文档根边界；文档级 `@!` 注解是页面元数据，不输出任何 HTML 包装元素或属性 |
| `Fragment(children)` | 直接拼接子节点；若挂有可渲染包装属性（匿名 `id`/`class`/`aria-*`/`data-*`），则外包 `<div ...>...</div>` | 无可渲染包装属性时零额外 DOM 包装 |
| `Section { heading, body }` | `<section id="..." ...><h{level} ...>...</h{level}>...body...</section>` | `sectionize()` 仅将匿名 `id` 提升至 `<section>`；标题上的 `class`/`data-*` 等非 `id` 匿名属性保留在内层 `<h{level}>` 上，且不重复输出 `id` |
| `Heading { level, title }` | `<h{level} id="..." ...>...title...</h{level}>` | 未经 `sectionize()` 的独立标题直接挂 `id` 及其他白名单属性 |
| `Paragraph(inline)` | `<p ...>...inline...</p>` | 透传白名单通用属性 |
| `List { ordered, start, items }` | `<ul ...>` 或 `<ol start="..." ...>` + `<li>...</li>` | 仅当 `ordered && start != 1` 时输出 `start`；若列表项是单个 `Paragraph`，直接将行内内容展开进 `<li>`（紧凑列表），否则递归渲染块 |
| `Quote(body)` | `<blockquote ...>...body...</blockquote>` | 透传白名单通用属性 |
| `Divider` | `<hr>` | 仅可附加 `write_block_span_attrs` |
| `Table { headers, alignments, rows }` | `<table ...><thead><tr><th>...</th></tr></thead><tbody><tr><td>...</td></tr></tbody></table>` | `Left`/`Center`/`Right` 输出 `style="text-align:..."`；若单元格本身是带白名单包装属性的 `Text`/`Fragment`，自动把属性**提升**到 `<th>`/`<td>` 上，避免多包一层 `<span>` |
| `Callout { kind, body }` | `<aside class="callout callout-{kind}" id="...">...body...</aside>` | 仅透传匿名 `id` 属性 |
| `CodeBlock { lang, text }` | `<pre><code class="language-{lang}">...</code></pre>` | 从 `lang`（如 `rust,no_run`）提取首个语言 token；命中高亮则直接输出高亮 HTML，否则转义纯文本 |
| `Math(expr)` | 委托 `hooks.render_block_math(expr, ...)` | 默认 `<div class="notist-math" ...>{escaped}</div>` |
| `Div(body)` | `<div ...>...body...</div>` | 透传白名单通用属性 |
| `SectionBox(body)` | `<section ...>...body...</section>` | 透传白名单通用属性 |
| `Custom(custom)` | 见第 5 节 **HTML Slot ABI** | 支持 Web Component 标签与无 JS 语义回退 |

---

## 4. `InlineKind` → HTML 映射表

| `InlineKind` | HTML 输出 | 细节说明 |
| :--- | :--- | :--- |
| `Fragment(children)` | 直接拼接子节点；若挂有可渲染包装属性则外包 `<span ...>...</span>` | 无可渲染包装属性时零包装 |
| `Text(text)` | 转义文本；若挂有可渲染包装属性则外包 `<span ...>...</span>` | 同上 |
| `Strong(inner)` | `<strong ...>...</strong>` | 透传白名单通用属性 |
| `Emph(inner)` | `<em ...>...</em>` | 透传白名单通用属性 |
| `Strike(inner)` | `<del ...>...</del>` | 透传白名单通用属性 |
| `Underline(inner)` | `<u ...>...</u>` | 透传白名单通用属性 |
| `Raw(code)` | `<code ...>{escaped}</code>` | 透传白名单通用属性 |
| `Math(expr)` | 委托 `hooks.render_math(expr, false, ...)` | 默认 `<span class="notist-math" ...>{escaped}</span>` |
| `Link { target, label }` | 委托 `hooks.render_link(...)` | 默认 `<a href="{target}" ...>...label...</a>` |
| `LinkPath { target, label }` | 委托 `hooks.render_link_path(...)` | 经 `hooks.resolve_path(target)` 解析并校验；未映射时仅渲染 `label` |
| `Image { target, alt }` | 委托 `hooks.render_image(...)` | 默认 `<img src="{target}" alt="{alt}" loading="lazy" decoding="async" ...>` |
| `ImagePath { target, alt }` | 委托 `hooks.render_image_path(...)` | 经 `hooks.resolve_path(target)` 解析并校验；未映射时跳过 |
| `Custom(custom)` | 见第 5 节 **HTML Slot ABI** | `notist-content="inline"` 或 `<span>` 回退 |

---

## 5. 外部原子组件与 HTML Slot ABI

`CustomNode` 是 Notist 与 Web Components（以及未来的 Vite / Astro 插件）之间的唯一 DOM 契约。

### 5.1 宿主标签与回退标签

- **命中 `hooks.web_component_tag(custom) == Some(tag)`**：
  ```html
  <{tag} notist-content="block|inline" ...notist-props ...common-attrs>
    ...slots...
  </{tag}>
  ```
- **未命中（无 JS 实现时的语义回退）**：
  ```html
  <div|span class="notist-component notist-{name}" data-component="{module}::{name}" ...notist-props ...common-attrs>
    ...slots...
  </div|span>
  ```
  块级节点回退为 `<div>`，行内节点回退为 `<span>`。

### 5.2 数据参数映射（一对一，无 `data-props` 双写）

`CustomNode.props` 中的每个非内容参数严格一对一映射为 `notist-<kebab-name>` 属性（参数名中的下划线 `_` 转换为连字符 `-`，避免与 `title`、`hidden`、`id` 等 HTML 原生全局属性冲突）：

| `CustomValue` 类型 | HTML 属性输出 | 示例（参数 `open` / `max_width` / `config` / `tags`） |
| :--- | :--- | :--- |
| `Bool(true)` | **HTML 布尔存在属性**（无值） | `notist-open` |
| `Bool(false)` | **省略属性** | *(不输出)* |
| `Unit` | **省略属性** | *(不输出)* |
| `Int(n)` / `Float(f)` | 数字字符串 | `notist-max-width="640"` |
| `String(s)` | 转义后的原样字符串（无多余 JSON 引号） | `notist-title="Details"` |
| `Path(p)` / `Data::Path(p)` | 经 `hooks.resolve_path(p)` 与安全校验后输出原样 URL；返回 `None` 或不安全时**省略属性**（绝不裸吐内部 `ResourcePath`） | `notist-source="../item-assembly.json.gz"` |
| `Data(d)`（含 POD `struct` 与嵌套 `Path`） | 转义后的 JSON（`Data::Dict` 为 JSON 对象，`Data::Struct` 保留 `$type`/`kind`/`fields`，递归解析其中所有 `Path`，未解析或不安全项置为 `null`） | `notist-config="{&quot;theme&quot;:&quot;dark&quot;}"` |
| `List`（纯标量 / `Data` / 嵌套 `Path` / 列表） | 转义后的 JSON 数组字符串（递归解析其中所有 `Path`，未解析或不安全项置为 `null`） | `notist-tags="[&quot;a&quot;,&quot;b&quot;]"` |
| `Inline` / `Block` / 内容 `List` | **不输出属性**，转为 Light DOM 具名槽 | 见下方 5.3 |

### 5.3 内容槽（Light DOM Slot）映射

| 来源 | HTML 子节点输出 | Shadow DOM 接收方式 |
| :--- | :--- | :--- |
| `default_slot`（`.not` 声明中的 `[body: Block \| Inline]`） | **直接输出渲染结果**，无外包标签、无 `slot` 属性 | `<slot></slot>`（默认槽） |
| `props` 中的 `Inline` 参数 `k` | `<span slot="{kebab_k}">...</span>` | `<slot name="{kebab_k}"></slot>` |
| `props` 中的 `Block` 参数 `k` | `<div slot="{kebab_k}">...</div>` | `<slot name="{kebab_k}"></slot>` |
| `props` 中的 `List<Inline \| Block>` 参数 `k` | 列表每一项各自输出 `<span\|div slot="{kebab_k}">...` | `<slot name="{kebab_k}"></slot>`（`assignedElements()` 获取全部项） |
| **任意空内容树**（渲染 HTML 为空字符串） | **完全省略输出**，不生成空的槽元素 | 自动触发浏览器原生 `<slot>` fallback 内容 |

### 5.4 完整映射示例

**`.not` 声明：**
```notist
fn card(
    header: Inline,
    max_width: Int = 640,
    highlight: Bool = false,
    footer: Block = blocks(()),
)[body: Block = blocks(())] -> Block;
```

**`.md` 调用：**
```markdown
#ui.card([**架构说明**], 720, true)[
    正文内容保留在 Light DOM 中，可被链接检查与搜索引擎直接读取。
]
```

**`notist-html` 输出：**
```html
<notist-ui-card notist-content="block" notist-max-width="720" notist-highlight>
  <span slot="header"><strong>架构说明</strong></span>
  <p>正文内容保留在 Light DOM 中，可被链接检查与搜索引擎直接读取。</p>
</notist-ui-card>
```

**对应的 Web Component 消费方式：**
```js
export default class Card extends HTMLElement {
  static observedAttributes = ["notist-max-width", "notist-highlight"];

  constructor() {
    super();
    this.attachShadow({ mode: "open" }).innerHTML = `
      <header><slot name="header">默认标题</slot></header>
      <main><slot></slot></main>
      <footer><slot name="footer"></slot></footer>
    `;
  }

  get highlighted() {
    return this.hasAttribute("notist-highlight");
  }
}
```

可以看到：省略的 `footer` 没有产生任何空节点，Shadow DOM 既可利用 `<slot name="footer">` 隐藏底栏或显示回退内容，又能通过 `hasAttribute("notist-highlight")` 和 `:host([notist-highlight])` 直接响应布尔属性。
