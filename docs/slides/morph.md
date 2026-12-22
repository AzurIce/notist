# 转场与 Morph

在后一页的 `@Scene` 上指定类型化 `Transition` 转场（或通过 `@!Presentation { transition: ... }` 设置全篇默认转场），回退时沿用同一效果。跨页跳转时取两端页码较大一页的设置。`slides` 包顶层直接导出 `Cut`、`Fade`、`Morph` 三个预设，均以标准包内 ES 模块实现并经统一 Rolldown 打包器打包：

- `Cut`（默认，0 ms）：直接切换。
- `Fade`（300 ms）：新页在旧页上方淡入。
- `Morph`（500 ms）：同步移动并过渡同名共享元素，两页内容同时叠化；支持穿透开放 Shadow DOM 匹配 Web Component 内部 `[data-match]` 元素，非纯文本容器/卡片平滑插值外框几何与边框样式并交叉淡化未拉伸快照，避免文字压扁变形。
- 自定义转场：通过 `Transition { module: p"./custom.js", duration: 400, css: "...", assets: (...) }` 声明任意本地或包内 ES 模块（默认导出 `function transition({ oldPage, nextPage, direction, duration, layer, play, helpers })`），与内置转场共享同一运行时契约、`play` 动画管理与 `helpers`（`morphTargets`、`isTextMorphTarget`、`textMorph`、`boxMorph`）。

开启系统减少动态效果或缺少 Web Animations API 时直接切换。

```md
#import "slides": Scene, Morph, Match

@Match("title")
# 研究问题

---

@Scene { transition: Morph }
@Match("title")
## 研究问题

研究背景与目标
```

`Match(String)` 是元组结构体。唯一的位置参数是必填的匹配键，没有默认值。画布上的空串或纯空白键会报错。把 `@Match("title")` 放到两端对应块前，可标注标题、段落、引用、图片、容器块或围栏代码块，也可在 Web Component 开放 Shadow DOM 内使用 `data-match="..."`。每个键按切换两端的可见元素数独立匹配。

- 一对一时，背景和边框随容器的位置和尺寸变化。
- 一对多时，后页各元素从前页同一位置展开。多对一时，前页各元素向后页同一位置汇聚。重合时只保留一份完全不透明的文字。
- 两页都出现多次的键仅叠化，不影响其他键。

## 分裂与汇聚

下面是 `examples/slide/river.md` 的后三页。按右键，观察「水流过」从一个标题分成两列，再汇入同一个标题。按左键可以逆向播放。

```md
#import "slides": Scene, Center, Fade, Morph, Match
#import "layout" as grid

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

---

@Scene { transition: Morph, layout: Center }
@Match("river")
# 水流过海湾
```

![分流页，两栏各有一个 river 键](branches.png)

也可以移动代码。例如在第一页的代码围栏前写一次 `@Match("md-base")`，第二页两栏内的代码围栏前各写一次，第三页再写一次。第二、三页都设置 `@Scene { transition: Morph }`。完整示例见仓库中的 `examples/slide/morph.md`。

未匹配的内容随整页淡化，嵌套标记只移动最外层（跨 Shadow DOM 同样成立）。容器/卡片类非纯文本元素在 `.morph-layer` 上插值外框几何并交叉淡化自然比例快照，不产生非均匀缩放拉伸；独立媒体元素随外框缩放。

## 字素如何移动

纯文本或带行内样式的标题、段落、引用和代码按 Unicode 字素簇做最长公共子序列对齐，组合符和 emoji 随整个字素移动。共有字按浏览器排版坐标移动，字号变化时等比缩放，颜色取自两端的实际样式。删除的字在原位淡出，新增的字在目标位置淡入。空白和换行参与对齐。等长时优先连续匹配，可跨语法高亮的标签边界对齐。重复片段可能有多种对齐结果，调换语序的片段可能按增删处理。

浏览器缺少 `Intl.Segmenter` 时文本随页面叠化。每次转场按配对两端 UTF-16 长度之和累计，预算为 4096，分支分别计入，超出剩余预算的组也随页面叠化。复杂连字、书写方向、祖先裁剪、已有变换和自定义伪元素可能影响中间帧。

例如单端有 800 个 UTF-16 码元，两个分支各有 1400 个，花费为 `(800 + 1400) × 2 = 4400`，整组叠化。文本中混有图片、SVG、视频、画布、内嵌网页或数学元素时，同组改用整块变换。备注不参与匹配。
