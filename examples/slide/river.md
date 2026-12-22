#import "slides": Presentation, Scene, Cover, Note, Morph, Center, Theme
#import "layout" as grid

@!Presentation { theme: Theme { css: ":scope { --paper: #fffaf0; --ink: #19344a; --accent: #bf512b; }" } }

@Scene { layout: Cover }
# 一条河的旅行

从山口到海湾

@Note
打开备注，试着用方向键往返。

---

@Scene { transition: "fade", layout: Center }
@Morph("river")
# 水流过山口

---

@Scene { name: "分流", transition: "morph" }
## 沙洲分开河道

@grid.Columns { gap: "2em" }
#[
    @Morph("river")
    水流过**北岸**的芦苇

    @Morph("river")
    水流过**南岸**的浅滩
]

@Note
#[
    **观察**「水流过」三个字。

    - 向前看汇合
    - 向后看回放
]

---

@Scene { transition: "morph", layout: Center }
@Morph("river")
# 水流过海湾
