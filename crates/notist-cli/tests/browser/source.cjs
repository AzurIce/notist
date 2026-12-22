const fs = require("node:fs");
const { join, resolve } = require("node:path");
const { tmpdir } = require("node:os");
const { spawn, execFileSync } = require("node:child_process");
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");

(async () => {
  const dir = fs.mkdtempSync(join(tmpdir(), "slides-source-"));
  const repoRoot = resolve(__dirname, "../../../..");
  const slidesPkg = join(repoRoot, "packages/slides");
  const cli = process.env.NOTIST || "notist";
  const write = (rel, text) => {
    const p = join(dir, rel);
    fs.mkdirSync(require("node:path").dirname(p), { recursive: true });
    fs.writeFileSync(p, text);
  };

  let browser, server;
  try {
    write(
      "Notist.toml",
      `[package]\nname = "source-test"\n[dependencies]\nslides = { path = ${JSON.stringify(slidesPkg)} }\n`,
    );

    const longLine =
      "const veryLongLine = `" +
      "notist-slide-source-long-segment-".repeat(8) +
      "`;";
    const manyLines = Array.from(
      { length: 60 },
      (_, i) => `- 第 ${String(i + 1).padStart(2, "0")} 行：验证长页滚动不会误翻页`,
    ).join("\n");

    const deckSource = [
      '#import "slides": Presentation, Scene, Cover, Fade, Note',
      "",
      "@!Presentation {}",
      "",
      '@Scene { layout: Cover, name: "封面" }',
      "# 源码视图验证",
      "",
      "%% PRIVATE_COMMENT_SHOULD_NOT_LEAK_BY_DEFAULT %%",
      "",
      "@Note",
      "封面备注 **要点**",
      "",
      "---",
      "",
      '@Scene { name: "长页与长行", transition: Fade }',
      "## 长页、假分隔线与安全转义",
      "",
      "```js",
      "---",
      longLine,
      "</script><img src=x onerror=\"window.__xss=1\">",
      "<script>window.__xss=2</script>",
      "```",
      "",
      "> ---",
      "> 引用内的分隔线不能切页",
      "",
      manyLines,
      "",
      "---",
      "",
      '@Scene { name: "末页" }',
      "## 结束页",
      "",
      "正文内容。",
      "",
    ].join("\n");

    write("talk.md", deckSource);

    // 1. Default offline export: NO source leaked, switcher hidden.
    execFileSync(cli, ["slide", "build", "talk.md", "offline-default.html"], {
      cwd: dir,
    });
    const defaultHtml = fs.readFileSync(join(dir, "offline-default.html"), "utf8");
    assert.ok(!defaultHtml.includes("PRIVATE_COMMENT_SHOULD_NOT_LEAK_BY_DEFAULT"));
    assert.ok(!defaultHtml.includes("@!Presentation"));
    assert.ok(!defaultHtml.includes(dir));

    // 2. Explicit --embed-source offline export.
    execFileSync(
      cli,
      ["slide", "build", "talk.md", "offline-source.html", "--embed-source"],
      { cwd: dir },
    );
    const sourceHtml = fs.readFileSync(join(dir, "offline-source.html"), "utf8");
    assert.ok(sourceHtml.includes("PRIVATE_COMMENT_SHOULD_NOT_LEAK_BY_DEFAULT"));
    assert.ok(!sourceHtml.includes(dir));

    browser = await chromium.launch({
      headless: true,
      executablePath:
        process.env.CHROME ||
        execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
      args: ["--disable-background-networking"],
    });

    // Check default offline build in browser: view switcher & source panel stay hidden.
    {
      const page = await browser.newPage({
        offline: true,
        viewport: { width: 1440, height: 900 },
      });
      const errors = [];
      page.on("pageerror", (e) => errors.push(e));
      page.on("request", (r) => {
        if (!/^(file|data):/.test(r.url())) errors.push(r.url());
      });
      await page.goto("file://" + join(dir, "offline-default.html"));
      await page.waitForSelector("body[data-ready]");
      assert.equal(await page.locator("#view-mode").isVisible(), false);
      assert.equal(await page.locator("#source-panel").isVisible(), false);
      assert.deepEqual(errors, []);
      await page.close();
    }

    // Check --embed-source offline build in browser.
    {
      const page = await browser.newPage({
        offline: true,
        viewport: { width: 1440, height: 900 },
      });
      const errors = [];
      page.on("pageerror", (e) => errors.push(e));
      page.on("console", (msg) => {
        if (msg.type() === "error") errors.push(msg.text());
      });
      page.on("request", (r) => {
        if (!/^(file|data):/.test(r.url())) errors.push(r.url());
      });

      await page.goto("file://" + join(dir, "offline-source.html"));
      await page.waitForSelector("body[data-ready]");

      // Default mode is preview, switcher is visible.
      assert.equal(await page.locator("#view-mode").isVisible(), true);
      assert.equal(await page.locator("#source-panel").isVisible(), false);
      assert.equal(await page.locator("output").innerText(), "01 / 03");

      // Switch to split mode, verify slide 1 preserved + side-by-side layout + syntax highlight + preamble.
      await page.click('[data-view="split"]');
      assert.equal(await page.locator("body").getAttribute("data-view"), "split");
      assert.equal(await page.locator("output").innerText(), "01 / 03");
      assert.equal(await page.locator("#source-panel").isVisible(), true);
      assert.equal(await page.locator("main article:not([hidden])").isVisible(), true);
      assert.equal(await page.locator("#source-meta").innerText(), "01 / 03 · L5–L11");
      assert.ok((await page.locator("#source-code .z-keyword").count()) > 0);
      assert.ok((await page.locator("#source-code .z-comment").count()) > 0);

      // Expand document header (文档头) and check lines 1..3.
      assert.equal(await page.locator("#source-header-block").isVisible(), true);
      await page.click("#source-header-block summary");
      assert.equal(await page.locator("#source-header-meta").innerText(), "L1–L3");
      assert.match(
        await page.locator("#source-header-code").innerText(),
        /#import "slides"/,
      );
      assert.match(
        await page.locator("#source-header-code").innerText(),
        /@!Presentation/,
      );

      // Verify selection copies verbatim source with blank lines and NO line numbers.
      const selected = await page.evaluate(() => {
        const range = document.createRange();
        range.selectNodeContents(document.querySelector("#source-code"));
        const sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(range);
        return sel.toString();
      });
      assert.equal(
        selected,
        '@Scene { layout: Cover, name: "封面" }\n# 源码视图验证\n\n%% PRIVATE_COMMENT_SHOULD_NOT_LEAK_BY_DEFAULT %%\n\n@Note\n封面备注 **要点**',
      );
      await page.evaluate(() => window.getSelection().removeAllRanges());

      // Copy button gives feedback.
      await page.click("#source-copy");
      await page
        .locator("#source-copy .source-copy-label")
        .filter({ hasText: "已复制" })
        .waitFor({ timeout: 2500 });

      // Notes drawer coexists cleanly in split and source modes.
      await page.click("#toggle-notes");
      assert.equal(await page.locator("#notes-panel").isVisible(), true);
      assert.match(await page.locator("#notes-body").innerText(), /封面备注 要点/);

      // Switch to Slide 2 (long page, long line, XSS payloads) via thumbnail.
      await page.locator("nav > button").nth(1).click();
      assert.equal(await page.locator("output").innerText(), "02 / 03");
      assert.equal(await page.evaluate(() => window.__xss), undefined);
      assert.match(
        await page.locator("#source-code").innerText(),
        /<\/script><img src=x onerror="window\.__xss=1">/,
      );

      // Switch to full-page source mode, preserving Slide 2.
      await page.click('[data-view="source"]');
      assert.equal(await page.locator("body").getAttribute("data-view"), "source");
      assert.equal(await page.locator("output").innerText(), "02 / 03");
      assert.equal(await page.locator("main").isVisible(), false);
      assert.equal(await page.locator("#source-panel").isVisible(), true);

      // Verify long page vertical scroll + long line horizontal scroll + wrap toggle.
      const scrollMetrics = await page.evaluate(() => {
        const el = document.querySelector("#source-scroll");
        return {
          vOverflow: el.scrollHeight > el.clientHeight + 100,
          hOverflow: el.scrollWidth > el.clientWidth + 50,
        };
      });
      assert.equal(scrollMetrics.vOverflow, true, "long slide must scroll vertically");
      assert.equal(scrollMetrics.hOverflow, true, "long line must scroll horizontally when unwrapped");

      // Focus source scroll area, scroll with wheel & keyboard, select text: MUST NOT turn slide!
      await page.click("#source-scroll");
      await page.mouse.wheel(0, 360);
      await page.waitForFunction(
        () => document.querySelector("#source-scroll").scrollTop > 0,
        null,
        { timeout: 2500 },
      );
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("PageDown");
      await page.keyboard.press("Space");
      await page.keyboard.press("ArrowRight");
      await page.keyboard.press("ArrowLeft");
      // Wait for smooth wheel scroll momentum to settle before mouse drag-selection.
      await page.waitForTimeout(300);
      // Also drag-select visible text inside source scroll area and press Space / ArrowRight.
      const visibleLine = await page.evaluate(() => {
        const sc = document.querySelector("#source-scroll").getBoundingClientRect();
        for (const el of document.querySelectorAll("#source-code .source-text")) {
          const r = el.getBoundingClientRect();
          if (el.textContent.trim().length > 10 && r.top >= sc.top + 8 && r.bottom <= sc.bottom - 8) {
            return { x: r.left + 40, y: r.top + r.height / 2 };
          }
        }
        return null;
      });
      assert.ok(visibleLine, "expected a visible source line to drag-select");
      await page.mouse.move(visibleLine.x, visibleLine.y);
      await page.mouse.down();
      await page.mouse.move(visibleLine.x + 140, visibleLine.y, { steps: 5 });
      await page.mouse.up();
      const draggedText = await page.evaluate(() => window.getSelection().toString());
      assert.ok(draggedText.length > 0, "drag selection inside source should select text");
      await page.keyboard.press("Space");
      await page.keyboard.press("ArrowRight");
      assert.equal(
        await page.locator("output").innerText(),
        "02 / 03",
        "scrolling/selecting/keyboard inside source must not turn slide",
      );
      await page.evaluate(() => window.getSelection().removeAllRanges());

      // Toggle wrap on -> horizontal overflow disappears.
      await page.click("#source-wrap");
      assert.equal(await page.locator("#source-wrap").getAttribute("aria-pressed"), "true");
      const wrappedOverflow = await page.evaluate(() => {
        const el = document.querySelector("#source-scroll");
        return el.scrollWidth <= el.clientWidth + 2;
      });
      assert.equal(wrappedOverflow, true, "wrap toggle must eliminate horizontal overflow");
      await page.click("#source-wrap");

      // Light & dark theme check on source panel.
      const lightBg = await page.evaluate(
        () => getComputedStyle(document.querySelector("#source-panel")).backgroundColor,
      );
      await page.click("#theme-toggle");
      const darkBg = await page.evaluate(
        () => getComputedStyle(document.querySelector("#source-panel")).backgroundColor,
      );
      assert.notEqual(lightBg, darkBg, "theme toggle must update source panel palette");

      // Medium & small viewport responsive checks.
      await page.click("#toggle-notes"); // close notes
      await page.click('[data-view="split"]');
      for (const [width, height, expectStacked] of [
        [1024, 768, false],
        [720, 820, true],
      ]) {
        await page.setViewportSize({ width, height });
        await page.waitForTimeout(80);
        const layout = await page.evaluate(() => {
          const header = document.querySelector("header");
          const mainR = document.querySelector("main").getBoundingClientRect();
          const srcR = document.querySelector("#source-panel").getBoundingClientRect();
          return {
            headerOverflow: header.scrollWidth > header.clientWidth + 1,
            mainR: { left: mainR.left, right: mainR.right, top: mainR.top, bottom: mainR.bottom, width: mainR.width, height: mainR.height },
            srcR: { left: srcR.left, right: srcR.right, top: srcR.top, bottom: srcR.bottom, width: srcR.width, height: srcR.height },
          };
        });
        assert.equal(layout.headerOverflow, false, `toolbar overflowed at ${width}x${height}`);
        if (expectStacked) {
          assert.ok(layout.srcR.top >= layout.mainR.bottom - 2, `expected stacked split at ${width}x${height}`);
        } else {
          assert.ok(layout.srcR.left >= layout.mainR.right - 2, `expected side-by-side split at ${width}x${height}`);
        }
      }
      await page.setViewportSize({ width: 1440, height: 900 });

      // Fullscreen presentation from source mode hides source and restores source mode on exit.
      await page.click('[data-view="source"]');
      await page.click("#play");
      await page.waitForFunction(() => document.fullscreenElement !== null, null, {
        timeout: 2500,
      });
      assert.equal(await page.locator("#source-panel").isVisible(), false);
      assert.equal(await page.locator("main article:not([hidden])").isVisible(), true);
      await page.keyboard.press("ArrowRight");
      assert.equal(await page.locator("output").innerText(), "03 / 03");
      await page.keyboard.press("Escape");
      await page.waitForFunction(() => !document.body.classList.contains("playing"), null, {
        timeout: 2500,
      });
      assert.equal(await page.locator("body").getAttribute("data-view"), "source");
      assert.equal(await page.locator("#source-panel").isVisible(), true);
      assert.match(await page.locator("#source-code").innerText(), /## 结束页/);

      // Print / PDF while in source mode prints ONLY the 3 slides.
      const pdf = await page.pdf({
        preferCSSPageSize: true,
        printBackground: true,
      });
      assert.equal((pdf.toString("latin1").match(/\/Type \/Page\b/g) || []).length, 3);

      assert.deepEqual(errors, []);
      await page.close();
    }

    // 3. Dev server: hot reload, add/delete slides, scroll preservation, bidirectional editor sync.
    {
      const session = require("node:crypto").randomBytes(32).toString("hex");
      server = spawn(cli, ["slide", "dev", "talk.md", "0"], {
        cwd: dir,
        env: { ...process.env, NOTIST_SLIDE_SESSION: session },
        stdio: ["pipe", "pipe", "inherit"],
      });
      const lines = require("node:readline").createInterface({
        input: server.stdout,
      })[Symbol.asyncIterator]();
      const address = (await lines.next()).value;
      const snap1 = JSON.parse((await lines.next()).value);

      const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
      const errors = [];
      page.on("pageerror", (e) => errors.push(e));
      page.setDefaultTimeout(8000);
      await page.goto(address);
      await page.waitForSelector("body[data-ready]");

      await page.click('[data-view="split"]');
      await page.locator("nav > button").nth(1).click();
      await page.evaluate(() => {
        document.querySelector("#source-scroll").scrollTop = 220;
      });

      // Hot-reload edit on slide 2 keeps scroll position and updates source live.
      const updatedSource = deckSource.replace("引用内的分隔线不能切页", "热重载后的新引用");
      write("talk.md", updatedSource);
      const snap2 = JSON.parse((await lines.next()).value);
      await page
        .locator("#source-code")
        .filter({ hasText: "热重载后的新引用" })
        .waitFor();
      const keptScroll = await page.evaluate(
        () => document.querySelector("#source-scroll").scrollTop,
      );
      assert.ok(keptScroll >= 180, `expected scrollTop preserved on hot reload, got ${keptScroll}`);

      // Bidirectional editor sync in split/source mode:
      await page.locator("#source-sync:enabled").click();
      // Editor -> Browser cursor jumps to slide 3 and highlights source line.
      const slide3LineIdx = updatedSource.split("\n").findIndex((l) => l.includes("## 结束页"));
      server.stdin.write(
        JSON.stringify({ revision: snap2.revision, line: slide3LineIdx }) + "\n",
      );
      await page.locator("#source-code").filter({ hasText: "## 结束页" }).waitFor();
      assert.equal(await page.locator("output").innerText(), "03 / 03");
      assert.ok(
        (await page
          .locator(`#source-code .source-line[data-line="${slide3LineIdx + 1}"].source-line-flash`)
          .count()) > 0,
      );

      // Browser -> Editor: click line number gutter in source mode sends cursor back to editor.
      await page.click('[data-view="source"]');
      const respPromise = page.waitForResponse((r) => r.url().includes("/_notist/cursor"));
      await page
        .locator(`#source-code .source-line[data-line="${slide3LineIdx + 1}"] .source-ln`)
        .click();
      assert.equal((await respPromise).status(), 204);
      const sentBack = JSON.parse((await lines.next()).value);
      assert.deepEqual(sentBack, { revision: snap2.revision, line: slide3LineIdx });

      // Delete slide 3 while viewing slide 3 -> clamps to slide 2 and syncs source cleanly!
      const withoutSlide3 = updatedSource.slice(0, updatedSource.lastIndexOf("\n---\n"));
      write("talk.md", withoutSlide3);
      await lines.next(); // consume snapshot
      await page.locator("#source-code").filter({ hasText: "热重载后的新引用" }).waitFor();
      assert.equal(await page.locator("output").innerText(), "02 / 02");

      assert.deepEqual(errors, []);
      await page.close();
      server.kill();
    }

    console.log("Source View OK");
  } finally {
    server?.kill();
    await browser?.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
})();
