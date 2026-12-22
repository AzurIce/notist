# 静态站点生成（SSG）

`notist ssg` 将一组 `.md` 文档与 `.not` 模块编译为静态站点，统一完成全站链接与 `#anchor` 校验、按需资源拷贝、Web Component 打包、Sass 编译与 Tera 模板渲染。

## 快速开始：从两页建起一个站点

在新目录中创建 `Notist.toml`：

```toml
[package]
name = "guide"

[site]
title = "河流手册"
content = "docs"
theme = "builtins.book"
directory_urls = true

[site.extensions.builtins.book]
select = true
```

新建 `docs/index.md` 与 `docs/river.md`，并在 `docs/SUMMARY.md` 中声明阅读顺序：

```markdown
# Summary

- [首页](index.md)
- [河道](river.md)
```

构建与本地预览：

```sh
notist ssg build
notist ssg build --portable --out-dir notist-output/guide-portable
notist ssg serve
```

- 默认输出在 `notist-output/guide/`：`index.html` 与 `river/index.html`；
- 加上 `--portable` 会以离线直开预设构建（`base_url = "relative"`、`directory_urls = false`、`bundle = "iife"`），生成的目录可直接通过浏览器 `file://` 打开（含跨层级跳转与 Web Component 渲染）；
- 正文链接使用源文件的相对路径，构建时自动改写为发布 URL 并校验目标与标题锚点；
- 在 Notist 仓库根目录，运行 `notist fetch` 后即可用 `notist ssg build` 构建本手册，或用 `notist ssg build -p notist-site` 构建 `examples/site`。

## SSG CLI 命令与选项

`notist ssg` 下的 `-j` / `--jobs` 与 `-D` / `--define` 对 `build` 和 `serve` 均生效：

| 命令与常用选项 | 作用 |
| :--- | :--- |
| `notist ssg build` | 构建当前包的站点（默认输出到 `notist-output/<package>/`） |
| `notist ssg build --workspace` | 构建当前 Workspace 中所有声明了 `[site]` 的包 |
| `notist ssg build -p <pkg>` | 选择指定 Workspace 包构建（可重复） |
| `notist ssg build --out-dir <dir>` | 覆写单包输出目录（相对当前工作目录） |
| `notist ssg build --portable` | 离线直开预设，等价于 `--base-url relative --directory-urls false --bundle iife`，产物可直接 `file://` 打开 |
| `notist ssg build --base-url <url\|relative>` | 覆写 `[site].base_url`（根路径、HTTP(S) URL 或 `relative`） |
| `notist ssg build --directory-urls <true\|false>` | 覆写 `[site].directory_urls`（`true` 为 `foo/index.html`，`false` 为扁平 `foo.html`） |
| `notist ssg build --bundle <raw\|esm\|iife>` | 覆写 `[site].bundle`（原样分散 ESM、离线打包 ESM 或经典 IIFE） |
| `notist ssg build --dry-run` | 完整装配并校验链接、图片与模板，不写入产物文件 |
| `notist ssg build --drafts` | 包含标注了 `@!Page { draft: true }` 的草稿页 |
| `notist ssg serve` | 启动内存构建与热重载预览服务（始终保持 `bundle = "raw"`，不受打包拖慢），监听文档、`.not`、模板、Sass 与包依赖变化 |
| `notist ssg serve -p <pkg>` | 预览指定 Workspace 成员站点 |
| `notist ssg serve --host <h> --port <p>` | 指定监听地址与端口（默认 `127.0.0.1`，自动尝试 `8000, 8001, ...`；`0` 选空闲端口） |
| `notist ssg serve --mount URL=DIR` | 将外部媒体目录按 URL 前缀直挂到预览服务（可重复，不参与 `build`、不复制、不监听） |
| `notist ssg serve --no-clear-screen` | 禁用重建清屏 |
| `-j <N>` / `--jobs <N>` | 限制并发构建 worker 数（默认使用可用 CPU 数） |
| `-D KEY=VALUE` / `--define KEY=VALUE` | 注入模板参数 `site.params.KEY`（可重复，覆盖 `[site.params]` 同名项） |

`notist ssg build` 覆写参数遵循严格线性优先级：`CLI 显式参数 > --portable 预设 > Notist.toml [site] > 默认值`。三原语与四种常见工作流的组合速查见[站点配置与页面元数据](configuration.md#正交构建原语与工作流速查)。

`notist ssg serve` 支持 `Range: bytes=...`（`200` / `206` / `416`）用于大媒体拖动播放；配合全局 `--timings` 可在浏览器访问 `/_notist/timings` 查看最近 20 次构建的时间线。

## 延伸阅读

- 完整 `[site]` 配置项与 `@!Page` 元数据：[站点配置与页面元数据](configuration.md)
- 书籍型侧边栏与 `SUMMARY.md`：[Book 主题与目录](book.md)
- Tera 模板上下文、Sass 与站点扩展：[模板、样式与站点扩展](templates-and-extensions.md)
- 通用分栏与居中排版：[通用排版（`layout`）](../core/layout.md)（站点中顶层 `---` 仍显示为水平分隔线）
