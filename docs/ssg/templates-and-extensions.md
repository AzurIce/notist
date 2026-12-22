# 模板、样式与站点扩展

除内置主题外，你可以用 Tera 模板、Sass 样式与外部命令扩展深度定制静态站点的结构与生成内容。

## Tera 模板上下文

站点 `templates/` 目录下的 `.tera` 文件会按相对文件名覆盖主题中的同名模板（默认入口为 `page.tera`）。渲染每页时模板可访问以下变量与函数：

| 符号 | 说明 |
| :--- | :--- |
| `page` | 当前页面对象：`route`、`title`、`description`、`attrs`、`headings`、`html`、`directory`、`ancestors`、`root` |
| `site` | 站点全局对象：`title`、`base_url`、`pages`、`directories`、`params`（`[site.params]` + `-D`）、`data`（`data/` 目录 + 扩展注入） |
| `assets` | 页面引用的构建资产：`highlight`、`styles`、`scripts`、`components`（用到 Web Component 时存在） |
| `url(path=..., relative_to=...)` | 按 `base_url` 生成链接；`base_url = "relative"` 或传入 `relative_to` 时计算相对路径 |
| `to_json` / `json_encode` | 序列化为 JSON 并转义 `</` 为 `<\/`，可安全嵌入 `<script type="application/json">` |
| `highlight(lang=...)` | 复用构建期代码高亮器输出 `<span class="z-...">` HTML |

示例 `templates/page.tera`：

```tera
<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <title>{{ page.title }} · {{ site.title }}</title>
  <link rel="stylesheet" href="{{ url(path='style.css') }}">
</head>
<body>
  <main>{{ page.html | safe }}</main>
  {% if assets.components %}<script type="module" src="{{ assets.components }}"></script>{% endif %}
</body>
</html>
```

## 静态资源、数据与 Sass

- `static_dir`（默认 `static/`）：原样复制到输出根目录；
- `data`（默认 `data/`）：目录下的 `.toml` 与 `.json` 按无后缀相对路径注入 `site.data`；
- `sass`（默认 `sass/`）：顶层 `.scss` / `.sass` 文件自动编译为同名 `.css` 输出，下划线开头的 `_partial.scss` 仅作为导入输入。

## 站点扩展（`[site.extensions.<name>]`）

`notist-ssg` 允许在单次构建的两个清晰边界挂载扩展（每次构建启动一个独立子进程，通过 stdin/stdout 交换 JSON Lines 事件，不污染跨次构建状态）：

1. **`before_compile`**：在 `notist-core` 编译之前运行，可增删改文档集合（`documents`），或注入内存虚拟数据文件（`data_files`）。
2. **`before_template`**：在全部页面渲染为 HTML 后运行，可读取只读页面列表、向 `site.data` 写入聚合数据（如导航、分类、搜索索引），或贡献额外输出文件（`files`）。

在 `Notist.toml` 中声明外部命令扩展：

```toml
[site.extensions.examples]
command = ["python3", "examples.py", "project/Cargo.toml"]
watch = ["project"]
```

- `watch` 声明的目录或文件在 `notist ssg serve` 下变更时会自动触发重建；
- 配置多个扩展时默认按名称字典序执行，也可通过 `[site]` 下的 `extension_order = ["a", "b"]` 显式指定顺序；
- **虚拟数据文件（`data_files`）**：扩展在 `before_compile` 响应中返回的 `data_files` 会叠加为只读内存覆盖层，`.not` 模块中的 `read_text` / `read_json` 优先读取它们，无需落盘，也不会发布到输出目录。

完整可运行范例见仓库 `examples/ssg-extensions/`（在仓库根目录运行 `notist ssg serve -p ssg-extensions`）。
