#import "grammar" as grammar

# `.not` 语言语法与类型系统

`.not` 是 Notist 的模块语言：静态类型、面向表达式、纯函数构造内容树。`.not` 文件是**纯声明模块**——只包含导入、模块级常量、POD `struct` 声明、函数声明和类型方法声明，不包含顶层可执行语句。

---

## 1. 词法、注释与括号语义

- **单行注释**：`// ...` 到行尾。
- **块注释**：`/* ... */`，支持**任意层级嵌套**（`/* outer /* inner */ outer */`）。
- **Markdown 注释（`.md` 文档与 `[...]` 内容字面量）**：除兼容标准 HTML 注释 `<!-- ... -->` 外，支持 Obsidian 风格 `%% ... %%` 注释（行内与独立单行/多行块级）；注释内容不进入 Content IR，内部的 `#call(...)`、`@Struct`、`[[wikilink]]` 等不参与解析求值与类型检查。`%%` 在围栏代码块（`` ``` `` / `~~~`）、缩进代码块、行内代码（`` `%%` ``）及数学公式（`$...$` / `$$...$$`）内部不触发；不支持嵌套（遇到下一个未转义的 `%%` 即闭合），可使用 `\%%` 输出字面量 `%%`；未闭合的行内 `%%` 按普通文本保留，未闭合的块级 `%%` 延续至文件或容器末尾（与 `<!--`、`$$` 一致）。
- **标识符**：ASCII 字母或 `_` 开头，后接字母、数字或 `_`（区分大小写）。
- **关键字**：`import`、`as`、`struct`、`fn`、`where`、`match`、`let`、`for`、`in`、`if`、`else`、`true`、`false`。

### 四类括号的单一职责

Notist 对三种括号做了严格正交分工，避免语法歧义：

| 括号形态 | 唯一语义 | 示例 |
| :--- | :--- | :--- |
| `(...)` | 序列（列表字面量）、分组表达式、位置参数列表 | `()`、`(1,)`、`(1, 2)`、`fn f(x: Int)`、`Tag("rust")` |
| `[...]` | 内容字面量与函数默认内容槽 | `[hello **world**]`、`[ 块级内容 ]`、`fn panel(t: String)[body: Block]` |
| 裸 `{...}` | 代码块表达式与语句体 | `{ let x = 1; x + 2 }`、`if cond { a } else { b }` |
| 带前缀 `{...}` | 具名键值对构造（具名结构体、`Data` 字典、注解语法糖） | `Agent { human: true }`、`Data { id: "a" }`、`@{ id: "a" }`、`@!{ title: "Spec" }` |

---

## 2. 字面量

### 标量字面量

| 类型 | 写法示例 | 说明 |
| :--- | :--- | :--- |
| `Unit` | `()` | 空括号；当上下文期望 `List<T>` 时自动视为空列表，否则为 `Unit` |
| `Bool` | `true`、`false` | 布尔值 |
| `Int` | `0`、`42`、`1_000` | 64 位有符号整数（`i64`） |
| `Float` | `3.14`、`0.001` | 64 位浮点数（`f64`；当前词法支持十进制整数与小数部分，不支持科学记数法如 `1.0e-3`） |
| `String` | `"hello\n"`、`"""..."""`、`r#"raw "text""#` | 支持常规转义字符串、三引号多行字符串与原始字符串（任意数量 `#`，支持单行/多行） |
| `Path` | `p"./data.json"`、`p"/assets/logo.png"`、`p"."` | 单行逻辑资源路径字面量（`p` 非保留字）；与 `String` 严格隔离无隐式互转；按定义点静态锚定（消费方 Workspace 文件锚定至该项目的规范逻辑根——最近祖先 `[package]` 清单目录，独立文件则为其所在目录；外部/内置包模块锚定至所属包的 `Package(PackageId)` 逻辑根，包内 `p"/..."` 指向该包自身根）；纯词法归一化后再次校验规范形态，禁止 `..` 逃逸所属逻辑根；`?`/`#`/`%` 视为普通文件名字符，静态拒绝空串、`\`、控制字符、URL 协议与 Windows 盘符 |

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

在 `.not` 的内容字面量内部，用 `#expr` 可插值任意返回对应内容类型（`Inline` 位置需 `Inline`，`Block` 位置可插 `Block` 或自动包段为 `Block` 的 `Inline`）的表达式，包括裸局部变量 `#body` 和表达式插值 `#(expr)`。

---

## 3. 三域类型系统（Code / Content / Data）

