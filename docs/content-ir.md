#import "../modules/pele/lib.not" as pele

# 内部 Content 树结构（Content IR）

Notist 求值 `.md` 文档或 `.not` 内容函数后，产出的不是 HTML 字符串，而是一棵**前后端无关、强类型、不可变、基于 `Arc` 结构共享的内容树**（定义在 `crates/notist-core/src/content.rs`）。

所有上层能力——HTML 渲染（`notist-html`）、结构化查询（`notist query`）、静态站构建（`notist-ssg`）以及外部宿主嵌入——都直接消费这棵树。

---

## 1. 整体结构概览

Content IR 严格划分为 **`Block`（块级）** 与 **`Inline`（行内）** 两层节点，所有节点共享统一的 `Attrs` 属性表和 `Span` 源码位置，并通过 `CustomNode` 表达外部原子组件：

#pele.diagram(r#"""
flowchart TB
    block["Block = Arc&lt;BlockNode&gt;\n{ kind: BlockKind, attrs: Attrs, span: Span }"]
    inline["Inline = Arc&lt;InlineNode&gt;\n{ kind: InlineKind, attrs: Attrs, span: Span }"]
    attrs["Attrs = Arc&lt;[Data]&gt;\nDict | Struct (POD Data含 Path)"]
    custom["CustomNode\n{ module, name, props, default_slot }"]
    cval["CustomValue\nUnit | Bool | Int | Float | String | Path | Data | Inline | Block | List"]

    block --> attrs
    inline --> attrs
    block -->|"Paragraph / Heading / Table"| inline
    block -->|"BlockKind::Custom"| custom
    inline -->|"InlineKind::Custom"| custom
    custom -->|"props &amp; default_slot"| cval
    cval -.->|"内容透明递归"| block
    cval -.->|"内容透明递归"| inline
