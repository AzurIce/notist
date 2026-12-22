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

### 标题 ID 与可见 DOM 锚点规则

1. **只统计真正渲染为可见 DOM 锚点的显式 `id`**：预先扫描文档中**会写入 DOM `id="..."` 属性的节点**（跳过不产出 DOM `id` 的 `Document`、`Divider`、`CodeBlock` 及紧凑列表项中的 `Paragraph`，同时穿透 `CustomNode` 内部），收集其合法的匿名 `@{ id: "..." }` 加入已用集合 `used`。因此文档级 `@!{ id: "intro" }` 或紧凑列表项上的 `id` 不会错误占去可见 DOM 锚点命名空间，也不会让断链检查误判为有效锚点。
2. 按前序遍历每个 `Section`（优先读取提升到 `Section` 上的 `id`，再回退检查内层 `heading`）及独立 `Heading`：
   - 若节点已有显式匿名 `id` 字符串属性，直接使用；
   - 否则将标题 `plain_text()` 转为小写 slug（与 `notist-core::heading_slug` 共用同一实现：保留字母数字与 `_`，其余字符折叠为 `-`，为空时回退 `"section"`）；
   - 若 slug 已存在于 `used`，依次追加 `-2`、`-3`……直至唯一。
3. 低层直接调用 `render_block_to` 且未提供 `next_heading_id()` 钩子时，`Section` 仍会安全回退到自身或内层标题的显式 `id`（若存在）。

### `RenderHooks` 宿主钩子

| 钩子方法 | 默认行为 | 典型宿主用途 |
| :--- | :--- | :--- |
| `annotations()` | 返回 `None` | 注册名义类型处理器，见下节 |
| `next_heading_id()` | 返回 `None` | 按前序喂入去重后的标题/章节 `id` |
| `web_component_tag(custom)` | 返回 `None`（走语义回退标签） | 映射 `(module, name)` 到自定义元素标签名（外部包带 8 位确定性短哈希，如 `notist-pele-7f717205-diagram`）；无 JS 入口的组件返回 `None`，确保 `html`、SSG 与 LSP 预览走完全一致的语义回退 |
| `resolve_path(path)` | 返回 `None`（不泄露内部逻辑路径） | 将 `ResourcePath`（`Workspace` 与 `Package`）解析为宿主公开 URL 并与实际交付闭环绑定：SSG 对 Workspace 路径按 `directory_urls` 解析 `.md` 路由或 `content/` 及已配置 `mounts` 下的静态资源相对 URL（拒绝私有文件）；对 Package 路径，SSG、`notist html` 与 LSP 共享 `PublishPlan` 校验资源存在并映射至 `_notist/pkgs/<pkg-slug>/<rel>`（SSG/`html` 负责物化复制，LSP 通过受限请求 `notist/readPackageAsset` 按该白名单读取真实字节） |
| `is_safe_resolved_url(url)` | 默认调用 `is_safe_url(url)` | 校验 `resolve_path` 返回值安全性；LSP 预览在请求入口对 `assetBaseUrl` 执行显式安全协议白名单校验（仅允许 `http:`、`https:`、`celestite-file:`、`celestite:`、`vscode-webview-resource:`、`vscode-resource:`、`tauri:`、`asset:`、`notist-asset:` 及安全根相对路径 `/...`，统一拒绝 `javascript:`、`vbscript:`、`data:`、`file:` 及未知协议） |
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

### 注册类型化注解

宿主把注册表借给 `RenderHooks::annotations`。下面的处理器只识别模块 `meta.not` 中的 `struct Mark(String);`。包模块使用解析器返回的完整入口键。初始化为 `Annotations::layout(entry)` 可以同时启用[通用布局](../core/layout.md)。

```rust
use notist_core::{Data, StructFields, TypeId};
use notist_html::{Annotations, RenderHooks, RenderNode};

struct Host(Annotations);
impl RenderHooks for Host {
    fn annotations(&self) -> Option<&Annotations> { Some(&self.0) }
}

fn host() -> Host {
    let mut handlers = Annotations::default();
    let mark = TypeId::new("meta.not", "Mark");
    handlers.register(mark.clone(), |node, _, attrs| {
        attrs.push_class(match node {
            RenderNode::Block(_) => "marked-block",
            RenderNode::Inline(_) => "marked-inline",
        });
    });
    handlers.register(mark, |_, data, attrs| {
        if let Data::Struct(_, StructFields::Tuple(args)) = data
            && let Some(Data::String(label)) = args.first()
        {
            attrs.data("label", label);
            attrs.css_var("indent", "1em");
        }
    });
    Host(handlers)
}
```

