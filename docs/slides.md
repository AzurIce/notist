# 幻灯片与单页 HTML

同一份 Notist 文稿可以生成可放映的单文件或普通网页。以下命令在仓库根目录运行，文稿和输出路径含空格时请加引号。

```sh
notist slide dev examples/slide/talk.md 0
notist slide build examples/slide/talk.md dist/slides.html
notist --offline html examples/slide/talk.md --out-dir dist/page
```

## 写作和预览

`notist slide dev <file> [port]` 只监听 `127.0.0.1`，默认端口为 8765。传入 0 会分配空闲端口，标准输出第一行是可直接打开的地址。按 Ctrl+C 结束。预览和放映导出总是使用离线项目解析，Git 包需提前运行 `notist fetch` 准备好锁文件和缓存。

预览读取已保存的文件，每约 1.2 秒请求 `/revision`，重新编译文稿并打包组件。内容变化时重新加载，URL 的页码片段会保留。空稿显示写作提示。编译失败时预览保留上次成功的页面，刷新页面或访问 `/revision` 可查看 HTTP 422 诊断。

第一页从第一个顶层块开始，后续顶层二级标题开启新页。引用里的标题和三级标题留在当前页。可在 `slides.not` 定义 `struct Scene { transition: String }`，然后在文稿中使用以下写法。

```md
#import "./slides.not": Scene

# 开场

@Scene { transition: "fade" }
## 下一页
```

支持 `cut`（默认）和 `fade`。使用缩略图、方向键或空格换页，按 Esc 退出放映。浏览器打印时每页幻灯片对应一张纸。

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
node crates/notist-cli/tests/browser/html.cjs dist/page
node crates/notist-cli/tests/browser/preview.cjs examples/slide/talk.md
```
