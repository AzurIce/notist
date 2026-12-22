const { chromium } = require("playwright-core"),
  assert = require("node:assert/strict");
(async () => {
  const browser = await chromium.launch({
    executablePath:
      process.env.CHROME ||
      require("node:child_process")
        .execFileSync("which", ["chromium"], { encoding: "utf8" })
        .trim(),
    headless: true,
    args: ["--disable-background-networking"],
  });
  try {
    const page = await browser.newPage({
      offline: true,
      viewport: { width: 1440, height: 900 },
    });
    const errors = [];
    page.on("popup", () => errors.push("popup"));
    page.on("pageerror", (e) => {
      console.log(e.message.slice(0, 200));
      errors.push(e);
    });
    page.on("console", (msg) => {
      if (msg.type() === "error") errors.push(msg.text().slice(0, 180));
    });
    page.on("dialog", (d) => {
      errors.push(d.message());
      d.dismiss();
    });
    page.on("request", (r) => {
      if (!/^(file|data):/.test(r.url())) errors.push(r.url());
    });
    await page.goto("file://" + process.cwd() + "/dist/slides.html");
    await page.waitForSelector("body[data-ready]", { timeout: 3000 });
    const key = (k) => page.keyboard.press(k);
    const check = async (i) =>
      assert.equal(await page.locator("output").innerText(), "0" + i + " / 06");
    for (const [width, height] of [
      [1440, 900],
      [1024, 768],
      [1920, 1080],
    ]) {
      await page.setViewportSize({ width, height });
      for (let i = 1; i <= 6; i++) {
        await page
          .locator("nav > button")
          .nth(i - 1)
          .click();
        await check(i);
        await page.waitForTimeout(310);
        const info = await page.evaluate(() => {
          const a = document.querySelector("main article:not([hidden])"),
            c = a.firstChild,
            r = a.getBoundingClientRect();
          const overflow = [];
          for (const el of [
            c,
            ...c.querySelectorAll("*"),
            ...[...c.querySelectorAll("[notist-content]")].flatMap((h) => [
              ...h.shadowRoot.querySelectorAll("*"),
            ]),
          ]) {
            if (
              el.clientWidth &&
              (el.scrollWidth > el.clientWidth + 1 ||
                el.scrollHeight > el.clientHeight + 1)
            )
              overflow.push([
                el.tagName,
                el.scrollWidth,
                el.clientWidth,
                el.scrollHeight,
                el.clientHeight,
              ]);
          }
          return {
            overflow,
            visible:
              r.top >= -1 &&
              r.bottom <= innerHeight + 1 &&
              r.left >= -1 &&
              r.right <= innerWidth + 1 &&
              Math.abs(r.width / r.height - 16 / 9) < 0.001,
          };
        });
        if (info.overflow.length || !info.visible)
          errors.push([width, i, info]);
        if (width === 1440)
          await page.screenshot({ path: "dist/slide-" + i + ".png" });
      }
    }
    assert.equal(await page.locator("main [notist-content]").count(), 2);
    assert.equal(await page.locator("main [notist-markdown] tbody tr").count(), 5);
    await key("ArrowRight");
    await check(6);
    await key("ArrowLeft");
    await check(5);
    await key("Space");
    await check(6);
    // Backward navigation uses the outgoing scene's transition.
    await key("ArrowLeft"); // 6 -> 5: Cut
    await check(5);
    await page.locator("nav > button").nth(1).click(); // 5 -> 2: Fade
    assert.ok(
      await page.evaluate(
        () =>
          document.querySelector("main article:not([hidden])").getAnimations()
            .length > 0,
      ),
    );
    await page.click("#play");
    await page.waitForFunction(
      () => document.fullscreenElement !== null,
      null,
      { timeout: 2500 },
    );
    await check(2);
    await page.locator("main [notist-markdown] td").first().click();
    await check(2);
    await key("ArrowRight");
    await check(3);
    assert.equal(
      await page.evaluate(
        () =>
          document.querySelector("main article:not([hidden])").getAnimations()
            .length,
      ),
      0,
    );
    await page.mouse.click(800, 500);
    await check(4);
    await page.locator("main [notist-source] button").last().click();
    await check(4);
    assert.match(
      await page.locator("main [notist-source] pre").textContent(),
      /一级标题/,
    );
    await key("Space");
    await check(4);
    assert.ok(
      await page
        .locator("main [notist-source] pre")
        .evaluate(
          (el) =>
            el.getBoundingClientRect().bottom <
            document
              .querySelector("main article:not([hidden]) footer")
              .getBoundingClientRect().top,
        ),
    );
    await page.locator("main [notist-source] button").first().click();
    await key("Escape");
    await page.waitForFunction(
      () => !document.body.classList.contains("playing"),
      null,
      { timeout: 2500 },
    );
    const pdf = await page.pdf({
      path: "dist/slides.pdf",
      preferCSSPageSize: true,
      printBackground: true,
    });
    assert.equal(
      (pdf.toString("latin1").match(/\/Type \/Page\b/g) || []).length,
      6,
    );
    assert.deepEqual(errors, []);
    console.log("OK");
  } finally {
    await browser.close();
  }
})();
