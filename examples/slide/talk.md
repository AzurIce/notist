#import "slides": Scene, Morph, Presentation, Cover
#import "slides/transitions" as tx
#import "./slides.not": syntax_compare, pipeline

@!Presentation {}

@Scene { layout: Cover }
@Morph("title")
# **Notist** 交互文档演示

用同一份文稿生成网页和幻灯片

---

@Scene { transition: tx.Morph }
@Morph("title")
## 文档语法不同，内容结构相通

#syntax_compare(read_text(p"./example.md"), read_text(p"./example.org"), read_text(p"./example.typ"))

三种写法都能表达**标题、引用与列表**。我们能否复用同一套内容模型？

---

@Scene { transition: tx.Cut }
## 扩展语法的代价

当作者想在段落之间插入一张交互式对照表，编译器需要理解多少细节？

- **解析**　识别表格的专用语法，并处理与已有标记的冲突。
- **检查**　判断参数是否合法，表格能否嵌入行内。
- **输出**　为每种目标格式实现对应的显示行为。

> 研究问题：如何让作者定义新元素，同时保持语法规则稳定？

---

@Scene { transition: tx.Fade }
## 用类型约束文档扩展

以刚才的对照表为例，选择编译阶段查看同一个元素的不同表示。

#pipeline(read_text(p"./example.md"))

---

@Scene { transition: tx.Fade }
## 同一份内容如何用于放映？

顶层分隔线开启新页，标题仍然表示文稿结构。

```md
---

@Scene { transition: tx.Fade }
## 用类型约束文档扩展
```

- **求值**　标题携带结构化注解，正文保留组件与参数。
- **放映**　按分隔线分页，读取转场，交给浏览器排版。

---

@Scene { transition: tx.Cut }
## 下一步如何验证可扩展性？

- **扩展成本**　新增一种内容元素，记录需要修改的模块。
- **错误定位**　构造参数类型和嵌套错误，检查诊断能否指向源码。
- **输出一致性**　对照网页与放映画面，核查标题、正文与组件参数。

> 目标是让作者在同一份文稿里复用结构、数据与交互。
