const $ = (selector) => document.querySelector(selector);
const pages = [...document.querySelectorAll("main > article")];
const nav = $("nav");
const number = (n) => String(n).padStart(2, "0");
// Only passive layout components may be instantiated in inert thumbnails.
// ES modules are cached by URL, including the later registration imports.
const containers = new Set();
for (const { tag, module } of modules) {
  if ((await import(module)).default.notistLayout === true) containers.add(tag);
}
const thumbnails = pages.map((page, i) => {
  const heading = page.querySelector("h1,h2,h3,h4,h5,h6");
  const label =
    page.dataset.name.trim() ||
    heading?.textContent.trim() ||
    "第 " + (i + 1) + " 页";
  const footer = document.createElement("footer");
  footer.innerHTML =
    "<span>NOTIST　 /　 SLIDES</span><span>" +
    number(i + 1) +
    "　/　" +
    number(pages.length) +
    "</span>";
  page.append(footer);
  // No component has been registered yet. Strip hosts before attaching previews.
  const preview = page.cloneNode(true);
  preview.inert = true;
  preview
    .querySelectorAll("[notist-content],iframe,video,audio")
    .forEach((host) => {
      if (containers.has(host.localName)) return;
      const box = document.createElement("div");
      box.className = "placeholder";
      box.textContent = host.localName
        .split("-")
        .slice(-2)
        .join(" ")
        .toUpperCase();
      host.replaceWith(box);
    });
  preview.querySelectorAll("[id]").forEach((el) => el.removeAttribute("id"));
  const button = document.createElement("button");
  button.setAttribute("aria-label", label);
  button.title = label;
  button.dataset.index = number(i + 1);
  button.append(preview);
  button.onclick = () => show(i);
  nav.append(button);
  return button;
});

let current = -1;
function show(index) {
  if (index < 0 || index >= pages.length || index === current) return;
  const old = pages[current];
  current = index;
  pages.forEach((page, i) => {
    page.hidden = i !== index;
    thumbnails[i].setAttribute("aria-current", String(i === index));
  });
  if (
    old &&
    pages[index].dataset.effect === "fade" &&
    !matchMedia("(prefers-reduced-motion: reduce)").matches
  )
    pages[index].animate([{ opacity: 0 }, { opacity: 1 }], {
      duration: 270,
      easing: "ease-out",
    });
  $("output").textContent = number(index + 1) + " / " + number(pages.length);
  $("#prev").disabled = index === 0;
  $("#next").disabled = index === pages.length - 1;
  thumbnails[index].scrollIntoView({ block: "nearest" });
  location.replace("#" + (index + 1));
}
function fit() {
  const main = $("main");
  main.style.setProperty(
    "--scale",
    Math.min(main.clientWidth / 1280, main.clientHeight / 720),
  );
  if (nav.clientWidth)
    nav.style.setProperty("--scale", thumbnails[0].clientWidth / 1280);
}
const observer = new ResizeObserver(fit);
observer.observe($("main"));
observer.observe(nav);
show(
  Math.min(pages.length, Math.max(1, parseInt(location.hash.slice(1)) || 1)) -
    1,
);
fit();
$("#prev").onclick = () => show(current - 1);
$("#next").onclick = () => show(current + 1);
$("#play").onclick = async () => {
  document.body.classList.add("playing");
  try {
    await document.documentElement.requestFullscreen();
  } catch {
    /* Keep windowed presentation. */
  }
};
document.addEventListener("fullscreenchange", () => {
  document.body.classList.toggle("playing", !!document.fullscreenElement);
  thumbnails[current].scrollIntoView({ block: "nearest" });
});
function interactive(event) {
  return event
    .composedPath()
    .some(
      (el) =>
        el instanceof Element &&
        !containers.has(el.localName) &&
        el.matches(
          "[notist-content],a,button,input,textarea,select,summary,video,audio,[contenteditable]",
        ),
    );
}
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    if (document.fullscreenElement) document.exitFullscreen();
    else document.body.classList.remove("playing");
    return;
  }
  if (
    event.defaultPrevented ||
    event.altKey ||
    event.ctrlKey ||
    event.metaKey ||
    interactive(event)
  )
    return;
  const step = {
    ArrowLeft: -1,
    ArrowUp: -1,
    ArrowRight: 1,
    ArrowDown: 1,
    " ": 1,
  }[event.key];
  if (step) {
    event.preventDefault();
    show(current + step);
  }
});
document.addEventListener("click", (event) => {
  if (event.target.closest("nav,header")) document.activeElement.blur();
  if (
    document.body.classList.contains("playing") &&
    !interactive(event) &&
    !getSelection().toString()
  )
    show(current + 1);
});
await registerComponents(modules);
document.body.dataset.ready = "true";