Notist 是严格静态类型语言，**不做隐式类型转换**（例如 `Int` 不会自动转 `Float` 或 `String`，`Inline` 不会自动转 `Block`，具体类型也不会自动向上转型为 `Data`）。所有类型清晰划分为**三个领域**：

| 领域 | 类型写法 | 含义与边界 |
| :--- | :--- | :--- |
| **Code（计算与控制）** | `Unit`、`Bool`、`Int`、`Float`、`String`、`Path` | 基础值类型（同时属于 POD 集合；`Path` 为锚定到 `Workspace` 或 `Package(PackageId)` 逻辑根的归一化路径，支持 `==`/`!=` 与 `.join(...)`） |
| | `List<T>` | 同质不可变列表（当 `T` 为 POD 时，`List<T>` 亦为 POD） |
| | `fn(T1, T2) -> R` | 一等函数值类型（不可序列化，非 POD） |
| | `Never` | 发散类型（`panic` 返回），可兼容任意期望类型 |
| | `T` / `C` | 函数作用域内声明的编译期类型参数 |
| **Content（内容树）** | `Inline`、`Block` | 不可变行内/块级内容树（可携带 `@` 注解，非 POD） |
| **Data（纯数据模型）** | `struct`（如 `Agent`、`meta.Tag`） | 用户声明的名义 POD 结构体（按 `module::Name` 区分身份） |
| | `Data`（兼容别名 `Json`） | 统一动态 POD 数据值（由 `Data { ... }`、`data(x)`、`read_json` 构造；可容纳 `Path` 与 `Struct`） |

> **POD（Plain Old Data）集合**：`Unit`、`Bool`、`Int`、`Float`、`String`、`Path`、`Data`、任意 POD `struct`，以及元素类型为 POD 的 `List<T>`。`Inline`、`Block`、`fn(...) -> ...`、`Never` 均不属于 POD。

#grammar.diagram(r#"""
syntax Type ->
  `Unit` | `Bool` | `Int` | `Float` | `String` | `Path`
  | `Inline` | `Block` | `Data` | `Json` | `Never`
  | `List` `<` Type `>`
  | `fn` `(` (Type (`,` Type)* `,`?)? `)` `->` Type
  | `(` Type `)`
  | IDENT (`.` IDENT)*;
"""#)

---

## 4. POD `struct` 声明与构造

`struct` 用于声明**名义类型（nominal）、不可变值语义、严格纯数据（POD）**的结构化类型，既可在 `.not` 代码中作为普通数据结构与组件参数使用，也是下一代类型化 `@` / `@!` 属性注解的核心载体。

#grammar.diagram(r#"""
syntax StructDecl ->
  `struct` IDENT
  ( `;`
  | `(` (TupleField (`,` TupleField)* `,`?)? `)` `;`
  | `{` (NamedField (`,` NamedField)* `,`?)? `}` );

syntax TupleField -> Type (`=` Expr)?;

