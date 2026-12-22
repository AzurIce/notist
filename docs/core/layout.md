# 通用排版（`layout`）

#import "layout" as layout

`layout` 是跨输出形态的通用排版包，在单页 HTML（`notist html`）、静态站点（`notist ssg`）与幻灯片（`notist slide`）中均可独立使用。

## 分栏与合并列

在 `@layout.Columns` 下一行写块分组 `#[ ... ]`，其中每个顶层块占一列。需要把多块内容合并到同一列时，用 `@layout.Column {}` 包裹子块组：

```md
#import "layout" as layout

@layout.Columns { widths: "1fr 2fr", gap: "2em" }
#[
    @layout.Column {}
    #[
        **结论**

        - 一
        - 二
    ]

    > 证据
]
```

- `@layout.Columns {}` 默认等宽，列间距 `1em`，支持任意嵌套，单块也可作为一列。同节点重复标注时以最后一次为准。
- `widths` 按空白分隔，全部有效且数量与列数一致时优先采用；否则逐列读取最后一个 `@layout.Column { width: "2fr" }`，无效或省略时回退为 `1fr`。
- 尺寸接受非负十进制数加 `px`、`em`、`rem`、`%`、`vw`、`vh`、`ch`（零可省略单位），列宽还接受 `fr`。无效间距回退到 `1em`。分数列使用 `minmax(0, …fr)`，避免长内容撑开列。
- 分栏输出原生 HTML 与内联 Grid 样式；幻灯片缩略图和打印沿用同一套列宽规则。完整演示见仓库 `examples/slide/layouts.md`。

## 同一段源码在本页的效果

@layout.Columns { widths: "1fr 2fr", gap: "2em" }
#[
    @layout.Column {}
    #[
        **结论**

        - 一
        - 二
    ]

    > 证据
]

## 文本居中

`@layout.Center` 用于设置块级元素的水平文本居中（`text-align: center`），可与分栏叠加：

```md
#import "layout" as layout

@layout.Center
两岸相望
```

@layout.Center
两岸相望

> 如果需要在幻灯片中让整页内容在水平和垂直两个方向居中，使用 `slides` 包提供的 `Center` 布局常量，见[布局与主题](../slides/styles.md)。

## 项目依赖与接口参考

在 `Notist.toml` 中将 `layout` 声明为直接依赖（支持任意本地别名）：

```toml
[dependencies]
layout = { path = "packages/layout" }
```

宿主按包声明名 `layout` 定位唯一入口，支持依赖别名和导入别名；存在多个不同的同名入口时不自动选择。在自定义 Rust 宿主中，使用 `notist_html::Annotations::layout(entry)` 即可启用，见[`notist-html` 渲染与 Slot ABI](../reference/html-mapping.md)。

| 结构体 | 字段 | 类型 | 默认值 | 放置位置 |
| :--- | :--- | :--- | :--- | :--- |
| `Columns` | `widths` | `String` | `""` | 块组前，设置整组列宽 |
| `Columns` | `gap` | `String` | `"1em"` | 同一注解内，设置列间距 |
| `Column` | `width` | `String` | `""` | 直接子块或子块组前，设置单列宽度 |
| `Center` | 无 | — | — | 段落或块组前，设置 `text-align: center` |

`layout` 不导出函数或常量。`Column` 仅调整已有分栏内的列宽，不会自行建立分栏。
