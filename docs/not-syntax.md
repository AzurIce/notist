#import "../modules/grammar/lib.not" as grammar

# `.not` 语言语法与类型系统

`.not` 是 Notist 的模块语言：静态类型、面向表达式、纯函数构造内容树。`.not` 文件是**纯声明模块**——只包含导入、函数声明和类型方法声明，不包含顶层可执行语句。

---

## 1. 词法与注释

- **单行注释**：`// ...` 到行尾。
- **块注释**：`/* ... */`，支持**任意层级嵌套**（`/* outer /* inner */ outer */`）。
- **标识符**：ASCII 字母或 `_` 开头，后接字母、数字或 `_`（区分大小写）。
- **关键字**：`import`、`as`、`fn`、`where`、`match`、`let`、`for`、`in`、`if`、`else`、`true`、`false`。

---

## 2. 字面量

### 标量字面量

| 类型 | 写法示例 | 说明 |
| :--- | :--- | :--- |
| `Unit` | `()` | 空括号；当上下文期望 `List<T>` 时自动视为空列表，否则为 `Unit` |
| `Bool` | `true`、`false` | 布尔值 |
| `Int` | `0`、`42`、`1_000` | 64 位有符号整数（`i64`） |
| `Float` | `3.14`、`1.0e-3` | 64 位浮点数（`f64`） |
| `String` | `"hello\n"`、`r#"raw "text""#` | 支持常规转义字符串与原始字符串（任意数量 `#`，支持多行） |
| `Path` | `p"./data.json"`、`p"/assets/logo.png"`、`p"."` | 单行逻辑资源路径字面量（`p` 非保留字）；与 `String` 严格隔离无隐式互转；相对路径按所在源文件目录锚定，`/` 相对 workspace 逻辑根；纯词法归一化并禁止 `..` 逃逸；`?`/`#`/`%` 视为普通文件名字符，静态拒绝空串、`\`、控制字符、URL 协议与 Windows 盘符 |

### 列表字面量

列表使用圆括号书写（方括号 `[...]` 专用于内容字面量）：

```notist
()              // 空列表（需上下文类型推导）或 Unit
(1,)            // 单元素列表（必须带尾随逗号以区别于分组表达式）
(1, 2, 3)       // 多元素列表（尾随逗号可选）
```

### 内容字面量（`[...]`）

`[...]` 内嵌 CommonMark/GFM + Notist 扩展语法，通过**首尾空白规则（flank rule）**在词法期区分 `Inline` 与 `Block`：

- **首尾无空白** → `Inline`：
  ```notist
  []                                  // 空 Inline
  [Hello **world** with #text(name)]  // 行内内容
  ```
- **首尾均有空白（空格、制表符或换行）** → `Block`：
  ```notist
  [ ]                                 // 空 Block
  [ Single paragraph block. ]         // 单行块级内容
  [
      # Heading

      First paragraph with #strong[bold].

      #callout("tip")[
          Nested block content.
      ]
  ]
  ```

### 内容字面量与列表语法

#grammar.diagram(r#"""
syntax ListOrGroup ->
  `(` (Expr `,` (Expr (`,` Expr)* `,`?)? | Expr)? `)`;

lex ContentLiteral ->
  `[` `]`
  | `[` WS ContentBody WS `]`
  | `[` !WS ContentBody !WS `]`;
"""#)

在 `.not` 的内容字面量内部，用 `#expr` 可插值任意返回对应内容类型（`Inline` 位置需 `Inline`，`Block` 位置可插 `Block` 或自动包段为 `Block` 的 `Inline`）的表达式，包括裸局部变量 `#body`。

---

## 3. 类型系统

Notist 是严格静态类型语言，**不做隐式类型转换**（例如 `Int` 不会自动转 `Float` 或 `String`，`Inline` 不会自动转 `Block`）：

| 类型写法 | 含义 |
| :--- | :--- |
| `Unit` | 空值类型 |
| `Bool`、`Int`、`Float`、`String`、`Path` | 基础标量类型（`Path` 为归一化后的 workspace 逻辑路径，支持 `==`/`!=` 与 `.join(...)`） |
| `Inline`、`Block` | 内置不可变行内/块级内容树类型 |
| `Data`（别名 `Json`） | 统一 POD 动态数据值（可容纳 `Unit`/`Bool`/`Int`/`Float`/`String`/`Path`/`List`/`Dict`/`Struct`；`read_json` 仅产出标准 JSON 变体） |
| `List<T>` | 同质不可变列表 |
| `Never` | 发散类型（`panic` 返回），可兼容任意期望类型 |
| `fn(T1, T2) -> R` | 一等函数值类型 |
| `T` / `C` | 函数作用域内声明的编译期类型参数 |