syntax NamedField -> IDENT `:` Type (`=` Expr)?;
"""#)

### 三种声明与构造形态

| 形态 | 声明示例 | 构造示例 | 字段访问 |
| :--- | :--- | :--- | :--- |
| **Unit 结构体** | `struct Wide;` | `Wide` | 无字段 |
| **Tuple 结构体** | `struct Tag(String);`<br>`struct Measure(String = "wide");` | `Tag("rust")`<br>`Measure()`、`Measure("full")` | `.0`、`.1`、链式 `.0.1` |
| **Named 结构体** | `struct Agent {`<br>`    human: Bool = false,`<br>`    prompt: String = "",`<br>`}` | `Agent { human: true }`<br>`Agent {}` | `.human`、`.prompt` |

```notist
struct Wide;
struct Tag(String);
struct Measure(String = "wide");
struct Pair(Int, Tag);
struct Nested(Pair, Measure = Measure("narrow"));

struct Agent {
    human: Bool = false,
    prompt: String = "",
    tags: List<String> = (),
    extra: Data = Data {},
}

fn demo() -> Bool {
    let w = Wide;
    let t = Tag("rust");
    let m = Measure();                        // 使用尾部默认值 "wide"
    let n = Nested(Pair(42, Tag("inner")));   // 链式元组下标：n.0.0 == 42, n.0.1.0 == "inner"
    let a0 = Agent {};                        // 全部字段均带默认值时可用空 `{}`
    let a1 = Agent { human: true };           // 字段顺序任意，未写字段取默认值
    w == Wide && t.0 == "rust" && m.0 == "wide" && n.0.1.0 == "inner" && !a0.human && a1.human
}
```

### 静态规则与约束

1. **声明与构造形态严格对齐**：禁止省略 `{}` / `()` 或混用形态：
   - Unit 结构体只能写 `Wide`（`Wide()`、`Wide {}` 静态报错）；
   - Tuple 结构体必须写 `Tag(...)` / `Measure()`（裸写 `Tag` 或 `Tag {}` 静态报错）；
   - Named 结构体必须写 `Agent { ... }` / `Agent {}`（裸写 `Agent` 或 `Agent()` 静态报错）。
2. **默认值规则**：
   - Tuple 结构体仅允许**尾部默认值**（无默认值的字段不能跟在有默认值的字段之后）；
   - Named 结构体任意字段均可带默认值，构造时按字段名匹配（顺序无关），缺省必填字段、出现未知字段或重复字段均静态报错。
   - **默认表达式依赖与展开**：静态拒绝默认表达式直接或间接形成无限展开环（如 `struct A { b: B = B {} }` 与 `struct B { a: A = A {} }`，或经 `List` 容器在默认表达式中自构造形成死循环）。结构体声明中允许以 `read_text(p"...")` / `read_json(p"...")` 作为字段默认值；当字段被省略并展开该默认值时，其读取作为确定性的编译期输入执行，并由宿主依赖跟踪系统记录（包括在 `.md` 文档中使用 `@!Tag {}` 触发的包内/工作区文件读取）。
3. **严格 POD 字段限制与递归边界**：
   - 结构体字段只允许 POD 类型（标量含 `Path`、`Data`、其它 POD `struct`、`List<POD>`）。
   - 静态禁止包含 `fn(...) -> ...`、`Inline`、`Block` 或 `List<Block>` 等非 POD 字段（包含泛型函数特化后的 POD 约束检查）。
   - **递归区分**：静态禁止**按值直接/间接循环递归**（如 `A { b: B }` 与 `B { a: A }`，因按值无法有限构造）；**允许经容器间接递归**（如 `struct Tree { name: String, children: List<Tree> = () }`，以有限列表终止）；默认表达式展开环单独静态拒绝。
   - 保留内置类型名（`Unit`、`Bool`、`Int`、`Float`、`String`、`Path`、`Inline`、`Block`、`Data`、`Json`、`List`、`Never`）不可用作 `struct` 名。
4. **`if` / `for` 的 `NO_STRUCT_LITERAL` 消歧**：
   - 在 `if <cond> { ... }` 的条件表达式和 `for x in <iter> { ... }` 的可迭代表达式顶层，**禁用结构体字面量解析**，避免 `if flag { ... }` 或 `for x in items { ... }` 与代码块 `{` 发生语法歧义。
   - 若确实需要在条件或迭代位置内联构造具名结构体，用圆括号包裹即可（如 `if (Flag {}).on { ... }`）。
5. **结构化相等（`==` / `!=`）与名义区分**：
   - 同一名义结构体类型的值自动支持按值深度递归比较 `==` 与 `!=`（Named 结构体比较与字段书写顺序无关）。
   - 两个不同名义结构体（即使字段完全相同，如 `struct A { x: Int }` 与 `struct B { x: Int }`）执行 `A { x: 1 } == B { x: 1 }` 会触发静态类型不匹配错误。
6. **显式类型方法**：
   - 可使用 `fn Type.method(self, ...) -> R` 为任意本地或导入的结构体定义关联方法（详见第 8 节）：
     ```notist
     fn Agent.is_locked(self) -> Bool { self.human }
     ```
7. **跨模块导入导出**：
   - `struct` 与函数一样天然导出，支持按名导入（`import "./meta.not": Agent, Wide;`）、命名空间导入（`import "./meta.not" as meta;`，使用 `meta.Wide`、`meta.Tag("ok")`、`meta.Agent { ... }` 与类型写法 `meta.Agent`）和通配符导入（`import "./meta.not": *;`）。通过不同方式导入的同一结构体拥有完全相同的名义 `TypeId`（如 `Wide == meta.Wide` 为 `true`）。

---

## 5. 统一 `Data` 类型与 `Json` 兼容别名

`Data` 是 Notist 中唯一的动态 POD 数据类型，统一承载外部 JSON 数据、匿名字典字面量以及保留名义类型身份的结构体值。原有 `Json` 类型名称作为 `Data` 的**表面兼容别名**保留（`Json` 与 `Data` 在类型系统中完全等价）。

### 构造方式

1. **匿名键值对字典 `Data { ... }` / `Data {}`**：
   ```notist
   let meta = Data {
       title: "Spec",
       count: 3,
       tags: ("v1", "v2"),
       nested: Data { ok: true },
       empty: Data {},
       none: (),                // 上下文无 List 期望时 `()` 为 Unit，在 Data 中表示 null
       data-level: "1",         // 允许连字符键名（如 aria-* / data-*）
       "custom:key": "value",   // 也允许字符串字面量作为键名
   };
   ```
   - 字典的每个值位置可写任意 POD 表达式（标量、`List<POD>`、`Data`、POD `struct`），非 POD 值（`Inline`、`Block`、`fn`）在直接构造及泛型特化阶段均静态报错。
   - 同一字面量中重复的键名静态报错。
   - **映射（Map）语义与相等性**：`Data::Dict` 采用**映射语义**——通过所有入口（语言字面量、`read_json`、`serde`、Rust 构造器）对重复键统一采取“后写覆盖先写”去重；`==` / `!=` 按键比较，**与键插入顺序无关**（`Data { a: 1, b: 2 } == Data { b: 2, a: 1 }` 为 `true`），同时打印/JSON 投影保留确定性的插入顺序。标量相等性区分数值类型（`data(1) == data(1.0)` 为 `false`）。
2. **显式打包函数 `data(x)`（无隐式向上转型）**：
   - 签名：`fn data<T: Type>(value: T) -> Data`
   - Notist **不做隐式向上转型**——将 `Int`、`String` 或 `Wide` 直接传给期望 `Data` 的参数会静态报错，必须显式调用 `data(x)`：
     ```notist
     let d1: Data = data(42);
     let d2: Data = data(Agent { human: true, prompt: "keep" }); // 保留名义 TypeId，不拍平
     ```
   - 若 `x` 的具体类型（包含泛型特化实参）不是 POD（如 `Inline`、`Block`、`fn`），`data(x)` 静态报错。
3. **宿主读取 `read_json(path: Path) -> Data`**：
   - 接收经词法归一化的 `Path`（不接受裸 `String`），将外部 JSON 解析为 `Data`（`null` → `Unit`、数组 → `List`、对象 → `Dict`，重复键后写覆盖；字符串保持为 `Data::String`，永不凭空产出 `Data::Path` 或名义 `Struct`）。

### 查询方法

`Data`（及 `Json` 别名）支持链式安全查询（越界、负下标、32 位平台上超出 `usize` 范围的大整数下标或缺失键时均返回 `Data::Unit` 即 null，不会 panic 或截断回绕）：

- `.get(key: String) -> Data`：读取 `Dict` 或 Named `Struct` 的指定键/字段；
- `.at(idx: Int) -> Data`：读取 `List` 或 Tuple `Struct` 的下标元素（内部使用 `usize::try_from` 安全转换，负数或越界返回 `Unit`）；
- `.as_string(def: String) -> String`、`.as_int(def: Int) -> Int`、`.as_bool(def: Bool) -> Bool`；
- `.as_list() -> List<Data>`；
- `.len() -> Int`（支持 `List`、Tuple `Struct`、`Dict`、Named `Struct` 与 `String`）；
- `.is_null() -> Bool`（检查是否为 `Unit` / `null`）。

---

## 6. 属性注解（`@` 与 `@!`）

Notist 使用统一的 `@`（元素级）和 `@!`（文档级）语法为 `Block`、`Inline` 与整篇文档挂载**结构化元数据**。词法上外层注解支持下表五种表面形态，其求值结果必须静态检查为 **POD `struct`** 或 **`Data`**。

### 五种书写形态

| 形态 | 元素级（`@`） | 文档级（`@!`） | 语义 |
| :--- | :--- | :--- | :--- |
| **Unit 结构体** | `@Wide`、`@meta.Wide` | `@!meta.Wide` | 挂载名义 Unit 结构体注解 |
| **Tuple 结构体** | `@Tag("rust")`、`@meta.Measure()` | `@!Tag("v1")` | 挂载名义 Tuple 结构体注解 |
| **Named 结构体** | `@Agent { human: true }` | `@!meta.Agent { human: true, prompt: "owner" }` | 挂载名义 Named 结构体注解 |
| **显式 `Data` 字典** | `@Data { id: "sec-1" }` | `@!Data { title: "Spec" }` | 挂载匿名 `Data::Dict` 注解 |
| **匿名字典语法糖** | `@{ id: "sec-1", data-level: "1" }` | `@!{ title: "Spec" }` | 等价于 `@Data { ... }` / `@!Data { ... }` |

### 叠加、重复与作用域

```markdown
@!{ title: "架构规范" }
@!meta.Wide
@!meta.Agent {
    human: true,
    prompt: "owner",
}
#import "./meta.not" as meta
#import "./meta.not": Wide, Tag

@Wide
@Tag("rust")
@meta.Tag("core")
@{ id: "intro", class: "hero" }
# 简介

正文中的 @Wide@Tag("a")@{ class: "hi" }**重点内容**，以及普通文本 foo@bar.com 与 @Alice（均保持纯文本）。
```

- **多注解叠加与重复保留**：同一节点可连续挂载多个 `@` / `@!` 注解（支持换行多行书写，也支持同一行连续书写如 `@A@B`）；**允许同一结构体类型重复挂载**（如连续两个 `@Tag(...)`），求值后按挂载顺序完整保留在 `Attrs` 列表中。块级节点前连续书写 `@A@B #para[Hello]` 时，扫描器会完整消耗整组块级注解前缀并挂载到目标块节点上。
- **文档级 `@!` 隔离与诊断**：文档顶层的 `@!` 注解挂载在不可解包的 `BlockKind::Document` 根节点上，与正文首个块上的 `@` 注解严格隔离（即使整篇文档只有一个段落）。明确的 `@!` 注解起始若出现未闭合定界符（如 `@!{ title: "oops"`）或同行尾随正文（如 `@!{ title: "oops" } # Title`），会产生带源码定位的解析诊断，不再静默降级为普通正文。
- **`.md` 声明式约束 vs `.not` 表达式模式**：
  - 在 `.md` 文档中，注解书写表面保持纯声明式：外层仅支持五种构造形态（Unit / Tuple / Named `struct`、`Data { ... }` 与 `{ ... }` 语法糖），字段值只允许字面量（含 `p"..."` 路径字面量，如 `@!{ cover: p"./banner.png" }`）、列表、纯 POD `struct` / `Data` 构造器及其字段读取、类型匹配的声明式常量（如 `layouts.Cover`），**禁止**直接调用任意计算函数或书写控制流（如 `@make_tag()`、`@{ ok: if true { 1 } else { 2 } }` 会静态报错）；若省略的字段在 `struct` 声明中带有 `read_text`/`read_json` 默认值，该默认值仍作为受依赖跟踪的确定性编译期输入求值；
  - 在 `.not` 的内容字面量 `[...]` 内，外层同样识别字典语法糖或标识符路径（配合相邻 `(...)` / `{...}`），其字段表达式允许任意求值结果为 `Data` 或 POD `struct` 的合法 `.not` 表达式。
- **Unicode 词法边界与散文转义**：
  - 块级与行内注解共用按 Unicode 字符判定的词边界：邮箱（`foo@bar.com`）、常规 `@mention`（`contact @Alice`、`contact @Bob (lead)`）以及紧接非 ASCII 字符（含中文，如 `中文@Bob(lead)`）的正文均不会误判为行内注解；
  - 行内裸 Unit 注解（`@Wide`、`@meta.Wide`）仅在紧邻行内格式定界符（`*`、`~`、`` ` ``、`[`、`$`、`#`）或紧接下一个 `@...` 注解时触发；带 `{...}` 或 `(...)` 的行内注解在非字母/数字/下划线（Unicode `is_alphanumeric() || '_'`, 含 CJK 字符）之后触发；
  - 独立成行且形如合法注解的文本（如单独一行 `@Alice`）在块级上下文会被视为块级注解；若需要在正文中按字面输出 `@` 或 `@!`，使用反斜杠转义（`\@Alice`、`\@!{ ... }`）。

### 注解查询方法（类型化 vs 匿名字典）

`Inline` 与 `Block` 均同时提供**强类型结构体查询**与**匿名字典查询**两套方法，二者边界严格隔离（匿名字典方法**不会**匹配结构体字段名）：

| 分类 | 方法签名（`Inline` / `Block`） | 语义 |
| :--- | :--- | :--- |
| **类型化查询** | `.attrs<T>() -> List<T>` | 按挂载顺序返回所有类型为 `T` 的结构体注解列表 |
| | `.attr_or<T>(default: T) -> T` | 返回最后一个类型为 `T` 的结构体注解；不存在时返回 `default` |
| | `.has_attr<T>() -> Bool` | 是否存在类型为 `T` 的结构体注解 |
| **匿名字典查询** | `.with_attr(k: String, v: String) -> Self` | 写入匿名 `Data::Dict` 键值并返回新节点 |
| | `.attr_or(k: String, def: String) -> String` | 读取匿名 `Data::Dict` 中键 `k`（后者覆盖前者），缺失返回 `def` |
| | `.has_attr(k: String) -> Bool` | 匿名 `Data::Dict` 中是否存在键 `k` |

其中类型化查询的类型参数 `T` 必须是 POD `struct` 类型（或特化后为 POD `struct` 的泛型类型参数）：

```notist
fn inspect(b: Block) -> Bool {
    let tags = b.attrs<Tag>();                  // List<Tag>
    let last = b.attr_or<Tag>(Tag("none"));     // Tag
    let agent = b.attr_or<Agent>(Agent {});     // Agent
    b.has_attr<Wide>()
        && tags.len() == 2
        && last == Tag("core")
        && agent.human
        && b.attr_or("id", "") == "intro"
        && !b.has_attr("human")                 // 结构体字段不会泄漏到匿名字典查询
}
```

---

## 7. 模块导入

模块级 `let` 声明不可变常量，与函数、结构体一样自动导出。可以省略类型，也可以标注类型来检查初始化式或确定空列表的元素类型。

```not
let Cover = Layout { css: read_text(p"./cover.css") };
let Empty: List<String> = ();
struct Layout { css: String }
```

同一模块内允许向前引用，顶层绑定不能重名，函数参数和局部变量可以遮蔽常量。循环依赖会报错。常量在首次使用时求值，同一次执行中经别名或命名空间引用也只计算一次。相对路径以定义模块为准，下一次执行会重新读取资源。

Markdown 可用 `#import "notist-slides": Scene, Cover`（由独立包 `notist-slides` 提供）后写 `@Scene { layout: Cover }`。注解中的常量可以由字面量、列表、POD 构造和字段读取组成，也能在初始化式中使用内置 `read_text` 和 `read_json`。通过常量间接调用自定义函数或在注解里直接调用资源函数均会报错。

`.not` 模块顶层只允许导入、模块级常量、结构体声明、函数声明与类型方法声明。导入目标支持**相对路径**、**裸包名**、**包内子模块路径**与**可注入内置包路径**，每种目标均支持四种导入形态：

#grammar.diagram(r#"""
syntax Module -> Decl*;

