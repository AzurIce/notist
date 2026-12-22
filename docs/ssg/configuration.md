# 站点配置与页面元数据

静态站点配置直接写在包清单 `Notist.toml` 的 `[site]` 表下，所有相对路径均以该 `Notist.toml` 所在目录为基准。

## `[site]` 配置字段

| 字段 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `title` | `"Site"` | 站点标题，暴露为 `site.title` |
| `base_url` | `"/"` | 站点根路径（`/docs`）、完整 `http(s)://...` 地址，或 `"relative"`（见下文） |
| `content` | `"content"` | 文档内容源目录 |
| `output` | `"public"`（Host 默认 `notist-output/<package>`） | 构建输出目录；CLI 可用 `--out-dir` 临时覆盖 |
| `theme` | 无 | 内置主题（如 `"builtins.book"`）或本地主题目录（含 `templates/`、`static/`、可选 `sass/`） |
| `templates` | `"templates"` | 站点自定义 Tera 模板目录（按相对文件名覆盖主题模板） |
| `template` | `"page"` | 默认页面模板名（不含 `.tera` 后缀） |
| `static_dir` | `"static"` | 原样复制到输出根目录的静态文件目录 |
| `data` | `"data"` | TOML / JSON 数据目录，按无后缀相对路径注入 `site.data` |
| `sass` | `"sass"` | 顶层 `.scss` / `.sass` 自动编译为 CSS（`_partial.scss` 仅作输入） |
| `styles` / `scripts` | `[]` | 额外引入到页面头部的样式与脚本路径列表 |
| `directory_urls` | `false` | 设为 `true` 时将页面映射为目录 URL（`foo/index.html`、链接 `foo/`）；设为 `false` 时输出扁平 `.html`（`foo.html`） |
| `bundle` | `"raw"` | 组件脚本打包形态：`"raw"`（原样分散 ESM）、`"esm"`（Rolldown 自包含离线 ESM）或 `"iife"`（Rolldown 经典 IIFE，兼容 `file://`）；`ssg serve` 始终保持 `"raw"` |
| `copy_content_assets` | `true` | 是否全量复制内容目录中的非文档资源；设为 `false` 时仅按需复制被显式引用的资源 |
| `include` / `exclude` | `["**"]` / `[]` | 内容目录相对路径 glob 过滤（在站点扩展之前生效） |
| `mounts` | `[]` | 通过 `[[site.mounts]]` 将外部目录挂载到站点内容路径下（字段：`source`、`path`） |
| `include_drafts` | `false` | 是否在构建中包含 `@!Page { draft: true }` 草稿页（也可用 `--drafts` 临时开启） |
| `extensions` | `{}` | 站点扩展表：`[site.extensions.builtins.<name>]` 或 `[site.extensions.<name>]` |
| `extension_order` | `[]` | 显式指定扩展执行顺序（须恰好列出全部已配置扩展名；默认按字典序） |
| `params` | `{}` | 构建期模板参数表 `[site.params]`，通过 `site.params` 读取，可被 `-D KEY=VALUE` 覆盖 |

## 正交构建原语与工作流速查

路由形态（`directory_urls`）、寻址基准（`base_url`）与组件脚本打包（`bundle`）是三个彼此独立的原语，既可写入 `[site]`，也可在 `notist ssg build` 时按需覆写（优先级：`CLI 显式参数 > --portable 预设 > Notist.toml [site] > 默认值`）：

| 工作流 | `base_url` | `directory_urls` | `bundle` | 典型命令 / 用途 |
| :--- | :--- | :--- | :--- | :--- |
| **本地热重载预览** | `"/"`（自动覆写） | 沿用配置 | `"raw"`（强制） | `notist ssg serve`（零打包开销，毫秒级热重载） |
| **常规 Web 部署（CDN / 根路径）** | `"/"` 或 `"/sub/"` / `"https://..."` | `true` | `"raw"` | `notist ssg build`（简洁目录 URL，原样输出原生 ESM） |
| **离线 / 内网 HTTP 托管** | `"/sub/"` 或 `"relative"` | `true` | `"esm"` | `notist ssg build --bundle esm`（离线自包含 ESM，脱离外网 CDN） |
| **本地 `file://` 双击直开 / 归档分发** | `"relative"` | `false` | `"iife"` | `notist ssg build --portable`（零根斜杠、零目录尾斜杠、经典 `<script defer>` 无 ESM CORS 拦截） |

### 相对 URL 模式（`base_url = "relative"`）

当需要将同一份产物部署到任意子路径或本地目录时，可将 `base_url` 设为 `"relative"`：

```toml
[site]
base_url = "relative"
```

此时模板中的 `url(path=...)` 会按当前页面的输出位置自动计算相对路径，`page.root` 提供当前页到输出根目录的前缀（根页 `./`，深层页 `../` 等）。

### 组件脚本打包（`bundle`）与 `--portable`

- `bundle = "raw"`（默认）：原样复制用到的组件文件并生成原生 ES Module 注册入口 `_notist/components.js`，构建最快，适合常规在线站点与热重载预览；
- `bundle = "esm"`：通过内嵌 Rust Rolldown 将全站用到的组件及其依赖、Wasm 资产与 Worker 打包成单个离线自包含 `_notist/components.js`，页面保留 `<script type="module">`；
- `bundle = "iife"`：打包成单个无 `import`/`export` 的经典 IIFE 脚本 `_notist/components.js`，模板改为输出 `<script defer src=".../_notist/components.js"></script>`，并在构建期对无法静态内联的外部 `fetch(...)` 或动态 `import.meta` 输出明确警告；
- `notist ssg build --portable` 等价于 `--base-url relative --directory-urls false --bundle iife`，无需修改 `Notist.toml` 即可产出可直接双击打开的便携目录；若还需微调单一项（如 `--portable --bundle esm`），显式 CLI 参数始终优先生效。

### 内容目录挂载（`[[site.mounts]]`）

```toml
[[site.mounts]]
source = "../shared-docs"
path = "shared"
```

挂载目录参与路由、链接检查与资源解析，可在不复制源文件的情况下聚合外部文档目录。

## 页面元数据：`notist/ssg` 的 `@!Page`

无需在 `[dependencies]` 中声明，启用 SSG 特性时可直接导入内置子模块 `notist/ssg`：

```markdown
#import "notist/ssg": Page

@!Page {
    title: "站点配置",
    description: "Notist.toml 的 [site] 配置参考与页面元数据",
    template: "page",
    draft: false,
}

# 站点配置
```

| `Page` 字段 | 类型 | 默认值 | 作用 |
| :--- | :--- | :--- | :--- |
| `title` | `String` | `""` | 覆盖页面标题（空时回退至首个标题或文件名） |
| `description` | `String` | `""` | 暴露为 `page.description`，内置模板非空时输出 `<meta name="description">` |
| `template` | `String` | `""` | 覆盖该页使用的 Tera 模板名（空时沿用 `site.template`） |
| `draft` | `Bool` | `false` | 为 `true` 时默认跳过发布，仅在 `include_drafts = true` 或 `--drafts` 时包含 |

`@!Page` 属于文档级类型化注解，不会输出多余的 HTML 包装元素或 DOM 属性，并在 `notist lsp` 预览中与 SSG 保持一致的标题提取。
