# Notist

Notist 是基于前端无关内容树 IR 的文档工具链，内置 Markdown（`.md`）文档前端与 `.not` 编程模块，由纯库内核 `notist-core` 驱动，核心命令行工具为 `notist`，静态站点生成器独立为 `notist-ssg`。

- [Documentation](docs/README.md)：语法、内置函数、IR、模块与工具使用。
- [Notist CLI 与 LSP](docs/cli.md)：核心文档检查、AST/IR 检视、查询、单页 HTML 导出、LSP，以及独立的 `notist-ssg`。
- [配置参考](docs/configuration.md)：`notist-ssg.toml` 扁平站点配置与 `Notist.toml` 声明替换。
- [Notist Book](docs/book.md)：书籍阅读结构、README 路由、`SUMMARY.md`、主题与本地预览。
- [Notist SSG](docs/ssg/README.md)：目录映射、站点模板、主题资源与网站构建。
- [独立站点组织](docs/packages.md)：单站点 `notist-ssg.toml` 配置与多站点目录组织。
- [本地模块](docs/modules.md)：相对路径 import、词法命名空间与组件资源。

```sh
cargo run -p notist-cli -- check docs/
cargo run -p notist-ssg -- build
cargo run -p notist-ssg -- serve
```

仓库文档站点的配置位于根目录 `notist-ssg.toml`，默认输出至 `notist-output/notist/`；独立站点示例位于 `examples/site/notist-ssg.toml` 与 `examples/ssg-extensions/notist-ssg.toml`，可通过 `--config` 指定构建或预览。
