#import "pele" as pele

# Notist 架构与调用路径

本文梳理当前代码库的分层结构，以及 `notist-core`、`notist`（统一门面：`ProjectContext`、`Engine`、`WorkspaceSession`、`PublishPlan`、`RootedDir`）、`notist-cli`、`notist lsp`、`notist-ssg` 和嵌入方各自使用 Notist 的完整数据流路径。

## 1. Crate 分层与依赖全景

Notist 采用“纯语言内核 → 统一 `notist` 门面 → 渲染与宿主应用”的三层边界：

- `notist-core`：纯内存、零文件系统/网络 IO、支持 `wasm32-unknown-unknown`（仅消费宿主传入的 `FileTree` 与 `DataHost` 接口；原生宿主实现可读磁盘，纯内存/WASM 宿主实现零磁盘 IO）。负责词法/语法解析、Markdown 前端、模块图解析（含显式 `ModuleOrigin` 与包边界）、POD `struct` 与统一 `Data` 模型、单遍类型检查与 `SemanticSink` 录制、泛型特化与声明替换、求值与沙箱限额（`EvalLimits`）、内容树 IR（`Block` 含 `BlockKind::Document` 根边界 / `Inline` / `Attrs` / `CustomNode`）以及统一诊断 `CoreDiagnostic`。
- `notist`：面向外部用户的**唯一门面 crate**，通过 Cargo features 分级（`default = ["fs", "parallel"]`；`default-features = false` 为纯内存 / WASM 兼容版本）。对外暴露：
  - **`ProjectContext`（原生 `fs`）**：每个快照单遍解析 `Notist.toml`（`ManifestCache`），统一确定规范逻辑根（最近祖先 `[package]` 清单目录，或独立文件目录）、解析后的包环境（`ResolvedPackageEnv` / `PackageImportContext`）、全部替换端点种子、组件清单与可复用 `FileTree`；
  - **`Engine` / `Compiled` / `Analysis` / `Diagnostic`**：批量编译、求值与静态分析入口；
  - **`WorkspaceSession`**：支持增量依赖跟踪（含工作区与包数据读取）、按需数据加载、三层源码覆写、跨模块重构权限校验与 IDE 查询的增量会话；
  - **`RootedDir` & `PublishPlan`**：有界（64 MiB 上限、不跟随符号链接越界）受限文件读写，以及 `notist html`、`notist-ssg` 与 `notist lsp` 共用的包资产与组件发布规划（含标签与目标路径冲突检查）。
- `notist-html`：将 `notist_core` 的内容树渲染为安全 HTML，负责基于最终可见节点的 DOM 锚点收集、选择性白名单属性投影与严格属性名校验、统一 `class` 合并、代码高亮与自定义组件节点的 Web Component / 回退标签映射。
- 上层消费方：`notist-cli`（核心命令、`notist ssg`、`notist slide`）、`notist lsp`、`notist-ssg`、`bindings/node`（`@notist/node`）以及外部 Rust/WASM 嵌入方——原生宿主统一以 `ProjectContext` 装配后分别驱动 `Engine` 或 `WorkspaceSession`。

#pele.diagram(r#"""
flowchart TB
    subgraph apps["上层消费方 / 宿主"]
        cli["notist-cli\ncheck / core / json / query / html / slide / fetch / update"]
        lsp["notist lsp\n多项目隔离 Language Server"]
        ssg["notist ssg (notist-ssg)\n静态站构建与预览"]
        embed["Rust / WASM / Node-API 嵌入方"]
    end

    subgraph mid["统一门面与渲染层"]
        notist["notist\nProjectContext (fs) / Engine / WorkspaceSession\nPublishPlan / RootedDir / Resources / Executor"]
        html["notist-html\nHTML 渲染 / 可见锚点 / 高亮 / Web Components"]
        obs["notist-observe\n阶段进度与计时"]
    end

    core["notist-core (Pure / WASM)\nParser / Checker / SemanticSink / Lowering / Eval\nContent IR / FileTree / PackageImportContext"]

    cli --> notist
    cli --> html
    lsp --> notist
    lsp --> html
    lsp -.->|"ssg feature: extract_page_metadata"| ssg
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

