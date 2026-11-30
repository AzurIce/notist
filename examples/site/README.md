# Notist site example

This site demonstrates templates, static resources, Sass, and site data.
From the Notist repository root, run:

```sh
cargo run -p notist-ssg -- --config examples/site/notist-ssg.toml build
cargo run -p notist-ssg -- --config examples/site/notist-ssg.toml serve
```

Build output defaults to `examples/site/public/` (override with `--out-dir`).
`serve` prints the local preview URL and keeps generated files in memory.
