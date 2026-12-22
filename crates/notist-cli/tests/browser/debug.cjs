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
  const write = (text) => fs.writeFileSync(join(cwd, "debug.md"), text);
  let server, browser;
  try {
    fs.cpSync(join(root, "packages/slides"), join(cwd, "packages/slides"), { recursive: true });
    fs.writeFileSync(
      join(cwd, "Notist.toml"),
      `[package]\nname = "debug-test"\n[dependencies]\nslides = { path = "packages/slides" }\n`,
    );
    for (const file of ["debug.md", "slides.not", "syntax_compare.js"]) {
      fs.copyFileSync(join(root, "examples/slide", file), join(cwd, file));
    }
    const manuscript = fs.readFileSync(join(cwd, "debug.md"), "utf8");
    const ast = run("cst", "debug.md");
    const evaluated = JSON.parse(run("json", "debug.md")).core;
    const blocks = evaluated.children[0].children;

    browser = await chromium.launch({
      executablePath:
        process.env.CHROME || execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
      headless: true,
      args: ["--headless=new"],
    });
    const ctx = await browser.newContext({
      permissions: ["clipboard-read", "clipboard-write"],
      viewport: { width: 1440, height: 900 },
      colorScheme: "light",
    });
    ctx.setDefaultTimeout(8000);
    const errors = [];
    ctx.on("page", (p) => p.on("pageerror", (e) => errors.push(e.message)));
    const page = await ctx.newPage();

    // 1. Offline `slide build`: zero debug DOM / CSS / JS / strings leaked.
    for (const embed of [false, true]) {
      run("slide", "build", "debug.md", "export.html", ...(embed ? ["--embed-source"] : []));
      const html = fs.readFileSync(join(cwd, "export.html"), "utf8");
      assert.doesNotMatch(html, /open-debug|_notist\/debug|求值前 IR|CheckedExpr|debug-panel/);
      assert.equal(html.includes("这条注释仅在源码中可见"), embed);
      await page.goto("file://" + join(cwd, "export.html"));
      await page.waitForSelector("body[data-ready]");
      assert.equal(await page.locator("#open-debug").count(), 0);
      assert.equal(await page.locator("#view-debug").count(), 0);
      assert.equal(await page.locator("#debug-panel").count(), 0);
    }

    // 2. Start dev server and verify 0 debug requests in non-debug modes.
    server = spawn(cli, ["slide", "dev", "debug.md", "0"], { cwd });
    const lines = createInterface({ input: server.stdout })[Symbol.asyncIterator]();
    const url = (await lines.next()).value;
    let requests = 0;
    ctx.on("request", (req) => {
      if (req.url().includes("/_notist/debug/")) requests++;
    });

    await page.goto(url + "#2");
    await page.waitForSelector("body[data-ready]");
    assert.equal(requests, 0);

    // Measure `split` geometry so we can verify zero-jitter alignment with `debug`.
    await page.click('[data-view="split"]');
    assert.equal(requests, 0);
    const splitRects = await page.evaluate(() => ({
      main: document.querySelector("main").getBoundingClientRect().toJSON(),
      right: document.querySelector("#source-panel").getBoundingClientRect().toJSON(),
    }));

    // 3. Switch to `debug` via top segmented toolbar: keeps left nav + slide preview, swaps right pane.
    await page.click('[data-view="debug"]');
    await page.waitForSelector('#debug-panel:not([hidden])');
    await page.locator("#debug-count", { hasText: "3 块" }).waitFor();
    assert.equal(await page.locator("body").getAttribute("data-view"), "debug");
    assert.equal(await page.locator("main article:not([hidden])").isVisible(), true);
    assert.equal(await page.locator("nav").isVisible(), true);
    assert.equal(page.url(), url + "#2");

    const debugRects = await page.evaluate(() => ({
      main: document.querySelector("main").getBoundingClientRect().toJSON(),
      right: document.querySelector("#debug-panel").getBoundingClientRect().toJSON(),
    }));
    assert.ok(Math.abs(debugRects.main.left - splitRects.main.left) <= 1);
    assert.ok(Math.abs(debugRects.main.width - splitRects.main.width) <= 1);
    assert.ok(Math.abs(debugRects.right.left - splitRects.right.left) <= 1);
    assert.ok(Math.abs(debugRects.right.width - splitRects.right.width) <= 1);

    const copyStageJson = async (name) => {
      await page.click(`[data-stage="${name}"]`);
      await page.click("#debug-copy");
      await page.locator("#debug-copy .source-copy-label", { hasText: "已复制" }).waitFor();
      return JSON.parse(await page.evaluate(() => navigator.clipboard.readText()));
    };

    // AST stage: semantic tree + line numbers + fold/expand + search + exact JSON copy.
    const parsed = await copyStageJson("ast");
    assert.match(ast, /syntax_compare/);
    assert.equal(parsed.blocks[2].Expr.expr.kind.Call[0].kind.Name, "syntax_compare");
    assert.ok(parsed.blocks[1].Quote.body[1].Divider);
    await page.locator("#debug-tree .ir-loc", { hasText: "L19" }).first().waitFor();
    await page.locator("#debug-tree .ir-kind", { hasText: "syntax_compare" }).first().waitFor();

    // Fold / Expand All / Smart 2-level controls
    await page.click("#debug-fold");
    assert.equal(await page.locator("#debug-tree .ir-tree .ir-tree:not([hidden])").count(), 0);
    await page.click("#debug-expand-all");
    await page.locator("#debug-tree .ir-kind", { hasText: "Divider" }).first().waitFor();
    await page.click("#debug-depth-2");

    // Search filter + Escape clear
    await page.fill("#debug-search", "Divider");
    await page.locator("#debug-tree .ir-kind", { hasText: "Divider" }).first().waitFor();
    assert.equal(await page.locator("#debug-tree .ir-kind", { hasText: "syntax_compare" }).count(), 0);
    await page.locator("#debug-search").press("Escape");
    assert.equal(await page.inputValue("#debug-search"), "");
    await page.locator("#debug-search").press("Escape"); // blur

    // Keyboard 2 -> Lowered IR: resolves readable symbol name `slides::syntax_compare`!
    await page.keyboard.press("2");
    assert.equal(await page.getAttribute('[data-stage="lowered"]', "aria-pressed"), "true");
    await page.locator("#debug-tree .ir-kind", { hasText: "slides::syntax_compare" }).first().waitFor();
    const lowered = await copyStageJson("lowered");
    assert.ok(Number.isInteger(lowered.blocks[2].Call[0].Function));
    assert.deepEqual(lowered.blocks[2].Call[3], parsed.blocks[2].Expr.expr.span);
    assert.deepEqual(lowered.blocks[2].Call[3], blocks[6].span);
    assert.equal(lowered.blocks[0].Call[0].Builtin[0], "Heading");

    // Keyboard 3 -> Evaluated IR
    await page.keyboard.press("3");
    assert.equal(await page.getAttribute('[data-stage="evaluated"]', "aria-pressed"), "true");
    await page.locator("#debug-tree .ir-kind", { hasText: "Custom" }).first().waitFor();
    const post = await copyStageJson("evaluated");
    assert.equal(post.blocks[2].kind.Custom.name, blocks[6].ctor);
    assert.deepEqual(post.blocks[2].kind.Custom.props[0][1].String, blocks[6].props.markdown);
    assert.equal(post.blocks.length, 3);

    // Raw JSON escape hatch toggle
    await page.click("#debug-raw-toggle");
    assert.equal(await page.getAttribute("#debug-raw-toggle", "aria-pressed"), "true");
    await page.locator("#debug-tree .raw-json-root").waitFor();
    await page.click("#debug-raw-toggle");
    assert.equal(await page.getAttribute("#debug-raw-toggle", "aria-pressed"), "false");

    // Click line chip L19 -> jumps to `split` mode and flashes source line 19!
    await page.locator("#debug-tree .ir-loc", { hasText: "L19" }).first().click();
    assert.equal(await page.locator("body").getAttribute("data-view"), "split");
    await page.locator('#source-code .source-line[data-line="19"].source-line-flash').waitFor();
    await page.click('[data-view="debug"]');

    // Navigate to page 1 with keyboard ArrowLeft and verify evaluated attrs
    await page.keyboard.press("ArrowLeft");
    await page.locator("output", { hasText: "01 / 04" }).waitFor();
    const first = await copyStageJson("evaluated");
    assert.deepEqual(first.attrs, evaluated.annotations);
    assert.deepEqual(first.blocks[0].attrs, blocks[0].annotations);
    assert.deepEqual(first.blocks[1].attrs, blocks[1].annotations);

    // Theme toggle persists to localStorage and syncs to another tab!
    const tab2 = await ctx.newPage();
    await tab2.goto(url + "debug#3");
    await tab2.waitForSelector("body[data-ready]");
    assert.equal(await tab2.locator("body").getAttribute("data-view"), "debug");
    assert.equal(await tab2.locator("output").innerText(), "03 / 04");
    await page.click("#theme-toggle");
    assert.equal(await page.evaluate(() => localStorage.getItem("notist-slides-ui-theme")), "dark");
    await tab2.waitForFunction(() => document.documentElement.dataset.uiTheme === "dark");
    await page.click("#theme-toggle");
    await tab2.waitForFunction(() => document.documentElement.dataset.uiTheme === "light");

    // Out-of-order delayed response test on tab2: page 2 arrives after jumping to page 3.
    const delayed = tab2.waitForRequest("**/_notist/debug/2");
    const release = Promise.withResolvers();
    const finished = Promise.withResolvers();
    await tab2.route(
      "**/_notist/debug/2",
      async (route) => {
        const response = await route.fetch();
        await release.promise;
        await route.fulfill({ response });
        finished.resolve();
      },
      { times: 1 },
    );
    await tab2.click("#prev");
    await delayed;
    await tab2.evaluate(() => (location.hash = "3"));
    await tab2.locator("output", { hasText: "03 / 04" }).waitFor();
    release.resolve();
    await finished.promise;
    assert.equal(await tab2.locator("output").innerText(), "03 / 04");

    // Shared segment on pages 3 & 4 + hot reload preserving stage!
    const tab2Copy = async (name) => {
      await tab2.click(`[data-stage="${name}"]`);
      await tab2.click("#debug-copy");
      await tab2.locator("#debug-copy .source-copy-label", { hasText: "已复制" }).waitFor();
      return JSON.parse(await tab2.evaluate(() => navigator.clipboard.readText()));
    };
    const sharedLowered = await tab2Copy("lowered");
    await tab2.click("#next");
    await tab2.locator("output", { hasText: "04 / 04" }).waitFor();
    await tab2.locator('#debug-panel[data-page="4"]').waitFor();
    await tab2.locator("#debug-shared-notice:not([hidden])").waitFor();
    assert.match(await tab2.locator("#debug-shared-text").innerText(), /共享/);
    assert.deepEqual(await tab2Copy("lowered"), sharedLowered);
    assert.deepEqual((await tab2Copy("evaluated")).blocks[0].span, blocks.at(-1).span);

    // Hot reload keeps stage="evaluated" and updates tree + live preview!
    write(manuscript.replace("· 下", "· 更新"));
    await tab2.locator("#debug-tree", { hasText: "· 更新" }).waitFor();
    assert.equal(await tab2.getAttribute('[data-stage="evaluated"]', "aria-pressed"), "true");
    assert.match(JSON.stringify(await tab2Copy("evaluated")), /· 更新/);

    // Compile error shows unified error overlay & banner, then empty state, then recovers cleanly!
    write("#undefined_function()");
    await tab2.locator("#dev-error:not([hidden])", { hasText: "undefined_function" }).waitFor();
    write("");
    await tab2.locator('body[data-empty="true"]').waitFor();
    assert.equal(await tab2.locator("#empty-state").isVisible(), true);
    write(manuscript);
    await tab2.locator("output", { hasText: "04 / 04" }).waitFor();
    await tab2.locator("#debug-panel:not([hidden])").waitFor();

    // Standalone /debug#99 clamping + imported `pair.not` shared pages + big i64 precision test!
    fs.writeFileSync(
      join(cwd, "pair.not"),
      "fn pair(big: Int) -> Block { [\n  ## First\n\n  ---\n\n  ## Second\n] }",
    );
    write('#import "./pair.not": pair\n\n#pair(9007199254740993)\n');
    await tab2.goto(url + "debug#99");
    await tab2.waitForSelector("body[data-ready]");
    await tab2.locator("output", { hasText: "02 / 02" }).waitFor();
    assert.equal(tab2.url(), url + "debug#2");
    await tab2.locator("#debug-shared-notice:not([hidden])").waitFor();
    assert.match(await tab2.locator("#debug-shared-text").innerText(), /共享/);
    await tab2.click('[data-stage="lowered"]');
    await tab2.locator("#debug-tree .ir-kind", { hasText: "pair::pair" }).first().waitFor();
    await tab2.click("#debug-copy");
    await tab2.locator("#debug-copy .source-copy-label", { hasText: "已复制" }).waitFor();
    const rawClipboard = await tab2.evaluate(() => navigator.clipboard.readText());
    assert.ok(rawClipboard.includes("9007199254740993"), "copied JSON must preserve exact i64 literal");
    assert.match(JSON.stringify(await tab2Copy("evaluated")), /Second/);
    assert.match(JSON.stringify(await tab2Copy("ast")), /pair/);

    assert.deepEqual(errors, []);
    console.log("Slide debug OK");
  } finally {
    server?.kill();
    await browser?.close();
    fs.rmSync(cwd, { recursive: true, force: true });
  }
})();
