const { execFileSync } = require("node:child_process");
const { copyFileSync, renameSync } = require("node:fs");
const { join } = require("node:path");
const output = execFileSync(
  "cargo",
  [
    "build",
    "--locked",
    "-p",
    "notist-node",
    "--message-format=json-render-diagnostics",
    ...process.argv.slice(2),
  ],
  {
    cwd: __dirname,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
    maxBuffer: 16 << 20,
  },
);
const artifact = output
  .trim()
  .split("\n")
  .map((line) => JSON.parse(line))
  .find(
    (m) => m.reason === "compiler-artifact" && m.target.name === "notist_node",
  );
const dest = join(__dirname, "notist.node");
copyFileSync(artifact.filenames[0], dest + ".tmp");
renameSync(dest + ".tmp", dest);
