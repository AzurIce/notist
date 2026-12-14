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

- **`notist-core`（纯内存 / WASM）**：只依赖抽象的 `PackageResolver` 与 `FileTree`，不感知磁盘路径、`git` 命令或 `$XDG_CACHE_HOME`；无论包来自内置二进制、本地目录、Nix Store 还是远端 Git 仓库，对内核而言都是完全同构的 `Package`。
- **原生宿主层（`notist` 原生特性 / `notist-cli` / `notist-ssg`）**：负责发现 Workspace、解析 `Notist.toml` / `Notist.lock`、调用系统 `git` 维护全局缓存、构造只读 `FileTree`，并把装配好的 `PackageResolver` 注入 `Engine`。

#pele.diagram(r#"""
flowchart TB
    subgraph sources["三种平等依赖来源"]
        builtin["Builtin\n统一内置包 `notist`\n宿主挂载虚拟子模块 (如 notist/ssg, notist/ssg/book)"]
        path["path 依赖\n本地目录 / Nix Store\n实时直读、无缓存"]
        git["git 依赖\nWorkspace 成员发现\n系统 git + XDG 缓存"]
    end

    subgraph native["原生解析与装配层 (notist-cli / notist-ssg)"]
        manifest["统一 Notist.toml 解析器\n+ Notist.lock 锁表"]
        resolver["NativePackageResolver\n别名隔离 / 环检测 / 缓存去重"]
    end

    pkg["统一抽象\nPackage { id: PackageId, manifest, files: FileTree }"]

    subgraph consumers["下游消费方"]
        core["notist-core (Pure / WASM)\n模块图 / 类型检查 / TypeId / CustomNode"]
        mount["统一资产挂载层\n/_notist/pkgs/&lt;pkg-slug&gt;/...\n(notist-ssg + notist lsp)"]
    end

    builtin --> resolver
    path --> resolver
    git --> resolver
    manifest --> resolver
    resolver --> pkg
    pkg --> core
    pkg --> mount
