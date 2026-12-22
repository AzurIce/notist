#import "slides": Scene, Morph, Match
#import "layout" as layout

## 从 Markdown 开始

@Match("md-base")
```md
> 保存后生效。
```

---

@Scene { transition: Morph }
## 两种提示框写法

@layout.Columns { widths: "1fr 1fr" }
#[
    @layout.Column {}
    #[
        @Match("md-base")
        ```md
        > [!NOTE]
        > 保存后生效。
        ```
    ]

    @layout.Column {}
    #[
        @Match("md-base")
        ```tsx
        <Note>保存后生效。</Note>
        ```
    ]
]

---

@Scene { transition: Morph }
## 统一为注解

@Match("md-base")
```md
@Note
> 保存后生效。
```
