# `.not` 模块入门

`.not` 是 Notist 的静态类型纯声明模块语言。模块顶层只允许导入（`import`）、模块常量（`let`）、纯数据结构体（`struct`）、函数（`fn`）与类型方法，没有顶层副作用语句。

## 1. 三类核心类型

Notist 不做任何隐式类型转换，类型清晰分为三个域：

- **Code（基础值与集合）**：`Unit`、`Bool`、`Int`、`Float`、`String`、`Path`、`List<T>`、`fn(...) -> ...`。
- **Content（内容树）**：`Inline`（行内内容）与 `Block`（块级内容），使用 `[...]` 内容字面量构造。
- **Data（纯数据模型）**：用户声明的名义 POD `struct`，以及动态数据 `Data`（保留别名 `Json`）。

注意括号分工：`(...)` 用于列表（空列表 `()`、单元素 `(1,)`）和普通参数；`[...]` 专用于内容字面量和默认内容槽；`{...}` 用于代码块，带类型前缀时（如 `Card { ... }`、`Data { ... }`）用于具名构造。

## 2. 组合内容函数与默认内容槽

在普通参数列表 `(...)` 后声明 `[slot: Block]` 或 `[slot: Inline]`，调用方就可以用尾随方括号传递主体内容：

```notist
fn tip(title: String = "提示")[body: Block] -> Block {
    callout("tip")[
        **#text(title)**

        #body
    ]
}

fn badge_list(items: List<String>) -> Block {
    list(false, 1, for item in items {
        para[条目：#text(item)]
    })
}
```

- 在 `[...]` 内容字面量内，用 `#body`、`#text(title)` 或 `#(expr)` 插入内容表达式；
- `for x in items { ... }` 是列表映射表达式，直接返回 `List<T>`；
- `if cond { a } else { b }` 必须带 `else` 且分支类型一致。

## 3. POD `struct` 与模块常量

`struct` 只允许包含 POD 字段（不能包含 `Inline`、`Block` 或函数），既可用于普通数据建模，也可直接作为 Markdown 中的 `@` / `@!` 类型化注解：

```notist
struct Highlight;
struct Tag(String);
struct CardMeta {
    title: String,
    pinned: Bool = false,
}

let DefaultMeta: CardMeta = CardMeta { title: "未命名" };
```

模块级 `let` 常量自动导出，适合预置可复用的配置值（例如 `slides` 包导出的 `Cover`、`Center` 等布局常量）。

## 4. 外部原子组件声明

把函数体 `{ ... }` 替换为分号 `;`，即声明一个**原子内容组件**：

```notist
fn diagram(source: String, caption: Inline = []) -> Block;
```

求值时它不会展开，而是生成一个 `CustomNode` 进入 Content IR，由 `notist-html` 映射为 Web Component 标签与 Light DOM `<slot>`（无 JS 实现时自动走语义回退标签）。详见[包、组件与声明替换](packages.md)和[`notist-html` 渲染与 Slot ABI](../reference/html-mapping.md)。

## 5. 类型化路径 `Path` 与构建期数据读取

资源路径使用 `p"..."` 字面量，与普通 `String` 严格隔离，按定义所在文件/包静态锚定，防止越界逃逸：

```notist
fn release_note() -> Block {
    let info = read_json(p"./meta.json");
    let name = info.get("name").as_string("unknown");
    let raw = read_text(p"./summary.txt");
    para[#strong[#text(name)] — #text(raw.trim())]
}
```

`read_json` 和 `read_text` 仅接收 `Path`，并自动纳入 LSP 与 SSG 的依赖跟踪；读取的原始数据文件不会自动泄露到发布输出目录。

## 延伸阅读

- 完整语法、泛型 `where`、`match T`、类型方法与内置函数速查：[`.not` 语法与类型系统参考](../reference/not-syntax.md)
- 内部树模型与 `CustomNode` 规范：[内部 Content IR](../reference/content-ir.md)
