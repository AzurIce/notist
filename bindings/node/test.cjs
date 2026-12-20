const assert = require("node:assert/strict");
const { mkdtempSync, mkdirSync, writeFileSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join, relative } = require("node:path");
const { compile, componentProtocol } = require(".");
const root = mkdtempSync(join(tmpdir(), "notist-"));
try {
  const entry = join(root, "notes", "example.md");
  mkdirSync(join(root, "notes"));
  writeFileSync(join(root, "Notist.toml"), '[package]\nname="example"');
  writeFileSync(entry, "## Hello\n\nWorld");
  const doc = compile(relative(process.cwd(), entry));
  assert.equal(doc.ok, true, JSON.stringify(doc.diagnostics));
  assert.equal(doc.entry, "notes/example.md");
  assert.equal(doc.blocks[0].ir.heading_level, 2);
  assert.match(doc.blocks[0].html, /<h2/);
  assert.match(componentProtocol, /registerComponents/);
  writeFileSync(entry, '@{ class: "group" }\n#[\n    A\n\n    B\n]');
  const grouped = compile(entry);
  assert.equal(grouped.blocks.length, 1);
  assert.equal(grouped.blocks[0].ir.ctor, "fragment");
  assert.match(
    grouped.blocks[0].html,
    /<div class="group"><p>A<\/p><p>B<\/p><\/div>/,
  );
  writeFileSync(entry, "#does_not_exist()");
  const error = compile(entry);
  assert.equal(error.ok, false);
  assert.equal(error.diagnostics[0].module, doc.entry);
  assert.ok(error.diagnostics[0].end > error.diagnostics[0].start);
  assert.equal(compile(join(root, "missing.md")).diagnostics[0].phase, "host");
  if (process.env.NOTIST_TEST_ENTRY) {
    const real = compile(process.env.NOTIST_TEST_ENTRY);
    assert.ok(real.ok, JSON.stringify(real.diagnostics));
    assert.equal(join(real.root, real.entry), process.env.NOTIST_TEST_ENTRY);
    assert.ok(real.entry.includes("/"));
    assert.ok(real.components.length > 0);
    console.log(
      real.root,
      real.entry,
      real.blocks.length,
      real.components.map((c) => c.name),
    );
  }
  console.log(process.execPath, "OK");
} finally {
  rmSync(root, { recursive: true, force: true });
}
