const fs = require("node:fs");
const { join, resolve } = require("node:path");
const { tmpdir } = require("node:os");
const { once } = require("node:events");
const { spawn, execFileSync } = require("node:child_process");
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");

(async () => {
  const dir = fs.mkdtempSync(join(tmpdir(), "slides-"));
  const write = (file, text) => {
    const path = join(dir, file);
    fs.mkdirSync(require("node:path").dirname(path), { recursive: true });
    fs.writeFileSync(path, text);
  };
  const main = "slide";
  const cli = process.env.NOTIST || "notist";
  let server, browser;
  try {
    write(
      "Notist.toml",
      '[package]\nname="deck"\n[dependencies]\nwidgets={path="vendor"}',
    );
    write(
      "vendor/Notist.toml",
      '[package]\nname="charts"\n[[component]]\nname="chart"\npath="dist/widget.js"',
    );
    write(
      "vendor/lib.not",
      'fn chart(asset: Path) -> Block;\nfn show() -> Block { chart(p"./chart.svg") }',
    );
    write(
      "vendor/dist/widget.js",
      'import label from "./label.js"; export default class extends HTMLElement {connectedCallback(){this.textContent=label}}',
    );
    write("vendor/dist/label.js", 'export default "Initial"');
    write("vendor/chart.svg", "chart");
    write("notes/talk/image.png", "photo");
    write("notes/talk/data.txt", "hello");
    const entry = "notes/talk/Project 概览.md";
    write(
      entry,
      '#import "widgets" as w\n\n# Intro\n\n![demo](./image.png)\n\n---\n\n## Two\n\n#w.show()\n\n#para(text(read_text(p"./data.txt")))',
    );
    execFileSync(cli, [main, "build", entry, "one.html"], { cwd: dir });
    execFileSync(cli, [
      main,
      "build",
      join(dir, entry),
      join(dir, "second deck.html"),
    ]);
    const html = fs.readFileSync(join(dir, "one.html"), "utf8");
    assert.equal(html, fs.readFileSync(join(dir, "second deck.html"), "utf8"));
    assert.doesNotMatch(html, /source-sync|data-notist-line|_notist\/cursor/);
    assert.match(html, /notist-charts-.*-chart /);
    assert.ok(html.includes("data:image/svg+xml;base64,Y2hhcnQ="));
    assert.ok(html.includes("data:image/png;base64,cGhvdG8="));
    const talk = fs.readFileSync(join(dir, entry), "utf8");
    write(entry, "");
    server = spawn(cli, [main, "dev", entry, "0"], {
      cwd: dir,
      stdio: ["ignore", "pipe", "inherit"],
    });
    const [url] = await once(server.stdout, "data");
    browser = await chromium.launch({
      headless: true,
      args: [
        "--disable-background-networking",
        "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
      ],
      executablePath:
        process.env.CHROME ||
        execFileSync("which", ["chromium"], { encoding: "utf8" }).trim(),
    });
    const page = await browser.newPage({
      serviceWorkers: "block",
    });
    const origin = new URL(url.toString().trim()).origin;
    await page.route("**/*", async (route) =>
      new URL(route.request().url()).origin === origin
        ? route.continue()
        : route.abort(),
    );
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error));
    const empty = page.getByRole("heading", { name: "开始写作" });
    const response = await page.goto(origin);
    assert.equal(response.status(), 200);
    assert.match(response.headers()["content-type"], /^text\/html/);
    await empty.waitFor();
    assert.ok(await page.locator("#source-sync").isDisabled());
    await page.getByText("---", { exact: true }).waitFor();
    const revision = await fetch(origin + "/revision");
    assert.equal(revision.status, 200);
    const initial = await revision.text();
    for (const source of [
      " \t\n",
      "<!-- draft -->",
      '#import "widgets" as w',
    ]) {
      write(entry, source);
      const preview = await fetch(origin);
      assert.equal(preview.status, 200);
      assert.match(await preview.text(), /开始写作/);
      assert.equal(await (await fetch(origin + "/revision")).text(), initial);
    }
    write(entry, "# First");
    await page.locator("main").getByText("First", { exact: true }).waitFor();
    write(entry, "");
    await empty.waitFor();
    write(entry, "#missing()");
    for (const path of ["/", "/revision"]) {
      const failure = await fetch(origin + path);
      assert.equal(failure.status, 422);
      assert.match(await failure.text(), /unknown name/);
    }
    write(entry, talk);
    await page.locator("main").getByText("Intro", { exact: true }).waitFor();
    await page.locator("nav").getByText("Initial", { exact: true }).waitFor();
    assert.ok(page.url().endsWith("#1"));
    await page.keyboard.press("ArrowRight");
    await page.locator("main").getByText("Initial", { exact: true }).waitFor();
    write("vendor/dist/label.js", 'export default "Updated"');
    await page.locator("nav").getByText("Updated", { exact: true }).waitFor();
    await page
      .locator("main")
      .getByText("Updated", { exact: true })
      .waitFor({ timeout: 10000 });
    write("notes/talk/data.txt", "Refreshed");
    await page
      .locator("main")
      .getByText("Refreshed", { exact: true })
      .waitFor({ timeout: 10000 });
    assert.ok(page.url().endsWith("#2"));
    await page.locator("nav").getByText("Refreshed", { exact: true }).waitFor();
    await page.evaluate(() => {
      window.detachedPage = document.querySelector("main > article:nth-child(2) .content");
      window.detachedStage = document.querySelector("nav > button:nth-child(2) .thumb-stage");
      window.cached = detachedStage.firstChild;
    });
    write(entry, "# First");
    await page.locator("main").getByText("First", { exact: true }).waitFor();
    await page.evaluate(() => { detachedPage.textContent = "late mutation"; });
    await page.waitForTimeout(250);
    assert.ok(await page.evaluate(() => !detachedStage.isConnected && detachedStage.firstChild === cached));
    assert.ok(!fs.existsSync(join(dir, "Notist.lock")));
    assert.deepEqual(errors, []);
    await page.close();
    server.kill();
    // Drive both ends over the actual child pipes and browser event stream.
    const session = require("node:crypto").randomBytes(32).toString("hex");
    write(entry, "# 中文😀\r\n\r\n---\r\n\r\n## Two\r\n\r\n```js\r\nlet n = 1;\r\n```");
    server = spawn(cli, [main, "dev", entry, "0"], {
      cwd: dir,
      env: { ...process.env, NOTIST_SLIDE_SESSION: session },
      stdio: ["pipe", "pipe", "inherit"],
    });
    const lines = require("node:readline").createInterface({ input: server.stdout })[Symbol.asyncIterator]();
    const address = (await lines.next()).value;
    assert.match(address, /^http:\/\/127\.0\.0\.1:\d+\/$/);
    const { revision: rev } = JSON.parse((await lines.next()).value);
    const sync = await browser.newPage();
    sync.setDefaultTimeout(5000);
    await sync.goto(address);
    const toggle = sync.locator("#source-sync:enabled");
    assert.equal(await toggle.getAttribute("aria-pressed"), "false");
    const send = () => server.stdin.write(JSON.stringify({ revision: rev, line: 7 }) + "\n");
    send();
    await sync.waitForTimeout(120);
    assert.ok(await sync.locator("main h1").isVisible());
    await toggle.press("Space");
    send();
    const code = sync.locator("main pre");
    await code.waitFor();
    assert.ok(await code.evaluate(el => el.getAnimations().length));
    const post = (revision, token, origin) => fetch(address + "_notist/cursor?" + revision + "/6", {
      method: "POST",
      headers: { Origin: origin, "X-Notist-Session": token },
    }).then(r => r.status);
    const local = new URL(address).origin;
    assert.equal(await post(rev, "bad", local), 403);
    assert.equal(await post(rev, session, "https://example.org"), 403);
    assert.equal(await post("stale", session, local), 409);
    const responsePromise = sync.waitForResponse(r => r.url().includes("/_notist/cursor"));
    await code.click();
    assert.equal((await responsePromise).status(), 204);
    assert.deepEqual(JSON.parse((await lines.next()).value), { revision: rev, line: 6 });
    write(entry, "# Updated");
    await sync.locator("main h1").filter({ hasText: "Updated" }).waitFor();
    assert.equal(await post(rev, session, local), 409);
    await sync.close();
    server.kill();
    for (const input of process.argv.slice(2)) {
      server = spawn(cli, [main, "dev", input, "0"], {
        stdio: ["ignore", "pipe", "inherit"],
      });
      const [address] = await once(server.stdout, "data");
      const base = address.toString().trim();
      const live = await browser.newPage({
        serviceWorkers: "block",
      });
      await live.route("**/*", async (route) =>
        route.request().url().startsWith(base)
          ? route.continue()
          : route.abort(),
      );
      await live.goto(base + "#2");
      await live.waitForSelector("body[data-ready]", { timeout: 6000 });
      await live.waitForSelector("#dev-status:not([hidden])", { timeout: 6000 });
      assert.equal((await fetch(base + "revision")).status, 200);
      assert.ok(live.url().endsWith("#2"));
      await live.close();
      server.kill();
    }
    console.log("Preview OK");
  } finally {
    server?.kill();
    await browser?.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
})();
