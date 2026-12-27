# 分页与备注

放映只在顶层 Markdown 分隔线（IR 的 `Divider`）处换页。推荐写上下各留一个空行的 `---`。其他能生成同一节点的写法（如 `***`）也会分页。Setext 标题下划线、代码、引用、列表或分栏内部的分隔线不会拆页。开头、结尾或连续分隔线产生的空段会跳过。普通 HTML 仍保留分隔线。

标题级别不影响分页，一页可以有多个标题或没有标题。封面页请通过 `@Scene { layout: Cover }` 显式指定。

## 先设整篇，再设单页

```md
#import "slides": Presentation, Scene, Cover, Fade, Note
#import "slides" as layouts

@!Presentation { layout: layouts.Center }

@Scene { layout: Cover }
# 开场

@Note
开场控制在一分钟内，先交代背景。

---

@Scene { name: "问题", transition: Fade }
我们要解决什么？

@Note
#[
  **口头补充**

  - 结合实际案例说明痛点
  - 过渡到下一节的方法对比
]

---

@Scene { layout: layouts.Default }
## 方法

## 结果
```

`@!Presentation {}` 在导入之后、正文之前标注整篇文稿。`@Scene {}` 放在分页线后，紧贴本页首块。播放器先查首块，找不到时再查首个非备注块。在页中补写不会另起一页。同一位置的同类配置取最后一次。

| 结构体与字段 | 类型 | 默认值 | 作用 |
|---|---|---|---|
| Presentation.theme | Theme | `Theme { css: read_text(p"./paper.css") }` | 包内纸张配色 |
| Presentation.layout | Layout | `Layout {}` | 全篇默认布局 |
| Presentation.transition | Transition | `Cut` | 全篇默认[转场](morph.md) |
| Scene.name | String | `""` | 缩略图提示和无障碍名称，空时取首个标题，再回退到页码 |
| Scene.transition | Transition | `Transition { module: p"./transitions/cut.js", duration: 0, inherit: true }` | 默认沿用文稿转场，可指定 `Cut`、`Fade`、`Morph` 或自定义 [Transition](morph.md) |
| Scene.layout | Layout | `Layout { inherit: true }` | 默认沿用文稿布局，可用 `Default` 恢复常规正文 |

上例的封面使用 `Cover`，第二页沿用文稿的 `Center`，第三页恢复常规布局。详见[布局与主题](styles.md)。

## 演讲备注（`@Note`）

`slides` 包导出无字段的单元结构体 `Note`，支持 `#import "slides": Note` 或命名空间形式（如 `@layouts.Note`）。在页面顶层用 `@Note` 修饰单块（段落、引用等）或用块分组 `#[ ... ]` 包裹整张列表/多块组合，即可为该页添加富文本备注；同一页的多个 `@Note` 块按出现顺序拼接：

- `@Note` 块会从幻灯片画布与缩略图中移除，不出现在放映画面里；源码注释 `%% ... %%` 仍仅作注释处理，不会进入备注。
- `notist slide dev` 预览和 `notist slide build` 离线导出的工具栏均提供「备注」开关（默认关闭；当前页有备注时按钮右上角显示提示点）。打开后在画布下方展示当前页富文本备注，翻页自动同步，`slide dev` 保存修改备注时原地增量刷新并保持页码与展开状态。
- 进入全屏放映或打印导出 PDF 时，备注按钮与备注面板会自动隐藏；退出放映后恢复先前状态。

播放器只从页面顶层抽取备注。写在分栏内部的子块不会被单独抽走。只有备注的页仍会占用页码。导出文件中保留了备注内容，分发前请检查。