"""#)

---

## 2. 三种平等的依赖来源

### 2.1 `Builtin`（统一内置包 `notist` 与可注入虚拟子模块，WASM 安全）

所有内置能力统一归属单一的保留内置包 **`notist`**（规范 `PackageId` 为 `"notist"`，免清单声明即可直接访问，且禁止第三方包将 `[package].name` 或 `[dependencies]` 键声明为 `"notist"`）：

- **核心语言 prelude：`notist` 根命名空间**：类比 Rust `core`，提供内置标量/内容构造器（`heading`、`para`、`math`、`data`、`read_json` 等）与基础类型方法；所有 `.not` / `.md` 默认可用，也可通过 `notist.*` 显式限定（不引入多余的 `notist/core` 中间层）。
- **可注入的虚拟子模块挂载机制（`notist-core` 零下游耦合）**：
  - `notist-core` 本身**不硬编码任何 SSG 或 Book 协议定义**，仅在 `"notist"` 包上提供纯内存的虚拟 `.not` 文件挂载接口（`PackageImportContext::mount_notist_modules` / `Engine::with_notist_modules` / `WorkspaceSession::mount_notist_modules` / `load_package_graph_with_notist_modules`）。
  - 下游工具按需将自己的轻量 POD `struct` 协议挂载到 `"notist"` 包树中。例如 **`notist-ssg`** 拥有并注册以下两个虚拟子模块（`notist-cli` 与 `notist lsp` 同样自动挂载它们）：
    - `notist/ssg` → `ssg/lib.not`（定义 `struct Page { title: String = "", template: String = "", draft: Bool = false }`，规范 `TypeId` 为 `notist/ssg/lib.not::Page`）；
    - `notist/ssg/book` → `ssg/book.not`（定义 `struct Collapsed;`，规范 `TypeId` 为 `notist/ssg/book.not::Collapsed`）。
  - 写作端无需在 `Notist.toml` 声明依赖即可直接导入：
    ```markdown
    #import "notist/ssg": Page
    #import "notist/ssg/book": Collapsed

    @!Page { title: "包与组件系统" }
    ```
- **官方组件包不硬编码进编译器**：`pele`、`mermaid`、`shader`、`katex` 等重型/富交互组件包**保留在 Workspace / Git 仓库中**作为普通外部包分发，不内置进 `notist` 二进制，确保组件演进与编译器发布节奏完全解耦。

### 2.2 `path`（本地路径与 Nix Flake）

用于 monorepo 开发、本地调试以及 Nix 不可变构建：

```toml
[dependencies]
pele = { path = "../modules/pele" }
theme-kit = { path = "/nix/store/xxxx-notist-theme-kit" }
```

- 相对路径相对于**声明该依赖的 `Notist.toml` 所在目录**解析；
- 支持只读的 Nix Flake `/nix/store/...` 路径；
- **实时直读、不做缓存拷贝**：修改本地依赖中的 `.not` 或 `components/` 后立即生效，无需重新 fetch。

### 2.3 `git`（去中心化远程依赖）

无需任何中心包仓库，直接以 Git 仓库作为分发载体，并采用 Cargo 风格的 **Workspace 成员自动发现**：

```toml
[dependencies]
# 1. 从多包 Workspace 仓库按包名自动发现 `pele`
pele = { git = "https://github.com/AzurIce/notist", tag = "v0.2.0" }

# 2. 本地重命名：本地以 `diag` 导入，但目标包仍是仓库中的 `pele`
diag = { package = "pele", git = "https://github.com/AzurIce/notist", tag = "v0.2.0" }

# 3. 非 Workspace 仓库回退：显式指定子目录
legacy = { git = "https://example.com/team/widgets", rev = "a1b2c3d4...", subdir = "packages/legacy" }
```

- **版本锚点**：`rev`、`tag`、`branch` 三选一且互斥（未指定时默认跟踪远端默认分支并在 `Notist.lock` 中锁定精确 commit）。
- **Workspace 成员发现**：拉取仓库后先检查根目录 `Notist.toml` 的 `[workspace].members`（以及根 `[package]`），按 `package.name` 匹配目标包；仅当目标仓库不含 Workspace 声明或显式指定时，使用 `subdir` 回退定位。
- **系统 `git` CLI + 全局缓存**：原生层直接调用系统 `git` CLI（天然复用用户已配置的 SSH key、credential helper、代理与企业内网鉴权），统一缓存至 `$XDG_CACHE_HOME/notist/git/<url-hash>/`（未设置 `XDG_CACHE_HOME` 时回退 `~/.cache/notist/git/<url-hash>/`）。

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

- 默认命名空间别名推导：对于 `import "pele";`、`import "notist/ssg";`、`import "notist/ssg/book";` 或 `import "ui/layout/grid";`，未写 `as` 时统一取最后一段名称（`pele`、`ssg`、`book`、`grid`）。
- 导出成员（函数、POD `struct`、原子组件声明、关联类型方法）遵循与包内模块完全一致的语义。

### 3.2 规范 `PackageId` 规则

`PackageId` 是包在全局语义图中的唯一规范身份，**与调用方在 `[dependencies]` 中起的本地别名完全无关**：

| 来源 | 规范 `PackageId` 格式 | 示例 |
| :--- | :--- | :--- |
| `Builtin` | 唯一规范身份 `notist` | `notist`（子模块挂载于 `notist/ssg/lib.not`、`notist/ssg/book.not` 等） |
| `git` | `git+<normalized_url>#<package.name>`（无 `[package]` 走 `subdir` 时为 `#<subdir>`） | `git+https://github.com/AzurIce/notist#pele` |
| `path` | `path+<canonical_local_id>`（Workspace 内为相对根路径，外部为规范路径标识） | `path+modules/pele` |

URL 规范化会统一剥离末尾 `.git` 与多余 `/`、小写协议与主机名，确保 `https://github.com/AzurIce/notist.git` 与 `https://github.com/AzurIce/notist` 生成同一个 `PackageId`。

### 3.3 跨仓库 `TypeId` 与 `CustomNode` 身份稳定性

正因为 `PackageId` 与本地别名解耦：

- **POD `struct` 名义身份 `TypeId`**：锚定为 `<PackageId>/<module_rel_path>::<StructName>`（例如 `notist/ssg/lib.not::Page`、`notist/ssg/book.not::Collapsed`、`git+https://github.com/AzurIce/notist#pele/lib.not::DiagramTheme`）。
- **原子组件 `CustomNode` 身份**：同样锚定在 `PackageId` 与包内模块路径上。
- 即使包 A 以 `pele` 引入、包 B 以 `diag = { package = "pele", ... }` 重命名引入，两处构造的 `Data::Struct` 拥有完全相同的 `TypeId`（`==`、`.attrs<T>()`、JSON `$type` 均无缝互通），且 `CustomNode` 映射到同一个 Web Component 定义。

### 3.4 包模块中的 `Path`（`p"..."`）定义点锚定与按需发布

`ResourcePath` 按**词法定义点**显式区分两种逻辑根：`ResourceRoot::Workspace`（消费方工作区根）与 `ResourceRoot::Package(PackageId)`（定义所在包的独立逻辑根），使所有包在 `Builtin`、`path`、`git` 与 WASM 环境下完全自包含且同构：

- **定义点锚定（含包内 `p"/..."`）**：
  - 在消费方工作区文件（如 `docs/page.md`）中，`p"./banner.png"` 锚定为 `Workspace("docs/banner.png")`，`p"/assets/logo.png"` 锚定为 `Workspace("assets/logo.png")`；
  - 在规范包模块（如 `git+https://...#foo/sub/mod.not`、`path+vendor/foo/lib.not`、`notist/ssg/lib.not`）中，`p"./icon.png"` 锚定为 `Package { package: foo, rel: "sub/icon.png" }`，**`p"/assets/logo.png"` 同样锚定为该包自身根下的 `Package { package: foo, rel: "assets/logo.png" }`**（绝不会静默穿透窥探消费方 Workspace；若包函数需要操作消费方工作区文件，应由调用方通过 `Path` 参数传入）；
  - 逃逸所属逻辑根（如包内 `p"../../outside.png"`）静态报错 `PathError::EscapesRoot`；`.join(rel)` 始终保持接收者的逻辑根不变；`==`/`!=` 同时比较逻辑根与相对路径（`Workspace("logo.png") != Package(foo, "logo.png")`）。
- **包内纯内存数据读取**：当 `read_json(Path)` / `read_text(Path)` 收到 `ResourceRoot::Package(foo)` 路径时，`notist-core` 直接从 `foo` 的内存 `FileTree` 读取，零文件系统依赖且 100% 兼容 WASM；收到 `ResourceRoot::Workspace` 路径时仍委托给宿主 `DataHost`。
- **按需资产发布与 URL 改写**：当文档或组件经 `image(p"...", alt)`、`link(p"...")[...]`、`CustomValue::Path` 或 `Data::Path` 引用 `Package { package: foo, rel }` 时，`notist-ssg` 与 `notist html` 仅从 `foo` 的 `FileTree` 精准拷贝该被引用的单个文件至 `_notist/pkgs/<pkg-slug>/<rel>`（与 `components/` 共用包相对布局，绝不碰撞且不泄漏 `tests/`、`README.md` 或仅用于构建期 `read_json`/`read_text` 的数据文件），并通过 `RenderHooks::resolve_path` 改写 HTML URL；`WorkspaceSession` 与 `notist lsp` 直接针对 `foo` 的 `FileTree` 校验包内路径存在性，并在 `notist/renderDocument` 预览中解析至 `<assetBaseUrl>/_notist/pkgs/<pkg-slug>/<rel>`。

---

## 4. Workspace、`Notist.lock`、传递依赖与离线 LSP

### 4.1 统一 `Notist.toml` 清单

`notist-cli` 与 `notist-ssg` 共用同一个 `Notist.toml` 清单解析模块，彻底消除多处重复解析与字段漂移：

```toml
[workspace]
members = ["docs", "modules/pele", "modules/mermaid"]

[package]
name = "my-docs"

[dependencies]
pele = { git = "https://github.com/AzurIce/notist", tag = "v0.2.0" }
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
title = "My Docs"
content = "docs"
```

- `[workspace]`：声明多包工作区成员列表（各成员独立拥有自己的 `Notist.toml` 与 `[dependencies]`）。
- `[package]`：声明当前包规范名 `name`（ASCII 字母、数字、`-`、`_`）。
- `[dependencies]`：声明本包的 `path` / `git` 直接依赖。
- `[[component]]`：可选，极简覆写需要自定义路径的 Web Component（见第 5 节）。
- `[[extensions]]`：声明编译期替换规则（`imports` 同时支持包名与相对路径）。
- `[site]`：可选，供 `notist-ssg` 读取的站点配置。

### 4.2 极简 `Notist.lock`

整个 Workspace 根目录共享**唯一一份 `Notist.lock`**，只承担一个清晰职责——将每个 `(normalized git url, ref)` 精确锁定到 **40 位 Git commit SHA**：

```toml
version = 1

[[git]]
url = "https://github.com/AzurIce/notist"
ref = { tag = "v0.2.0" }
rev = "0123456789abcdef0123456789abcdef01234567"
```

- **不引入 SemVer SAT 求解器**：去中心化模型下版本锚点由用户显式固定在 `tag` / `rev` / `branch`，锁文件结构线性、可读、合并冲突极易解决；
- `Builtin` 与 `path` 依赖不写入 `Notist.lock`。

### 4.3 传递依赖与隔离规则

- **允许传递依赖**：包 A 依赖包 B，包 B 依赖包 C 时，解析器递归装配完整依赖图。
- **每包本地别名隔离**：包 A 的 `[dependencies]` 别名表仅在解析包 A 内部文件时生效，包 B 的依赖别名绝不向包 A 泄漏，彻底避免幽灵依赖（phantom dependencies）。
- **循环依赖检测**：依赖解析阶段维护访问栈，若检测到包级环依赖（如 `A -> B -> A`），直接报错并打印完整环路径。
- **缓存与内存去重**：若多个包引用了同一 `(git url, commit sha)`，磁盘缓存只检出一份，内存 `FileTree` 通过 `Arc` 共享。

### 4.4 离线优先的 LSP 与网络同步控制

#pele.diagram(r#"""
flowchart LR
    subgraph cli["显式网络同步 (CLI)"]
        fetch["notist fetch\n按 Notist.toml / Notist.lock 预拉取"]
        update["notist update\n刷新 branch/tag -> 新 SHA 写入 Notist.lock"]
        offline["--offline\n严格禁用网络（Nix / CI / 离线环境）"]
    end

    cache[("全局 Git 缓存\n$XDG_CACHE_HOME/notist/git/&lt;url-hash&gt;/")]

    subgraph lsp["notist lsp / 编辑器实时预览"]
        read["只读本地缓存 + path + Builtin\n绝不在输入期发起网络请求"]
        diag["缓存缺失 -> 产出可执行诊断\n提示运行 `notist fetch`"]
    end

    fetch -->|"git fetch / checkout"| cache
    update -->|"更新锁表并拉取"| cache
    cache -->|"只读快照"| read
    read -.->|"缺失条目"| diag
    offline -.->|"仅走缓存"| cache