"""#)

### 核心不变式

- **不可变与结构共享**：`Block(Arc<BlockNode>)` 与 `Inline(Arc<InlineNode>)` 均为轻量引用计数句柄；克隆成本为 `O(1)`，树重写时未修改的子树直接复用原指针（`ptr_eq`）。
- **语义等价忽略 `Span`**：`BlockNode` 与 `InlineNode` 的 `PartialEq` 只比较 `kind` 和 `attrs`，不比较 `span`。
- **单节点统一模型**：无论是单个段落、还是整篇文档，类型都是同一个 `Block`（多节点用 `BlockKind::Fragment` 承载），行内同理。

---

## 2. 公共底座类型

### `Attrs`、`Data` 与 `ResourcePath`

每个 `BlockNode` 和 `InlineNode` 都携带一个有序的 `Attrs`（来自 `@{ ... }` / `@!{ ... }` / `@Struct` 或 `.with_attr(...)`），底层直接复用统一的 POD `Data` 模型（定义在 `crates/notist-core/src/data.rs` 与 `path.rs`）：

```rust
pub struct Attrs(Arc<[Data]>);

pub enum Data {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath), // 规范化 workspace 相对逻辑路径（POSIX `/` 分隔）
    List(Arc<[Data]>),
    Dict(Arc<[(Arc<str>, Data)]>),
    Struct(TypeId, StructFields),
}
```

- 匿名 `Data::Dict` 中重复设置同一个 key 时按后者覆盖并保留原顺序；具名 `Data::Struct` 保留名义 `TypeId`，不会拍平到匿名字典。
- `Data::Path(ResourcePath)` 在 `Data::to_json_string()` 与 `notist query` 中直接序列化为规范化路径字符串（如 `"docs/item-assembly.json.gz"`）；`read_json(...)` 仅产出标准 JSON 变体，绝不凭空产出 `Data::Path`。
- 文档顶层 `@!{ ... }` / `@!Struct` 标注保存在非解包的 `BlockKind::Document(body)` 根节点 `attrs` 上。

### `CustomNode` 与 `CustomValue`

由无函数体的外部内容声明（`fn name(params...)[slot: T] -> Inline | Block;`）在求值期产生，用于把「组件身份」与「呈现实现」解耦：

```rust
pub struct CustomNode {
    pub module: Arc<str>,                      // 声明所在模块虚拟路径
    pub name: Arc<str>,                        // 声明函数名
    pub props: Arc<[(Arc<str>, CustomValue)]>, // () 中的全部参数（保留参数名与顺序）
    pub default_slot: Option<Box<CustomValue>>, // [] 中的默认内容槽（若有）
}

pub enum CustomValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    Data(Data),
    Inline(Inline),
    Block(Block),
    List(Arc<[CustomValue]>),
}
```

`CustomNode` 遵循**「实现不透明、内容透明」**原则：
- Notist 不需要知道这个原子组件在浏览器或其他后端里怎么画；
- 但凡存放在 `props` 或 `default_slot` 里的 `Inline`、`Block` 和 `List<...>`，都会被所有树遍历与重写操作（`plain_text`、`headings`、`links`、`images`、`ids`、`rewrite_*`）递归穿透。

---

## 3. `Inline` 节点（`InlineKind`）

`Inline` 封装 `Arc<InlineNode { kind: InlineKind, attrs: Attrs, span: Span }>`，共 11 种节点：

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
| `Link` | `{ target: Arc<str>, label: Inline }` | 超链接（目标 URL/相对路径 + 行内标签） |
| `Image` | `{ target: Arc<str>, alt: Arc<str> }` | 图片（目标路径/URL + 替代文本） |
| `Custom` | `CustomNode` | 行内外部原子组件 |

---

## 4. `Block` 节点（`BlockKind`）

`Block` 封装 `Arc<BlockNode { kind: BlockKind, attrs: Attrs, span: Span }>`，共 14 种节点：

| 变体 | 字段 | 语义 |
| :--- | :--- | :--- |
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

### 5.1 `Fragment` 规范化展平

通过 `Inline::fragment` / `Block::fragment`（或 `+` 拼接）构造序列时，内核自动维护规范形态：

1. **无属性子 `Fragment` 自动展平**：`Fragment([A, Fragment([B, C])])` 归一化为 `Fragment([A, B, C])`。
2. **有属性 `Fragment` 保留边界**：若一个 `Fragment` 挂了 `@(...)` 属性，则不会向父级展平，保证属性作用域不丢失。
3. **无属性单元素 `Fragment` 自动解包**：`Fragment([A])` 直接返回 `A`；空内容保留为 `Fragment([])`。

### 5.2 显式章节折叠：`Block::sectionize()`

解析与求值默认产出扁平的 `Heading` + 兄弟块序列，这样用户函数可以自由拼接和变换块。需要按标题层次构建文档大纲或输出 `<section>` 时，显式调用 `block.sectionize()`：

- 遇到 `Heading(level)` 时，将后续所有非更高级别标题的兄弟块收入其 `body`，递归构造嵌套的 `BlockKind::Section { heading, body }`。
- 若原 `Heading` 节点带有 `attrs`（例如 `@(id: "arch")`），折叠后将其提升到外层 `Section` 的 `attrs` 上。
- 递归处理 `Callout`、`Quote`、`Div`、`SectionBox` 内部，但保持 `CustomNode` 边界清晰。

### 5.3 自底向上结构共享重写

- `Inline::rewrite(f)`：先递归重写子节点，再对当前节点调用 `f`；若所有子节点均指针相等（`ptr_eq`），避免重新分配 `Arc`。
- `Block::rewrite_inlines(f)`：遍历所有 `Paragraph`、`Heading`、`Table` 单元格及 `CustomNode`（含 `props` 与 `default_slot`）中的 `Inline` 树执行重写。
- `Block::rewrite_blocks(f)`：自底向上重写整棵 `Block` 树（同样穿透 `CustomNode.props` 与 `CustomNode.default_slot`）。

### 5.4 内置只读抽取方法

`Block`（及相应的 `Inline`）直接提供常用语义提取接口，均自动穿透 `CustomNode.props` 与 `CustomNode.default_slot`：

- `plain_text() -> String`：提取纯文本（块间以 `\n` 连接）。
- `headings() -> Vec<(u8, String)>`：按文档顺序列出全部标题层级与纯文本。
- `links() -> Vec<(Arc<str>, Span)>`：收集全部链接目标与源码位置（供断链检查、正反链索引）。
- `images() -> Vec<(Arc<str>, Arc<str>, Span)>`：收集全部图片 `(target, alt, span)`（供资产打包）。
- `ids() -> Vec<(Arc<str>, Span)>`：收集全部显式 `@(id: "...")` 锚点。
