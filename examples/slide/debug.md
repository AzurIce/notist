#import "slides": Presentation, Scene, Center, Match, Note
#import "./slides.not": syntax_compare

@!Presentation { layout: Center }

@Scene { name: "从源码到页面" }
@Match("title")
# 从源码到页面

%% 这条注释仅在源码中可见。 %%

@Note
讲解标题上的两个类型化注解。

---

---

## 嵌套分隔线

> 第一段
>
> ---
>
> 第二段

#syntax_compare("**Markdown**", "*Org*", "*Typst*")

---

#[
  ## 同一表达式 · 上

  ---

  ## 同一表达式 · 下
]
