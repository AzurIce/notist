# 布局与主题

在页首写 `@Scene { layout: Cover }`，或在文稿开头写 `@!Presentation { layout: Cover }`。先从 `slides` 导入相应的结构体和常量。以下六个常量的类型均为 `Layout`，用作字段值。

| slides 导出的布局常量 | 用途 |
|---|---|
| Default | 常规正文，显式覆盖文稿的默认布局 |
| Cover | 左侧标题和副标题，右侧包内插图 |
| Center | 水平与垂直居中 |
| Section | 强调色章节页 |
| Blank | 保留正文边距，移除页脚 |
| Full | 移除边距与页脚，单张图片裁切铺满 |

运行 `notist slide dev examples/slide/layouts.md` 可以逐页查看。封面使用包内的 `cover.svg`。全幅图片应单独占一段，裁切可能隐藏边缘。

## 样式描述

| 字段 | 类型 | 默认值 | 效果 |
|---|---|---|---|
| Theme.css | String | 必填 | 文稿样式 |
| Theme.assets | `List<Path>` | `()` | 主题资源 |
| Layout.css | String | `""` | 页面样式 |
| Layout.inherit | Bool | `false` | 在 Scene 中为 true 时使用文稿布局，忽略本值的 CSS 与资源 |
| Layout.assets | `List<Path>` | `()` | 布局资源 |

`Theme` 和 `Layout` 是配置值。通过 `Presentation.theme`、`Presentation.layout` 和 `Scene.layout` 使用。自定义主题可以直接写在文稿里。

```md
#import "slides": Presentation, Theme

@!Presentation { theme: Theme { css: ":scope { --paper: #fffaf0; --ink: #19344a; --accent: #bf512b; }" } }

## 沙洲分开河道
```

## 复用主题包

见仓库的 `examples/slide/ink` 独立包。它与文稿依赖同一份 `slides` 包。沿用[快速开始](README.md)的目录，在项目的 `[dependencies]` 增加 `brand = { path = "packages/brand" }`。新建 `packages/brand/Notist.toml`。

```toml
[package]
name = "brand"

[dependencies]
slides = { path = "../slides" }
```

在同目录放入 `logo.svg`，再写入以下 `lib.not`。

```not
import "slides": Theme, Layout;
let theme: Theme = Theme { css: ":scope { --paper: #fff9ed; --accent: #9b432b; --ink: #382f29; }" };
let logo: Layout = Layout {
    css: ":scope { background-image: var(--layout-0); background-repeat: no-repeat; background-position: right top; }",
    assets: (p"./logo.svg",),
};
```

项目以 `brand` 为依赖名时，在文稿中这样引用。

```md
#import "slides": Presentation
#import "brand" as brand

@!Presentation { theme: brand.theme, layout: brand.logo }

# 发布会
```

注解可以读取 POD 构造值的字段。需要独立样式文件时，在包的常量初始化式中使用 `css: read_text(p"./brand.css")`。未使用的布局不会读取其样式文件。两种描述都接受 `css: String` 和 `assets: List<Path>`。播放器通过 CSS `@scope` 将样式限定到页面和缩略图，先应用主题，再应用布局。`:scope` 指页面，`.content` 指正文，`footer` 指页脚。资源相对声明所在模块解析并内联为 `--theme-0`、`--layout-0` 等从零编号的 CSS 变量，值已包含 `url(...)`。CSS 中直接写的 URL 不会自动打包。请使用支持 `@scope` 的现代浏览器。普通 HTML 忽略放映样式。