"""#)

- **LSP 零网络阻塞**：`notist lsp` 与编辑器内嵌预览（Celestite / VSCode）**永远只读取本地缓存、`path` 与 `Builtin`**，绝不在 `didOpen` / `didChange` 时触网。若依赖尚未拉取，返回明确的静态诊断提示用户执行 `notist fetch`。
- **CLI 网络边界**：
  - `notist fetch`：根据 `Notist.toml` 与现有 `Notist.lock` 拉取所有缺失的 Git 依赖（如无 `Notist.lock` 则生成之）；
  - `notist update`：重新解析远端 `branch` / `tag` 引用，更新 `Notist.lock` 中的 40 位 SHA 并同步缓存；
  - `--offline`：所有子命令均支持，强制关闭任何网络 IO（适合离线开发与 Nix 纯沙箱构建）。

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
- **资产根边界清晰**：整个 `components/` 目录树会整体挂载为该包的 Web 资产根，因此组件内部可以自然使用原生 ESM 相对导入（如 `import { render } from "../shared.js"` 或 `./worker.js`）；与此同时，包根下的 `tests/`、`README.md`、`src/` 等非 Web 目录完全隔离，绝不泄漏到站点输出或预览服务中。

### 5.2 极简显式覆写：`[[component]]`

当某个组件由外部构建工具（如 Vite / esbuild / wasm-pack）编译产出到 `dist/` 等非 `components/` 目录时，可通过 `Notist.toml` 中的 `[[component]]` 显式声明覆写：

```toml
[[component]]
name = "bar"
path = "dist/bar.js"
```

V1 刻意将 `[[component]]` 限制为**仅 `name` 与 `path` 两个字段**（明确**不提供** `autocomponents`、`module`、`export` 等冗余开关）：

- **`name` 匹配导出组件名**：`name` 对应包入口 `lib.not` 中导出的外部原子组件声明名；
- **同名覆写**：若 `components/` 下同时存在自动发现的同名 `bar`，以 `[[component]]` 中的显式条目为准；
- **缺失即硬错误**：`path` 指向的文件在 `FileTree` 中不存在时直接报错，不做静默回退；
- **父目录随行挂载**：`path` 所在的父目录（例如 `dist/`）会作为该组件的资产目录一并打包/挂载，确保 `dist/bar.js` 引用的同目录 chunk、`.wasm` 或 `.css` 资源保持有效相对路径。

### 5.3 统一资产挂载前缀与确定性标签名

为保证文档在静态站（`notist-ssg`）与编辑器实时预览（`notist-cli lsp` / Celestite / VSCode）中的行为 100% 一致，两端共用**同一套资产 URL 空间与标签派生规则**：

1. **统一挂载前缀**：
   ```text
   /_notist/pkgs/<pkg-slug>/<asset-rel-path>
   ```
   - 例如 `pele` 包的 `components/diagram/index.js` 挂载在 `/_notist/pkgs/<pele-slug>/components/diagram/index.js`，同目录共享模块挂载在 `/_notist/pkgs/<pele-slug>/components/shared.js`，原生 ESM 相对导入在 SSG 静态产物和 LSP 本地预览服务下完全一致。
   - `<pkg-slug>` 由规范 `PackageId` 确定性生成（可读包名 + 短哈希后缀，避免不同仓库同名包在挂载路径上冲突）。
2. **确定性 Custom Element 标签名**：
   - 标签名由 **`PackageId + name`** 确定性派生（格式形如 `notist-<pkg-slug>-<kebab-name>`，满足 HTML Custom Elements 必须包含连字符且仅含小写 ASCII / 数字 / `-` 的规范）；
   - 两个不同仓库的包同时导出 `fn diagram(...) -> Block;` 时，因为 `PackageId` 不同，派生出的自定义元素标签与挂载路径均完全隔离，绝不在浏览器 `customElements.define(...)` 时冲突。

---

## 6. 分阶段实施路线图

| 阶段 | 范围与核心交付物 | 关键验证标准 |
| :--- | :--- | :--- |
| **Phase 1：统一清单与纯内存内核抽象** | 抽取共享 `Notist.toml` 解析模块（统一 `notist-cli` 与 `notist-ssg`）；在 `notist-core` 引入 `PackageId`、`FileTree`、`Package`、`PackageResolver` trait 与基于包边界的模块图解析 | `notist-core` 保持零 FS/网络依赖且通过 `wasm32-unknown-unknown` 编译检查 |
| **Phase 2：统一 `notist` 内置包、子模块解析与 `path` 依赖** | 在 `notist-core` 提供统一 `"notist"` 虚拟子模块挂载与全包通用 `<pkg>/<subpath>`（`.not` / `/lib.not` 歧义检测）解析；由 `notist-ssg` 拥有并挂载 `notist/ssg` 与 `notist/ssg/book`；支持 `[dependencies]` `path` 解析（含 Nix 只读路径）；将 `Data::Struct` `TypeId` 与 `CustomNode` 锚定到规范 `PackageId` | `notist-core` 零 SSG/Book 硬编码；跨别名/重命名导入同一包产出一致 `TypeId` 与 `CustomNode`；`path` 依赖修改即时生效 |
| **Phase 3：`git` 依赖、`Notist.lock` 与离线控制** | 实现系统 `git` 拉取、Cargo 风格 Workspace 成员发现、`subdir` 回退、`$XDG_CACHE_HOME/notist/git/<url-hash>/` 全局缓存；实现 Workspace 共享 `Notist.lock`、传递依赖别名隔离与环检测；新增 `notist fetch` / `notist update` / `--offline` | 离线模式与 `notist lsp` 零网络请求；缓存缺失产出清晰诊断；重复依赖共享单份缓存 |
| **Phase 4：Web Component 自动发现与统一挂载** | 实现 `components/<name>.js` & `components/<name>/index.js` 自动发现、歧义报错与 `[[component]]` 极简覆写；在 `notist-ssg` 与 `notist-cli lsp` 统一挂载 `/_notist/pkgs/<pkg-slug>/...` 并启用 `PackageId + name` 确定性标签名 | SSG 静态站与 LSP 实时预览加载同一套 ESM 路径；`tests/`/`README.md`/`src/` 零泄漏；同名跨包组件零冲突 |
| **Phase 5：官方组件包迁移与生态收尾** | 将官方组件包（`pele`、`mermaid`、`shader`、`katex`、`grammar`、`typst`）迁移为标准 `Notist.toml` + `components/` 包结构并独立发布至 `AzurIce/notist-components`，主仓库通过 `[dependencies]` 与 `Notist.lock` 消费并移除旧 `modules/`；更新示例与文档 | 全仓库 `cargo test` 与文档站构建通过，文档内 `#import "pele"` / `#import "grammar"` / `#import "notist/ssg/book"` 端到端可用 |