syntax Decl -> ImportDecl | ConstantDecl | StructDecl | MethodDecl | FunctionDecl;
syntax ConstantDecl -> `let` IDENT (`:` Type)? `=` Expr `;`;

syntax ImportDecl ->
  `import` STRING
  (`as` IDENT | `:` (`*` | ImportMember (`,` ImportMember)* `,`?))?
  `;`;

syntax ImportMember -> IDENT (`as` IDENT)?;
"""#)

```notist
// 1. 相对导入（以 `./` 或 `../` 开头，相对于当前文件目录解析）
import "./ui.not";                              // 默认命名空间，别名取文件名 `ui`
import "./ui.not" as components;                // 显式命名空间别名
import "./meta.not": Agent, Wide, Tag as Label; // 按名导入结构体、常量或函数（可选别名）
import "./ui.not": *;                           // 通配符导入该模块全部函数、结构体与类型方法

// 2. 包导入（不以 `./` 或 `../` 开头，按当前项目 `Notist.toml` 的 `[dependencies]` 解析）
import "pele";                                  // 裸包入口 -> `<pele>/lib.not`，默认别名 `pele`
import "theme-kit" as theme_kit;                // 包名含 `-` 非合法标识符时，必须显式写 `as <IDENT>`
import "ui/cards" as cards;                     // 包内子模块 -> `<ui>/cards.not` 或 `<ui>/cards/lib.not`
import "ui/cards.not" as cards_file;            // 显式 `.not` 后缀直指单个文件

// 3. 保留内置命名空间 `notist` 的虚拟子模块（核心内置 `notist/exp/agents` 默认可用；`notist/ssg*` 需宿主挂载或启用 `ssg` feature）
import "notist/exp/agents": Human, Readonly, Note;
import "notist/ssg": Page;
import "notist/ssg/book": Collapsed;
```

关键解析与诊断规则：
- **子模块歧义显式报错**：对无 `.not` 后缀的包内子路径（如 `"ui/cards"`），若目标包中**同时存在** `cards.not` 与 `cards/lib.not`，编译器直接报歧义错误，要求改写为显式后缀或消除重名。
- **默认别名合法性校验**：省略 `as` 时，默认别名取路径最后一段（去掉 `.not`），且必须通过 `.not` 标识符校验（ASCII 字母/`_` 开头，仅含字母/数字/`_`）。因此包含连字符的包名（如 `"theme-kit"`）**必须**使用 `as theme_kit`（或按名/通配符导入），否则静态报错。
- **`notist` 根 prelude vs 虚拟子模块**：核心内置函数始终通过 prelude 直接可用，也可通过保留命名空间 `notist` 显式限定调用（如 `notist.math<Block>("x^2")`、`notist.data(x)`）。`notist` 根本身没有可导入的 `lib.not`（`import "notist"` 会报明确诊断）；`notist/exp/agents` 由 `notist-core` 默认内置（定义 `Human`、`Readonly`、`Note(String)`）；`notist/ssg` 与 `notist/ssg/book` 属于宿主按需注入的虚拟子模块（在 CLI 启用 `ssg` feature 或显式挂载 SSG 内置包时可用）。
- **`.md` 中的导入**：在 `.md` 文档顶部书写时在 `import` 前加 `#`（分号可选），例如 `#import "pele" as pele`、`#import "notist/ssg": Page`。更多包解析与工作区细节参见[包与组件系统](./packages.md)。

---

## 8. 函数声明、默认内容槽与类型方法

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
- 参数允许标量、`Data`、POD `struct`、`Inline`、`Block` 及对应 `List<...>`，不得包含函数类型 `fn(...) -> ...`。
- 求值时不展开函数体，而是直接构造 Content IR 中的 `CustomNode`（保留 `module`、`name`、`props` 与 `default_slot`），交由下游后端（如 `notist-html`）呈现。

### 类型方法声明

可以为任意内置类型或 POD `struct`（含命名空间限定路径如 `meta.Agent`）定义显式关联方法，首参绑定接收者：

#grammar.diagram(r#"""
syntax MethodDecl ->
  `fn` Type `.` IDENT `(` IDENT (`,` Param (`,` Param)* `,`?)? `)`
  `->` Type BlockExpr;