## 3. 路径 A：`notist-cli`（单文件、目录分组检查与单页 HTML）

`notist-cli` 以共享的 `ProjectContext` 为唯一项目事实源，单文件命令与目录检查各有清晰路径：

- **单文件编译类（`query` / `html` / `core` / `json`）**：先通过 `ProjectContext::resolve_for_path` 确定规范逻辑根、包依赖图、替换端点与组件清单，再调用 `project.configure_engine(...)` 驱动 `Engine`：
  - `query`：`compiled.eval_entry_doc()` → `query::select_json`；
  - `html`：`compiled.eval_entry_doc()` → 通过共享 `PublishPlan` 规划所用组件闭包与引用的包/本地资产（检查冲突、通过 `RootedDir` 有界读写、按清单安全清理过期托管资产）→ `notist_html::render_document_with_components`；
  - `core` / `json`：`engine.analyze_file(file)` 获取统一诊断与符号；需要求值且无静态错误时再走 `compile_file(file)`。
- **目录/批量检查（`check`）**：
  - 扫描目标目录中的所有 `.not` / `.md` 文件，按所属 `ProjectKey`（最近祖先 `[package]` 清单或独立目录）自动分组；
  - 对每个项目组单独解析一份 `ProjectContext` 并创建独立的 `WorkspaceSession`，自动跳过已被本组作为规范包依赖加载的嵌入式 `path` 包源文件（避免双重检查和误报）；
  - 统一验证替换规则、模块图、类型与路径存在性，并跨组去重输出 `Diagnostic`。
- **幻灯片放映与离线导出（`slide dev` / `slide build`）**：始终以 `ResolveMode::Offline` 装配 `ProjectContext`，按顶层 `Divider` 拆页并解析 `slides` / `layout` 包注解（`Presentation` / `Scene` / `Note` / `Morph` / `Columns`），通过 CLI 内嵌 Rust Rolldown 打包组件；`slide dev` 经本地 SSE 增量刷新并支持与 Celestite 双向源码定位，`slide build` 内联输出单文件离线 HTML。
- **包同步与语法调试（`fetch` / `update` / `cst`）**：`fetch` 与 `update` 维护 Workspace 共享 `Notist.lock`（原子写入）与全局 Git 缓存；`cst` 单文件调用 `notist_core::parse_file`。
- **静态站点子命令（`ssg build` / `ssg serve`）**：在启用 `ssg` feature 时直接委托路径 C 的 `notist-ssg::host` 执行。

#pele.diagram(r#"""
flowchart LR
    entry["入口路径\n(.not / .md / dir)"] --> ctx["ProjectContext\n(ManifestCache 单遍解析 + 包图 + 替换种子)"]

    ctx -->|"check (单文件 / 多成员目录分组)"| grp["按 ProjectKey 分组\n每组独立 WorkspaceSession\n跳过嵌入式 path 依赖重复源码"]
    grp --> diag["路径 / 替换 / 类型诊断去重输出"]

    ctx -->|"query / html / core / json"| eng["project.configure_engine(Engine::fs())"]
    eng --> comp["engine.compile_file / analyze_file"]
    comp -->|"query"| q["eval_entry_doc -> query::select_json"]
    comp -->|"html"| hr["PublishPlan + RootedDir\n+ notist_html 渲染与托管资产清理"]
