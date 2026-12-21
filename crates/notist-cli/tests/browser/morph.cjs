const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { pathToFileURL } = require("node:url");
const { chromium } = require("playwright-core");

(async () => {
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.CHROME || execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
  });
  try {
    const page = await browser.newPage({ offline: true });
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.goto(pathToFileURL(process.argv[2]).href);
    await page.waitForSelector("body[data-ready]");
    await page.evaluate(() => {
      const pages = document.querySelectorAll("main article");
      const code = (x, extra) => `<pre data-morph="code" style="margin-left:${x}px"><code>${extra}<span style="color:rgb(10,20,30)">#</span> 中́\n\t👨‍👧</code></pre>`;
      pages[0].querySelector(".content").innerHTML =
        code(80, "") + '<blockquote data-morph="q">删<strong>e</strong>́</blockquote>';
      pages[1].querySelector(".content").innerHTML =
        code(0, "") + code(160, "#import\n") +
        '<blockquote data-morph="q" style="font-size:40px">é增</blockquote>';
      pages[1].dataset.effect = "morph";
    });
    await page.keyboard.press("ArrowRight");
    const frames = await page.evaluate(() => {
      const layer = document.querySelector(".morph-layer");
      const animations = document.querySelector("main").getAnimations({ subtree: true });
      animations.forEach(a => a.pause());
      return [0, 250, 500].map(time => {
        animations.forEach(a => a.currentTime = time);
        return [...layer.querySelectorAll(".morph-glyph")].map(el => {
          const s = getComputedStyle(el), m = new DOMMatrix(s.transform);
          if (m.a !== m.d || m.b || m.c) throw Error("distorted glyph");
          return { text: el.textContent, x: m.e, y: m.f, scale: m.a, opacity: +s.opacity, color: s.color };
        });
      });
    });
    const [start, mid, end] = frames;
    for (const cluster of ["中́", "👨‍👧", "#"]) {
      const visible = start.filter(g => g.text === cluster && g.opacity);
      assert.equal(visible.length, 1);
      const copies = mid.filter(g => g.text === cluster && g.opacity === 1);
      assert.equal(copies.length, 2);
      assert(copies[0].x < visible[0].x && visible[0].x < copies[1].x);
      if (cluster === "#") assert(copies.every(g => g.color === "rgb(10, 20, 30)"));
    }
    assert.equal(mid.filter(g => g.text === "é").length, 1);
    assert.notEqual(end.find(g => g.text === "é").scale, 1);
    for (const text of ["删", "增"]) {
      const glyphs = frames.map(f => f.find(g => g.text === text));
      assert.deepEqual(glyphs.map(g => g.opacity), text === "删" ? [1, 0.5, 0] : [0, 0.5, 1]);
      assert(glyphs.every(g => g.x === glyphs[0].x && g.y === glyphs[0].y));
    }
    await page.keyboard.press("ArrowLeft");
    await page.waitForSelector(".morph-layer", { state: "detached" });
    assert.equal(await page.locator("main article:visible").count(), 1);
    assert.equal(await page.locator("main [inert]").count(), 0);
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
})();