#grammar.diagram(r#"""
syntax Type ->
  `Unit` | `Bool` | `Int` | `Float` | `String` | `Path`
  | `Inline` | `Block` | `Data` | `Json` | `Never`
  | `List` `<` Type `>`
  | `fn` `(` (Type (`,` Type)* `,`?)? `)` `->` Type
  | `(` Type `)`
  | IDENT;
"""#)

---

## 4. 模块导入

`.not` 模块顶层只允许导入、函数声明与类型方法声明。导入路径必须为相对路径字符串（以 `./` 或 `../` 开头），支持四种形态：

#grammar.diagram(r#"""
syntax Module -> Decl*;

syntax Decl -> ImportDecl | MethodDecl | FunctionDecl;

syntax ImportDecl ->
  `import` STRING
  (`as` IDENT | `:` (`*` | ImportMember (`,` ImportMember)* `,`?))?
  `;`;

syntax ImportMember -> IDENT (`as` IDENT)?;
"""#)

```notist
import "./ui.not";                      // 默认命名空间，别名取文件名 `ui`
import "./ui.not" as components;        // 显式命名空间别名
import "./ui.not": panel, note as tip;  // 按名导入成员（可选别名）
import "./ui.not": *;                   // 通配符导入该模块全部函数与类型方法
```

内置函数模块同时作为 prelude 直接可用，也可通过保留命名空间 `notist` 显式限定调用（如 `notist.math<Block>("x^2")`）。在 `.md` 文档中导入语法前加 `#`（分号可选）：`#import "./ui.not" as ui`。

---

## 5. 函数声明与默认内容槽

#grammar.diagram(r#"""
syntax FunctionDecl ->
  `fn` IDENT TypeParams?
  (ParamList DefaultSlot? | DefaultSlot)
  `->` Type WhereClause?
  (BlockExpr | `;`);

syntax ParamList -> `(` (Param (`,` Param)* `,`?)? `)`;

syntax Param -> IDENT `:` Type (`=` Expr)?;

syntax DefaultSlot -> `[` IDENT `:` Type (`=` Expr)? `]`;
"""#)

### 普通函数与尾部默认值

参数列表支持**尾部默认值**；默认值表达式在被调函数栈帧中求值，可引用前面已声明的参数：

```notist
fn greet(name: String, prefix: String = "Hello", full: String = prefix + ", " + name) -> Inline {
    text(full)
}
```

### 默认内容槽（`[slot: Type]`）

函数可在参数列表 `(...)` 之后声明**至多一个默认内容槽**，专门对应尾随 `[...]` 调用语法和 HTML 的默认 `<slot>`：

```notist
// 1. 普通参数 + 默认槽
fn panel(title: String, open: Bool = false)[body: Block] -> Block;

// 2. 默认槽支持默认值（调用时可省略 `[...]`）
fn box(title: String)[body: Block = blocks(())] -> Block;

// 3. 无普通参数时，`()` 可省略，以下两种写法等价
fn quote_box[body: Block] -> Block { quote[ #body ] }
fn quote_box2()[body: Block] -> Block { quote[ #body ] }

// 4. 额外的具名内容槽照常写在 `(...)` 参数列表里
fn card(header: Inline, footer: Block = blocks(()))[body: Block] -> Block;

// 5. 不声明 `[...]` 则没有默认槽（适用于对称多槽或 0 槽叶子组件）
fn split(left: Block, right: Block) -> Block;
fn diagram(source: String) -> Block;
```

默认槽的静态规则：
- 类型必须是 `Inline`、`Block` 或泛型类型参数（特化后校验为 `Inline` 或 `Block`）。
- 槽名不能与同一函数的普通参数重名。
- 默认槽的默认值表达式可引用全部普通参数。

### 外部原子组件声明（无函数体）

将函数体 `{ ... }` 替换为分号 `;`，即声明一个**原子内容组件**：

```notist
fn badge(label: String, count: Int = 0) -> Inline;
fn panel(title: String, open: Bool = false)[body: Block = blocks(())] -> Block;
```

- 返回类型必须为 `Inline`、`Block`（或特化后落入二者的类型参数）。
- 参数不得包含函数类型 `fn(...) -> ...`。
- 求值时不展开函数体，而是直接构造 Content IR 中的 `CustomNode`（保留 `module`、`name`、`props` 与 `default_slot`），交由下游后端（如 `notist-html`）呈现。

---

## 6. 泛型、`where` 约束与编译期 `match`

函数支持编译期类型参数（可带默认类型）与布尔 `where` 约束，并在函数体内通过 `match C` 按具体类型分支：

#grammar.diagram(r#"""
syntax TypeParams -> `<` (TypeParam (`,` TypeParam)* `,`?)? `>`;

