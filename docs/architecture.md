#import "../modules/pele/lib.not" as pele

# Notist 架构与调用路径

本文梳理当前代码库的分层结构，以及 `notist-core`、`notist`（统一 `Engine` 门面）、`notist-cli`、`notist lsp`、`notist-ssg` 和嵌入方各自使用 Notist 的完整数据流路径。

## 1. Crate 分层与依赖全景

Notist 采用“纯语言内核 → 统一 `Engine` 门面 → 渲染与宿主应用”的三层边界：

- `notist-core`：纯内存、零文件系统/网络 IO、支持 `wasm32-unknown-unknown`。负责词法/语法解析、Markdown 前端、模块图解析、POD `struct` 与统一 `Data` 模型、单遍类型检查与 `SemanticSink` 录制、泛型特化与声明替换、求值与沙箱限额（`EvalLimits`）、内容树 IR（`Block` 含 `BlockKind::Document` 根边界 / `Inline` / `Attrs` / `CustomNode`）以及统一诊断 `CoreDiagnostic`。
- `notist`：面向外部用户的**唯一门面 crate**，通过 Cargo features 分级（`default = ["fs", "parallel"]`；`default-features = false` 为纯内存 / WASM 兼容版本）。收敛为 4 个一等概念：`Engine`、`Compiled`（含 `CompiledDoc` / `PreparedFn`）、`Analysis` 与统一 `Diagnostic`，并重导出 Content IR、`Data` / `StructValue` / `TypeId`、`Value` / `IntoArgs` / `FromValue`、`Resources` 与 `Executor`。
- `notist-html`：将 `notist_core` 的内容树渲染为安全 HTML，负责选择性白名单属性投影（不泄漏类型化结构体与文档根元数据）、代码高亮与自定义组件节点的 Web Component 标签映射。
- 上层消费方：`notist-cli`、`notist lsp`、`notist-ssg` 以及外部 Rust/WASM 嵌入方——全部统一调用 `notist::Engine`。

#pele.diagram(r#"""
flowchart TB
    subgraph apps["上层消费方 / 宿主"]
        cli["notist-cli\ncheck / core / json / query / html"]
        lsp["notist lsp\nLanguage Server"]
        ssg["notist-ssg\n静态站生成器"]
        embed["Rust / WASM 嵌入方"]
    end

    subgraph mid["统一门面与渲染层"]
        notist["notist\nEngine / Compiled / Analysis / Diagnostic\nResources / Executor"]
        html["notist-html\nHTML 渲染 / 高亮 / Web Components"]
        obs["notist-observe\n阶段进度与计时"]
    end

    core["notist-core (Pure / WASM)\nParser / Checker / SemanticSink / Lowering / Eval / Content IR / CoreDiagnostic"]

    cli --> notist
    cli --> html
    lsp --> notist
    ssg --> notist
    ssg --> html
    embed --> notist

    notist --> core
    notist --> obs
    html --> core
"""#)

---

## 2. `notist-core` 内部统一管线

编译求值与 IDE 分析共用**同一套模块图解析器**（`resolve_module_graph`）、**同一套类型检查器**（`Checker`）和**同一套诊断结构**（`CoreDiagnostic`）：

- **Layer 1（共享）**：提取模块接口、解析相对 `import`、容错拓扑排序、合并导入绑定与类型方法表。
- **Layer 2（共享）**：`Checker` 单遍检查函数与方法体。严格编译模式传 `sink: None` 零开销短路；IDE 模式传 `sink: Some(&mut SemanticSink)`，在同一遍检查中同步录制表达式类型、局部变量作用域/引用、函数与命名空间引用、方法引用及文档链接，并在兄弟节点出错时继续遍历。
- **Layer 3（分流）**：
  - 严格编译走 `CheckedProject`（可叠加 `ReplacementSpec`、预降级共享单态函数）→ 按入口降级、并行检查独立文档或求值独立表达式 → `Evaluator`（受 `EvalLimits` 保护）产出 `Value` 或 `Block` 内容树。
  - IDE 路径将 `SemanticSink` 投影为 `WorkspaceAnalysis`（统一 `CoreDiagnostic`、Hover、跳转定义、大纲符号、类型感知补全）。

#pele.diagram(r#"""
flowchart LR
    src["源码 (.not / .md)"] --> parse["parse_file\n(.not Parser / DocumentFrontend)"]
    parse --> l1["Layer 1: resolve_module_graph\n接口提取 / 导入绑定 / 拓扑排序"]
    l1 --> l2["Layer 2: Checker\n单遍类型检查"]

    subgraph strict["严格编译与求值路径 (sink = None)"]
        direction TB
        proj["CheckedProject\n+ with_replacements\n+ 共享单态函数预降级"]
        lower["lower_entry / check_standalone_document / eval_expr"]
        eval["Evaluator (+ DataHost + EvalLimits)\nrun / call / eval_document"]
        ir["Value / Data / Content IR\n(Document / Block / Inline / CustomNode)"]
        proj --> lower --> eval --> ir
    end

    subgraph ide["IDE 语义路径 (sink = Some)"]
        direction TB
        sink["SemanticSink\n类型 / 引用 / 作用域 / 链接"]
        ws["WorkspaceAnalysis\nCoreDiagnostic / Hover / Def / Symbols / Completions"]
        sink --> ws
    end

    l2 --> proj
    l2 --> sink
