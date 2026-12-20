#import "slides": Presentation, Scene
#import "slides" as layouts
#import "layout": Columns
#import "ink" as ink
#import "./slides.not": pipeline

@!Presentation { theme: ink.theme, layout: ink.stripe }

@Scene { layout: layouts.Cover }
# Notist

布局与主题

---

@Scene { name: "并列" }
## 内容组合

#Columns(([
    **输入** 与列表

    - Markdown
    - Notist
], [
    #pipeline(read_text(p"./example.md"))
]), "1fr 2fr", "2em")

---

@Scene { layout: layouts.Section }
## 自由组合

---

@Scene { layout: layouts.Center, transition: "fade" }
没有标题，导航使用页码。

---

@Scene { layout: layouts.Blank }
## 同页多栏

#Columns(([
    **左**
], [
    #Columns(([
        中
    ], [
        右
    ]))
]))

## 另一组

#Columns(([
    *第一栏*
], [
    第二栏
]), "2fr 1fr")

---

@Scene { layout: layouts.Full }
![图案](./pattern.svg)

---

@Scene { layout: layouts.Default }
### 回到默认布局