syntax TypeParam -> IDENT `:` `Type` (`=` Type)?;

syntax WhereClause -> `where` WhereOr;

syntax WhereOr -> WhereAnd (`||` WhereAnd)*;

syntax WhereAnd -> WhereAtom (`&&` WhereAtom)*;

syntax WhereAtom ->
  `!` WhereAtom
  | `true`
  | `false`
  | `(` WhereOr `)`
  | Type (`==` | `!=`) Type;

syntax TypeMatchExpr ->
  `match` IDENT `{` (TypeMatchArm (`,` TypeMatchArm)* `,`?)? `}`;

syntax TypeMatchArm -> (`_` | Type) `=>` Expr;
"""#)

```notist
fn decorate<C: Type = Inline>[content: C] -> C
where C == Inline || C == Block
{
    match C {
        Inline => strong[⚡ #content],
        Block  => callout("note")[ #content ],
        _      => compile_error("decorate requires Inline or Block"),
    }
}
```

- `where` 支持 `==`、`!=`、`!`、`&&`、`||` 以及 `true`/`false`。
- `match C` 必须包含 `_` 兜底分支；不可达分支可用 `compile_error("...")` 产生编译期错误。
- 调用泛型函数时类型参数通常自动推导，也可用 `fn_name<Block>(...)` 显式实例化；将泛型函数作为一等值引用时必须显式提供类型参数（如 `let f = decorate<Inline>;`）。

---

## 7. 类型方法声明

可以为任意内置类型定义显式关联方法，首参绑定接收者：

#grammar.diagram(r#"""
syntax MethodDecl ->
  `fn` Type `.` IDENT `(` IDENT (`,` Param (`,` Param)* `,`?)? `)`
  `->` Type BlockExpr;
"""#)

```notist
fn Block.banner(self, kind: String = "tip") -> Block {
    callout(kind)[ #self ]
}
```

调用时使用点语法 `doc.banner()` 或 `doc.banner("warn")`；方法不支持声明默认内容槽。

---

## 8. 表达式、控制流与调用规则

`.not` 中几乎所有结构都是表达式：

#grammar.diagram(r#"""
syntax BlockExpr -> `{` (LetStmt | Expr `;`)* Expr? `}`;

syntax LetStmt -> `let` IDENT `=` Expr `;`;

syntax IfExpr -> `if` Expr BlockExpr `else` (IfExpr | BlockExpr);

syntax ForExpr -> `for` IDENT `in` Expr BlockExpr;

syntax PostfixExpr -> Primary PostfixOp*;

syntax PostfixOp ->
  `.` IDENT (`(` ArgList? `)` ContentLiteral? | ContentLiteral)?
  | `<` (Type (`,` Type)* `,`?)? `>`
  | `(` ArgList? `)` ContentLiteral?
  | ContentLiteral;