先合并匿名属性，再按注解附着顺序逐个调用匹配的处理器。同一类型按注册顺序组合，重复注解重复调用。类名追加，`data` 后缀不区分大小写，CSS 变量名区分大小写，后两者同名时后写覆盖。两个方法都接收不含前缀的后缀，拒绝非法名称，失败时返回 `false` 并保留原值。CSS 变量仅接受单个分栏尺寸。处理器没有原始 HTML 或 CSS 写入接口。

未注册类型透明。Fragment 处理完属性后再决定包装。覆盖链接、图片或数学渲染的宿主接收已投影的 `&HtmlAttrBuilder`，在起始标签中调用一次 `attrs.write_to(out)`。需要额外类名时可先克隆再调用 `push_class`。运行 `cargo test -p notist-html --test annotations` 验证组合、组件、同名冲突和安全边界。

### 匿名属性

`Attrs(Arc<[Data]>)` 严格区分**业务/语义注解**与 **DOM 属性**，`notist-html` 采用显式白名单做选择性投影，绝不把所有注解裸露到 HTML 上：

- **`HtmlAttrBuilder` 显式白名单与严格属性名校验**：仅检查**匿名 `Data::Dict` 条目**中值为 `Data::String` 且键名属于以下三类且通过严格 HTML 属性名校验的键：
  - `id`（若外层 `Section` / `Heading` 已经输出 `id`，则通过 `skip_id = true` 跳过防重复）
  - `class`（与节点固有类名如 `notist-math`、`notist-component notist-{name}`、`callout` 统一通过 `HtmlAttrBuilder` 合并为单个 `class="..."` 属性，避免输出重复 `class`）
  - `aria-*` 与 `data-*`（严格校验前缀之后的剩余字符仅包含合法 ASCII 字母、数字、`-`、`_`，拒绝空白、引号、`>`、`/`、`=` 或空后缀；同时禁止用户匿名属性覆写宿主保留前缀 `data-notist-*` 与 `notist-content`）
- **类型化 `Data::Struct` 永不泄漏**：无论结构体名称或字段名是什么（即使某个 `struct Agent` 恰好定义了名为 `id` 或 `class` 的 `String` 字段），`Data::Struct` 注解**永远不会**被自动投影为 HTML 属性。
- **文档级 `@!` 元数据永不产出 DOM 包装**：`BlockKind::Document(body)` 节点上的 `attrs` 仅作为页面级元数据供 SSG / 宿主消费，渲染时直接透传渲染 `body`，绝不会因为 `@!{ id: "...", class: "..." }` 生成外层 `<div>` 或占用可见 DOM 锚点。
- **其余匿名键与非 `String` 值不写入 HTML**：如 `title`、`draft`、`tags`、`collapsed` 等语义属性，以及 `Bool` / `Int` / `List` 类型值均不自动写入 HTML 标签。
- **转义、未映射路径与 URL 安全**：
  - 文本内容转义 `&`、`<`、`>`；属性值额外转义 `"`、`'`。
  - `is_safe_url` 过滤 `javascript:`、`vbscript:`、`data:` 等危险协议（含空白/控制字符混淆规避）；不安全的链接或未映射的 `LinkPath` 仅渲染其 `label` 文本，不安全的图片或未映射/缺失的 `ImagePath` 被跳过，组件属性中未映射或缺失的 `Path` 省略属性（嵌套在 JSON 中则置为 `null`），永不泄露内部逻辑路径或编造失效 URL。

---

## 3. `BlockKind` → HTML 映射表

| `BlockKind` | HTML 输出 | 细节说明 |
| :--- | :--- | :--- |
| `Document(body)` | 直接渲染 `body` | 文档根边界；文档级 `@!` 注解是页面元数据，不输出任何 HTML 包装元素或属性 |
| `Fragment(children)` | 直接拼接子节点；若挂有可渲染包装属性（匿名白名单或处理器生成），则外包 `<div ...>...</div>` | 无可渲染包装属性时零额外 DOM 包装 |
| `Section { heading, body }` | `<section id="..." ...><h{level} ...>...</h{level}>...body...</section>` | `sectionize()` 仅将匿名 `id` 提升至 `<section>`；标题上的 `class`/`data-*` 等非 `id` 匿名属性保留在内层 `<h{level}>` 上，且不重复输出 `id` |
| `Heading { level, title }` | `<h{level} id="..." ...>...title...</h{level}>` | 未经 `sectionize()` 的独立标题直接挂 `id` 及其他白名单属性 |
| `Paragraph(inline)` | `<p ...>...inline...</p>` | 透传白名单通用属性 |
| `List { ordered, start, items }` | `<ul ...>` 或 `<ol start="..." ...>` + `<li>...</li>` | 仅当 `ordered && start != 1` 时输出 `start`；若列表项是单个 `Paragraph`，直接将行内内容展开进 `<li>`（紧凑列表，不渲染外层 `<p>` 及其 `id` 属性），否则递归渲染块 |
| `Quote(body)` | `<blockquote ...>...body...</blockquote>` | 透传白名单通用属性 |
| `Divider` | `<hr>` | 跳过匿名属性，保留注册处理器输出及源码位置 |
| `Table { headers, alignments, rows }` | `<table ...><thead><tr><th>...</th></tr></thead><tbody><tr><td>...</td></tr></tbody></table>` | `Left`/`Center`/`Right` 输出 `style="text-align:..."`；若单元格本身是带白名单包装属性的 `Text`/`Fragment`，自动把属性**提升**到 `<th>`/`<td>` 上，避免多包一层 `<span>` |
| `Callout { kind, body }` | `<aside class="callout callout-{kind}" id="...">...body...</aside>` | 通过 `HtmlAttrBuilder` 合并 `class` 与白名单属性 |
| `CodeBlock { lang, text }` | `<pre><code class="language-{lang}">...</code></pre>` | 不输出通用 `id` 属性；从 `lang`（如 `rust,no_run`）提取首个语言 token；命中高亮则直接输出高亮 HTML，否则转义纯文本 |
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

