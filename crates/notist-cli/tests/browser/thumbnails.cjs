// Run against a built deck with at least two slides, e.g. examples/slide/talk.md.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { pathToFileURL } = require("node:url");
const { chromium } = require("playwright-core");

(async () => {
  const browser = await chromium.launch({
    executablePath:
      process.env.CHROME ||
      execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
    headless: true,
  });
  try {
    const page = await browser.newPage({ offline: true });
    page.setDefaultTimeout(5000);
    const errors = [];
    const workers = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("worker", (worker) => workers.push(worker.url()));
    await page.goto(pathToFileURL(process.argv[2]).href);
    await page.waitForSelector("body[data-ready]");
    const initialWorkers = workers.length;
    await page.evaluate(() => {
      window.counts = { created: 0, connected: 0, builds: 0 };
      customElements.define(
        "async-chart",
        class extends HTMLElement {
          constructor() {
            super();
            counts.created++;
            const worker = new Worker(
              URL.createObjectURL(
                new Blob(["postMessage('ready')"], { type: "text/javascript" }),
              ),
            );
            worker.onmessage = () => worker.terminate();
          }
          connectedCallback() {
            counts.connected++;
            setTimeout(() => {
              const root = this.attachShadow({ mode: "open" });
              const sheet = new CSSStyleSheet();
              sheet.replaceSync(
                ":host{display:block;width:300px} ::slotted(b){color:var(--test-color)}",
              );
              root.adoptedStyleSheets = [sheet];
              root.innerHTML =
                '<style>svg {width:40px;height:20px}</style><slot name="caption"></slot><svg><defs><rect width="9" height="8" id="box"/></defs><use href="#box"/></svg><button onclick="window.clicked=true">Start</button>';
            }, 250);
          }
        },
      );
      const stage = document.querySelector(
        "nav > button:nth-child(2) .thumb-stage",
      );
      new MutationObserver(() => counts.builds++).observe(stage, {
        childList: true,
      });
      const content = document.querySelector(
        "main > article:nth-child(2) .content",
      );
      content.innerHTML =
        '<async-chart notist-content="block"><b slot="caption">caption</b></async-chart><svg><defs><path id="path" d="M0 0H15V15Z"/><clipPath id="clip"><use href="#path"/></clipPath></defs><rect clip-path="url(#clip)"/></svg><iframe title="media"></iframe>';
      customElements.define(
        "inline-expression",
        class extends HTMLElement {
          connectedCallback() {
            this.attachShadow({ mode: "open" }).innerHTML =
              '<span>x</span><span role="status">' +
              "Failed to load ".repeat(100) +
              "</span>";
          }
        },
      );
      content.insertAdjacentHTML(
        "beforeend",
        '<p>Value <inline-expression notist-content="inline" notist-text="x"></inline-expression></p>',
      );
      document.documentElement.style.setProperty(
        "--test-color",
        "rgb(1, 2, 3)",
      );
    });
    const host = page
      .locator("nav span[notist-content=block]")
      .filter({ hasText: "caption" });
    await host.locator("button").waitFor();
    assert.equal(await page.evaluate(() => location.hash), "#1");
    assert.deepEqual(
      await host.evaluate((h) => {
        const root = h.shadowRoot,
          button = root.querySelector("button");
        button.focus();
        return [
          h.offsetWidth,
          root.querySelector("svg").clientHeight,
          root.querySelector("use").getBBox().width,
          root.querySelector("slot").assignedElements()[0].textContent,
          getComputedStyle(h.firstChild).color,
          root.activeElement === button,
          button.hasAttribute("onclick"),
        ];
      }),
      [300, 20, 9, "caption", "rgb(1, 2, 3)", false, false],
    );
    assert.equal(await page.locator("nav iframe,nav async-chart").count(), 0);
    assert.equal(
      await page.evaluate(() => {
        const a = document.querySelector("nav > button:nth-child(2) article");
        const use = a.querySelector("use"),
          clip = a.querySelector("clipPath");
        return (
          a.inert &&
          use.getAttribute("href") === "#" + a.querySelector("path").id &&
          a.querySelector("rect").getAttribute("clip-path") ===
            "url(#" + clip.id + ")" &&
          document.querySelectorAll("#path,#clip").length === 2
        );
      }),
      true,
    );
    const formula = page.locator('nav span[notist-text="x"]');
    assert.equal(await formula.innerText(), "x");
    assert.ok(
      await formula.evaluate(
        (el) =>
          el.offsetHeight <=
          parseFloat(getComputedStyle(el.parentElement).lineHeight),
      ),
    );
    await page.evaluate(() => {
      document.querySelector("main inline-expression").shadowRoot.innerHTML =
        '<svg width="20" height="12"><rect width="20" height="12"/></svg>';
    });
    await formula.locator("svg").waitFor();
    assert.equal(
      await formula.locator("svg").evaluate((el) => el.clientHeight),
      12,
    );
    const builds = await page.evaluate(async () => {
      const start = counts.builds;
      const root = document.querySelector("main async-chart").shadowRoot;
      for (let i = 0; i < 20; i++) {
        await new Promise(requestAnimationFrame);
        root.querySelector("button").textContent = "Frame " + i;
      }
      return start;
    });
    await host.getByText("Frame 19").waitFor();
    assert.deepEqual(await page.evaluate(() => counts), {
      created: 1,
      connected: 1,
      builds: builds + 1,
    });
    assert.equal(workers.length - initialWorkers, 1);
    assert.deepEqual(errors, []);
    console.log(
      "Thumbnails OK",
      await page.evaluate(() => counts),
      workers.length - initialWorkers,
      "worker",
    );
  } finally {
    await browser.close();
  }
})();