syntax ArgList -> Expr (`,` Expr)* `,`?;
"""#)

- **块与 `let` 绑定**：`{ let x = 1; let y = x + 2; y }`（末尾分号省略时为块的值，否则返回 `Unit`）。
- **条件分支**：`if cond { ... } else if cond2 { ... } else { ... }`（`else` 不可省略，各分支类型必须一致）。
- **列表映射 `for`**：`for item in list { expr }` 返回 `List<T>`（其中 `T` 是循环体表达式的类型）。
- **运算符优先级（由低到高）**：
  1. `||`
  2. `&&`
  3. `==`、`!=`
  4. `<`、`<=`、`>`、`>=`
  5. `+`、`-`（`+` 同时用于 `String`、`Inline`、`Block` 拼接）
  6. `*`、`/`、`%`
  7. 一元 `!`、`-`
  8. 后缀：成员访问 `.field`、类型实例化 `<T>`、调用 `(...)` / `[...]`、方法调用 `.method(...)`

### 调用与默认槽绑定规则

给定声明 `fn panel(title: String, open: Bool = false)[body: Block = blocks(())] -> Block;`：

```notist
panel("仅标题")                      // 省略可选普通参数 + 省略可选默认槽
panel("标题")[ 正文 ]                // 省略可选普通参数 `open`，同时绑定默认槽 `body`
panel("标题", true)[ 正文 ]          // 全部显式传入
panel("标题", true, existing_block)  // 全量普通参数后可追加 1 个位置参数传给默认槽
```

- 仅当函数声明了 `[...]` 默认槽时，才允许使用尾随 `[...]` 调用（否则静态报错）。
- 单次调用至多带一个尾随 `[...]`，禁止链式 `foo[a][b]`。
- 若默认槽未写默认值，调用时省略 `[...]` 且未通过全量位置参数提供，将静态报错。
- 函数作为一等值使用时（如 `let f: fn(Inline) -> Block = para;`），其函数类型将默认槽排在普通参数末尾。

---

## 9. 内置 `notist` 函数与方法速查

### 内置函数

| 分类 | 签名 |
| :--- | :--- |
| **行内构造** | `fn text(text: String) -> Inline` |
| | `fn strong[body: Inline] -> Inline`、`fn emph[body: Inline] -> Inline` |
| | `fn strike[body: Inline] -> Inline`、`fn underline[body: Inline] -> Inline` |
| | `fn raw(text: String) -> Inline`、`fn inlines(items: List<Inline>) -> Inline` |
| | `fn link(target: String)[label: Inline] -> Inline` |
| | `fn image(target: String, alt: String) -> Inline` |
| **数学** | `fn math<C: Type = Inline>(text: String) -> C where C == Inline \|\| C == Block` |
| | `fn display_math(text: String) -> Block` |
| **块级构造** | `fn para[body: Inline] -> Block`、`fn heading(level: Int)[title: Inline] -> Block` |
| | `fn callout(kind: String)[body: Block] -> Block`、`fn quote[body: Block] -> Block` |
| | `fn code_block(lang: String, text: String) -> Block`、`fn divider() -> Block` |
| | `fn list(ordered: Bool, start: Int, items: List<Block>) -> Block` |
| | `fn table(headers: List<Inline>, rows: List<List<Inline>>) -> Block` |
| | `fn div[body: Block] -> Block`、`fn section[body: Block] -> Block` |
| | `fn blocks(items: List<Block>) -> Block` |
| **宿主与控制** | `fn read_json(path: Path) -> Data`、`fn read_text(path: Path) -> String` |
| | `fn data<T: Type>(value: T) -> Data`、`fn panic(message: String) -> Never` |

### 内置方法

| 接收者类型 | 方法 |
| :--- | :--- |
| `Int` / `Float` / `Bool` | `.to_string() -> String` |
| `String` | `.starts_with(s) -> Bool`、`.ends_with(s) -> Bool`、`.contains(s) -> Bool`、`.replace(from, to) -> String`、`.trim() -> String` |
| `Path` | `.join(relative: String) -> Path`（以接收者为目录追加非空相对路径并词法归一化；拒绝 `/` 开头、空串、`\`、控制字符、URL、盘符及 `..` 逃逸） |
| `List<T>` | `.len() -> Int` |
| `Data` / `Json` | `.get(key) -> Data`、`.at(idx) -> Data`、`.as_string(def)`、`.as_int(def)`、`.as_bool(def)`、`.as_list() -> List<Data>`、`.len() -> Int`、`.is_null() -> Bool` |
| `Inline` | `.plain_text() -> String`、`.with_attr(k, v) -> Inline`、`.attr_or(k, def) -> String`、`.has_attr(k) -> Bool`、`.rewrite(fn(Inline) -> Inline) -> Inline` |
| `Block` | `.plain_text() -> String`、`.sectionize() -> Block`、`.heading_count() -> Int`、`.headings_summary() -> String`、`.with_attr(k, v) -> Block`、`.attr_or(k, def) -> String`、`.has_attr(k) -> Bool`、`.rewrite_inlines(fn(Inline) -> Inline) -> Block`、`.rewrite_blocks(fn(Block) -> Block) -> Block` |
