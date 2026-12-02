# Notist

Notist 是基于前端无关内容树 IR 的文档工具链，内置 Markdown（`.md`）文档前端与 `.not` 编程模块，由纯库内核 `notist-core`、统一门面 `notist`、静态站点库 `notist-ssg` 与命令行工具 `notist` 驱动。

```sh
cargo run -p notist-cli -- check docs/
cargo run -p notist-cli -- build
cargo run -p notist-cli -- serve
```

仓库文档与示例站点配置位于根目录 `Notist.toml`（默认输出至 `notist-output/<package>/`），可使用 `-p <package>` 或 `--workspace` 构建与预览工作区中的各个站点。