"""#)

---

## 3. 路径 A：`notist-cli`（单文件与目录工具链）

`notist-cli` 通过 `Engine::fs().with_path_replacements(rules)` 统一驱动所有子命令，不再自行维护图加载、替换路径映射或 `DataHost`：

- **`check` / `query` / `html`**：`engine.compile_file(file)` 一次完成按需递归加载 `import` + 替换种子 + 静态检查 + 应用替换（失败直接产出统一 `notist::Diagnostic` 交 `codespan-reporting` 渲染）。
  - `check`：编译成功即返回。
  - `query`：`compiled.eval_entry_doc()`（默认使用 `FsDataHost`）→ `query::select_json`。
  - `html`：`compiled.eval_entry_doc()` → 发现本地图片与约定式 Web Component JS（`<name>.js` / `<name>/index.js`）→ `notist_html::render_document_with_components`。
- **`core` / `json`**：`engine.analyze_file(file)` 获取统一 `Diagnostic` 与文档符号；需要求值且无静态错误时，再走 `engine.compile_file(file)` 执行 `eval_entry_doc()` 或 `compiled.call(entry, "main", ())`。
- **`cst`**：单文件调用 `notist_core::parse_file` 直接打印语法树。

#pele.diagram(r#"""
flowchart LR
    entry["入口路径\n(.not / .md / dir)"] --> eng["Engine::fs()\n.with_path_replacements(rules)"]

    eng -->|"check / query / html"| comp["engine.compile_file(path)\n递归加载 import + 检查 + 替换 -> Compiled"]
    comp -->|"check"| ok["退出 / 渲染 Diagnostic"]
    comp -->|"query / html"| ev["compiled.eval_entry_doc()\n(内置 FsDataHost)"]
    ev -->|"query"| q["query::select_json"]
    ev -->|"html"| hr["notist_html 渲染\n+ 复制本地图片 / WC JS"]

    eng -->|"core / json"| ana["engine.analyze_file(path)\n-> Analysis (Diagnostic + Symbols)"]
    ana -.->|"--eval / 文档无错"| comp
"""#)

---

## 4. 路径 B：`notist lsp`（语言服务器）

LSP（`crates/notist-cli/src/lsp.rs`）只负责协议适配、URI 映射和 UTF-16 行列换算：

1. 编辑器事件（`didOpen` / `didChange` / `didClose` / `didChangeWatchedFiles`）更新内存未保存覆盖表 `documents`。
2. `Backend::refresh` 构造 `Engine::fs().with_overlays(overlays).analyze_workspace(root, true)`：未保存内容优先于磁盘，沿 `import` 与相对 Markdown 链接自动补全关联文件，直接返回 `notist::Analysis`。
3. 快照 `WorkspaceSnapshot` 缓存 `Analysis` 与每个文件的 UTF-16 `LineIndex`，推送 `publishDiagnostics` 并响应 `hover` / `definition` / `documentSymbol` / `completion`。

#pele.diagram(r#"""
flowchart LR
    ed["编辑器事件\ndidOpen / didChange / didClose"] --> docs["内存未保存覆盖表\n(Url -> OpenDocument)"]
    disk["工作区磁盘文件"] --> eng
    docs --> eng["Engine::fs().with_overlays(...)\n.analyze_workspace(root, follow_doc_links: true)"]
    eng --> ana["notist::Analysis\n(统一 Diagnostic + Hover / Def / Symbols / Completions)"]
    ana --> snap["WorkspaceSnapshot\n(Arc 快照 + UTF-16 LineIndex)"]
    snap --> pub["publishDiagnostics"]
    snap --> req["hover / definition\ndocumentSymbol / completion"]
