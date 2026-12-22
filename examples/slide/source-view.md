#import "slides": Presentation, Scene, Cover, Center, Fade, Morph, Match, Note
#import "layout" as layout

@!Presentation {
  layout: Center,
}

@Scene { layout: Cover, name: "封面" }
@Match("headline")
# **Notist** Slide 源码视图示例

同一份文稿：预览、分栏对照与整页源码一步切换

%% 作者草稿注释：默认离线构建不会导出本行，仅 dev 或 --embed-source 可见 %%

@Note
#[
  **演示提示**

  - 点击顶部工具栏的「预览 / 分栏 / 源码」一步切换视图
  - 展开「文档头」可查看 `#import` 与 `@!Presentation`
]

---

@Scene { name: "真实分页", transition: Morph }
@Match("headline")
## 按真实顶层 Divider 映射

代码块、引用与 Setext 标题中的 `---` 不会误切页：

```md
---
@Scene { name: "围栏代码内的示例，不是分页线" }
## 代码块内容保持原样，同时安全转义 </script> 等字符
```

> ---
> 引用块里的分隔线同样保留在当前页源码中。

---

@Scene { name: "分栏与长行", transition: Fade }
## 分栏排版、长行与长页

@layout.Columns { widths: "1fr 1fr", gap: "1.5em" }
#[
  @layout.Column {}
  #[
    **左栏：源码能力**

    - 真实 1-based 行号与语法高亮
    - 支持原生拖选与一键复制
    - 滚动与选中不会误翻页
  ]

  @layout.Column {}
  #[
    **右栏：放映与导出**

    - 全屏放映自动隐藏源码并在退出后恢复
    - 打印 / PDF 仅输出 16:9 幻灯片
    - 离线导出默认不泄漏原稿、注释和路径
  ]
]

```not
// 长行示例：可水平滚动，也可点击源码面板右上角「换行」按钮切换自动换行
let summary = "Notist Slide 源码视图从入口原文按真实顶层 Divider 提取当前页源码，保留注解、空白、代码与备注，支持浅深色主题与响应式布局。";
```

@Note
在分栏或源码模式下，可以同时打开底部「备注」面板，核对口头要点与真实 `@Note` 源码。
