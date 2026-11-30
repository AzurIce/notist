@!(title: "Crate 架构")

# Crate 架构

Notist 工作区采用“前端无关语言内核 + 薄宿主与站点层”的清晰边界：

| Crate | 职责 |
| --- | --- |
| `crates/notist-core` | 独立纯库语言内核：`.not` 词法/语法、前端无关 `Module` IR 与 `DocumentFrontend` 边界、内置 `markdown` 前端（基于轻量纯 Rust `rushdown` 封装在独立子模块内）、多文件三层类型检查、共享函数预降级、不可变 `Inline`/`Block` 求值与容错 `ide` 层 |
| `crates/notist-cli` | Notist 核心命令行与语言服务入口 `notist`：`check`、`cst`、`core`、`json`、`query`、`html`、`lsp`（不依赖 `notist-ssg`） |
| `crates/notist-html` | 共享 `notist_core::Block`/`Inline` -> HTML 渲染器（带 `RenderHooks` 宿主扩展点、独立文档渲染与 Web Components 收集）、HTML 转义、安全 URL 校验与基于 `syntect` 的构建期代码高亮（`highlight::highlight_str` + `CSS`） |
| `crates/notist-ssg` | 独立静态站点生成器（库 + `notist-ssg` 可执行文件）：基于扁平 `notist-ssg.toml` 提供 `build`、`serve`、`check`，内聚 `Vault`、发布计划（`Assets`/`OutputPlan`/URL）、诊断、路由、链接与锚点校验、缓存 JSON `DataHost`、Web Components、`builtins.book`、Tera 模板/主题与 Sass |
| `crates/notist-observe` | 构建阶段耗时采集与进度观测 |
| 根 `notist`（`src/`） | 核心编译器编排与宿主底座：`Compiler`（组合 `notist-core`、`Resources` 与 `Executor`，提供并行分析、声明替换与求值到 Content 树集的 Rust API）、`Resources` 虚拟文件系统、`Executor` 并行执行器与 `inputs` |