### 5.1 宿主标签与统一语义回退

- **命中 `hooks.web_component_tag(custom) == Some(tag)`（组件拥有可用 JS 入口）**：
  ```html
  <{tag} notist-content="block|inline" ...notist-props ...common-attrs>
    ...slots...
  </{tag}>
  ```
- **未命中（无 JS 入口时的语义回退，`notist html`、SSG 与 LSP 预览完全一致）**：
  ```html
  <div|span class="notist-component notist-{name}" data-component="{module}::{name}" ...notist-props ...common-attrs>
    ...slots...
  </div|span>
  ```
  块级节点回退为 `<div>`，行内节点回退为 `<span>`；若节点同时挂有匿名 `class`，经 `HtmlAttrBuilder` 合并进同一个 `class` 属性。

### 5.2 数据参数映射（一对一，无 `data-props` 双写）

`CustomNode.props` 中的每个非内容参数严格一对一映射为 `notist-<kebab-name>` 属性（参数名转小写并将下划线 `_` 转换为连字符 `-`，避免与 `title`、`hidden`、`id` 等 HTML 原生全局属性冲突）。若用户组件参数恰好命名为 `content`，为避免与宿主保留属性 `notist-content="block|inline"` 冲突，自动重映射为 **`notist-prop-content`**。

| `CustomValue` 类型 | HTML 属性输出 | 示例（参数 `open` / `max_width` / `content` / `config` / `tags`） |
| :--- | :--- | :--- |
| `Bool(true)` | **HTML 布尔存在属性**（无值；JS 侧应成对使用 `hasAttribute` / `toggleAttribute`） | `notist-open` |
| `Bool(false)` | **省略属性** | *(不输出)* |
| `Unit` | **省略属性** | *(不输出)* |
| `Int(n)` / `Float(f)` | 数字字符串 | `notist-max-width="640"` |
| `String(s)` | 转义后的原样字符串（无多余 JSON 引号）；参数名为 `content` 时输出 `notist-prop-content` | `notist-title="Details"`、`notist-prop-content="sample"` |
| `Path(p)` / `Data::Path(p)` | 经 `hooks.resolve_path(p)` 与安全校验后输出原样 URL；返回 `None` 或不安全时**省略属性**（绝不裸吐内部 `ResourcePath`） | `notist-source="../item-assembly.json.gz"` |
| `Data(d)`（含 POD `struct` 与嵌套 `Path`） | 转义后的 JSON（`Data::Dict` 为 JSON 对象，`Data::Struct` 保留 `$type`/`kind`/`fields`，递归解析其中所有 `Path`，未解析或不安全项置为 `null`） | `notist-config="{&quot;theme&quot;:&quot;dark&quot;}"` |
| `DataList`（纯标量 / `Data` / 嵌套 `Path` / 数据列表） | 转义后的 JSON 数组字符串（递归解析其中所有 `Path`，未解析或不安全项置为 `null`） | `notist-tags="[&quot;a&quot;,&quot;b&quot;]"` |
| `Inline` / `Block` / `ContentList`（`List<Inline>` / `List<Block>`，**即使为空列表 `()`**） | **绝不输出属性**（空内容列表也不会变成 `notist-*="[]"`），统一作为 Light DOM 具名槽处理 | 见下方 5.3 |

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

**`notist-html` 输出（假设组件位于本地相对模块 `ui.not`；若来自外部包，则带 8 位确定性短哈希如 `notist-ui-a1b2c3d4-card`）：**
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
