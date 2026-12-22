# 幻灯片与单页 HTML

同一份 Notist 文稿可以生成可放映的单文件或普通网页。以下命令在仓库根目录运行，文稿和输出路径含空格时请加引号。

```sh
notist slide dev examples/slide/talk.md 0
notist slide build examples/slide/talk.md dist/slides.html
notist --offline html examples/slide/talk.md --out-dir dist/page
```

## 写作和预览

`notist slide dev <file> [port]` 只监听 `127.0.0.1`，默认端口为 8765。传入 0 会分配空闲端口，标准输出第一行是可直接打开的地址。按 Ctrl+C 结束。预览和放映导出总是使用离线项目解析，Git 包需提前运行 `notist fetch` 准备好锁文件和缓存。

预览监听已保存文稿及其依赖（模块、主题/布局 CSS、组件脚本与本地资源），空闲时不重复编译，保存后通过事件流增量更新变更页面、样式与组件，保持当前页、导航滚动位置、焦点和未变更交互组件的状态。空稿显示写作提示。编译失败时保留上次成功画面并在页面内展示可恢复的错误面板，直接请求 `/` 或 `/revision` 返回 HTTP 422 诊断。

### 与 Celestite 双向定位

从 Celestite 启动预览，在浏览器工具栏点击「同步关」开启，也可用 Tab 聚焦后按 Enter 或空格切换。每次打开或重连都默认关闭。直接从终端启动时按钮不可用，离线导出不包含同步脚本或定位属性。

- 单击当前文稿的源码行，预览切到对应页并高亮最小的匹配块。空行或分页线就近定位。
- 单击预览正文，编辑器滚到对应块的起始行并短暂高亮。多行段落和围栏代码按整块定位。分栏内可单独定位带源码范围的子块。拖选、交互控件和放映期间不触发同步。
- 预览使用上一次成功编译的内容。无需保存即可点击定位。新插入的块在保存并编译成功后才有对应画面。编译出错、版本不一致或无法对齐的改动会暂停相应定位。

编辑器通过子进程管道交换编译快照和零基行号。开发服务沿用 SSE 下发定位事件，反向请求校验本机 Host、Origin、会话和文稿版本，只接受当前文稿的行号。浏览器不能指定文件路径或命令。

## 分页和旧稿迁移

放映只在顶层 Markdown 分隔线（IR 的 `Divider`）处换页。推荐写上下各留一个空行的 `---`。其他能生成同一节点的写法（如 `***`）也会分页。Setext 标题下划线、代码、引用、列表或分栏内部的分隔线不会拆页。开头、结尾或连续分隔线产生的空段会跳过。普通 HTML 仍保留分隔线。

旧稿在每个需要换页的位置插入分隔线，放在该页的注解之前。删除本地 `struct Scene`，从 `slides` 包导入。标题级别不影响分页，一页可以有多个标题或没有标题。原先靠单个一级标题推断的封面请显式指定 `Cover`。

仓库根目录已经声明下面两个依赖。在独立项目中可以复制 `packages/slides` 和 `packages/layout` 两个目录，保留目录结构，在项目的 `Notist.toml` 中加入需要的依赖。

```toml
[dependencies]
slides = { path = "packages/slides" }
layout = { path = "packages/layout" }
```

```md
#import "slides": Presentation, Scene, Cover, Note
#import "slides" as layouts
#import "slides/transitions": Fade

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

`@!Presentation` 配置文稿的 `theme`、默认 `layout` 与默认 `transition`。`@Scene` 紧贴页首块，未指定布局或转场时沿用文稿设置。导航按钮的提示和无障碍名称依次取 `name`、首个标题、页码。使用缩略图、方向键或空格换页，按 Esc 退出放映。打印时每页对应一张纸，内容过长请手动拆页。

### 转场和共享元素

在后一页的 `@Scene` 上指定类型化 `Transition` 转场（或通过 `@!Presentation { transition: ... }` 设置默认转场），回退时沿用同一效果。`slides/transitions` 子模块内置导出 `Cut`、`Fade`、`Morph` 三个预设，均以标准包内 ES 模块实现并经统一 Rolldown 打包器打包：

- `Cut`（默认，0 ms）：直接切换。
- `Fade`（300 ms）：新页在旧页上方淡入。
- `Morph`（500 ms）：同步移动并过渡同名共享元素，两页内容同时叠化；支持穿透开放 Shadow DOM 匹配 Web Component 内部 `[data-morph]` 元素，非纯文本容器/卡片平滑插值外框几何与边框样式并交叉淡化未拉伸快照，避免文字压扁变形。
- 自定义转场：通过 `Transition { module: p"./custom.js", duration: 400, css: "..." }` 声明任意本地或包内 ES 模块（默认导出 `function transition({ oldPage, nextPage, direction, duration, layer, play, helpers })`），与内置转场共享同一运行时契约、`play` 动画管理与 `helpers`（`morphTargets`、`isTextMorphTarget`、`textMorph`、`boxMorph`）。开启系统减少动态效果或缺少 Web Animations API 时直接切换。

```md
#import "slides": Scene, Morph
#import "slides/transitions" as tx