"""#)

---

## 5. 路径 C：`notist-ssg`（静态站点生成器）

`notist-ssg`（`crates/notist-ssg/`）同样通过 `notist::Engine` 驱动，保留“**共享 `.not` 模块一次编译 + 全站文档静态检查屏障 + 并发求值渲染**”四阶段流水线：

1. **发现与路由规划**：由 `notist-ssg::host`（不侵入 `notist-core` / `notist`）读取 `Notist.toml`，经 `Vault` 发现文档/资产/目录，执行 `before_compile` 扩展（生成虚拟文档与内存 `data_files`）。
2. **共享 `.not` 模块一次编译**：`Engine::new().with_path_replacements(rules).compile_shared_modules(resources, base_paths, import_seeds)` 一次完成 `#import` 扫描、共享 `.not` 递归加载、静态检查与替换，产出不可变 `Sync` 的 `Compiled`。
3. **全站文档并发静态检查（静态屏障）**：`Executor::map_chunks` 并行调用 `shared_compiled.compile_doc_with_path(...)` 产出 `CompiledDoc`（通过 `FunctionId` 零克隆复用共享函数）。非恢复模式下，任何语法或类型错误在此直接中止构建。
4. **并发求值、链接解析与发布**：用 `OverlayResources` 构建带 `RwLock` 缓存与有界读取的 `SsgDataHost`，并行执行 `doc.eval_with_host(&data_host)` → `PreparedPage` → 聚合 `_notist/components.js` → 并行链接解析与 `notist_html` 渲染 → `before_template` + Tera 模板 + Sass + 原子发布。

#pele.diagram(r#"""
flowchart TB
    cfg["Notist.toml + Vault\n发现文档 / 资产 + before_compile 路由规划"] --> s1

    subgraph s1["阶段 1: 共享模块一次编译"]
        eng["Engine::new().with_path_replacements(rules)\n.compile_shared_modules(resources, ...)"] --> compiled["不可变 Sync Compiled\n(共享单态函数预降级)"]
    end

    subgraph s2["阶段 2: 文档静态检查屏障 (Executor 并行)"]
        doccheck["shared_compiled.compile_doc_with_path(...)\n-> CompiledDoc (零克隆复用共享函数)"]
        barrier{"有静态错误?"}
        doccheck --> barrier
    end

    subgraph s3["阶段 3: 并发求值与准备 (Executor 并行)"]
        eval["doc.eval_with_host(&ssg_host)\n(OverlayResources + 缓存 SsgDataHost)"] --> prep["PreparedPage\n提取标题 / 锚点 / 链接 / 图片 / CustomNode"]
    end

    subgraph s4["阶段 4: 链接解析、模板与发布"]
        render["聚合 _notist/components.js\n并行解析站内链接 + notist_html 渲染"] --> tmpl["before_template + Tera 模板\n+ Sass / 静态资产"] --> out["原子发布到输出目录"]
    end

    compiled --> doccheck
    barrier -->|"是 (非 recover)"| fail["中止构建并返回 SourceDiagnostic"]
    barrier -->|"否"| eval
    prep --> render
"""#)

---

## 6. 路径 D：库嵌入方（Native / WASM）

外部 Rust 或 WASM 宿主只需依赖根 crate `notist`（WASM / 纯内存场景可设 `default-features = false`），全部通过 `Engine` 切入：

- **一步求值**：`Engine::new().eval_doc(md)`、`Engine::new().eval_expr::<i64>("1 + 2")`、`Engine::fs().eval_doc_file(path)`。
- **编译后多次复用**：`engine.compile_sources(...)` / `compile_all()` / `compile_file(path)` → `Compiled`，支持 Rust tuple 传参与类型化返回 `compiled.call::<Inline>("lib.not", "greet", ("Notist", true))`、预降级高频调用 `compiled.prepare(...)`、以及独立文档并发编译 `compiled.compile_doc(...)`。
- **IDE 静态分析**：`engine.analyze_sources(...)` / `analyze_file(...)` / `analyze_workspace(...)` → `Analysis`。

#pele.diagram(r#"""
flowchart LR
    eng["notist::Engine\nnew() / fs() / from_dir() / with_resources()\n+ with_replacements / with_limits / with_frontend"]

    eng -->|"一步求值"| one["eval_doc / eval_doc_file / eval_expr\n-> Block / T: FromValue"]
    eng -->|"静态编译"| comp["compile_sources / compile_file / compile_all\n-> Compiled (Clone + Sync)"]
    eng -->|"IDE 分析"| ana["analyze_sources / analyze_file / analyze_workspace\n-> Analysis"]

    comp --> call["call / prepare\n(IntoArgs -> T: FromValue)"]
    comp --> doc["compile_doc -> CompiledDoc\n.eval() / .eval_with_host()"]
    comp --> rep["with_replacements / with_limits"]
"""#)
