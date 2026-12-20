// Render only files declared in the HTML publish manifest, with no HTTP server.
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { execFileSync } = require("node:child_process");

(async () => {
  const dir = process.argv[2];
  const files = new Set(
    JSON.parse(readFileSync(join(dir, "_notist/html-manifest.json"))).files,
  );
  const browser = await chromium.launch({
    executablePath:
      process.env.CHROME ||
      execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
    headless: true,
    args: ["--disable-background-networking"],
  });
  try {
    const page = await browser.newPage({
      offline: true,
      serviceWorkers: "block",
    });
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message.slice(0, 150)));
    page.on("popup", (p) => {
      errors.push("popup");
      void p.close();
    });
    page.on("dialog", (d) => {
      errors.push(d.message());
      void d.dismiss();
    });
    const origin = "https://offline.invalid";
    await page.route("**/*", (route) => {
      const url = new URL(route.request().url());
      const name = decodeURIComponent(url.pathname.slice(1));
      if (url.origin !== origin || !files.has(name)) {
        errors.push(url.href.slice(0, 130));
        return route.abort();
      }
      return route.fulfill({ path: join(dir, name) });
    });
    await page.goto(origin + "/index.html");
    assert.deepEqual(errors, []);
    assert.equal(
      await page.evaluate(() =>
        [...document.querySelectorAll("[notist-content]")].every((el) =>
          customElements.get(el.localName),
        ),
      ),
      true,
    );
    if (process.argv.includes("--layouts")) {
      const checkColumns = async (root) => {
        const grid = root.locator('[notist-widths="1fr 2fr"]');
        const [left, right] = await grid.evaluate((el) =>
          Array.from(el.children, (item) => item.offsetWidth),
        );
        assert.ok(Math.abs(2 * left - right) <= 2);
        assert.equal(await grid.locator("strong").innerText(), "输入");
        await grid.locator("button").last().click();
        assert.match(await grid.locator("pre").textContent(), /Block · Custom/);
        assert.equal(
          await root.locator("[notist-widths] [notist-widths]").count(),
          1,
        );
      };
      await checkColumns(page);
      await page.screenshot({ path: "columns.png", fullPage: true });
      const { pathToFileURL } = require("node:url");
      await page.unroute("**/*");
      await page.goto(
        pathToFileURL(process.argv[process.argv.indexOf("--layouts") + 1]).href,
      );
      await page.waitForSelector("body[data-ready]");
      assert.deepEqual(
        await page
          .locator("nav button")
          .evaluateAll((items) => items.map((el) => el.title)),
        [
          "Notist",
          "并列",
          "自由组合",
          "第 4 页",
          "同页多栏",
          "第 6 页",
          "回到默认布局",
        ],
      );
      assert.equal(await page.locator("nav [notist-source]").count(), 0);
      assert.equal(await page.locator("nav [notist-widths]").count(), 4);
      const pages = page.locator("main article");
      assert.match(
        await pages
          .first()
          .evaluate((el) => getComputedStyle(el).backgroundImage),
        /data:image\/svg/,
      );
      await page.locator("nav button").nth(1).click();
      assert.equal(
        await pages
          .nth(1)
          .evaluate((el) => getComputedStyle(el).borderLeftWidth),
        "24px",
      );
      await checkColumns(page.locator("main"));
      assert.equal(await page.locator("output").innerText(), "02 / 07");
      await page.locator("nav button").nth(5).click();
      assert.ok(
        await pages
          .nth(5)
          .locator("img")
          .evaluate(
            (el) =>
              el.naturalWidth &&
              el.clientHeight === el.closest("article").clientHeight,
          ),
      );
      const pdf = await page.pdf({
        preferCSSPageSize: true,
        printBackground: true,
      });
      assert.equal(
        (pdf.toString("latin1").match(/\/Type \/Page\b/g) || []).length,
        7,
      );
    }
    if (process.argv.includes("--vault")) {
      await page.locator("svg.pele").first().waitFor();
      assert.equal(await page.locator("[notist-markdown] tbody tr").count(), 5);
      await page.locator("button.node").first().waitFor();
      await page.locator("textarea").fill("# Offline");
      await page.waitForFunction(() =>
        [...document.querySelectorAll("[notist-content]")].some((el) =>
          el.shadowRoot?.querySelector("main")?.textContent.includes("Offline"),
        ),
      );
      await page.getByText("重置", { exact: true }).click();
    }
    assert.deepEqual(errors, []);
    console.log("HTML OK");
  } finally {
    await browser.close();
  }
})();
