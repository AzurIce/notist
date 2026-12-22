// Zero-dependency headless Chromium (--headless=new) CDP verification for
// Notist slide transitions: built-in Cut/Fade/Morph, grapheme Magic Move,
// Shadow DOM [data-match] piercing, non-distorting container/card boxMorph
// (1->1, 1->N, N->1, forward & backward), rapid interrupts, and custom transitions.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const CLI =
  process.env.NOTIST ||
  path.resolve(import.meta.dirname, "../../../../target/debug/notist");
const CHROME =
  process.env.CHROME ||
  execFileSync("which", ["chromium"], { encoding: "utf8" }).trim();
const REPO_ROOT = path.resolve(import.meta.dirname, "../../../..");
const SLIDES_PKG = path.join(REPO_ROOT, "packages/slides");

class CdpSession {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.errors = [];
    ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id) {
        const entry = this.pending.get(msg.id);
        if (entry) {
          this.pending.delete(msg.id);
          if (msg.error) entry.reject(new Error(msg.error.message));
          else entry.resolve(msg.result);
        }
      } else if (msg.method === "Runtime.exceptionThrown") {
        const desc =
          msg.params.exceptionDetails?.exception?.description ||
          msg.params.exceptionDetails?.text ||
          "runtime exception";
        this.errors.push(desc);
      } else if (
        msg.method === "Runtime.consoleAPICalled" &&
        msg.params.type === "error"
      ) {
        this.errors.push(
          msg.params.args.map((a) => a.value ?? a.description).join(" "),
        );
      }
    });
  }

  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async eval(expression) {
    const res = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (res.exceptionDetails) {
      throw new Error(
        res.exceptionDetails.exception?.description ||
          res.exceptionDetails.text,
      );
    }
    return res.result.value;
  }

  async pressKey(key, code = key) {
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", key, code });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", key, code });
  }

  async waitFor(predicateExpr, timeoutMs = 5000) {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (await this.eval(`Boolean(${predicateExpr})`)) return;
      await new Promise((r) => setTimeout(r, 25));
    }
    throw new Error(`Timed out waiting for: ${predicateExpr}`);
  }

  async goto(filePath) {
    this.errors = [];
    await this.send("Page.navigate", { url: pathToFileURL(filePath).href });
    await this.waitFor('document.body?.dataset?.ready === "true"', 8000);
  }
}

async function withHeadlessBrowser(fn) {
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "notist-cdp-"));
  const chrome = spawn(
    CHROME,
    [
      "--headless=new",
      "--no-sandbox",
      "--disable-gpu",
      "--disable-background-networking",
      "--remote-debugging-port=0",
      `--user-data-dir=${userDataDir}`,
      "about:blank",
    ],
    { stdio: ["ignore", "pipe", "pipe"] },
  );

  let ws;
  try {
    const wsEndpoint = await new Promise((resolve, reject) => {
      let stderr = "";
      const timer = setTimeout(
        () => reject(new Error(`Chromium startup timeout:\n${stderr}`)),
        15000,
      );
      chrome.stderr.on("data", (chunk) => {
        stderr += chunk.toString();
        const m = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
        if (m) {
          clearTimeout(timer);
          resolve(m[1]);
        }
      });
      chrome.on("exit", (code) => {
        clearTimeout(timer);
        reject(new Error(`Chromium exited (${code}):\n${stderr}`));
      });
    });

    const baseUrl = wsEndpoint.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "");
    const targets = await (await fetch(`${baseUrl}/json/list`)).json();
    const pageTarget = targets.find((t) => t.type === "page");
    assert(pageTarget, "no page target found");

    ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", reject, { once: true });
    });

    const cdp = new CdpSession(ws);
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await fn(cdp);
  } finally {
    ws?.close();
    chrome.kill("SIGKILL");
    await new Promise((r) => chrome.once("exit", r));
    fs.rmSync(userDataDir, { recursive: true, force: true });
  }
}

