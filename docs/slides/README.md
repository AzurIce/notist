# 幻灯片（Slides）

在 Markdown 中用分隔线换页。写作时用 `notist slide dev` 预览，交付时用 `notist slide build` 生成一个可以离线打开的 HTML。两条命令都由 Notist CLI 提供，无需 Bun 或 Node.js。

![一条河的旅行，使用 Cover 和自定义配色的实际放映画面](river.png)

## 先看四页演示

在 Notist 仓库根目录运行以下命令。首次运行 `notist fetch` 准备工作区声明的 Git 依赖。

```sh
notist fetch
notist --offline check examples/slide/river.md
notist slide build examples/slide/river.md dist/river.html
notist slide dev examples/slide/river.md 0
```

打开终端中的地址或直接打开 `dist/river.html`。点击「备注」，再按右方向键。第二页淡入，第三页「水流过」分向两岸，末页汇入海湾。[查看转场源码](morph.md)。

## 自己写两页

在仓库根目录新建 `talk.md`，复制下面的内容。

```md
#import "slides": Scene, Cover, Fade, Note

@Scene { layout: Cover }
# 一条河的旅行

@Note
请听众猜一猜水会流向哪里。

---

@Scene { transition: Fade }
## 从山口到海湾
```

```sh
notist --offline check talk.md
notist slide build talk.md
```

打开 `dist/slides.html`。只有第一页带封面插图，第二页恢复正文布局。导出和预览使用离线解析，修改 Git 依赖后先运行 `notist fetch`。

## 在自己的项目中使用

纯 Markdown 分页可以直接使用 CLI。需要注解时，将仓库中相应的包目录完整复制到项目的 `packages/` 下，保留 CSS 和 SVG。在项目根目录的 `Notist.toml` 中声明用到的直接依赖。

```toml
[package]
name = "river"

[dependencies]
slides = { path = "packages/slides" }
layout = { path = "packages/layout" }
```

两个包都没有公开函数。`read_text` 是语言内置函数。按需导入结构体和常量，或使用 `#import "slides" as slides` 避免同名冲突。

| 来源 | 公开接口与用途 |
|---|---|
| slides | [Presentation、Scene、Note](pages.md) 设置文稿、页面和演讲备注 |
| slides | [Transition、Cut、Fade、Morph 与 Match](morph.md) 配置转场预设、自定义转场与共享元素 |
| slides | [Theme、Layout 与六种布局常量](styles.md) 设置放映画面 |
| layout | [Columns、Column、Center](../core/layout.md) 在站点、网页和幻灯片中排版 |
| CLI 与播放器 | [快捷键、打印、导出与 Celestite 双向同步](player.md) |

放映专用注解只由 `slide` 解释。普通 HTML 和站点会保留分隔线及备注正文，发布前请检查。