"""#)

---

## 4. 路径 B：`notist lsp`（多项目隔离语言服务器与预览闭环）

LSP（`crates/notist-cli/src/lsp.rs`）维护按规范 `ProjectKey` 隔离的**多项目会话表** `LspState.projects`（`HashMap<ProjectKey, ProjectLspState>`），避免跨 Workspace 成员互相污染：

1. **按归属项目路由**：每次 `didOpen` / `didChange` / `didClose` / `didSave` / `didChangeWatchedFiles` 以及所有语言与预览请求，都先定位目标文档的所属 `ProjectKey`，在对应 `ProjectLspState`（各自拥有独立的 `ProjectContext`、`WorkspaceSession`、替换诊断、包缓存与已发布资产白名单）内执行；`didSave` 或变更涉及 `Notist.toml` / `Notist.lock` 时增量刷新受影响项目并清理失效诊断。
2. **严格三层源码优先级与只读虚拟文档**：
   - `磁盘/包只读快照` < `编辑器打开缓冲 overlay（带 document version）` < `临时 renderDocument(text) 覆盖（只读快照求值，绝不污染会话）`；
   - `path` 依赖的未保存编辑会同步到消费该项目并保留到 `didClose`（关闭后恢复磁盘版本）；
   - Git 快照与 `notist/*` 内置模块向编辑器暴露只读虚拟 URI（`notist-git:///...`、`notist-builtin:///...`），通过 `notist/readVirtualDocument` 读取源码，避免编辑器打开共享缓存目录中的可写文件；
   - `prepareRename` / `rename` 及所有出站 `WorkspaceEdit` 均经过集中可写权限校验，拒绝编辑 Git 缓存或内置只读符号，同时保留工作区本地导入别名重命名与本地 `path` 依赖重构。
3. **按需数据跟踪与 `PublishPlan` 预览闭环**：
   - 求值与预览通过 `OnDemandDataHost` 单遍按需加载数据（带读取次数与字节限额）并记录工作区及 `path` 包数据依赖，修改 `path` 包内数据文件后下一次 `renderDocument` 自动复核并立即反映新值；
   - `notist/renderDocument` 复用共享 `PublishPlan` 校验所用组件与引用包资产的存在性、按 `assetBaseUrl` 安全协议白名单生成预览 URL（缺失资产报告 `missingAssets` 而非编造失效 URL；无 JS 组件走统一语义回退；启用 `ssg` feature 时通过 `notist_ssg::extract_page_metadata` 提取与 SSG 一致的 `@!Page.title`）；
   - 新增受限请求 **`notist/readPackageAsset`** 仅允许按当前 `PublishPlan` 授权白名单经 `FileTree` / `RootedDir` 读取真实字节（base64 + MIME），拒绝未引用文件、兄弟包与路径穿越。

#pele.diagram(r#"""
flowchart TB
    ed["编辑器事件 &amp; 请求\ndidOpen / didChange / didClose / didSave\nhover / def / completion / rename"] --> route["按 ProjectKey 路由\nLspState.projects[ProjectKey]"]

    subgraph proj["单个 ProjectLspState"]
        direction TB
        pctx["ProjectContext (CacheOnly)\n包图 / 替换 / 只读 FileTree"]
        layers["三层源码优先级\nDisk/Pkg &lt; Open Overlay &lt; 临时 renderDocument"]
        sess["WorkspaceSession\nOnDemandDataHost + 增量依赖跟踪\n+ 可写权限守卫 (WorkspaceEdit)"]
        pctx --> sess
        layers --> sess
    end

    route --> proj
    sess --> lsp_out["publishDiagnostics / hover / completion\nnotist-git:// &amp; notist-builtin:// (readVirtualDocument)"]
    sess --> render["notist/renderDocument\nPublishPlan + assetBaseUrl 白名单 + notist-html"]
    render --> allow["授权资产白名单"]
    allow --> asset["notist/readPackageAsset\n(仅返回白名单内 FileTree/RootedDir 字节)"]
