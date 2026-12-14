#import "pele" as pele

# 内部 Content 树结构（Content IR）

Notist 求值 `.md` 文档或 `.not` 内容函数后，产出的不是 HTML 字符串，而是一棵**前后端无关、强类型、不可变、基于 `Arc` 结构共享的内容树**（定义在 `crates/notist-core/src/content.rs` 与 `crates/notist-core/src/data.rs`）。

所有上层能力——HTML 渲染（`notist-html`）、结构化查询（`notist query`）、静态站构建（`notist-ssg`）以及外部宿主嵌入——都直接消费这棵树。

---

## 1. 整体结构概览

Content IR 严格划分为 **`Block`（块级）** 与 **`Inline`（行内）** 两层节点，所有节点共享统一的有序注解列表 `Attrs(Arc<[Data]>)` 和 `Span` 源码位置，并通过 `CustomNode` 表达外部原子组件：

#pele.diagram(r#"""
flowchart TB
    block["Block = Arc&lt;BlockNode&gt;\n{ kind: BlockKind, attrs: Attrs, span: Span }"]
    inline["Inline = Arc&lt;InlineNode&gt;\n{ kind: InlineKind, attrs: Attrs, span: Span }"]
    attrs["Attrs = Arc&lt;[Data]&gt;\n有序注解列表（允许同类型重复）"]
    data["Data (POD 统一数据)\nUnit | Bool | Int | Float | String | Path\nList | Dict | Struct(TypeId, StructFields)"]
    custom["CustomNode\n{ module, name, props, default_slot }"]
    cval["CustomValue\nUnit | Bool | Int | Float | String | Path\nData | Inline | Block | List"]

    block --> attrs
    inline --> attrs
    attrs --> data
    block -->|"Paragraph / Heading / Table"| inline
    block -->|"BlockKind::Custom"| custom
    inline -->|"InlineKind::Custom"| custom
    custom -->|"props &amp; default_slot"| cval
    cval -->|"Data / POD struct"| data
    cval -.->|"内容透明递归"| block
    cval -.->|"内容透明递归"| inline
