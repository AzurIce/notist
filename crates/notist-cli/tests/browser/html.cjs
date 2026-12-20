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
