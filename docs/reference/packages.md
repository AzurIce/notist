#import "pele" as pele

# 包与组件系统设计（Packages & Components）

本文定义 Notist 去中心化包与组件系统的架构、清单格式、依赖解析、锁定与离线策略，以及 Web Component 资产打包与挂载约定。

---

## 1. 设计目标与核心抽象

Notist 需要一套**去中心化、类 Cargo、零中心化 Registry** 的包模型，用单一的包单元统一分发以下四类能力：

1. **`.not` 函数与内容模板模块**（含泛型与类型方法）；
2. **POD `struct` 元数据协议（Schema）**（用于跨文档、跨工具的类型化 `@` / `@!` 注解）；
3. **外部原子内容组件声明**（`fn diagram(source: String) -> Block;`）；
4. **配套浏览器端 Web Component 资产**（ESM 脚本、共享辅助模块、WASM/CSS 产物）。

### 统一抽象：`Package { id, manifest, files: FileTree }`

为了维持 `notist-core` **100% 零网络、零文件系统 IO、原生支持 `wasm32-unknown-unknown`** 的内核边界，包系统在架构上严格拆分为**纯内存内核接口**与**原生宿主获取层**：

```rust
pub struct Package {
    pub id: PackageId,          // 规范全局身份，与本地别名解耦
    pub manifest: PackageManifest,
    pub files: Arc<dyn FileTree>, // 只读虚拟文件树（内存 / include_dir! / 磁盘 / 缓存快照）
}

pub trait PackageResolver: Send + Sync {
    /// 根据调用方包身份与导入标识符，解析目标包及其入口/子路径。
    fn resolve(&self, from: &PackageId, specifier: &str) -> Result<ResolvedImport, ResolveError>;
    /// 加载指定规范 `PackageId` 对应的只读包视图。
    fn load_package(&self, id: &PackageId) -> Result<Arc<Package>, ResolveError>;
}
```

- **`notist-core`（纯内存 / WASM）**：只依赖抽象的 `PackageImportContext` / `PackageResolver` 与 `FileTree`，不感知磁盘路径、`git` 命令或 `$XDG_CACHE_HOME`；无论包来自内置二进制、本地目录、Nix Store 还是远端 Git 仓库，对内核而言都是只读 `FileTree` 与已解析的包实例。
- **原生宿主层（`notist` 原生 `fs` 特性 / `notist-cli` / `notist-ssg`）**：通过 `ProjectContext` 与 `ManifestCache` 单遍解析 `Notist.toml` / `Notist.lock`，调用系统 `git` 维护全局缓存，装配不可变的 `ResolvedPackageEnv`（产出 `PackageImportContext`、组件清单与有界 `DiskFileTree`），并交由 `Engine`、`WorkspaceSession` 与共享 `PublishPlan` 消费。

#pele.diagram(r#"""
flowchart TB
    subgraph sources["三种平等依赖来源"]
        builtin["Builtin\n统一内置包 `notist`\n核心内置 (notist/exp/agents) + 宿主挂载 (notist/ssg, notist/ssg/book)"]
        path["path 依赖\n本地目录 / Nix Store\nRootedDir 有界直读 + 增量依赖跟踪"]
        git["git 依赖\nWorkspace 成员发现\n系统 git + XDG 只读缓存 + 旁路 .meta.toml"]
    end

    subgraph native["原生解析与装配层 (notist::ProjectContext)"]
        manifest["ManifestCache 单遍解析 Notist.toml\n+ Workspace 共享 Notist.lock (原子写入)"]
        env["ResolvedPackageEnv\n别名隔离 / 环检测 / 单版本冲突检查 / CacheOnly 边隔离"]
    end

    pkg["统一核心视图\nPackageImportContext + FileTree + ModuleOrigin"]

    subgraph consumers["下游消费方"]
        core["notist-core (Pure / WASM)\n模块图 / 类型检查 / TypeId / CustomNode"]
        plan["共享 PublishPlan + RootedDir\n/_notist/pkgs/&lt;pkg-slug&gt;/...\n(notist-ssg + notist html + LSP notist/readPackageAsset)"]
    end

    builtin --> env
    path --> env
    git --> env
    manifest --> env
    env --> pkg
    pkg --> core
    pkg --> plan