"""#)

### 核心不变式

- **不可变与结构共享**：`Block(Arc<BlockNode>)` 与 `Inline(Arc<InlineNode>)` 均为轻量引用计数句柄；克隆成本为 `O(1)`，树重写时未修改的子树直接复用原指针（`ptr_eq`）。
- **语义等价忽略 `Span`**：`BlockNode` 与 `InlineNode` 的 `PartialEq` 只比较 `kind` 和 `attrs`，不比较 `span`。
- **单节点统一模型与文档根隔离**：单个段落与多块序列都用同一个 `Block` 类型表达（多节点用 `BlockKind::Fragment` 承载），而每篇 `.md` 文档求值后始终包裹在不可解包的 `BlockKind::Document(body)` 根节点中，将文档级 `@!` 元数据与正文首个块的 `@` 注解彻底隔离。

---

## 2. 公共底座类型

### 统一 `Data`、`ResourcePath`、`TypeId` 与 `StructFields`

`crates/notist-core/src/data.rs` 与 `crates/notist-core/src/path.rs` 定义了零外部依赖、不可变值语义的统一 POD 数据枚举 `Data`（Rust 层保留兼容别名 `pub type JsonValue = Data;`），同时承载外部 JSON、逻辑资源路径 `ResourcePath`、匿名字典 `Data { ... }` / `@{ ... }` 与名义 POD 结构体值：

```rust
pub struct TypeId {
    pub module: Arc<str>, // 规范化模块路径（如 "meta.not"）
    pub name: Arc<str>,   // 结构体名（如 "Agent"），canonical() -> "meta.not::Agent"
}

pub enum StructFields {
    Unit,
    Tuple(Arc<[Data]>),
    Named(Arc<[(Arc<str>, Data)]>),
}

pub struct StructValue {
    pub type_id: TypeId,
    pub fields: StructFields,
}

pub enum Data {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath), // 定义点静态锚定的逻辑资源路径（Workspace 或 Package(PackageId)）
    List(Arc<[Data]>),
    Dict(Arc<[(Arc<str>, Data)]>),
    Struct(TypeId, StructFields),
}
```

- **保留名义身份、永不拍平**：`Data::Struct(type_id, fields)` 完整保留源头 `TypeId` 与结构体形态（`Unit` / `Tuple` / `Named`），不会在进入 `Data` 或 `Attrs` 时退化为匿名 `Dict`。
- **一等逻辑路径 `ResourcePath`**：`ResourcePath` 显式区分所属逻辑根 `ResourceRoot::Workspace`（消费方工作区根）与 `ResourceRoot::Package(PackageId)`（定义所在包的逻辑根），并持有 POSIX `/` 分隔、无前导 `/` 与 `..` 的规范化相对路径；`==`/`!=` 同时比较逻辑根与相对路径（因此 `Workspace("logo.png") != Package(foo, "logo.png")`）。在内存 IR 中与 `Data::String` 严格隔离（例如 `data(p"...").as_string("fallback")` 返回 `"fallback"`，且 `notist-html` 仅对 `Data::Path` / `CustomValue::Path` / `LinkPath` / `ImagePath` 调用 `RenderHooks::resolve_path`）。`read_json(...)` / `Data::parse(...)` 仅产出标准 JSON 变体，绝不凭空产出 `Data::Path`。
- **JSON 序列化与反序列化格式（`Data::to_json_string()` / `serde` / `notist query`）**：
  - `Data::Unit` → `null`；标量与 `Data::List` 对应标准 JSON 标量与数组；
  - `Data::Path` → `Workspace` 路径直接输出规范化路径字符串（如 `"docs/item-assembly.json.gz"`，无 `$path` 包装）；`Package` 路径输出无歧义且支持 `ResourcePath` 无损往返反序列化的双字段对象 `{"package":"<PackageId>","path":"<rel>"}`（跨纯 JSON 边界反序列化回 `Data` 时会作为普通 `Data::String` / `Data::Dict` 读入，需要类型化路径语义的 Rust 宿主应直接反序列化为 `ResourcePath` 或消费内存 IR）；
  - `Data::Dict` → 普通 JSON 对象 `{"title":"hello","count":3}`；
  - `Data::Struct` → 带名义类型标签的固定三字段信封对象，并在启用 `serde` 时支持无损反序列化回 `Data::Struct`：
    ```json
    {"$type":"meta.not::Wide","kind":"unit","fields":null}
    {"$type":"meta.not::Tag","kind":"tuple","fields":["rust"]}
    {"$type":"meta.not::Agent","kind":"named","fields":{"human":true,"prompt":"keep"}}
    ```

### `Attrs`（有序注解列表）

每个 `BlockNode` 和 `InlineNode` 都携带一个有序的 `Attrs`（来自 `@Type`、`@Tag(...)`、`@Agent { ... }`、`@Data { ... }`、`@{ ... }`、`@!...` 或 `.with_attr(...)`）：

```rust
pub struct Attrs(Arc<[Data]>);
```

- **保留顺序与同类型重复**：`Attrs` 按挂载顺序存储所有注解（包括匿名字典 `Data::Dict` 与类型化 `Data::Struct`），允许同一结构体类型多次挂载（例如多个 `@Tag(...)`）且不合并、不丢弃。
- **类型化查询**：`attrs.typed(&type_id) -> Vec<StructValue>` 返回全部匹配项，`attrs.last_typed(&type_id) -> Option<StructValue>` 返回最后一项，`attrs.has_typed(&type_id) -> bool` 判断是否存在。
- **匿名字典查询隔离**：`attrs.get(key)`、`attrs.dict_entries()` 与 `attrs.with(key, value)` **仅操作 `Data::Dict` 条目**（同名 key 按后者覆盖前者），**绝不**匹配或拍平任何 `Data::Struct` 的字段。
- **文档级挂载**：文档顶层 `@!...` 注解全部挂载在根 `BlockKind::Document(body)` 节点的 `attrs` 上，可通过 `block.doc_attrs()` 与 `block.doc_body()` 读取。

### `CustomNode` 与 `CustomValue`

由无函数体的外部内容声明（`fn name(params...)[slot: T] -> Inline | Block;`）在求值期产生，用于把「组件身份」与「呈现实现」解耦：

```rust
pub struct CustomNode {
    pub module: Arc<str>,                       // 声明所在模块虚拟路径
    pub name: Arc<str>,                         // 声明函数名
    pub props: Arc<[(Arc<str>, CustomValue)]>,  // () 中的全部参数（保留参数名与顺序）
    pub default_slot: Option<Box<CustomValue>>, // [] 中的默认内容槽（若有）
}

pub enum CustomValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    Data(Data),          // Data 及 POD struct 参数均保留名义信息存于此
    Inline(Inline),
    Block(Block),
    List(Arc<[CustomValue]>),
}
```

`CustomNode` 遵循**「实现不透明、内容透明」**原则：
- Notist 不需要知道这个原子组件在浏览器或其他后端里怎么画；
- 传入的 `Data` 与 POD `struct` 均作为 `CustomValue::Data(Data)` 透传给后端；
- 凡存放在 `props` 或 `default_slot` 里的 `Inline`、`Block` 和 `List<...>`，都会被所有树遍历与重写操作（`plain_text`、`headings`、`links`、`images`、`ids`、`rewrite_*`）递归穿透。

---

## 3. `Inline` 节点（`InlineKind`）

`Inline` 封装 `Arc<InlineNode { kind: InlineKind, attrs: Attrs, span: Span }>`，共 13 种节点：

| 变体 | 字段 | 语义 |
| :--- | :--- | :--- |
| `Fragment` | `Arc<[Inline]>` | 多个行内节点的有序序列（空行内内容为 `Fragment([])`） |
| `Text` | `Arc<str>` | 纯文本 |
| `Strong` | `Inline` | 强调/加粗 |
| `Emph` | `Inline` | 斜体强调 |
| `Strike` | `Inline` | 删除线 |
| `Underline` | `Inline` | 下划线 |
| `Raw` | `Arc<str>` | 行内代码 |
| `Math` | `Arc<str>` | 行内数学公式源码 |
| `Link` | `{ target: Arc<str>, label: Inline }` | 字符串目标超链接（URL / 相对路径 + 行内标签） |
| `LinkPath` | `{ target: ResourcePath, label: Inline }` | 类型化 `Path` 目标超链接（经宿主 `resolve_path` 映射为公开 URL） |
| `Image` | `{ target: Arc<str>, alt: Arc<str> }` | 字符串目标图片（URL / 相对路径 + 替代文本） |
| `ImagePath` | `{ target: ResourcePath, alt: Arc<str> }` | 类型化 `Path` 目标图片（经宿主 `resolve_path` 映射为公开 URL） |
| `Custom` | `CustomNode` | 行内外部原子组件 |

---

## 4. `Block` 节点（`BlockKind`）

`Block` 封装 `Arc<BlockNode { kind: BlockKind, attrs: Attrs, span: Span }>`，共 15 种节点：

| 变体 | 字段 | 语义 |
| :--- | :--- | :--- |
| `Document` | `Block` | 不可解包的文档根边界，承载文档级 `@!` 元数据并与正文 `body` 隔离 |
| `Fragment` | `Arc<[Block]>` | 多个块级节点的有序序列（空块级内容为 `Fragment([])`） |
| `Paragraph` | `Inline` | 段落 |
| `Heading` | `{ level: u8, title: Inline }` | 标题（`level` 范围 1..=6） |
| `Section` | `{ heading: Block, body: Block }` | 由 `sectionize()` 折叠生成的语义章节 |
| `Callout` | `{ kind: Arc<str>, body: Block }` | 提示块（如 `"tip"`、`"note"`、`"warn"`） |
| `CodeBlock` | `{ lang: Arc<str>, text: Arc<str> }` | 围栏代码块（`lang` 保留完整 info string） |
| `List` | `{ ordered: bool, start: u64, items: Arc<[Block]> }` | 有序/无序列表（`start` 为有序列表起始编号，默认 1） |
| `Quote` | `Block` | 引用块 |
| `Divider` | — | 分割线 |
| `Table` | `{ headers: Arc<[Inline]>, alignments: Arc<[TableAlign]>, rows: Arc<[Arc<[Inline]>]> }` | GFM 表格（`TableAlign`: `None` / `Left` / `Center` / `Right`） |
| `Math` | `Arc<str>` | 块级数学公式源码 |
| `Custom` | `CustomNode` | 块级外部原子组件 |
| `Div` | `Block` | 通用块容器 |
| `SectionBox` | `Block` | 无标题语义分节容器 |

---

## 5. 规范化、结构化与不可变变换

### 5.1 文档边界 `BlockKind::Document` 隔离

由 `build_document_module` 生成的 `.md` 文档求值入口始终调用 `Block::document(body, doc_attrs, span)` 构造 `BlockKind::Document(body)`：

- **主体隔离**：即使整篇文档正文只有一个块（如单段落），文档级 `@!{ title: "doc" }` 挂在 `Document` 上，正文块级 `@{ title: "fig" }` 挂在内部的 `Paragraph` 上，两者不会覆盖或混淆；
- **空属性亦保留边界**：即使文档没有写任何 `@!...`（`doc_attrs` 为空），`BlockKind::Document` 也不会被展平或解包，且在调用 `sectionize()`、`rewrite_inlines()`、`rewrite_blocks()` 后始终保持 `BlockKind::Document` 外壳。

### 5.2 `Fragment` 规范化展平

通过 `Inline::fragment` / `Block::fragment`（或 `+` 拼接）构造序列时，内核自动维护规范形态：

1. **无属性子 `Fragment` 自动展平**：`Fragment([A, Fragment([B, C])])` 归一化为 `Fragment([A, B, C])`。
2. **有属性 `Fragment` 保留边界**：若一个 `Fragment` 挂了 `@...` 注解，则不会向父级展平，保证注解作用域不丢失。
3. **无属性单元素 `Fragment` 自动解包**：`Fragment([A])` 直接返回 `A`；空内容保留为 `Fragment([])`。

### 5.3 显式章节折叠：`Block::sectionize()`

解析与求值默认产出扁平的 `Heading` + 兄弟块序列，这样用户函数可以自由拼接和变换块。需要按标题层次构建文档大纲或输出 `<section>` 时，显式调用 `block.sectionize()`：

- **保留 `Document` 边界**：若输入为 `BlockKind::Document(body)`，对其内部 `body` 递归执行 `sectionize()` 后仍返回 `Block::document(sectioned, self.attrs, self.span)`（即使文档 `attrs` 为空）。
- **按层级嵌套折叠**：遇到 `Heading(level)` 时，将后续所有非更高级别标题的兄弟块收入其 `body`，递归构造嵌套的 `BlockKind::Section { heading, body }`。
- **精细化属性提升（`split_section_anchor`）**：仅将标题匿名 `Data::Dict` 中的 **`id`** 键提升到外层 `Section` 的 `attrs` 上；标题上其余匿名属性（如 `class`、`data-*`）以及全部类型化 `Data::Struct` 注解（如 `@Wide`、`@Agent { ... }`）**均保留在 `Heading` 节点本身**。
- **容器递归**：递归处理 `Document`、`Div`、`SectionBox` 内部，保持 `CustomNode` 与其他块边界清晰。

### 5.4 自底向上结构共享重写

- `Inline::rewrite(f)`：先递归重写子节点，再对当前节点调用 `f`；若所有子节点均指针相等（`ptr_eq`），避免重新分配 `Arc`。
- `Block::rewrite_inlines(f)`：遍历所有 `Document`、`Paragraph`、`Heading`、`Table` 单元格及 `CustomNode`（含 `props` 与 `default_slot`）中的 `Inline` 树执行重写。
- `Block::rewrite_blocks(f)`：自底向上重写整棵 `Block` 树（保留 `Document` 边界，并穿透 `CustomNode.props` 与 `CustomNode.default_slot`）。

### 5.5 内置只读抽取方法

`Block`（及相应的 `Inline`）直接提供常用语义提取接口，均自动穿透 `Document` 以及 `CustomNode.props` / `CustomNode.default_slot`：

- `doc_attrs() -> Option<&Attrs>` / `doc_body() -> &Block`：读取文档根元数据与正文主体。
- `plain_text() -> String`：提取纯文本（块间以 `\n` 连接）。
- `headings() -> Vec<(u8, String)>`：按文档顺序列出全部标题层级与纯文本。
- `links() -> Vec<(Arc<str>, Span)>`：收集全部链接目标与源码位置（供断链检查、正反链索引）。
- `images() -> Vec<(Arc<str>, Arc<str>, Span)>`：收集全部图片 `(target, alt, span)`（供资产打包）。
- `ids() -> Vec<(Arc<str>, Span)>`：收集全部显式匿名 `@{ id: "..." }` 锚点。