@Morph("title")
# 研究问题

---

@Scene { transition: tx.Morph }
@Morph("title")
## 研究问题

研究背景与目标
```

`@Morph` 接受非空字符串，可标注标题、段落、引用、图片、容器块或围栏代码块，也可在 Web Component 开放 Shadow DOM 内使用 `data-morph="..."`。每个键按相邻两页的可见元素数独立匹配。

- 一对一时，背景和边框随容器的位置和尺寸变化。
- 一对多时，后页各元素从前页同一位置展开。多对一时，前页各元素向后页同一位置汇聚。重合时只保留一份完全不透明的文字。
- 两页都出现多次的键仅叠化，不影响其他键。

例如在第一页的代码围栏前写一次 `@Morph("md-base")`，第二页两栏内的代码围栏前各写一次，第三页再写一次。第二、三页都设置 `@Scene { transition: tx.Morph }`。完整示例见仓库中的 `examples/slide/morph.md`。

未匹配的内容随整页淡化，嵌套标记只移动最外层（跨 Shadow DOM 同样成立）。容器/卡片类非纯文本元素在 `.morph-layer` 上插值外框几何并交叉淡化自然比例快照，不产生非均匀缩放拉伸；独立媒体元素随外框缩放。

标题、段落、引用和代码按 Unicode 字素簇做最长公共子序列对齐，组合符和 emoji 随整个字素移动。共有字按浏览器排版坐标移动，字号变化时等比缩放，颜色取自两端的实际样式。删除的字在原位淡出，新增的字在目标位置淡入。空白和换行参与对齐。重复片段可能有多种对齐结果，调换语序的片段可能按增删处理。

浏览器缺少 `Intl.Segmenter` 时文本随页面叠化。每次转场按配对两端 UTF-16 长度之和累计，预算为 4096，分支分别计入，超出剩余预算的组也随页面叠化。复杂连字、书写方向、祖先裁剪、已有变换和自定义伪元素可能影响中间帧。

### 演讲备注（`@Note`）

`slides` 包导出单元结构体 `Note`，支持 `#import "slides": Note` 或命名空间形式（如 `@layouts.Note`）。在任意一页内用 `@Note` 修饰单块（段落、列表、引用等）或多块组合 `#[ ... ]`，即可为该页添加富文本备注；同一页的多个 `@Note` 块按出现顺序拼接：

- `@Note` 块会从幻灯片画布与缩略图中移除，不出现在放映画面里；源码注释 `%% ... %%` 仍仅作注释处理，不会进入备注。
- `notist slide dev` 预览和 `notist slide build` 离线导出的工具栏均提供「备注」开关（默认关闭；当前页有备注时按钮右上角显示提示点）。打开后在画布下方展示当前页富文本备注，翻页自动同步，`slide dev` 保存修改备注时原地增量刷新并保持页码与展开状态。
- 进入全屏放映或打印导出 PDF 时，备注按钮与备注面板会自动隐藏；退出放映后恢复先前状态。

| slides 导出的布局常量 | 用途 |
|---|---|
| Default | 常规正文，显式覆盖文稿的默认布局 |
| Cover | 左侧标题和副标题，右侧包内插图 |
| Center | 水平与垂直居中 |
| Section | 强调色章节页 |
| Blank | 保留正文边距，移除页脚 |
| Full | 移除边距与页脚，单张图片裁切铺满 |

## 通用分栏

在普通 HTML、SSG 和放映中都可以单独使用 `layout`。在注解的下一行写已有的块表达式 `#[ ... ]`。每个顶层块占一列。下面的段落和列表通过 `Column` 合并到第一列，引用单独占第二列。

```md
#import "layout" as layout

@layout.Columns { widths: "1fr 2fr", gap: "2em" }
#[
    @layout.Column {}
    #[
        **结论**

        - 一
        - 二
    ]

    > 证据
]
```