"""#)

---

## 5. 路径 C：`notist-ssg`（静态站点生成器）

`notist-ssg`（`crates/notist-ssg/`）在原生模式下通过 `ProjectContext::from_manifest` 与 `notist::Engine` 驱动，保留“**共享 `.not` 模块一次编译 + 全站文档静态检查屏障 + 并发求值渲染 + 事务发布**”四阶段流水线：

1. **发现、依赖观察与路由规划**：由 `notist-ssg::host` 单遍解析 `Notist.toml` 并通过 `ProjectContext` 装配包环境、在默认内置 `notist/exp/agents` 基础上合并挂载 `notist/ssg` 与 `notist/ssg/book` 虚拟模块，同时将 `Notist.lock`、`path` 包清单/源码/组件资产登记到 `Files` 观察集（供 `serve` 文件监控）；经 `Vault` 发现文档/资产/目录，执行 `before_compile` 扩展（生成虚拟文档与内存 `data_files`）。
2. **共享 `.not` 模块一次编译**：`Engine::new().with_path_replacements(rules).compile_shared_modules(...)` 一次完成 `#import` 扫描、共享 `.not` 递归加载、静态检查与替换，产出不可变 `Sync` 的 `Compiled`。
3. **全站文档并发静态检查（静态屏障）**：`Executor::map_chunks` 并行调用 `shared_compiled.compile_doc_with_path(...)` 产出 `CompiledDoc`（通过 `FunctionId` 零克隆复用共享函数）。非恢复模式下，任何语法或类型错误在此直接中止构建。
4. **并发求值、共享 `PublishPlan` 与发布**：`SsgDataHost` 在 `OverlayResources` 上提供有界缓存读取，并把求值期读取到的 `path` 包数据文件同步记入观察集；随后基于共享 `PublishPlan` 校验并聚合 `_notist/pkgs/<pkg-slug>/...` 与 `_notist/components.js`，并行解析站内链接与 `notist_html` 渲染（使用 `extract_page_metadata` 统一解释 `@!Page`），经 `before_template` + Tera 模板 + Sass 原子发布。

> **原生 vs WASM 能力边界**：在 `wasm32-unknown-unknown`（`--no-default-features`）下，`notist-core`、`notist`、`notist-html` 与 `notist-ssg` 核心编译与纯内存构建均可编译运行；但磁盘 `Notist.toml` / `Notist.lock` 发现、系统 `git` 拉取、原生 `DiskFileTree` 与本地文件监控仅在启用原生 `fs` feature 时可用，WASM 宿主需通过 `Resources` / `MemoryFileTree` / `PackageImportContext` 显式注入包与文件。

#pele.diagram(r#"""
flowchart TB
    cfg["Notist.toml + ProjectContext + Vault\n包环境 + 虚拟内置模块 + 观察集登记"] --> s1

    subgraph s1["阶段 1: 共享模块一次编译"]
        eng["Engine::new().with_path_replacements(rules)\n.compile_shared_modules(resources, ...)"] --> compiled["不可变 Sync Compiled\n(共享单态函数预降级)"]
    end

    subgraph s2["阶段 2: 文档静态检查屏障 (Executor 并行)"]
        doccheck["shared_compiled.compile_doc_with_path(...)\n-> CompiledDoc (零克隆复用共享函数)"]
        barrier{"有静态错误?"}
        doccheck --> barrier
    end

    subgraph s3["阶段 3: 并发求值与准备 (Executor 并行)"]
        eval["doc.eval_with_host(&ssg_host)\n(OverlayResources + 有界缓存 + 包读观察)"] --> prep["PreparedPage\n提取 @Page / 可见锚点 / 链接 / 图片 / CustomNode"]
    end

    subgraph s4["阶段 4: 共享 PublishPlan、模板与发布"]
        render["PublishPlan 聚合 _notist/pkgs &amp; components.js\n并行解析站内链接 + notist_html 渲染"] --> tmpl["before_template + Tera 模板\n+ Sass / 静态资产"] --> out["原子发布到输出目录"]
    end

    compiled --> doccheck
    barrier -->|"是 (非 recover)"| fail["中止构建并返回 SourceDiagnostic"]
    barrier -->|"否"| eval
    prep --> render
