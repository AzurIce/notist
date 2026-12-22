# 快速开始

本页带你安装 `notist` CLI，写出第一份结合 Markdown 与 `.not` 模块的文档，并分别体验静态检查、单页 HTML、静态站点（SSG）与幻灯片（Slides）。

## 安装与运行

可以从 GitHub `dev` 预发布页面下载对应平台的单文件二进制，也可以在仓库中用 Cargo 或 Nix 构建：

```sh
# 从源码构建 CLI
cargo build --release -p notist-cli

# 或在 Nix 环境下直接运行
nix run github:AzurIce/notist -- --version
```

验证安装：

```sh
notist --version
notist --help
```

## 1. 创建第一份文档与 `.not` 模块

新建一个工作目录 `demo/`，放入清单 `Notist.toml`、一个 `.not` 模块和一篇 Markdown 文档。

`Notist.toml`：

```toml
[package]
name = "demo"

[site]
title = "Demo"
content = "content"
```

`ui.not`：

```notist
struct Status(String);

fn note(title: String)[body: Block] -> Block {
    callout("note")[
        **#text(title)**

        #body
    ]
}
```

`content/index.md`：

```markdown
#import "../ui.not" as ui
#import "notist/ssg": Page

@!Page { title: "你好，Notist" }

# 你好，Notist

@ui.Status("draft")
#ui.note("提示")[
  正文保持 Markdown 写法，复用逻辑留在 `.not` 模块里。
]
```

## 2. 静态检查与三种出口

在 `demo/` 目录下运行：

```sh
# 1. 与 LSP 同源的静态检查（语法、类型、链接与本地图片）
notist check content/index.md

# 2. 导出单页 HTML 目录（含自动打包的组件资源）
notist html content/index.md --out-dir dist/page

# 3. 构建或热重载预览静态站点（SSG）
notist ssg build
notist ssg serve

# 4. 预览或导出单文件离线幻灯片（Slides）
notist slide dev content/index.md 0
notist slide build content/index.md dist/slides.html
```

- `notist html` 输出 `dist/page/index.html` 与所需组件资源目录，通过任意静态 HTTP 服务打开。
- `notist ssg build` 默认输出到 `notist-output/demo/`；`notist ssg serve` 在终端打印本地预览地址并监听文件变更。
- `notist slide build` 默认输出自包含单文件 HTML，可直接用浏览器 `file://` 离线打开。

## 下一步

- 深入正文语法与注解：[Markdown 文档写作](core/markdown.md)
- 编写模块、结构体与组件：[`.not` 模块入门](core/not.md)、[包、组件与声明替换](core/packages.md)
- 搭建多页文档或书籍站点：[SSG 概览与 CLI](ssg/README.md)
- 制作带转场与备注的演示文稿：[Slides 概览与快速体验](slides/README.md)
