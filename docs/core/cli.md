# CLI、单页 HTML 与 LSP

`notist` 单一可执行文件聚合了核心语言工具链、单页 HTML 导出、求值接口、包管理、LSP，以及 `notist ssg` 子命令域（幻灯片功能由独立包 `notist-slides` 提供）。

## 顶层核心命令

| 命令 | 说明 |
| :--- | :--- |
| `notist check [file\|dir]` | 使用与 `notist lsp` 同源的静态分析器校验单文件或目录（按所属 `Notist.toml` 自动分组；默认 `.`） |
| `notist html <file> [--out-dir <dir>] [--portable] [--bundle <esm\|iife>]` | 导出单页 HTML 与已用组件目录（默认 `target/notist-html`；加 `--portable` 可直接 `file://` 打开） |
| `notist fetch` | 拉取 `Notist.toml` 声明的 Git 依赖并写入/补全 `Notist.lock` |
| `notist update [packages...]` | 刷新 Git 依赖提交并原子重写 `Notist.lock`（拒绝 `--offline`） |
| `notist lsp` | 通过 stdio 启动多项目隔离 Language Server |
| `notist cst <file>` | 打印无损 CST |
| `notist core <file>` | 打印诊断与符号；加 `--eval` 求值文档或 `.not` 的 `main` |
| `notist json <file>` | 输出包含诊断、符号与求值内容树的 JSON |
| `notist eval <file>` | 输出无损 Wire IR、渲染清单与宿主机路径映射 JSON（供 `notist-slides` 等下游工具消费） |
| `notist query <file> <selector>` | 按 `id:` / `tag:` / `ctor:` / `function:` / `level:` 查询求值后的内容节点 |
| `notist ssg <build\|serve>` | 静态站点构建与本地热重载预览，见[SSG 概览与 CLI](../ssg/README.md) |

## 全局选项与构建计时

- `--config <path>`：显式指定 `Notist.toml`，跳过自动向上发现。
- `--offline`：严格禁用网络 Git 命令，仅读取本地缓存与 `Notist.lock`。
- `-v` / `--verbose`：在 stderr 打印树状阶段进度。
- `--timings[=html,json]`：记录各阶段耗时并在 `target/notist-timings/` 输出离线时间线报告（`notist ssg serve --timings` 则在内存提供 `/_notist/timings` 页面；`lsp` 不支持）。

## 单页 HTML 与离线组件打包

```sh
notist html examples/structured-data/page.md --out-dir dist/page
notist --offline html examples/structured-data/page.md --out-dir dist/page --portable
```

- 输出目录包含 `index.html`、按需引用的图片/包资源、`_notist/page.js`（仅当页面使用了组件时生成）与 `_notist/html-manifest.json`（用于重复构建时安全清理过期托管产物，不误删无关文件）。
- 默认 `--bundle esm` 输出原生 ES Module（需通过静态 HTTP 服务访问）；加上 `--portable`（等价于 `--bundle iife`）时会将组件打包为单个经典 IIFE 脚本并输出 `<script defer src="./_notist/page.js"></script>`，可直接通过 `file://` 打开。
- `notist html` 与 `notist ssg build --bundle esm|iife` 共用 CLI 内嵌的 Rust Rolldown 打包器，无需安装 Node.js 或 Bun：
  - 仅打包实际用到的组件入口与依赖，支持静态导入、字面量动态导入及相对模块解析的 `new URL("./asset", import.meta.url)`；
  - JS Worker 入口递归打包，Wasm 与二进制资产转为 data URL；包组件导入应位于 `components/` 或 `[[component]]` 入口的资产目录内；
  - 打包器不联网拉取远端 JS；内置了 `https://cdn.jsdelivr.net/npm/pele@1.9.0/dist/pele.js` 对应的 Pele 1.9.0；其他 HTTP(S) 模块可通过环境变量 `NOTIST_IMPORT_MAP` 指定本地 JSON 映射文件（形如 `{"https://example.org/widget.js":"./widget.js"}`，显式映射优先于内置项）。

## LSP 语言服务

`notist lsp` 同时支持 `.md`、`.markdown` 与 `.not`，按所属项目隔离会话，并始终运行在零网络 `CacheOnly` 模式：

- **标准 LSP 能力**：未保存编辑实时诊断、文档大纲与工作区符号、Hover（类型与泛型 `where` 签名）、跨文件定义跳转与引用、重命名（自动拒绝修改只读 Git 缓存与内置模块）、语义高亮、签名提示与类型感知补全。
- **编辑器预览协议**：提供 `notist/editorDecor`、`notist/evalWidgets`、`notist/renderDocument`、`notist/readPackageAsset`（白名单资产读取）与 `notist/readVirtualDocument`（只读查看 `notist-git://` 与 `notist-builtin://` 源码）。
