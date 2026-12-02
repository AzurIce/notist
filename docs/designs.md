@!(human: true)
Notist 本质是一个类似 Rhai 的可嵌入脚本语言。

核心区别在于：
- Notist 目前阶段不针对执行与计算模型做深入设计与优化
- Notist 是静态类型的
- Notist 有一套特殊的“内容系统”
  - 类型上存在类 Typst 的内容类型（背后以强类型内容树组织；`Inline` 与 `Block` 需要以某种方式区分，以便约束 Content 函数参数并做静态校验，具体设计待定）
  - 语法上存在类 Typst 的内容字面量

设计目标：
- 所有平台支持，包括 wasm

## `.not` 与 `.md`

Notist 语言的代码文件后缀名是 `.not`，同时以一套 Markdown 超集语法作为内容字面量的语法。

`.not` 是**纯声明模块**（导出函数、类型方法与原子组件声明，不混入顶层可执行语句）；求值统一从 `.md` 文档入口、具名 `.not` 函数调用或独立表达式进入。

// TODO: 细节语法形态待实践推敲

```notist
// main.not
fn add(x: Int, y: Int) -> Int {
  x + y
}

fn greeting(to: String) -> Inline {
  [Hello, #text(to)]
}
```

### 引擎使用形态（求值、编译与静态分析）

根 crate `notist` 提供统一门面 `Engine`（默认含 `fs`、`parallel`；关闭默认 features 时为纯内存 / WASM 兼容版本），既支持一步求值，也支持先编译为不可变 `Send + Sync` 的 `Compiled` 产物供多次带参调用与并发文档编译，或产出容错的 `Analysis` 供 IDE / LSP 查询：

```rust
use notist::{Block, Engine, Inline};

let engine = Engine::new();

// 1. 一步求值：Markdown 文档或独立表达式
let doc: Block = engine.eval_doc("# Hello *Notist*").unwrap();
let sum: i64 = engine.eval_expr("let x = 20; x + 22").unwrap();

// 2. 先编译为不可变 Compiled，再多次带参调用或增量编译文档
let compiled = Engine::fs().compile_file("main.not").unwrap();
let res: Inline = compiled.call("main.not", "greeting", ("Notist",)).unwrap();

// 3. 容错静态分析（统一 Diagnostic + Hover / 跳转 / 补全）
let analysis = Engine::fs().analyze_file("main.not").unwrap();
```

### 内容函数与原子组件

- Notist 内置了一组基础的 Content 构造函数（段落、标题、列表、强调、链接等），用于构筑标准文档内容。
- 同时可以在 `.not` 中声明无函数体的**原子组件**（外部内容声明），用来表达宿主特定的内容元素。
- 有函数体的 Content 函数本质是对内容结构的封装：在静态层实现封闭、参数透明；求值时会展开，最终产出的 `Content` 树完全由内置内容节点与自定义原子组件节点构成，呈现方式交由具体宿主决定。

### Notist Markdown（`.md`）

Notist Markdown 是 Markdown 的超集，主要添加了几个语法：
- 属性注解：`@(k: v)` 和 `@!(k: v)`
- Code：`#import "xx.not": xxx` 和 `#xxx(...)`

可以认为 `.md` 是一个无输入且输出类型为 Content 的模块。

为了保证文档对人类和 Agent 都易读易写、不混淆内容与构造逻辑，`.md` 中的 Code 模式有一条特殊约束：
- 只允许调用 **Content 函数**（返回值为内容类型的函数）；
- 所有参数位置只允许使用**字面量**（标量字面量、列表字面量、内容字面量）或**嵌套的 Content 函数调用**，不允许书写计算表达式（如算术、条件、循环、`let`）或调用非 Content 的计算函数。

当然，Content 函数的参数也可以是 Content，甚至支持多个内容 slot。

// TODO: 多 slot 的调用语法待推敲（`foo([a], [b])` 或繁琐的具名参数写法体验不够舒服）

// TODO: 或许可以做一个 vite 插件，来直接支持将 `.not`、`.md` 作为界面组件引入。