"""#)

---

## 6. 路径 D：库嵌入方（Native / WASM / Node-API）

外部 Rust 或 WASM 宿主只需依赖根 crate `notist`（WASM / 纯内存场景设 `default-features = false`），全部通过 `Engine`（或需要增量编辑与 IDE 能力时通过 `WorkspaceSession`）切入；Node.js 与 Bun 宿主可直接通过仓库内的 `bindings/node`（`@notist/node`）同步获取求值后的文档 IR、分块 HTML、组件清单与资源数据 URL：

- **一步求值**：`Engine::new().eval_doc(md)`、`Engine::new().eval_expr::<i64>("1 + 2")`、`Engine::fs().eval_doc_file(path)`。
- **编译后多次复用**：`engine.compile_sources(...)` / `compile_all()` / `compile_file(path)` → `Compiled`，支持 Rust tuple 传参与类型化返回 `compiled.call::<Inline>("lib.not", "greet", ("Notist", true))`、预降级高频调用 `compiled.prepare(...)`、以及独立文档并发编译 `compiled.compile_doc(...)`。
- **IDE 静态分析**：`engine.analyze_sources(...)` / `analyze_file(...)` / `analyze_workspace(...)` → `Analysis`。
- **纯内存 / WASM 挂载内存包示例（不依赖 `fs` feature）**：

```rust
use std::sync::Arc;
use notist::{Engine, MemoryFileTree, PackageId, PackageImportContext};

let mut pkg_files = MemoryFileTree::new();
pkg_files.insert("lib.not", r#"fn greet() -> String { read_text(p"/msg.txt") }"#);
pkg_files.insert("msg.txt", "hello from memory package");

let root_id = PackageId::new("mem+root");
let pkg_id = PackageId::new("mem+demo");
let mut pkg_ctx = PackageImportContext::default();
pkg_ctx.default_package = Some(root_id.clone());
pkg_ctx.strict_packages = true;
pkg_ctx.package_prefixes.insert(root_id.clone(), None);
pkg_ctx.package_prefixes.insert(pkg_id.clone(), Some(pkg_id.as_str().to_owned()));
pkg_ctx.package_trees.insert(pkg_id.clone(), Arc::new(pkg_files));
pkg_ctx.package_files.entry(pkg_id.clone()).or_default().insert("lib.not".to_owned());
pkg_ctx.package_deps.entry(root_id).or_default().insert(
    "demo".to_owned(),
    (pkg_id.clone(), "lib.not".to_owned()),
);
let dep_mod = pkg_ctx.register_package_module(&pkg_id, "lib.not")?;

let compiled = Engine::new()
    .with_package_context(pkg_ctx)
    .compile_sources([
        (
            dep_mod,
            r#"fn greet() -> String { read_text(p"/msg.txt") }"#.to_string(),
        ),
        (
            "main.md".to_string(),
            "#import \"demo\" as demo\n\n#text(demo.greet())\n".to_string(),
        ),
    ])?;
let block = compiled.eval_doc("main.md")?;
```

#pele.diagram(r#"""
flowchart LR
    eng["notist::Engine\nnew() / fs() / from_dir() / with_resources()\n+ with_package_context / with_replacements / with_limits"]

    eng -->|"一步求值"| one["eval_doc / eval_doc_file / eval_expr\n-> Block / T: FromValue"]
    eng -->|"静态编译"| comp["compile_sources / compile_file / compile_all\n-> Compiled (Clone + Sync)"]
    eng -->|"IDE 分析"| ana["analyze_sources / analyze_file / analyze_workspace\n-> Analysis"]

    comp --> call["call / prepare\n(IntoArgs -> T: FromValue)"]
    comp --> doc["compile_doc -> CompiledDoc\n.eval() / .eval_with_host()"]
    comp --> rep["with_replacements / with_limits"]
"""#)
