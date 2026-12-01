@!(human: true)
Notist 本质是一个类似 Rhai 的可嵌入脚本语言。

核心区别在于：
- Notist 目前阶段不针对执行与计算模型做深入设计与优化
- Notist 是静态类型的
- Notist 有一套特殊的“内容系统”
  - 类型上存在类 Typst 的 Content 的“内容类型”，背后以一颗强类型的内容树组织
  - 语法上存在类 Typst 的内容字面量

设计目标：
- 所有平台支持，包括 wasm

## `.not` 与 `.md`

Notist 语言的代码文件的后缀名是 `.not`，同时以一套 Markdown 超集语法作为内容字面量的语法。

// TODO: 语法还没有完全确定

```notist
// main.not
fn add(x: int, y: int) -> int {
  x + y
}

fn greeting(to: str) -> Content [
  Hello, #str
]

greeting(str(60 + 9))
```

```rust
let engine = Engine::new();
let result: Content = engine.eval_file("main.not".into()).unwrap();
// Content 是内容树表示，相当于内容的 AST。
// 或许可以将 not 编译到 ast 直接访问 ast。
```

Notist Markdown 是 Markdown 的超集，主要添加了几个语法：
- 属性注解：`@(k: v)` 和 `@!(k: v)`
- Code：`#import "xx.not": xxx` 和 `#xxx(...)`

可以认为 `.md` 是一个无输入且输出类型为 Content 的模块。

不过这里有一个特殊的约定规则限制：`.md` 中的 Code 模式在所有的值的位置必须使用字面量，而非表达式，且只能调用 Content 函数（返回值为 Content 的函数）。
原因是，一个利于 Agent 和人类读写的文档不应该混淆着内容构造逻辑。

一个 `.not` 中实现的 Content 函数本质是一种对内容控件的封装。其实现是封闭的，参数是透明的。

当然参数也可以是 Content，甚至多个 slot？类似 Typst。

// TODO: 或许可以做一个 vite 插件，来直接支持将 `.not`、`.md` 作为界面组件引入。
