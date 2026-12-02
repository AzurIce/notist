# Notist site example

This site demonstrates templates, static resources, Sass, and site data.
From the Notist repository root, run:

```sh
cargo run -p notist-cli -- build -p notist-site
cargo run -p notist-cli -- serve -p notist-site
```

Build output defaults to `notist-output/notist-site/` (override with `--out-dir`).
`serve` prints the local preview URL and keeps generated files in memory.
