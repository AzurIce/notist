const assert = require("node:assert/strict");
const { spawn, execFileSync } = require("node:child_process");
const fs = require("node:fs");
const { join, resolve } = require("node:path");
const { tmpdir } = require("node:os");
const { createInterface } = require("node:readline");
const { chromium } = require("playwright-core");

(async () => {
  const root = resolve(__dirname, "../../../..");
  const cwd = fs.mkdtempSync(join(tmpdir(), "slides-debug-"));
  const cli = process.env.NOTIST || "notist";
  const run = (...args) => execFileSync(cli, args, { cwd, encoding: "utf8" });
  const write = text => fs.writeFileSync(join(cwd, "debug.md"), text);
  let server, browser;
  try {
    fs.cpSync(join(root, "packages/slides"), join(cwd, "packages/slides"), { recursive: true });
    fs.writeFileSync(join(cwd, "Notist.toml"),
      `[package]\nname = "debug-test"\n[dependencies]\nslides = { path = "packages/slides" }\n`);
    for (const file of ["debug.md", "slides.not", "syntax_compare.js"]) {
      fs.copyFileSync(join(root, "examples/slide", file), join(cwd, file));
    }
    const manuscript = fs.readFileSync(join(cwd, "debug.md"), "utf8");
    const ast = run("cst", "debug.md");
    const evaluated = JSON.parse(run("json", "debug.md")).core;
    const blocks = evaluated.children[0].children;
    browser = await chromium.launch({
      executablePath: process.env.CHROME || execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
      headless: true,
    });
    const ctx = await browser.newContext({ permissions: ["clipboard-read", "clipboard-write"],
      viewport: { width: 1360, height: 820 }, colorScheme: "light" });
    ctx.setDefaultTimeout(6000);
    const errors = [];
    ctx.on("page", page => page.on("pageerror", e => errors.push(e.message)));
    const preview = await ctx.newPage();
    for (const embed of [false, true]) {
      run("slide", "build", "debug.md", "export.html", ...(embed ? ["--embed-source"] : []));
      const html = fs.readFileSync(join(cwd, "export.html"), "utf8");
      assert.doesNotMatch(html, /open-debug|_notist\/debug|求值前 IR|CheckedExpr/);
      assert.equal(html.includes("这条注释仅在源码中可见"), embed);
      await preview.goto("file://" + join(cwd, "export.html"));
      await preview.waitForSelector("body[data-ready]");
      assert.equal(await preview.locator("#open-debug").count(), 0);
    }

    server = spawn(cli, ["slide", "dev", "debug.md", "0"], { cwd });
    const lines = createInterface({ input: server.stdout })[Symbol.asyncIterator]();
    const url = (await lines.next()).value;
    let requests = 0;
    ctx.on("request", req => { if (req.url().includes("/_notist/debug/")) requests++; });
    await preview.goto(url + "#2");
    await preview.waitForSelector("body[data-ready]");
    assert.equal(requests, 0);
    const opened = ctx.waitForEvent("page");
    await preview.click("#open-debug");
    const page = await opened;
    const ready = n => page.locator("output", { hasText: n + " / 4" }).waitFor();
    await ready(2);
    assert.equal(page.url(), url + "debug#2");
    assert.equal(preview.url(), url + "#2");
    assert.equal(await page.innerText("#lines"), "L19 – L27");
    const stage = async name => {
      await page.click(`[data-stage="${name}"]`);
      await page.click("#copy");
      await page.getByText("已复制", { exact: true }).waitFor();
      return JSON.parse(await page.evaluate(() => navigator.clipboard.readText()));
    };
    const snapshot = async name => {
      if (process.env.SHOTS) await page.screenshot({ path: join(process.env.SHOTS, name + ".png") });
    };
    const parsed = await stage("ast");
    assert.match(ast, /syntax_compare/);
    assert.equal(parsed.blocks[2].Expr.expr.kind.Call[0].kind.Name, "syntax_compare");
    assert.ok(parsed.blocks[1].Quote.body[1].Divider);
    await page.click("#fold");
    assert.equal(await page.locator("#tree details[open]").count(), 0);
    await page.locator("#tree summary").first().click();
    await page.locator("#tree > details > details > summary").nth(1).click();
    await page.locator("#tree summary:visible").filter({ hasText: "body" }).first().click();
    await page.locator("#tree summary:visible").filter({ hasText: "Divider" }).first().waitFor();
    await snapshot("ast-light");
    const lowered = await stage("lowered");
    assert.ok(Number.isInteger(lowered.blocks[2].Call[0].Function));
    assert.deepEqual(lowered.blocks[2].Call[3], parsed.blocks[2].Expr.expr.span);
    assert.deepEqual(lowered.blocks[2].Call[3], blocks[6].span);
    assert.equal(lowered.blocks[0].Call[0].Builtin[0], "Heading");
    await snapshot("lowered-light");
    const post = await stage("evaluated");
    assert.equal(post.blocks[2].kind.Custom.name, blocks[6].ctor);
    assert.deepEqual(post.blocks[2].kind.Custom.props[0][1].String, blocks[6].props.markdown);
    assert.equal(post.blocks.length, 3);
    await page.click("#prev");
    await ready(1);
    const first = await stage("evaluated");
    assert.deepEqual(first.attrs, evaluated.annotations);
    assert.deepEqual(first.blocks[0].attrs, blocks[0].annotations);
    assert.deepEqual(first.blocks[1].attrs, blocks[1].annotations);
    await page.click("#theme");
    await page.locator("#tree summary").filter({ hasText: "attrs" }).first().click();
    await page.locator("#tree summary:visible").filter({ hasText: "::Scene" }).first().click();
    await page.locator("#tree summary:visible").filter({ hasText: "fields" }).first().click();
    await page.locator("#tree summary:visible").filter({ hasText: "::Layout" }).first().waitFor();
    await snapshot("evaluated-dark");
    // Let a page-2 response arrive after navigation to page 3.
    const delayed = page.waitForRequest("**/_notist/debug/2");
    const release = Promise.withResolvers();
    const finished = Promise.withResolvers();
    await page.route("**/_notist/debug/2", async route => {
      const response = await route.fetch();
      await release.promise;
      await route.fulfill({ response });
      finished.resolve();
    }, { times: 1 });
    await page.click("#next");
    await delayed;
    await page.evaluate(() => location.hash = "3");
    await ready(3);
    release.resolve();
    await finished.promise;
    assert.equal(await page.innerText("output"), "3 / 4");
    // Also load the standalone URL with no preview bootstrap.
    await page.reload();
    await ready(3);
    const shared = await stage("lowered");
    await page.click("#next");
    await ready(4);
    assert.match(await page.innerText("#message"), /共享/);
    assert.deepEqual(await stage("lowered"), shared);
    assert.deepEqual((await stage("evaluated")).blocks[0].span, blocks.at(-1).span);
    write(manuscript.replace("· 下", "· 更新"));
    await page.locator("#code", { hasText: "· 更新" }).waitFor();
    assert.equal(await page.getAttribute('[data-stage="evaluated"]', "aria-pressed"), "true");
    assert.match(JSON.stringify(await stage("evaluated")), /· 更新/);
    write("#undefined_function()");
    await page.locator("#message", { hasText: "undefined_function" }).waitFor();
    assert.equal(await page.locator("section").isVisible(), false);
    write("");
    await page.locator("#message", { hasText: "文稿为空" }).waitFor();
    write(manuscript);
    await ready(4);
    await page.click("#back");
    await page.waitForURL(url + "#4");
    fs.writeFileSync(join(cwd, "pair.not"), "fn pair() -> Block { [\n  ## First\n\n  ---\n\n  ## Second\n] }");
    write('#import "./pair.not": pair\n\n#pair()\n');
    await page.goto(url + "debug#99");
    await page.locator("output", { hasText: "2 / 2" }).waitFor();
    assert.equal(page.url(), url + "debug#2");
    assert.match(await page.innerText("#message"), /共享/);
    assert.match(JSON.stringify(await stage("evaluated")), /Second/);
    assert.match(JSON.stringify(await stage("ast")), /pair/);
    assert.deepEqual(errors, []);
    console.log("Slide debug OK");
  } finally {
    server?.kill();
    await browser?.close();
    fs.rmSync(cwd, { recursive: true, force: true });
  }
})();
