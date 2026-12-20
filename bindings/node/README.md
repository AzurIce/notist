# @notist/node

在 Notist 工作树的 bindings/node 目录构建本机 Node-API 扩展。需要 Rust 2024 工具链和 Node.js，双运行时测试还需 Bun。构建脚本使用工作区 Cargo.lock 和 Cargo 实际输出路径，不需要全局 napi CLI。

```sh
bun run build
bun run test
# 可选，额外验证一个含组件的嵌套入口
NOTIST_TEST_ENTRY="$(realpath "$entry")" bun run test
bun link
```

在 Nix 环境中，如果构建脚本报 `GLIBC_PRIVATE` 且环境变量向链接器注入了 `/usr/lib`，在干净的开发环境中重建，或使用 `env -u NIX_CFLAGS_COMPILE -u NIX_CFLAGS_LINK -u NIX_LDFLAGS CARGO_TARGET_DIR="$(mktemp -d)" bun run build`。

也可用 `node build.cjs --release`。在消费方声明 `"@notist/node":"link:@notist/node"` 后执行 `bun install`。切换系统、架构或更新 Rust 源码后重新构建。只处理可信本地项目。

```js
import { compile, componentProtocol } from "@notist/node";
const result = compile("notes/index.md");
if (result.ok) {
  for (const { ir, html } of result.blocks) console.log(ir.ctor, html);
} else console.error(result.diagnostics);
```

同步调用从入口发现项目，使用离线包解析和原生求值。不会下载依赖或更新 Notist.lock。成功时 root 是本地根目录，entry 是虚拟路径，ir 使用与 CLI JSON 相同的求值后文档结构，blocks 按正文顶层顺序关联 IR 和 HTML。带注解的分组保留为一个块，包含 layout 依赖时应用分栏样式。components 提供组件模块、名称、标签和本机实现路径。resources 列出类型化资源和 data URL，普通 Markdown 图片相对入口直接内嵌。componentProtocol 是供浏览器使用的组件协议源码，调用方负责打包和注册模块。

失败时检查 diagnostics。语法和类型错误带模块和字节范围，求值错误为 eval，项目、IO、替换与渲染错误为 host。详见 index.d.ts。
