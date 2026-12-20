# Notist

Notist 是基于前端无关内容树 IR 的文档工具链，内置 Markdown（`.md`）文档前端与 `.not` 编程模块，由纯库内核 `notist-core`、统一门面 `notist`、静态站点库 `notist-ssg` 与命令行工具 `notist` 驱动。

[Node-API 绑定](bindings/node/README.md) 供 Node.js 和 Bun 读取求值后的文档树、分块 HTML、组件与资源。

```sh
cargo run -p notist-cli -- check docs/
cargo run -p notist-cli -- build
cargo run -p notist-cli -- serve
```

仓库文档与示例站点配置位于根目录 `Notist.toml`（默认输出至 `notist-output/<package>/`），可使用 `-p <package>` 或 `--workspace` 构建与预览工作区中的各个站点。

## 幻灯片与单页 HTML

```sh
notist slide dev examples/slide/talk.md 0
notist slide build examples/slide/layouts.md dist/layouts.html
notist slide build examples/slide/talk.md dist/slides.html
notist html examples/slide/talk.md --out-dir dist/page
```

顶层分隔线（上下留空行的 `---`）分页。示例 `examples/slide/layouts.md` 演示自定义主题、六种布局与可嵌套的 `Columns`。

预览命令在终端输出本机地址。浏览器可直接打开导出的 `dist/slides.html`，目录版 `dist/page` 通过静态 HTTP 服务访问。两种导出都使用 CLI 内嵌的 Rust Rolldown，无需安装 Node.js、Bun 或 Node-API 绑定。详见[分页、离线组件与预览](docs/slides.md)。