"""#)

---

## 2. 三种平等的依赖来源

### 2.1 `Builtin`（统一内置包 `notist` 与可注入虚拟子模块，WASM 安全）

所有内置能力统一归属单一的保留内置包 **`notist`**（规范 `PackageId` 为 `"notist"`，免清单声明即可直接访问，且禁止第三方包将 `[package].name` 或 `[dependencies]` 键声明为 `"notist"`）：

- **核心语言 prelude：`notist` 根命名空间**：类比 Rust `core`，提供内置标量/内容构造器（`heading`、`para`、`math`、`data`、`read_json` 等）与基础类型方法；所有 `.not` / `.md` 默认可用，也可通过 `notist.*` 显式限定。注意 **`notist` 根本身没有可导入的 `lib.not`**（`import "notist"` 会报明确诊断），prelude 与可导入虚拟子模块是两类能力。
- **核心内置与宿主可注入的虚拟子模块挂载机制（`notist-core` 零下游耦合）**：
  - `notist-core` 本身**不硬编码任何 SSG 或 Book 协议定义**，默认在 `"notist"` 包上挂载与渲染前端/宿主无关的核心实验性虚拟子模块，同时提供纯内存虚拟 `.not` 挂载接口（`PackageImportContext::mount_notist_modules` / `Engine::with_notist_modules` / `WorkspaceSession::mount_notist_modules` / `load_package_graph_with_notist_modules`）；多个虚拟提供者合并到同一不可变文件树中，互不覆盖。
  - **`notist-core` 默认内置子模块**（无需启用 `ssg` feature，在 `notist-core --no-default-features`、WASM、CLI、LSP、SSG 与 Celestite 中开箱即用）：
    - `notist/exp/agents` → `exp/agents.not`（定义 `struct Human;`、`struct Readonly;`、`struct Note(String);`，规范 `TypeId` 分别为 `notist/exp/agents.not::Human`、`notist/exp/agents.not::Readonly`、`notist/exp/agents.not::Note`，用于为文档或内容块标注人机协作归属、只读契约与审阅批注）。
  - 下游工具按需将自己的轻量 POD `struct` 协议追加挂载到 `"notist"` 包树中。例如 **`notist-ssg`** 拥有并注册以下两个虚拟子模块（当 `notist-cli` 启用 `ssg` feature 时，`check` / `html` / `lsp` 等命令自动挂载它们；独立无 `ssg` feature 的嵌入方需显式挂载）：
    - `notist/ssg` → `ssg/lib.not`（定义 `struct Page { title: String = "", description: String = "", template: String = "", draft: Bool = false }`，规范 `TypeId` 为 `notist/ssg/lib.not::Page`；`description` 作为顶层 `page.description` 暴露给 Tera 模板并在内置模板非空时输出 `<meta name="description">`，`draft: true` 默认跳过发布，可用 `--drafts` 包含）；
    - `notist/ssg/book` → `ssg/book.not`（定义 `struct Collapsed;`，规范 `TypeId` 为 `notist/ssg/book.not::Collapsed`）。
  - 写作端无需在 `Notist.toml` 声明依赖即可直接导入：
    ```markdown
    #import "notist/ssg": Page
    #import "notist/ssg/book": Collapsed
    #import "notist/exp/agents": Human, Readonly, Note

    @!Page { title: "包与组件系统", description: "去中心化包管理、内置子模块与组件机制" }
    @!Human
    @!Note("核心架构规范，修改前请人工复核")
    ```
- **官方组件包不硬编码进编译器**：`pele`、`mermaid`、`shader`、`katex`、`grammar`、`typst` 等重型/富交互组件包独立托管在 [`AzurIce/notist-components`](https://github.com/AzurIce/notist-components) 中作为普通外部包分发，不内置进 `notist` 二进制，确保组件演进与编译器发布节奏完全解耦。

### 2.2 `path`（本地路径与 Nix Flake）

用于 monorepo 开发、本地调试以及 Nix 不可变构建：

```toml
[dependencies]
local-ui = { path = "./packages/ui" }
theme-kit = { path = "/nix/store/xxxx-notist-theme-kit" }
```

- 相对路径相对于**声明该依赖的 `Notist.toml` 所在目录**解析；所有读写经 `RootedDir` 受限边界打开（不跟随符号链接越出包物理根，单文件上限 64 MiB）；
- 支持只读的 Nix Flake `/nix/store/...` 路径；
- **无缓存拷贝 + 增量依赖跟踪**：`path` 依赖直接读取本地目录；在 LSP 预览与 `notist-ssg serve` 中，`.not` 源码、通过 `read_text`/`read_json` 读取的包内数据文件、组件资产及依赖清单均纳入依赖跟踪与观察集，修改后下一次构建或 `renderDocument` 自动刷新生效。

### 2.3 `git`（去中心化远程依赖）

无需任何中心包仓库，直接以 Git 仓库作为分发载体，并采用 Cargo 风格的 **Workspace 成员自动发现**：

```toml
[dependencies]
# 1. 从多包 Workspace 仓库按包名自动发现 `pele` 与 `grammar`
pele = { git = "https://github.com/AzurIce/notist-components" }
grammar = { git = "https://github.com/AzurIce/notist-components" }

# 2. 本地重命名：本地以 `diag` 导入，但目标包仍是仓库中的 `pele`
diag = { package = "pele", git = "https://github.com/AzurIce/notist-components" }

# 3. 显式固定提交或子目录（用于非 Workspace 仓库）
legacy = { git = "https://example.com/team/widgets", rev = "c4b6e6cdef44bdc5d0dae19b212f3db9323c7330", subdir = "packages/legacy" }
```

- **版本锚点与精确校验**：`rev`、`tag`、`branch` 三选一且互斥（未指定时默认跟踪远端默认分支并在 `Notist.lock` 中锁定 40 位精确 commit）。使用 `rev` 时须为合法的 40 位十六进制完整 commit SHA，且系统会校验实际检出 commit 与声明/锁定值严格一致。
- **Workspace 成员发现**：拉取仓库后先检查根目录 `Notist.toml` 的 `[workspace].members`（以及根 `[package]`），按 `package.name` 匹配目标包；仅当目标仓库不含 Workspace 声明或显式指定时，使用 `subdir` 回退定位。
- **系统 `git` CLI + 全局只读缓存**：原生层直接调用系统 `git` CLI（复用用户已配置的 SSH key、credential helper、代理与企业内网鉴权），以 SHA-256 哈希目录缓存至 `$XDG_CACHE_HOME/notist/git/<sha256>/`（未设置 `XDG_CACHE_HOME` 时回退 `~/.cache/notist/git/<sha256>/`），宿主的缓存状态元数据保存在检出树之外的旁路 `.meta.toml` 文件中（绝不放在检出内容内）。LSP 对 Git 依赖暴露只读虚拟 URI（`notist-git:///...`），禁止编辑器直接修改共享缓存。

---

## 3. 导入语法与规范 `PackageId`

### 3.1 包内路径 vs 统一裸包与子模块解析

`import` / `#import` 沿用统一语法，仅根据字符串前缀严格区分两类解析路径，**所有裸包标识符（内置 `notist` 与外部 `path`/`git` 包完全一致）均统一按第一个 `/` 拆分**：

| 导入写法 | 前缀规则 | 解析方式 |
| :--- | :--- | :--- |
| `import "./utils.not" as u;` / `import "../common.not": Tag;` | 以 `./` 或 `../` 开头 | **包内相对路径**：在当前包的 `FileTree` 内解析，禁止越出包根 |
| `import "pele" as pele;` / `#import "diag": diagram` | `<pkg>`（无 `/`） | **包入口**：定位目标包（`"notist"` 或当前包 `[dependencies]` 别名），解析到其入口（默认 `lib.not` 或清单 `entry`） |
| `import "notist/ssg": Page;` / `import "ui/card" as card;` / `import "notist/ssg/book": Collapsed;` / `import "ui/layout/grid" as grid;` | `<pkg>/<subpath>`（无 `.not` 后缀） | **统一子模块解析**：先定位包 `<pkg>`，再在其 `FileTree` 中**同时检查 `<subpath>.not` 与 `<subpath>/lib.not`**（恰有一个存在则解析之；两者同时存在报歧义硬错误；均不存在报 `MissingModule`） |
| `import "pele/shapes.not" as shapes;` / `import "notist/ssg/book.not": Collapsed;` | `<pkg>/<subpath>.not` | **精确子模块文件**：定位包 `<pkg>` 后直接精确查找 `<subpath>.not` |

- **默认命名空间别名推导与标识符校验**：对于 `import "pele";`、`import "notist/ssg";`、`import "notist/ssg/book";` 或 `import "ui/layout/grid";`，未写 `as` 时统一取最后一段名称（`pele`、`ssg`、`book`、`grid`），且必须通过 `.not` 合法标识符校验（ASCII 字母/`_` 开头，仅含字母/数字/`_`）。含连字符的包名（如 `theme-kit`）省略 `as` 会静态报错，必须显式写作 `import "theme-kit" as theme_kit;`（或采用按名/通配符导入）。
- 导出成员（函数、POD `struct`、原子组件声明、关联类型方法）遵循与包内模块完全一致的语义。

### 3.2 规范 `PackageId` 规则与 V1 单版本策略

`PackageId` 是包在当前项目依赖图中的规范身份，**与调用方在 `[dependencies]` 中起的本地别名无关**：

| 来源 | 规范 `PackageId` 格式 | 示例 |
| :--- | :--- | :--- |
| `Builtin` | 唯一规范身份 `notist` | `notist`（子模块挂载于 `notist/exp/agents.not`、`notist/ssg/lib.not`、`notist/ssg/book.not` 等） |
| `git` | `git+<normalized_url>#<package.name>`（无 `[package]` 走 `subdir` 时为 `#<subdir>`） | `git+https://github.com/AzurIce/notist-components#pele` |
| `path` | `path+<canonical_local_id>`（Workspace 内为相对根路径，外部为规范路径标识） | `path+packages/ui` |

URL 规范化会统一剥离末尾 `.git` 与多余 `/`、小写协议与主机名，确保 `https://github.com/AzurIce/notist-components.git` 与 `https://github.com/AzurIce/notist-components` 生成同一个 `PackageId`。

### 3.3 `TypeId` 与 `CustomNode` 身份稳定性边界

`TypeId` 锚定为 `<PackageId>/<module_rel_path>::<StructName>`（例如 `notist/ssg/lib.not::Page`、`git+https://github.com/AzurIce/notist-components#pele/lib.not::DiagramTheme`），`CustomNode` 同样锚定在规范模块路径与函数名上。其适用边界明确如下：

| 变更场景 | 实际结果与 V1 承诺 |
| :--- | :--- |
| **同一来源、同包、同提交，仅重命名依赖别名** | 保持完全相同的 `PackageId`、`TypeId` 与 `CustomNode` 身份（例如 `pele` 与 `diag = { package = "pele", ... }` 无缝互通且复用组件） |
| **同一 Git 仓库、同包，但指向不同提交/ref** | **V1 显式拒绝冲突**：依赖解析检测到同一 `PackageId` 对应不同 commit SHA 时直接报错并打印依赖链，不做静默覆盖（多版本共存留待后续版本） |
| **本地 `path` 切换为 `git`、移动外部 checkout 或作为另一项目的根包编译** | 规范模块前缀会随之变化（根包模块无包前缀，外部 `path` 带目录路径），因此 `TypeId` 不应被当作跨安装的永久外部 Schema ID |
| **`notist/exp/agents`、`notist/ssg`、`notist/ssg/book` 虚拟子模块** | 模块路径稳定（如 `notist/exp/agents.not`、`notist/ssg/lib.not`），协议字段演化分别由 `notist-core` / `notist-ssg` 负责兼容 |

### 3.4 包模块中的 `Path`（`p"..."`）定义点锚定与按需发布

`ResourcePath` 按**词法定义点**显式区分两种逻辑根：`ResourceRoot::Workspace`（当前项目所属的最近祖先 `[package]` 目录或独立文件目录）与 `ResourceRoot::Package(PackageId)`（定义所在包的独立逻辑根），且经词法归一化后再次校验规范形态：

- **定义点锚定（含包内 `p"/..."`）**：
  - 在消费方工作区文件（如 `docs/page.md`）中，`p"./banner.png"` 锚定为 `Workspace("docs/banner.png")`，`p"/assets/logo.png"` 锚定为 `Workspace("assets/logo.png")`；
  - 在规范包模块中，相对路径相对**当前模块所在目录**解析，而 `p"/..."` 锚定到**该包自身根**：例如在 `git+https://...#foo/sub/mod.not` 中，`p"./icon.png"` 锚定为 `Package { package: foo, rel: "sub/icon.png" }`；在 `path+vendor/foo/lib.not` 中，`p"./icon.png"` 锚定为 `Package { package: foo, rel: "icon.png" }`；两处的 `p"/assets/logo.png"` 均锚定为 `Package { package: foo, rel: "assets/logo.png" }`（绝不会穿透窥探消费方 Workspace；若包函数需要操作消费方工作区文件，应由调用方通过 `Path` 参数传入）；
  - 逃逸所属逻辑根（如包内 `p"../../outside.png"`）静态报错 `PathError::EscapesRoot`；`.join(rel)` 始终保持接收者的逻辑根不变；`==`/`!=` 同时比较逻辑根与相对路径（`Workspace("logo.png") != Package(foo, "logo.png")`）。
- **受跟踪的包内数据读取**：当 `read_json(Path)` / `read_text(Path)` 收到 `ResourceRoot::Package(foo)` 路径时，`notist-core` 统一经 `DataHost` 通知读取依赖并从 `foo` 的只读 `FileTree` 读取（纯内存/WASM 下使用 `MemoryFileTree`，原生下使用受 `RootedDir` 边界约束的 `DiskFileTree`），确保工作区会话与 SSG 都能准确记录包数据依赖。
- **共享 `PublishPlan` 按需发布与 LSP 闭环**：当文档或组件经 `image(p"...", alt)`、`link(p"...")[...]`、`CustomValue::Path` 或 `Data::Path` 引用 `Package { package: foo, rel }` 时，`notist-ssg`、`notist html` 与 `notist lsp` 共同通过 `PublishPlan` 校验资源存在性并规划至 `_notist/pkgs/<pkg-slug>/<rel>`（检查不同所有者冲突、拒绝符号链接逃逸，不暴露未引用的 `tests/`、`README.md` 或仅用于构建期 `read_json`/`read_text` 的数据文件）。SSG 与 `notist html` 按该计划落盘；`notist lsp` 在 `notist/renderDocument` 校验存在性（缺失时上报 `missingAssets` 而非编造 URL），并通过受限请求 **`notist/readPackageAsset`** 仅向预览端提供该白名单内资产的真实字节。

---

## 4. Workspace、`Notist.lock`、传递依赖与离线 LSP

### 4.1 统一 `Notist.toml` 清单

`notist`（经 `ManifestCache` 与 `ProjectContext`）、`notist-cli` 与 `notist-ssg` 共用同一个 `Notist.toml` 清单解析模块，同一快照内每个清单只解析一次：

```toml
[workspace]
members = ["examples/*", "packages/ui"]

[package]
name = "notist-docs"

[dependencies]
pele = { git = "https://github.com/AzurIce/notist-components" }
grammar = { git = "https://github.com/AzurIce/notist-components" }
katex = { git = "https://github.com/AzurIce/notist-components" }
local-ui = { path = "./packages/ui" }

[[component]]
name = "bar"
path = "dist/bar.js"

[[extensions]]
kind = "replace"
imports = { katex = "katex" }
from = "notist.math"
to = "katex.math"

[site]
title = "Notist"
content = "docs"
```

- `[workspace]`：声明多包工作区成员列表。`members` 支持单段 glob（例如 `"examples/*"`，`*` **不跨路径分隔符**）；每个匹配成员目录都必须实际包含自身的 `Notist.toml`（普通内容目录如 `docs/` 不是成员，不能列进 `members`）；重复或重叠匹配同一目录会报重复成员错误；未匹配到任何目录的 glob 模式不会静默创建成员。
- `[package]`：声明当前包规范名 `name`（ASCII 字母、数字、`-`、`_`，且禁止保留名 `notist`）。
- `[dependencies]`：声明本包的 `path` / `git` 直接依赖（例如上方 `[[extensions]]` 引用 `"katex"` 时，必须先在 `[dependencies]` 中声明 `katex`）。
- `[[component]]`：可选，极简覆写需要自定义路径的 Web Component（见第 5 节）。
- `[[extensions]]`：声明编译期替换规则（`imports` 同时支持包名与相对路径，且规则的两端源/目标模块都会纳入编译种子）。
- `[site]`：可选，供 `notist-ssg` 读取的站点配置。

### 4.2 极简 `Notist.lock` 与原子更新

整个 Workspace 根目录共享**唯一一份 `Notist.lock`**，只承担一个清晰职责——将每个 `(normalized git url, ref)` 精确锁定到 **40 位 Git commit SHA**（以下是当前文档站的实际锁文件格式）：

```toml
version = 1

[[git]]
url = "https://github.com/AzurIce/notist-components"
rev = "c4b6e6cdef44bdc5d0dae19b212f3db9323c7330"

[git.ref]
default = true
```

- **不引入 SemVer SAT 求解器**：去中心化模型下版本锚点由用户显式固定在 `tag` / `rev` / `branch`（或 `[git.ref] default = true`），锁文件结构线性、可读、合并冲突极易解决；
- **原子事务与严格校验**：`notist fetch` / `notist update` 在全部依赖解析并核验 40 位 commit SHA 无误后，先写临时文件再原子替换 `Notist.lock`；任一依赖拉取或校验失败时，原有 `Notist.lock` 保持完好不变，并拒绝包含重复条目或非法 SHA 的锁文件；
- `Builtin` 与 `path` 依赖不写入 `Notist.lock`。

### 4.3 传递依赖、隔离与错误容错

- **允许传递依赖与单版本冲突检测**：包 A 依赖包 B，包 B 依赖包 C 时，解析器递归装配完整依赖图；若图中出现同一 `PackageId` 指向不同 Git commit SHA，V1 直接报错拒绝。
- **每包本地别名隔离**：包 A 的 `[dependencies]` 别名表仅在解析包 A 内部文件时生效，包 B 的依赖别名绝不向包 A 泄漏，避免幽灵依赖（phantom dependencies）。
- **循环依赖检测**：依赖解析阶段维护访问栈，若检测到包级环依赖（如 `A -> B -> A`），直接报错并打印完整环路径。
- **共享磁盘检出与结构化复用**：同一 `(git url, commit sha)` 在磁盘全局缓存中仅检出一份只读副本（旁路 `.meta.toml` 位于检出树外）；会话层按结构指纹复用未变更的 `FileTree` 与 `PackageImportContext`，避免无关文件打开触发整图缓存失效。
- **LSP `CacheOnly` 单边错误隔离**：在离线只读模式（`CacheOnly`）下，每条依赖边独立解析并收集自身错误——缺失的 `path` 目录、损坏的子清单或未拉取的单个 Git 依赖仅对该边产出诊断，不会清空其余健康依赖或替换规则。

### 4.4 离线优先的 LSP 与网络边界矩阵

#pele.diagram(r#"""
flowchart LR
    subgraph cli["显式网络同步 (CLI)"]
        fetch["notist fetch\n按 Notist.toml / Notist.lock 预拉取"]
        update["notist update\n刷新 branch/tag -> 新 SHA 原子写入 Notist.lock"]
        offline["--offline\n严格禁用网络（Nix / CI / 离线环境）"]
    end

    cache[("全局 Git 缓存\n$XDG_CACHE_HOME/notist/git/&lt;sha256&gt;/\n+ 旁路 .meta.toml")]

    subgraph lsp["notist lsp / 编辑器实时预览"]
        read["只读本地缓存 + path + Builtin\n绝不在输入期发起网络请求"]
        diag["缓存缺失 -> 产出可执行诊断\n提示运行 `notist fetch`"]
    end

    fetch -->|"git fetch / checkout"| cache
    update -->|"原子更新锁表并拉取"| cache
    cache -->|"只读快照"| read
    read -.->|"单边缺失诊断"| diag
    offline -.->|"仅走缓存"| cache