- `@layout.Columns {}` 默认等宽，间隔 `1em`。可嵌套，单块也可作为一列。连续注解按附着顺序处理，同节点重复设置分栏时最后一次决定宽度和间距。
- `widths` 按空白分隔，全部有效且数量等于列数时优先。否则整组忽略，逐列读取最后一个 `@layout.Column { width: "2fr" }`，无效或省略时为 `1fr`。可叠加 `@layout.Center` 让文字居中。完整示例见 `examples/slide/layouts.md`。
- 尺寸接受非负十进制数加 `px`、`em`、`rem`、`%`、`vw`、`vh`、`ch`，零可省略单位。列宽还接受 `fr`。无效间距回退到 `1em`。分数列使用 `minmax(0, …fr)`，避免长内容撑开列。固定宽度或百分比与间距之和可能超出容器。
- 分栏输出原生 HTML 和内联 Grid 样式。缩略图保留布局，用占位符替代交互组件。打印沿用相同列宽规则。
- 宿主从直接依赖中按包声明名 `layout` 和 `slides` 分别定位唯一入口，支持依赖别名和导入别名。存在多个不同的同名入口时不自动选择。只有放映解释 `Presentation`、`Scene` 和 `Note`。主题和页面布局的 CSS 是受信任的作者代码，分栏尺寸的限制不适用于它们。

## 自定义主题与布局

见仓库的 `examples/slide/ink` 独立包。它与文稿依赖同一份 `slides` 包。以下内容可作为第三方包的 `lib.not`，把图片放在该文件旁边。

```not
import "slides": Theme, Layout;
let theme: Theme = Theme { css: ":scope { --paper: #fff9ed; --accent: #9b432b; --ink: #382f29; }" };
let logo: Layout = Layout {
    css: ":scope { background-image: var(--layout-0); background-repeat: no-repeat; background-position: right top; }",
    assets: (p"./logo.svg",),
};
```

项目以 `brand` 为依赖名时，在文稿中这样引用。

```md
#import "slides": Presentation
#import "brand" as brand

@!Presentation { theme: brand.theme, layout: brand.logo }

# 发布会
```

注解可以读取 POD 构造值的字段。需要独立样式文件时，在包的常量初始化式中使用 `css: read_text(p"./brand.css")`。未使用的布局不会读取其样式文件。两种描述都接受 `css: String` 和 `assets: List<Path>`。播放器通过 CSS `@scope` 将样式限定到页面和缩略图，先应用主题，再应用布局。`:scope` 指页面，`.content` 指正文，`footer` 指页脚。资源相对声明所在模块解析并内联为 `--theme-0`、`--layout-0` 等从零编号的 CSS 变量，值已包含 `url(...)`。CSS 中直接写的 URL 不会自动打包。请使用支持 `@scope` 的现代浏览器。普通 HTML 忽略放映样式。

## 导出和组件

- `notist slide build <file> [output]` 默认输出 `dist/slides.html`，空稿会报错。样式、播放器、组件模块和本地资源内联，支持直接从 `file://` 打开。
- `notist html <file> --out-dir <dir>` 保留网页目录、`index.html`、组件入口路径、`_notist/page.js` 注册脚本和 `_notist/html-manifest.json`。未使用组件时省略注册脚本。通过静态 HTTP 服务访问，浏览器才能按模块规则加载目录内文件。
- 两个命令共用 CLI 的 Rust Rolldown 打包器。只打包用到的组件入口及其依赖，支持静态导入、字面量动态导入和相对各自模块的 `new URL("./asset", import.meta.url)`。JS Worker 入口递归打包，Wasm 和二进制资源转成 data URL。包组件的导入应位于 `components/` 或覆写入口的资产目录下。请仅处理可信文稿和组件。
- 打包器不会联网获取 JS。内置了 `https://cdn.jsdelivr.net/npm/pele@1.9.0/dist/pele.js` 对应的 Pele 1.9.0 及许可声明。其他 HTTP(S) 模块必须配置 `NOTIST_IMPORT_MAP`，指向形如 `{"https://example.org/widget.js":"./widget.js"}` 的 JSON 文件，路径相对该文件。显式映射优先于内置项。
- 任意网络请求、运行时拼接的 URL、额外 CSS 输出、超过浏览器限制的 data URL 和依赖服务器的组件无法保证离线运行。浏览器仍需支持 ES 模块和组件所用的 Web API。

## 验证

`cargo test -p notist-cli --test slide` 覆盖分页、错误、组件、动态导入、Worker、Wasm 和映射。浏览器回归另需可由 Node.js 加载的 `playwright-core` 和 Chromium（可用 `CHROME` 指定）。在生成上述示例后运行以下命令，预览测试可通过 `NOTIST` 指定 CLI 绝对路径。

```sh
node crates/notist-cli/tests/browser/browser.cjs
notist slide build examples/slide/morph.md dist/morph.html
node crates/notist-cli/tests/browser/morph.cjs dist/morph.html
node crates/notist-cli/tests/browser/html.cjs dist/page
notist slide build examples/slide/layouts.md dist/layouts.html
notist --offline html examples/slide/layouts.md --out-dir dist/layouts
node crates/notist-cli/tests/browser/html.cjs dist/layouts --layouts dist/layouts.html
node crates/notist-cli/tests/browser/preview.cjs examples/slide/talk.md examples/slide/layouts.md
```
