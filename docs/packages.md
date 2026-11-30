@!(title: "独立站点组织")

# 独立站点组织

每个站点目录各自放置一份扁平的 `notist-ssg.toml`，站点之间彼此隔离、不隐式继承父目录或兄弟目录的配置：

```toml
title = "My Site"
content = "content"
output = "public"
```

- 在站点目录内直接执行 `notist-ssg build` / `notist-ssg serve` / `notist-ssg check` 即可自动定位最近的 `notist-ssg.toml`。
- 在仓库根目录同时管理多个站点时，通过 `--config <path>` 显式指定目标站点，例如：

```sh
notist-ssg --config examples/site/notist-ssg.toml build
notist-ssg --config examples/site/notist-ssg.toml serve
```

- 若希望覆盖默认输出目录，传入 `--out-dir <dir>`（相对当前工作目录解析）。
