#import "slides": Scene, Morph
#import "slides/transitions" as tx
#import "layout" as layout

## 从 Markdown 开始

@Morph("md-base")
```md
> 保存后生效。
```

---

@Scene { transition: tx.Morph }
## 两种提示框写法

@layout.Columns { widths: "1fr 1fr" }
#[
    @layout.Column {}
    #[
        @Morph("md-base")
        ```md
        > [!NOTE]
        > 保存后生效。
        ```
    ]

    @layout.Column {}
    #[
        @Morph("md-base")
        ```tsx
        <Note>保存后生效。</Note>
        ```
    ]
]

---

@Scene { transition: tx.Morph }
## 统一为注解

@Morph("md-base")
```md
@Note
> 保存后生效。
```