"""#)

下表列出各命令在包解析、锁文件写入及浏览器运行时层面的明确能力与网络边界：

| 命令 / 场景 | 包解析模式 | 缓存缺失时行为 | 是否写 `Notist.lock` | 浏览器运行时网络说明 |
| :--- | :--- | :--- | :--- | :--- |
| `notist fetch` | 在线（支持 `--offline` 校验） | 从远端拉取并检出到缓存 | 缺失或需补全时原子写入 | 不涉及浏览器 |
| `notist update` | 仅在线（`--offline` 直接拒绝） | 重新解析远端引用并拉取 | 全部成功后原子重写 | 不涉及浏览器 |
| `notist check` / `query` / `html` / `ssg build` / `ssg serve` | 默认在线按需拉取；`--offline` 严格只读缓存 | 在线模式下自动拉取；`--offline` 下报错提示 `notist fetch` | 仅在线补全缺失锁项时原子写入；`--offline` 绝不写入 | **离线构建成功仅保证 Notist 自身零网络**：部分外部组件（如 `mermaid`、`pele`、`katex`、`typst`）的浏览器端 JS/CSS 可能自行请求远程 CDN；纯本地 WASM 组件（如 `grammar`）或纯 JS 组件（如 `shader`）可完全离线运行 |
| `notist slide dev` / `slide build` | 始终 `Offline`（零网络） | 缓存或锁项缺失时报错提示 `notist fetch` | 永不写入 | `slide build` 通过内置 Rolldown 内联组件模块与本地资源，支持 `file://` 离线打开；外部 HTTP(S) 模块需经 `NOTIST_IMPORT_MAP` 或内置 Pele 映射 |
| `notist lsp`（含预览） | 始终 `CacheOnly`（零网络、单边隔离） | 对缺失边报诊断提示 `notist fetch`，其余依赖照常可用 | 永不写入 | LSP 服务端零网络，通过 `notist/readPackageAsset` 提供已授权本地/缓存包资产；浏览器 WebView 内组件自身的外链/CDN 行为由 WebView CSP 决定 |

---

## 5. Web Component 打包与挂载约定

每个包除了提供 `.not` 声明外，往往还附带浏览器侧 Web Component 实现。Notist 借鉴 Cargo 的 `examples/` 约定，采用**「零配置目录自动发现 + 极简 `[[component]]` 覆写」**两层机制。

### 5.1 零配置自动发现：`components/`

默认情况下无需在 `Notist.toml` 中书写任何组件条目，系统在包根目录下的 `components/` 中按以下两种形态自动发现组件（镜像 Cargo 的 `examples/<name>.rs` 与 `examples/<name>/main.rs`）：

```text
my-pkg/
├── Notist.toml
├── lib.not                   # 导出 fn diagram(...) -> Block; fn chart(...) -> Block;
├── README.md                 # 隔离：永不挂载到 Web 资产
├── tests/                    # 隔离：永不挂载到 Web 资产
├── src/                      # 隔离：源码/构建输入，永不挂载到 Web 资产
└── components/               # 整个目录树作为本包的 Web 资产根
    ├── shared.js             # 共享辅助模块，可被组件通过 ../shared.js 导入
    ├── diagram.js            # 形态 1：单文件组件 -> 绑定 `diagram`
    └── chart/
        ├── index.js          # 形态 2：目录组件 -> 绑定 `chart`
        └── worker.js         # 同目录私有资产
```

- **单文件形态**：`components/<name>.js`；
- **目录形态**：`components/<name>/index.js`；
- **歧义硬错误**：若 `components/<name>.js` 与 `components/<name>/index.js` 同时存在，立即报错，禁止静默择一；
- **SSG 与 LSP 的目录级公开资产边界**：整个 `components/` 目录树会作为该包的组件公开资产根（一旦该包有组件被使用，其组件资产闭包按包相对布局发布，使 `import { render } from "../shared.js"` 或 `./worker.js` 等原生 ESM 相对导入保持有效）；包根下的 `tests/`、`README.md`、`src/` 等目录**不会**因组件自动发现而进入产物（仅当页面显式通过 `Path` 引用某个文件或通过 `[[component]]` 显式指向该目录时才会纳入 `PublishPlan`）。

### 5.2 极简显式覆写：`[[component]]`

当某个组件由外部构建工具（如 Vite / esbuild / wasm-pack）编译产出到 `dist/` 等非 `components/` 目录时，可通过 `Notist.toml` 中的 `[[component]]` 显式声明覆写：

```toml
[[component]]
name = "bar"
path = "dist/bar.js"
```

V1 刻意将 `[[component]]` 限制为**仅 `name` 与 `path` 两个字段**（明确**不提供** `autocomponents`、`module`、`export` 等冗余开关）：

- **`name` 为包级函数名匹配**：匹配该包（含 `lib.not` 与包内子模块）中对应名称的外部原子组件调用（清单校验阶段不解析 JS 导出或比对 `.not` 签名）；
- **同名覆写**：若 `components/` 下同时存在自动发现的同名 `bar`，以 `[[component]]` 中的显式条目为准；
- **缺失及不可枚举目录硬校验**：`path` 指向的文件必须实际存在于 `FileTree` 中，且其所在受限资产根必须可被完整枚举并确认入口文件落入最终发布清单（即便是点开头目录如 `.dist/chart.js`，也会通过显式资产根枚举或拒绝不可发布路径，绝不会出现“注册脚本 import 了该入口但产物里缺失该文件”的情况）；
- **SSG 与 LSP 的父目录随行挂载**：若 `path` 位于子目录（例如 `dist/bar.js`），其父目录 `dist/` 作为该组件的受限资产根一并发布（确保同目录 chunk、`.wasm`、`.css` 有效）；若 `path` 直接位于包根（如 `bar.js`），仅发布该单个入口文件，不暴露整个包根目录。

### 5.3 统一资产挂载前缀、共享 `PublishPlan` 与确定性标签名

为保证文档在静态站（`notist-ssg`）、单页导出（`notist html`）与编辑器实时预览（`notist-cli lsp`）中的行为一致，三端共用**同一套 `PublishPlan`、资产 URL 空间与标签派生规则**：

1. **统一挂载前缀与交付闭环**：
   ```text
   /_notist/pkgs/<pkg-slug>/<asset-rel-path>
   ```
   - 例如 `pele` 包的 `components/diagram/index.js` 挂载在 `/_notist/pkgs/<pele-slug>/components/diagram/index.js`，SSG 和 LSP 的同目录共享模块挂载在 `/_notist/pkgs/<pele-slug>/components/shared.js`。
   - `<pkg-slug>` 由规范 `PackageId` 确定性派生（可读包名 + 8 位短哈希后缀，如 `pele-7f717205`）；`PublishPlan` 在落盘前统一校验自定义元素标签冲突与不同所有者写入同一输出路径的冲突，拒绝静默覆盖。
   - `notist html` 在上述 JS 入口路径输出包含实际依赖的 Rolldown 模块，`notist slide` 将相同模块内联到单文件，详见[单页 HTML 与离线组件打包](../core/cli.md#单页-html-与离线组件打包)与[预览、放映与导出](../slides/player.md)。`notist ssg` 按发布计划落盘。在 `notist lsp` 中，`PublishPlan` 产出授权白名单，编辑器预览端通过 **`notist/readPackageAsset`** 读取真实字节（含相对 ESM 导入、WASM 与图片），未引用文件与越界路径一律拒绝。
2. **确定性 Custom Element 标签名与统一回退**：
   - 标签名由 **`PackageId + name`** 确定性派生（格式形如 `notist-<pkg-slug>-<kebab-name>`，满足 HTML Custom Elements 必须包含连字符且仅含小写 ASCII / 数字 / `-` 的规范）；
   - 当某组件未提供 JS 入口（`entry_path == None`）时，三端均不注册自定义元素标签，统一回退为 `<div|span class="notist-component notist-{name}" data-component="{module}::{name}">`。

---

## 6. 当前 V1 能力状态与边界

| 能力模块 | V1 当前状态 | 说明与后续演进边界 |
| :--- | :--- | :--- |
| **清单与 `ProjectContext`** | 已落地 | 统一 `Notist.toml` 解析、`ManifestCache` 单遍解析、`ProjectContext` 共享于 `check` / `html` / `ssg` / `slide` / `lsp` |
| **内置包与 `path` 依赖** | 已落地 | `notist` 根 prelude + 默认内置 `notist/exp/agents` + 宿主可注入 `notist/ssg` & `notist/ssg/book`；`RootedDir` 有界不跟随符号链接读写；`path` 依赖源码与数据纳入增量依赖跟踪 |
| **`git` 依赖与 `Notist.lock`** | 已落地 | 系统 `git` 拉取、Workspace 成员发现、40 位 SHA 校验、旁路 `.meta.toml` 缓存、原子 `Notist.lock`、`CacheOnly` 单边隔离；V1 显式拒绝同包多版本冲突 |
| **组件发现、共享 `PublishPlan` 与 LSP 预览闭环** | 已落地 | `components/` 自动发现、`[[component]]` 覆写校验、统一回退标签、`notist-ssg` / `notist html` / `notist lsp`（`notist/readPackageAsset` + `notist/readVirtualDocument`）全链路闭环 |
| **官方组件包生态** | 已迁移至 `AzurIce/notist-components` | `pele`、`mermaid`、`shader`、`katex`、`grammar`、`typst` 独立托管并通过 `Notist.lock` 锁定；未来可按需引入多版本实例身份与按页注册脚本 |