async function run() {
  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), "notist-tx-verify-"));
  try {
    // 1. Build repo examples to verify typed presets in real decks.
    const morphHtml = path.join(workDir, "morph.html");
    const talkHtml = path.join(workDir, "talk.html");
    const layoutsHtml = path.join(workDir, "layouts.html");
    execFileSync(CLI, ["slide", "build", "examples/slide/morph.md", morphHtml], {
      cwd: REPO_ROOT,
    });
    execFileSync(CLI, ["slide", "build", "examples/slide/talk.md", talkHtml], {
      cwd: REPO_ROOT,
    });
    execFileSync(CLI, ["slide", "build", "examples/slide/layouts.md", layoutsHtml], {
      cwd: REPO_ROOT,
    });

    // 2. Build a comprehensive fixture covering Shadow DOM [data-match] piercing,
    //    non-distorting container/card Morph (1->1, 1->N, N->1), and a custom transition.
    const deckDir = path.join(workDir, "deck");
    fs.mkdirSync(deckDir, { recursive: true });
    fs.writeFileSync(
      path.join(deckDir, "Notist.toml"),
      `[package]\nname = "shadow-morph"\n[dependencies]\nslides = { path = ${JSON.stringify(SLIDES_PKG)} }\n`,
    );
    fs.writeFileSync(
      path.join(deckDir, "cards.not"),
      "fn stage(mode: String) -> Block;\n",
    );
    fs.writeFileSync(
      path.join(deckDir, "stage.js"),
      `
export default class extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const mode = this.getAttribute("notist-mode") || "one";
    const root = this.attachShadow({ mode: "open" });
    const style = document.createElement("style");
    style.textContent = \`
      .wrap { position: relative; width: 1080px; height: 460px; }
      .card {
        position: absolute;
        box-sizing: border-box;
        background: rgb(245, 248, 252);
        border: 2px solid rgb(15, 118, 110);
        border-radius: 14px;
        padding: 16px;
        display: flex;
        flex-direction: column;
        justify-content: center;
        gap: 8px;
      }
      .card h4 { margin: 0; font: 700 22px/1.2 sans-serif; color: rgb(22, 47, 65); }
      .card p { margin: 0; font: 400 16px/1.4 monospace; color: rgb(60, 80, 95); }
      .marker {
        position: absolute; left: 50%; top: 4px;
        width: 80px; height: 8px; background: teal;
        transform: translateX(-50%);
        transform-origin: 12px 4px;
        translate: 0 2px; scale: 1 0.5; rotate: 360deg;
      }
      .big { left: 40px; top: 30px; width: 280px; height: 248px; }
      .compact { left: 620px; top: 180px; width: 186px; height: 74px; border-radius: 8px; background: rgb(232, 246, 243); }
      .split-src { left: 40px; top: 310px; width: 240px; height: 110px; }
      .split-a { left: 40px; top: 40px; width: 200px; height: 90px; }
      .split-b { left: 320px; top: 40px; width: 200px; height: 90px; }
      .merged { left: 420px; top: 200px; width: 260px; height: 120px; }
    \`;
    const wrap = document.createElement("div");
    wrap.className = "wrap";
    if (mode === "one") {
      wrap.innerHTML = \`
        <div class="card big" data-match="hero-card" style="translate: 0 8px">
          <span class="marker"></span>
          <h4 data-match="nested-ignored">Source Code Card</h4>
          <p>fn compile(src)</p>
        </div>
        <div class="card split-src" data-match="split-card">
          <h4>Pipeline Stage</h4>
        </div>
      \`;
    } else if (mode === "two") {
      wrap.innerHTML = \`
        <div class="card compact" data-match="hero-card" style="translate: 0 8px">
          <span class="marker"></span>
          <h4>Node</h4>
        </div>
        <div class="card split-a" data-match="split-card"><h4>Lexer</h4></div>
        <div class="card split-b" data-match="split-card"><h4>Parser</h4></div>
      \`;
    } else {
      wrap.innerHTML = \`
        <div class="card merged" data-match="split-card">
          <h4>Unified IR</h4>
        </div>
      \`;
    }
    root.append(style, wrap);
  }
}
`,
    );
    fs.writeFileSync(
      path.join(deckDir, "custom_tx.js"),
      `
export default function customSlide({ oldPage, nextPage, direction, duration, layer, play, helpers }) {
  window.__customTxLog = window.__customTxLog || [];
  window.__customTxLog.push({
    direction,
    duration,
    hasHelpers: Boolean(
      helpers &&
      typeof helpers.morphTargets === "function" &&
      typeof helpers.textMorph === "function" &&
      typeof helpers.boxMorph === "function"
    ),
    sameLayer: layer instanceof HTMLElement,
  });
  const dx = direction >= 0 ? "60px" : "-60px";
  play(nextPage, [
    { opacity: 0, transform: \`translateX(\${dx})\`, zIndex: 1 },
    { opacity: 1, transform: "none", zIndex: 1 },
  ]);
}
`,
    );
    fs.writeFileSync(
      path.join(deckDir, "talk.md"),
      `#import "slides": Presentation, Scene, Transition, Morph
#import "./cards.not": stage

@!Presentation {}

@Scene { name: "One" }
#stage("one")

---

@Scene { name: "Two", transition: Morph }
#stage("two")

---

@Scene { name: "Three", transition: Morph }
#stage("three")

---

@Scene { name: "Four", transition: Transition { module: p"./custom_tx.js", duration: 320, css: ".custom-tx-active { opacity: 1; }" } }
## Custom Slide
`,
    );
    const shadowHtml = path.join(workDir, "shadow.html");
    execFileSync(CLI, ["slide", "build", "talk.md", shadowHtml], {
      cwd: deckDir,
    });

    // 3. Build a focused 3-slide fixture (P2 -> P3 -> P4) for nested [data-match]
    //    resolution inside open Shadow DOM:
    //    - P2: inner `pipe-parse` (left) and `pipe-render` (right)
    //    - P3: outer `pipe-core` wrapping `pipe-parse`, new `pipe-eval`, `pipe-render`,
    //          plus a same-key nested `[data-match="pipe-core"]` label
    //    - P4: single collapsed `pipe-core` card (also with a same-key nested label)
    const nestedDir = path.join(workDir, "nested-deck");
    fs.mkdirSync(nestedDir, { recursive: true });
    fs.writeFileSync(
      path.join(nestedDir, "Notist.toml"),
      `[package]\nname = "nested-morph"\n[dependencies]\nslides = { path = ${JSON.stringify(SLIDES_PKG)} }\n`,
    );
    fs.writeFileSync(
      path.join(nestedDir, "pipeline.not"),
      "fn pipe(step: String) -> Block;\n",
    );
    fs.writeFileSync(
      path.join(nestedDir, "pipe.js"),
      `
export default class extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const step = this.getAttribute("notist-step") || "p2";
    const root = this.attachShadow({ mode: "open" });
    const style = document.createElement("style");
    style.textContent = \`
      .stage { position: relative; width: 1080px; height: 460px; }
      .pipe-frame {
        position: absolute;
        left: 90px;
        top: 90px;
        width: 860px;
        height: 240px;
        box-sizing: border-box;
        padding: 28px 24px;
        border: 3px solid rgb(15, 118, 110);
        border-radius: 18px;
        background: rgb(240, 249, 248);
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 24px;
      }
      .card {
        box-sizing: border-box;
        width: 220px;
        height: 120px;
        padding: 16px;
        border: 2px solid rgb(30, 64, 175);
        border-radius: 12px;
        background: rgb(239, 246, 255);
        display: flex;
        align-items: center;
        justify-content: center;
      }
      .card h4 { margin: 0; font: 700 22px/1.2 sans-serif; color: rgb(15, 23, 42); }
      .p2-left { position: absolute; left: 40px; top: 150px; }
      .p2-right { position: absolute; left: 780px; top: 150px; }
      .collapsed {
        position: absolute;
        left: 420px;
        top: 170px;
        width: 220px;
        height: 88px;
        box-sizing: border-box;
        border: 3px solid rgb(15, 118, 110);
        border-radius: 12px;
        background: rgb(224, 242, 241);
        display: flex;
        align-items: center;
        justify-content: center;
      }
      .badge {
        position: absolute;
        left: 16px;
        top: 6px;
        font: 600 12px/1 sans-serif;
        color: rgb(15, 118, 110);
      }
    \`;
    const stage = document.createElement("div");
    stage.className = "stage";
    if (step === "p2") {
      stage.innerHTML = \`
        <div class="card p2-left" data-match="pipe-parse"><h4>Parse</h4></div>
        <div class="card p2-right" data-match="pipe-render"><h4>Render</h4></div>
      \`;
    } else if (step === "p3") {
      stage.innerHTML = \`
        <div class="pipe-frame" data-match="pipe-core">
          <span class="badge" data-match="pipe-core">Core</span>
          <div class="card" data-match="pipe-parse"><h4>Parse</h4></div>
          <div class="card" data-match="pipe-eval"><h4>Eval</h4></div>
          <div class="card" data-match="pipe-render"><h4>Render</h4></div>
        </div>
      \`;
    } else {
      stage.innerHTML = \`
        <div class="collapsed" data-match="pipe-core">
          <h4 data-match="pipe-core">Core Pipeline</h4>
        </div>
      \`;
    }
    root.append(style, stage);
  }
}
`,
    );
    fs.writeFileSync(
      path.join(nestedDir, "talk.md"),
      `#import "slides": Presentation, Scene, Morph
#import "./pipeline.not": pipe

@!Presentation {}

@Scene { name: "P2" }
#pipe("p2")

---

@Scene { name: "P3", transition: Morph }
#pipe("p3")

---

@Scene { name: "P4", transition: Morph }
#pipe("p4")
`,
    );
    const nestedHtml = path.join(workDir, "nested.html");
    execFileSync(CLI, ["slide", "build", "talk.md", nestedHtml], {
      cwd: nestedDir,
    });

    await withHeadlessBrowser(async (cdp) => {
      // --- A. Verify grapheme Magic Move regression on morph.html ---
      await cdp.goto(morphHtml);
      await cdp.eval(`(() => {
        const pages = document.querySelectorAll("main article");
        const code = (x, extra) => '<pre data-match="code" style="margin-left:' + x + 'px"><code>' + extra + '<span style="color:rgb(10,20,30)">#</span> 中́\\n\\t👨‍👧</code></pre>';
        pages[0].querySelector(".content").innerHTML =
          code(80, "") + '<blockquote data-match="q">删<strong>e</strong>́</blockquote>';
        pages[1].querySelector(".content").innerHTML =
          code(0, "") + code(160, "#import\\n") +
          '<blockquote data-match="q" style="font-size:40px">é增</blockquote>';
      })()`);
      await cdp.pressKey("ArrowRight");
      const graphemeFrames = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        if (!layer) throw new Error("missing .morph-layer");
        const animations = document.querySelector("main").getAnimations({ subtree: true });
        animations.forEach(a => a.pause());
        return [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          return [...layer.querySelectorAll(".morph-glyph")].map(el => {
            const s = getComputedStyle(el), m = new DOMMatrix(s.transform);
            if (m.a !== m.d || m.b || m.c) throw new Error("distorted glyph");
            return { text: el.textContent, x: m.e, y: m.f, scale: m.a, opacity: +s.opacity, color: s.color };
          });
        });
      })()`);
      const [gStart, gMid, gEnd] = graphemeFrames;
      for (const cluster of ["中́", "👨‍👧", "#"]) {
        const visible = gStart.filter((g) => g.text === cluster && g.opacity);
        assert.equal(visible.length, 1);
        const copies = gMid.filter((g) => g.text === cluster && g.opacity === 1);
        assert.equal(copies.length, 2);
        assert(copies[0].x < visible[0].x && visible[0].x < copies[1].x);
        if (cluster === "#") {
          assert(copies.every((g) => g.color === "rgb(10, 20, 30)"));
        }
      }
      assert.equal(gMid.filter((g) => g.text === "é").length, 1);
      assert.notEqual(gEnd.find((g) => g.text === "é").scale, 1);
      for (const text of ["删", "增"]) {
        const glyphs = graphemeFrames.map((f) => f.find((g) => g.text === text));
        assert.deepEqual(
          glyphs.map((g) => g.opacity),
          text === "删" ? [1, 0.5, 0] : [0, 0.5, 1],
        );
        assert(glyphs.every((g) => g.x === glyphs[0].x && g.y === glyphs[0].y));
      }
      await cdp.pressKey("ArrowLeft");
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);
      assert.equal(
        await cdp.eval('document.querySelectorAll("main article:not([hidden])").length'),
        1,
      );
      assert.equal(await cdp.eval('document.querySelectorAll("main [inert]").length'), 0);
      assert.deepEqual(cdp.errors, []);

      // --- B. Verify talk.html Cut / Fade / Morph built-in presets ---
      await cdp.goto(talkHtml);
      // Slide 1 -> 2 is Morph (duration 500)
      await cdp.pressKey("ArrowRight");
      assert.equal(
        await cdp.eval('document.querySelector("main").getAnimations({ subtree: true }).length > 0'),
        true,
      );
      // Slide 2 -> 3 is Cut (duration 0 -> zero animations!)
      await cdp.pressKey("ArrowRight");
      assert.equal(
        await cdp.eval('document.querySelector("main article:not([hidden])").getAnimations().length'),
        0,
      );
      // Slide 3 -> 4 is Fade (duration 300 -> incoming article animates, no morph-layer)
      await cdp.pressKey("ArrowRight");
      assert.equal(
        await cdp.eval('document.querySelector("main article:not([hidden]):not([inert])").getAnimations().length > 0'),
        true,
      );
      assert.equal(await cdp.eval('document.querySelector(".morph-layer") === null'), true);
      assert.deepEqual(cdp.errors, []);

      // --- C. Verify Shadow DOM piercing + Non-distorting Container Morph ---
      await cdp.goto(shadowHtml);
      await cdp.pressKey("ArrowRight"); // Slide 1 -> Slide 2 (hero-card 280x248 -> 186x74, split-card 1->2)
      const fwdSamples = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        if (!layer) throw new Error("missing .morph-layer for shadow DOM morph");
        const boxes = [...layer.querySelectorAll(".morph-box")];
        const animations = document.getAnimations();
        animations.forEach(a => a.pause());
        return [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          return boxes.map(box => {
            const bs = getComputedStyle(box);
            const bm = new DOMMatrix(bs.transform);
            const faces = [...box.querySelectorAll(".morph-box-face")].map(face => {
              const fs = getComputedStyle(face);
              const fm = new DOMMatrix(fs.transform);
              const heading = face.querySelector("h4");
              const marker = face.querySelector(".marker");
              const centerX = el => {
                const rect = el.getBoundingClientRect();
                return rect.left + rect.width / 2;
              };
              const hs = heading ? getComputedStyle(heading) : null;
              return {
                offsetX: marker && centerX(marker) - centerX(box),
                rootTranslate: getComputedStyle(face.firstElementChild).translate,
                markerStyles: marker && ["transformOrigin", "translate", "scale", "rotate"]
                  .map(prop => getComputedStyle(marker)[prop]),
                scaleX: fm.a,
                scaleY: fm.d,
                skewB: fm.b,
                skewC: fm.c,
                opacity: Number(fs.opacity),
                text: heading?.textContent || "",
                fontSize: hs ? parseFloat(hs.fontSize) : 0,
              };
            });
            return {
              left: parseFloat(bs.left),
              top: parseFloat(bs.top),
              width: parseFloat(bs.width),
              height: parseFloat(bs.height),
              boxScaleX: bm.a,
              boxScaleY: bm.d,
              opacity: Number(bs.opacity),
              faces,
            };
          });
        });
      })()`);

      // 1 box for hero-card + 2 boxes for split-card = 3 boxes (nested-ignored skipped!)
      assert.equal(fwdSamples[0].length, 3, `expected 3 morph boxes, got ${fwdSamples[0].length}`);
      const heroStart = fwdSamples[0].find((b) => b.faces[0].text === "Source Code Card");
      const heroMid = fwdSamples[1].find((b) => b.faces[0].text === "Source Code Card");
      const heroEnd = fwdSamples[2].find((b) => b.faces[0].text === "Source Code Card");
      assert(heroStart && heroMid && heroEnd, "hero-card morph box not found");

      const offsets = heroMid.faces.map(face => face.offsetX);
      console.log("Shadow DOM midpoint offsets (CSS px)", offsets);
      for (const face of heroMid.faces) {
        assert(Number.isFinite(face.offsetX) && Math.abs(face.offsetX) < 0.5,
          `marker drifted by ${face.offsetX} CSS px`);
        assert.equal(face.rootTranslate, "none", "root translation already included in box geometry");
        assert.deepEqual(face.markerStyles, ["12px 4px", "0px 2px", "1 0.5", "360deg"]);
      }

      // Verify smooth outer geometry interpolation (280x248 -> ~233x161 -> 186x74)
      assert(Math.abs(heroStart.width - 280) < 1 && Math.abs(heroStart.height - 248) < 1);
      assert(heroMid.width > 186 && heroMid.width < 280, `mid width not interpolated: ${heroMid.width}`);
      assert(heroMid.height > 74 && heroMid.height < 248, `mid height not interpolated: ${heroMid.height}`);
      assert(Math.abs(heroEnd.width - 186) < 1 && Math.abs(heroEnd.height - 74) < 1);

      // Verify ZERO non-uniform scaling distortion on box or faces!
      for (const sample of [heroStart, heroMid, heroEnd]) {
        assert.equal(sample.boxScaleX, 1);
        assert.equal(sample.boxScaleY, 1);
        for (const face of sample.faces) {
          assert.equal(face.scaleX, 1, "face must not scaleX");
          assert.equal(face.scaleY, 1, "face must not scaleY");
          assert.equal(face.skewB, 0);
          assert.equal(face.skewC, 0);
          assert.equal(face.fontSize, 22, "Shadow DOM heading font-size must be preserved");
        }
      }
      // Verify opacity crossfade at midpoint
      assert(Math.abs(heroMid.faces[0].opacity - 0.5) < 0.05);
      assert(Math.abs(heroMid.faces[1].opacity - 0.5) < 0.05);

      // --- Backward direction (Slide 2 -> Slide 1) ---
      await cdp.pressKey("ArrowLeft");
      const bwdSamples = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        const boxes = [...layer.querySelectorAll(".morph-box")];
        const animations = document.getAnimations();
        animations.forEach(a => a.pause());
        return [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          const hero = boxes.find(b => b.querySelector(".morph-box-face h4")?.textContent === "Node");
          const s = getComputedStyle(hero);
          const f = getComputedStyle(hero.querySelector(".morph-box-face"));
          const fm = new DOMMatrix(f.transform);
          return { width: parseFloat(s.width), height: parseFloat(s.height), scaleX: fm.a, scaleY: fm.d };
        });
      })()`);
      assert(Math.abs(bwdSamples[0].width - 186) < 1 && Math.abs(bwdSamples[0].height - 74) < 1);
      assert(bwdSamples[1].width > 186 && bwdSamples[1].width < 280);
      assert(bwdSamples[1].height > 74 && bwdSamples[1].height < 248);
      assert(Math.abs(bwdSamples[2].width - 280) < 1 && Math.abs(bwdSamples[2].height - 248) < 1);
      assert(bwdSamples.every((s) => s.scaleX === 1 && s.scaleY === 1));

      // Resume / jump forward to verify N->1 merge (Slide 2 -> Slide 3) and Custom Transition (Slide 3 -> Slide 4)
      await cdp.pressKey("ArrowRight"); // -> Slide 2
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);
      await cdp.pressKey("ArrowRight"); // -> Slide 3 (2->1 merge of split-card)
      const mergeCount = await cdp.eval('document.querySelectorAll(".morph-layer .morph-box").length');
      assert.equal(mergeCount, 2, "2->1 merge should animate both source boxes into target");
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);

      // Slide 3 -> Slide 4 (Custom external Transition)
      await cdp.pressKey("ArrowRight");
      await cdp.waitFor('!document.querySelector("main").dataset.transition', 3000);
      // Slide 4 -> Slide 3 (Custom external Transition in reverse)
      await cdp.pressKey("ArrowLeft");
      await cdp.waitFor('!document.querySelector("main").dataset.transition', 3000);
      const customLog = await cdp.eval("window.__customTxLog");
      assert.deepEqual(customLog, [
        { direction: 1, duration: 320, hasHelpers: true, sameLayer: true },
        { direction: -1, duration: 320, hasHelpers: true, sameLayer: true },
      ]);

      // --- Rapid keyboard interrupts (→ → ← ← with 30ms spacing) ---
      await cdp.pressKey("ArrowLeft"); // -> 2
      await new Promise((r) => setTimeout(r, 30));
      await cdp.pressKey("ArrowLeft"); // -> 1
      await new Promise((r) => setTimeout(r, 30));
      await cdp.pressKey("ArrowRight"); // -> 2
      await new Promise((r) => setTimeout(r, 30));
      await cdp.pressKey("ArrowRight"); // -> 3
      await new Promise((r) => setTimeout(r, 30));
      await cdp.pressKey("ArrowLeft"); // -> 2
      await cdp.waitFor('!document.querySelector(".morph-layer, .transition-layer")', 3000);
      assert.equal(await cdp.eval('document.querySelectorAll(".morph-layer, .transition-layer").length'), 0);
      assert.equal(await cdp.eval('document.querySelectorAll("main [inert]").length'), 0);
      assert.equal(await cdp.eval('document.querySelectorAll("main article:not([hidden])").length'), 1);
      assert.equal(await cdp.eval('document.querySelector("main").dataset.transition === undefined'), true);
      assert.deepEqual(cdp.errors, []);

      // --- D. Verify nested [data-match] resolution (P2 -> P3 -> P4 & backward) ---
      await cdp.goto(nestedHtml);

      // Forward P2 -> P3: unmatched outer `pipe-core` on P3 must NOT suppress
      // inner `pipe-parse` and `pipe-render` (2 boxes).
      await cdp.pressKey("ArrowRight");
      const p2ToP3 = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        if (!layer) throw new Error("missing .morph-layer on P2 -> P3");
        const boxes = [...layer.querySelectorAll(".morph-box")];
        const animations = document.getAnimations();
        animations.forEach(a => a.pause());
        const pages = [...document.querySelectorAll("main > article")];
        const p2Root = pages[0].querySelector("[notist-step]")?.shadowRoot;
        const p3Root = pages[1].querySelector("[notist-step]")?.shadowRoot;
        const samples = [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          return boxes.map(box => {
            const bs = getComputedStyle(box);
            const headings = [...box.querySelectorAll(".morph-box-face h4")].map(h => h.textContent);
            return {
              left: parseFloat(bs.left),
              width: parseFloat(bs.width),
              height: parseFloat(bs.height),
              headings,
            };
          });
        });
        animations.forEach(a => a.currentTime = 250);
        const origOpacity = {
          p2Parse: getComputedStyle(p2Root.querySelector('[data-match="pipe-parse"]')).opacity,
          p2Render: getComputedStyle(p2Root.querySelector('[data-match="pipe-render"]')).opacity,
          p3Frame: getComputedStyle(p3Root.querySelector('[data-match="pipe-core"]')).opacity,
          p3Parse: getComputedStyle(p3Root.querySelector('[data-match="pipe-parse"]')).opacity,
          p3Render: getComputedStyle(p3Root.querySelector('[data-match="pipe-render"]')).opacity,
        };
        animations.forEach(a => a.play());
        return { samples, origOpacity };
      })()`);
      assert.equal(p2ToP3.samples[0].length, 2, `P2 -> P3 expected 2 boxes, got ${p2ToP3.samples[0].length}`);
      const p2ParseStart = p2ToP3.samples[0].find((b) => b.headings[0] === "Parse");
      const p2ParseMid = p2ToP3.samples[1].find((b) => b.headings[0] === "Parse");
      const p2ParseEnd = p2ToP3.samples[2].find((b) => b.headings[0] === "Parse");
      const p2RenderStart = p2ToP3.samples[0].find((b) => b.headings[0] === "Render");
      const p2RenderEnd = p2ToP3.samples[2].find((b) => b.headings[0] === "Render");
      assert(p2ParseStart && p2ParseMid && p2ParseEnd, "pipe-parse morph box missing on P2 -> P3");
      assert(p2RenderStart && p2RenderEnd, "pipe-render morph box missing on P2 -> P3");
      assert(p2ParseStart.left < p2ParseMid.left && p2ParseMid.left < p2ParseEnd.left);
      assert(p2RenderEnd.left < p2RenderStart.left);
      assert.equal(p2ToP3.origOpacity.p2Parse, "0");
      assert.equal(p2ToP3.origOpacity.p2Render, "0");
      assert.equal(p2ToP3.origOpacity.p3Parse, "0");
      assert.equal(p2ToP3.origOpacity.p3Render, "0");
      assert.equal(p2ToP3.origOpacity.p3Frame, "1", "unmatched outer pipe-core should dissolve with nextPage, not be hidden");
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);

      // Forward P3 -> P4: matched outer `pipe-core` must morph as 1 box (same-key
      // nested label skipped), hiding original P3 `.pipe-frame` so no inner cards
      // poke outside the shrinking clipped `.morph-box`.
      await cdp.pressKey("ArrowRight");
      const p3ToP4 = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        if (!layer) throw new Error("missing .morph-layer on P3 -> P4");
        const boxes = [...layer.querySelectorAll(".morph-box")];
        const animations = document.getAnimations();
        animations.forEach(a => a.pause());
        const pages = [...document.querySelectorAll("main > article")];
        const p3Root = pages[1].querySelector("[notist-step]")?.shadowRoot;
        const p4Root = pages[2].querySelector("[notist-step]")?.shadowRoot;
        const samples = [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          return boxes.map(box => {
            const bs = getComputedStyle(box);
            return {
              width: parseFloat(bs.width),
              height: parseFloat(bs.height),
              overflow: bs.overflow,
              fromTexts: [...box.querySelectorAll(".morph-box-face:first-child h4")].map(h => h.textContent),
              toTexts: [...box.querySelectorAll(".morph-box-face:last-child h4")].map(h => h.textContent),
            };
          });
        });
        animations.forEach(a => a.currentTime = 250);
        const origOpacity = {
          p3Frame: getComputedStyle(p3Root.querySelector('[data-match="pipe-core"]')).opacity,
          p4Collapsed: getComputedStyle(p4Root.querySelector('[data-match="pipe-core"]')).opacity,
        };
        animations.forEach(a => a.play());
        return { samples, origOpacity };
      })()`);
      assert.equal(p3ToP4.samples[0].length, 1, `P3 -> P4 expected 1 box, got ${p3ToP4.samples[0].length}`);
      const [cStart, cMid, cEnd] = p3ToP4.samples.map((s) => s[0]);
      assert(Math.abs(cStart.width - 860) < 1 && Math.abs(cStart.height - 240) < 1);
      assert(cMid.width > 220 && cMid.width < 860, `P3 -> P4 mid width not interpolated: ${cMid.width}`);
      assert(cMid.height > 88 && cMid.height < 240, `P3 -> P4 mid height not interpolated: ${cMid.height}`);
      assert(Math.abs(cEnd.width - 220) < 1 && Math.abs(cEnd.height - 88) < 1);
      assert.equal(cMid.overflow, "hidden", ".morph-box must clip inner children while shrinking");
      assert.deepEqual(cStart.fromTexts, ["Parse", "Eval", "Render"]);
      assert.deepEqual(cStart.toTexts, ["Core Pipeline"]);
      assert.equal(p3ToP4.origOpacity.p3Frame, "0", "original P3 .pipe-frame must be hidden so children cannot poke out");
      assert.equal(p3ToP4.origOpacity.p4Collapsed, "0");
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);

      // Backward P4 -> P3: identical 1-box expansion of outer `pipe-core`.
      await cdp.pressKey("ArrowLeft");
      const p4ToP3 = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        if (!layer) throw new Error("missing .morph-layer on P4 -> P3");
        const boxes = [...layer.querySelectorAll(".morph-box")];
        const animations = document.getAnimations();
        animations.forEach(a => a.pause());
        const pages = [...document.querySelectorAll("main > article")];
        const p3Root = pages[1].querySelector("[notist-step]")?.shadowRoot;
        const p4Root = pages[2].querySelector("[notist-step]")?.shadowRoot;
        const samples = [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          return boxes.map(box => {
            const bs = getComputedStyle(box);
            return { width: parseFloat(bs.width), height: parseFloat(bs.height), overflow: bs.overflow };
          });
        });
        animations.forEach(a => a.currentTime = 250);
        const origOpacity = {
          p3Frame: getComputedStyle(p3Root.querySelector('[data-match="pipe-core"]')).opacity,
          p4Collapsed: getComputedStyle(p4Root.querySelector('[data-match="pipe-core"]')).opacity,
        };
        animations.forEach(a => a.play());
        return { samples, origOpacity };
      })()`);
      assert.equal(p4ToP3.samples[0].length, 1, `P4 -> P3 expected 1 box, got ${p4ToP3.samples[0].length}`);
      assert(Math.abs(p4ToP3.samples[0][0].width - 220) < 1 && Math.abs(p4ToP3.samples[0][0].height - 88) < 1);
      assert(p4ToP3.samples[1][0].width > 220 && p4ToP3.samples[1][0].width < 860);
      assert(Math.abs(p4ToP3.samples[2][0].width - 860) < 1 && Math.abs(p4ToP3.samples[2][0].height - 240) < 1);
      assert.equal(p4ToP3.origOpacity.p3Frame, "0");
      assert.equal(p4ToP3.origOpacity.p4Collapsed, "0");
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);

      // Backward P3 -> P2: identical 2-box morph of inner `pipe-parse` & `pipe-render`.
      await cdp.pressKey("ArrowLeft");
      const p3ToP2 = await cdp.eval(`(() => {
        const layer = document.querySelector(".morph-layer");
        if (!layer) throw new Error("missing .morph-layer on P3 -> P2");
        const boxes = [...layer.querySelectorAll(".morph-box")];
        const animations = document.getAnimations();
        animations.forEach(a => a.pause());
        const samples = [0, 250, 500].map(time => {
          animations.forEach(a => a.currentTime = time);
          return boxes.map(box => {
            const bs = getComputedStyle(box);
            const headings = [...box.querySelectorAll(".morph-box-face h4")].map(h => h.textContent);
            return { left: parseFloat(bs.left), headings };
          });
        });
        animations.forEach(a => a.play());
        return samples;
      })()`);
      assert.equal(p3ToP2[0].length, 2, `P3 -> P2 expected 2 boxes, got ${p3ToP2[0].length}`);
      const bwdParseStart = p3ToP2[0].find((b) => b.headings[0] === "Parse");
      const bwdParseEnd = p3ToP2[2].find((b) => b.headings[0] === "Parse");
      const bwdRenderStart = p3ToP2[0].find((b) => b.headings[0] === "Render");
      const bwdRenderEnd = p3ToP2[2].find((b) => b.headings[0] === "Render");
      assert(bwdParseStart && bwdParseEnd && bwdParseEnd.left < bwdParseStart.left);
      assert(bwdRenderStart && bwdRenderEnd && bwdRenderStart.left < bwdRenderEnd.left);
      await cdp.waitFor('!document.querySelector(".morph-layer")', 3000);
      assert.equal(await cdp.eval('document.querySelectorAll("main article:not([hidden])").length'), 1);
      assert.equal(await cdp.eval('document.querySelectorAll("main [inert]").length'), 0);
      assert.deepEqual(cdp.errors, []);

      console.log("ALL HEADLESS TRANSITION & SHADOW DOM MORPH CHECKS PASSED");
    });
  } finally {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
