#import "slides": Presentation, Scene
#import "slides" as layouts
#import "slides/transitions": Fade
#import "layout" as layout
#import "ink" as ink
#import "./slides.not": pipeline

@!Presentation { theme: ink.theme, layout: ink.stripe }

@Scene { layout: layouts.Cover }
# Notist

布局与主题

---

@Scene { name: "并列" }
## 内容组合

@layout.Columns { widths: "1fr 2fr", gap: "2em" }
#[
    @layout.Column {}
    #[
        **输入** 与列表

        - Markdown
        - Notist
    ]

    #pipeline(read_text(p"./example.md"))
]

---

@Scene { layout: layouts.Section }
## 自由组合

---

@Scene { layout: layouts.Center, transition: Fade }
没有标题，导航使用页码。

---

@Scene { layout: layouts.Blank }
## 同页多栏

@layout.Columns {}
#[
    **左**

    @layout.Columns {}
    #[
        中

        右
    ]
]

## 另一组

@layout.Center
@layout.Columns {}
#[
    @layout.Column { width: "2fr" }
    *第一栏*

    第二栏
]

---

@Scene { layout: layouts.Full }
![图案](./pattern.svg)

---

@Scene { layout: layouts.Default }
### 回到默认布局
