# 包、组件与声明替换

Notist 采用去中心化、类 Cargo 的包模型，通过 `Notist.toml` 与 `Notist.lock` 统一分发 `.not` 模块、类型化元数据 `struct`、原子组件声明与浏览器端 Web Component 脚本。

## `Notist.toml` 清单与三类依赖

```toml
[workspace]
members = ["examples/*"]

[package]
name = "my-docs"

[dependencies]
layout = { path = "packages/layout" }
pele = { git = "https://github.com/AzurIce/notist-components" }
diag = { package = "pele", git = "https://github.com/AzurIce/notist-components" }
```

- **内置包 `notist`**：免声明即可导入。核心默认内置 `notist/exp/agents`（`Human`、`Readonly`、`Note`）；启用 SSG 特性时额外挂载 `notist/ssg`（`Page`）与 `notist/ssg/book`（`Collapsed`）。
- **本地 `path` 依赖**：相对声明该依赖的 `Notist.toml` 解析，零缓存拷贝，LSP 和 `ssg serve` 自动跟踪其 `.not`、数据文件与组件变化。
- **远程 `git` 依赖**：直接调用系统 `git`，自动发现仓库的 `[workspace].members`，并锁定 40 位精确提交到工作区根的 `Notist.lock`。

```sh
notist fetch              # 拉取全部 Git 依赖并生成/补全 Notist.lock
notist update             # 刷新 branch/tag 到最新提交并原子更新锁文件
notist update pele        # 仅更新指定依赖别名
notist --offline check    # 严格离线模式，仅使用本地缓存与锁文件
```

> `notist lsp` 与 `notist slide` 始终采用离线解析，新增或修改 Git 依赖后请先运行 `notist fetch`。

## 导入包与子模块

```notist
import "pele";                     // 入口 lib.not，默认别名 pele
import "theme-kit" as theme_kit;   // 含 `-` 的包名必须显式写 as
import "ui/cards" as cards;        // 自动查找 cards.not 或 cards/lib.not（并存时报歧义）
import "notist/exp/agents": Human, Readonly, Note;
```

包内书写的 `p"/..."` 与 `p"./..."` 始终锚定在**该包自身根**，不会窥探消费方工作区；被页面引用的包资源会按需发布到 `/_notist/pkgs/<pkg-slug>/...`，未引用的 `tests/`、`README.md` 与内部构建数据不会泄露。

## 编写与发现 Web Component

在包内声明无函数体的原子组件（如 `lib.not` 中的 `fn card(title: String)[body: Block] -> Block;`），再把配套浏览器模块放进 `components/` 目录即可零配置自动发现：

```text
my-pkg/
├── Notist.toml
├── lib.not
└── components/
    ├── shared.js          # 可被同包组件以相对路径导入
    ├── badge.js           # 单文件组件 -> 绑定 badge
    └── card/
        └── index.js       # 目录组件 -> 绑定 card
```

若组件由外部构建工具产出到非 `components/` 目录，可用 `[[component]]` 覆写：

```toml
[[component]]
name = "card"
path = "dist/card.js"
```

在浏览器端，数据参数映射为 `notist-<kebab-name>` 属性（布尔 `true` 为存在属性，`false`/`Unit` 省略），默认内容槽 `[body: ...]` 直接进入 `<slot></slot>`，具名内容参数进入 `<slot name="...">`。完整契约见[`notist-html` 渲染与 Slot ABI](../reference/html-mapping.md)。

## 编译期声明替换（`[[extensions]]`）

在 `Notist.toml` 中通过 `[[extensions]]`（`kind = "replace"`）可将内置 `notist.*`（例如数学公式 `notist.math`）或任意模块的同签名函数重绑定为自定义实现，作用于 `check`、`html`、`ssg`、`slide` 与 `lsp` 全链路：

```toml
[dependencies]
katex = { git = "https://github.com/AzurIce/notist-components" }

[[extensions]]
kind = "replace"
imports = { katex = "katex" }
from = "notist.math"
to = "katex.math"
```

- `imports` 支持依赖包名或相对路径，内置命名空间 `notist` 无需显式声明；
- 编译器静态校验两端签名（类型参数、值参数、返回类型与 `where` 约束）完全相容；
- 替换目标函数内部仍可直接调用原声明实现装饰包装，不会触发自递归。

底层 `PackageId` 规则、离线缓存矩阵与 `PublishPlan` 细节见[包与组件系统规范](../reference/packages.md)。
