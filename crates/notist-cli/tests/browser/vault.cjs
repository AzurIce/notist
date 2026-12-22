const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { pathToFileURL } = require("node:url");

(async () => {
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
      viewport: { width: 1440, height: 900 },
    });
    const errors = [];
    page.setDefaultTimeout(6000);
    page.on("popup", (p) => {
      errors.push("popup");
      p.close();
    });
    page.on("dialog", (d) => {
      errors.push(d.message());
      d.dismiss();
    });
    page.on("pageerror", (e) => errors.push(e.message.slice(0, 200)));
    page.on("request", (r) => {
      if (!/^(data|blob|file):/.test(r.url()))
        errors.push(r.url().slice(0, 120));
    });
    await page.goto(pathToFileURL("dist/vault.html").href);
    await page.waitForSelector("body[data-ready]");
    const go = (i) =>
      page
        .locator("nav > button")
        .nth(i - 1)
        .click();
    await go(2);
    await page.locator("main svg.pele").first().waitFor();
    await page.screenshot({ path: "dist/vault-diagram.png" });
    await go(3);
    assert.equal(await page.locator("main [notist-markdown] tbody tr").count(), 5);
    await page
      .locator("main [notist-markdown]")
      .evaluate((el) => el.scrollIntoView({ block: "center" }));
    await page.screenshot({ path: "dist/vault-syntax.png" });
    await go(4);
    await page.locator("main button.node").first().waitFor();
    await page.screenshot({ path: "dist/vault-ir.png" });
    const input = page.locator("main textarea");
    const source = await input.inputValue();
    await input.fill("# Offline");
    await page.locator("main button.node").last().waitFor();
    await page.waitForFunction(() =>
      document
        .querySelector("main article:not([hidden]) [notist-content]")
        .shadowRoot.querySelector("main")
        .textContent.includes("Offline"),
    );
    await page.locator("main").getByText("重置", { exact: true }).click();
    assert.equal(await input.inputValue(), source);
    const pdf = await page.pdf({
      path: "dist/vault.pdf",
      preferCSSPageSize: true,
      printBackground: true,
    });
    const count = await page.locator("main > article").count();
    assert.equal(
      (pdf.toString("latin1").match(/\/Type \/Page\b/g) || []).length,
      count,
    );
    console.log(count, "printed pages");
    assert.deepEqual(errors, []);
    console.log("Vault OK");
  } finally {
    await browser.close();
  }
})();
