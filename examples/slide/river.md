#import "slides": Presentation, Scene, Cover, Note, Fade, Morph, Match, Center, Theme
#import "layout" as grid

@!Presentation { theme: Theme { css: ":scope { --paper: #fffaf0; --ink: #19344a; --accent: #bf512b; }" } }

@Scene { layout: Cover }
# 一条河的旅行

从山口到海湾

@Note
打开备注，试着用方向键往返。

---

@Scene { transition: Fade, layout: Center }
@Match("river")
# 水流过山口

---

@Scene { name: "分流", transition: Morph }
## 沙洲分开河道

@grid.Columns { gap: "2em" }
#[
    @Match("river")
    水流过**北岸**的芦苇

    @Match("river")
    水流过**南岸**的浅滩
]

@Note
#[
    **观察**「水流过」三个字。

    - 向前看汇合
    - 向后看回放
]

---

@Scene { transition: Morph, layout: Center }
@Match("river")
# 水流过海湾