"""#)

```notist
fn Block.banner(self, kind: String = "tip") -> Block {
    callout(kind)[ #self ]
}

fn Agent.describe(self) -> String {
    if self.human { "locked:" + self.prompt } else { "open:" + self.prompt }
}
```

调用时使用点语法 `doc.banner()`、`doc.banner("warn")` 或 `agent.describe()`；方法不支持声明默认内容槽。

---

## 9. 泛型、`where` 约束与编译期 `match`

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

## 10. 表达式、控制流与调用规则

`.not` 中几乎所有结构都是表达式：

#grammar.diagram(r#"""
syntax BlockExpr -> `{` (LetStmt | Expr `;`)* Expr? `}`;

syntax LetStmt -> `let` IDENT `=` Expr `;`;

syntax IfExpr -> `if` Expr BlockExpr `else` (IfExpr | BlockExpr);

syntax ForExpr -> `for` IDENT `in` Expr BlockExpr;

syntax PostfixExpr -> Primary PostfixOp*;

syntax PostfixOp ->
  `.` INT
  | `.` IDENT (`(` ArgList? `)` ContentLiteral? | ContentLiteral)?
  | `<` (Type (`,` Type)* `,`?)? `>`
  | `{` (StructField (`,` StructField)* `,`?)? `}`
  | `(` ArgList? `)` ContentLiteral?
  | ContentLiteral;

