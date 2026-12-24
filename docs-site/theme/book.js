// The docs pages' script, in place of mdBook's: copy buttons, the marks in a
// terminal block, and the page list on a small screen. A page reads the same without it.
const said = document.getElementById("said");

// searcher.js asks this before it takes "/" or "s" for itself.
// eslint-disable-next-line no-unused-vars
function mdbook_something_else_has_focus(e) {
  return /^(?:input|select|textarea)$/i.test(e.target.nodeName);
}

// A terminal block, marked as the start page's are: the prompt and comments
// dimmed, a typed command bold, the lines an action changed coloured.
const SHELL = /language-(?:sh|bash|console|powershell)/;
function mark(code) {
  const lines = code.textContent.replace(/\n$/, "").split("\n");
  const out = document.createDocumentFragment();
  const add = (tag, text) => {
    if (!text) return;
    const to = tag ? out.appendChild(document.createElement(tag)) : out;
    // A long address breaks at its slashes.
    text.split(/(?<=:\/\/\S*[^\s/])(?=\/[^\s/])/).forEach((part, i) => {
      if (i) to.append(document.createElement("wbr"));
      to.append(part);
    });
  };
  lines.forEach((line, i) => {
    const comment = line.match(/(?:^|\s{1,})#(?:\s|!).*$/);
    const quoted = comment && (line.slice(0, comment.index).split(/["']/).length - 1) % 2;
    const end = comment && !quoted ? comment.index : line.length;
    if (line.startsWith("$ ")) {
      add("i", "$ ");
      add("b", line.slice(2, end));
    } else {
      add(/^[+~] /.test(line) ? "em" : "", line.slice(0, end));
    }
    add("i", line.slice(end));
    if (i < lines.length - 1) add("", "\n");
  });
  code.replaceChildren(out);
}

for (const pre of document.querySelectorAll("main pre")) {
  const code = pre.querySelector("code");
  if (!code) continue;
  const text = code.textContent;
  const shell = SHELL.test(code.className);
  if (shell) mark(code);
  const box = document.createElement("div");
  box.className = shell ? "copy" : "copy wide";
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Copy";
  button.setAttribute("aria-label", "Copy this block");
  button.addEventListener("click", async () => {
    let label = "Copied";
    try {
      await navigator.clipboard.writeText(text.trim());
    } catch {
      getSelection().selectAllChildren(code);
      label = "Selected";
    }
    button.textContent = label;
    said.textContent = label === "Copied" ? "Copied to the clipboard" : "Text selected: copy it with your keyboard";
    setTimeout(() => { button.textContent = "Copy"; said.textContent = ""; }, 2000);
  });
  pre.replaceWith(box);
  box.append(pre, button);
}

// A box wider than the page scrolls by keyboard too, once it can be reached with Tab.
for (const box of document.querySelectorAll("main :is(.table-wrapper, .wide pre)")) {
  if (box.scrollWidth <= box.clientWidth) continue;
  box.tabIndex = 0;
  box.setAttribute("role", "region");
  box.setAttribute("aria-label", box.localName === "pre" ? "Code" : "Table");
}
// mdBook leaves an empty link in a heading that holds a link of its own.
for (const a of document.querySelectorAll("main a.header:empty")) a.remove();

// The page list: beside the text on a wide screen, behind a button on a small one.
const pages = document.getElementById("mdbook-sidebar");
const toggle = document.getElementById("pages-toggle");
const show = (open) => {
  pages.classList.toggle("open", open);
  toggle.setAttribute("aria-expanded", open);
};
toggle.addEventListener("click", () => show(!pages.classList.contains("open")));
pages.addEventListener("click", (e) => { if (e.target.closest("a")) show(false); });