syntax StructField -> (IDENT | STRING) `:` Expr;

syntax ArgList -> Expr (`,` Expr)* `,`?;
"""#)

- **块与 `let` 绑定**：`{ let x = 1; let y = x + 2; y }`（末尾分号省略时为块的值，否则返回 `Unit`）。
- **条件分支**：`if cond { ... } else if cond2 { ... } else { ... }`（`else` 不可省略，各分支类型必须一致；`cond` 顶层禁用结构体字面量）。
- **列表映射 `for`**：`for item in list { expr }` 返回 `List<T>`（其中 `T` 是循环体表达式的类型；`list` 顶层禁用结构体字面量）。
- **运算符优先级（由低到高）**：
  1. `||`
  2. `&&`
  3. `==`、`!=`（支持标量、`Inline`、`Block`、`Data`、同类 POD `struct` 与元素可比较的 `List<T>`）
  4. `<`、`<=`、`>`、`>=`（支持 `Int`、`Float`、`String`）
  5. `+`、`-`（`+` 同时用于 `String`、`Inline`、`Block` 拼接）
  6. `*`、`/`、`%`
  7. 一元 `!`、`-`
  8. 后缀：成员访问 `.field`、元组下标 `.0` / `.0.1`、类型实例化 `<T>`、具名结构体/字典构造 `{ ... }`、调用 `(...)` / `[...]`、方法调用 `.method(...)`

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

## 11. 内置 `notist` 函数与方法速查

### 内置函数

| 分类 | 签名 |
| :--- | :--- |
| **行内构造** | `fn text(text: String) -> Inline` |
| | `fn strong[body: Inline] -> Inline`、`fn emph[body: Inline] -> Inline` |
| | `fn strike[body: Inline] -> Inline`、`fn underline[body: Inline] -> Inline` |
| | `fn raw(text: String) -> Inline`、`fn inlines(items: List<Inline>) -> Inline` |
| | `fn link<T: Type = String>(target: T)[label: Inline] -> Inline where T == String \|\| T == Path` |
| | `fn image<T: Type = String>(target: T, alt: String) -> Inline where T == String \|\| T == Path` |
| **数学** | `fn math<C: Type = Inline>(text: String) -> C where C == Inline \|\| C == Block` |
| | `fn display_math(text: String) -> Block` |
| **块级构造** | `fn para[body: Inline] -> Block`、`fn heading(level: Int)[title: Inline] -> Block` |
| | `fn callout(kind: String)[body: Block] -> Block`、`fn quote[body: Block] -> Block` |
| | `fn code_block(lang: String, text: String) -> Block`、`fn divider() -> Block` |
| | `fn list(ordered: Bool, start: Int, items: List<Block>) -> Block` |
| | `fn table(headers: List<Inline>, rows: List<List<Inline>>) -> Block` |
| | `fn div[body: Block] -> Block`、`fn section[body: Block] -> Block` |
| | `fn blocks(items: List<Block>) -> Block` |
| **数据、宿主与控制** | `fn data<T: Type>(value: T) -> Data`（`T` 须为 POD 类型） |
| | `fn read_json(path: Path) -> Data`、`fn read_text(path: Path) -> String` |
| | `fn panic(message: String) -> Never` |

### 内置方法

| 接收者类型 | 方法 |
| :--- | :--- |
| `Int` / `Float` / `Bool` | `.to_string() -> String` |
| `String` | `.starts_with(s) -> Bool`、`.ends_with(s) -> Bool`、`.contains(s) -> Bool`、`.replace(from, to) -> String`、`.trim() -> String` |
| `Path` | `.join(relative: String) -> Path`（保持接收者所属逻辑根 `Workspace` 或 `Package(PackageId)` 不变，以接收者为目录追加非空相对路径并词法归一化；拒绝 `/` 开头、空串、`\`、控制字符、URL、盘符及 `..` 逃逸所属逻辑根） |
| `List<T>` | `.len() -> Int` |
| `Data`（别名 `Json`） | `.get(key) -> Data`、`.at(idx) -> Data`、`.as_string(def) -> String`、`.as_int(def) -> Int`、`.as_bool(def) -> Bool`、`.as_list() -> List<Data>`、`.len() -> Int`、`.is_null() -> Bool` |
| `Inline` | `.plain_text() -> String`、`.rewrite(fn(Inline) -> Inline) -> Inline` |
| | 类型化注解：`.attrs<T>() -> List<T>`、`.attr_or<T>(def: T) -> T`、`.has_attr<T>() -> Bool` |
| | 匿名字典注解：`.with_attr(k, v) -> Inline`、`.attr_or(k, def) -> String`、`.has_attr(k) -> Bool` |
| `Block` | `.plain_text() -> String`、`.sectionize() -> Block`、`.heading_count() -> Int`、`.headings_summary() -> String`、`.rewrite_inlines(fn(Inline) -> Inline) -> Block`、`.rewrite_blocks(fn(Block) -> Block) -> Block` |
| | 类型化注解：`.attrs<T>() -> List<T>`、`.attr_or<T>(def: T) -> T`、`.has_attr<T>() -> Bool` |
| | 匿名字典注解：`.with_attr(k, v) -> Block`、`.attr_or(k, def) -> String`、`.has_attr(k) -> Bool` |
