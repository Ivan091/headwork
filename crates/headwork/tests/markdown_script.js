"use strict";

const fs = require("fs");
const vm = require("vm");
const assert = require("assert");

class Element {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.textContent = "";
    this.className = "";
  }

  append(...nodes) {
    this.children.push(...nodes);
  }
}

const sandbox = { document: { createElement: (tag) => new Element(tag) }, window: {} };
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), sandbox);
const md = sandbox.window.headworkMarkdown;

const all = (node, found = []) => {
  found.push(node);
  node.children.forEach((child) => all(child, found));
  return found;
};
const tags = (root, tag) => all(root).filter((node) => node.tag === tag);
const text = (root) =>
  all(root)
    .map((node) => node.textContent)
    .join("");

const hostile = [
  "<script>alert(1)</script> and <img src=x onerror=alert(1)>",
  "[x](javascript:alert(1)) [y](JaVaScRiPt:alert(1)) [z](java\tscript:alert(1)) [d](data:text/html;base64,AAAA)",
  "[f](file:///etc/passwd) [p](//evil.example/x) [q](\\evil\share) [h](#frag) [c](S:/Code/notes/a.md)",
  "![pic](http://evil.example/track.png) ![local](shot.png)",
].join("\n\n");
const rendered = md.render(hostile, { image: () => null });
assert.strictEqual(tags(rendered, "script").length, 0, "no script element");
assert.strictEqual(tags(rendered, "img").length, 0, "no image without the file route");
assert.strictEqual(tags(rendered, "a").length, 0, "no unsafe link became an anchor");
assert.ok(text(rendered).includes("<script>alert(1)</script>"), "raw HTML is shown as text");
assert.ok(text(rendered).includes("<img src=x onerror=alert(1)>"), "raw HTML is shown as text");

const good = md.render("[ok](https://example.com/a?b=1) [rel](docs/a.md) and https://example.org/x.", {});
const anchors = tags(good, "a");
assert.deepStrictEqual(
  anchors.map((node) => node.href),
  ["https://example.com/a?b=1", "docs/a.md", "https://example.org/x."],
  "http(s) and relative links stand",
);
anchors.forEach((node) => {
  assert.strictEqual(node.rel, "noopener noreferrer");
  assert.strictEqual(node.target, "_blank");
});

const served = md.render("![shot](out/shot.png) ![gone](other.png)", {
  image: (source) => (source === "out/shot.png" ? "/api/items/4/outputs/9/file" : null),
});
assert.deepStrictEqual(
  tags(served, "img").map((node) => node.src),
  ["/api/items/4/outputs/9/file"],
  "an image is shown only through the file route",
);

const doc = md.render(
  [
    "# Title",
    "",
    "Some **bold** and _it_ and `code <b>`.",
    "",
    "- one",
    "  - nested",
    "- two",
    "",
    "1. first",
    "2. second",
    "",
    "| a | b |",
    "|---|---|",
    "| 1 | 2 |",
    "",
    "> quoted",
    "",
    "```",
    "<b>raw</b>",
    "```",
    "",
    "---",
  ].join("\n"),
  {},
);
const outline = {
  headings: tags(doc, "h2").map(text),
  strong: tags(doc, "strong").map(text),
  em: tags(doc, "em").map(text),
  code: tags(doc, "code").map((node) => node.textContent),
  bullets: tags(doc, "ul").length,
  items: tags(doc, "li").length,
  ordered: tags(doc, "ol").length,
  rows: tags(doc, "tr").length,
  headCells: tags(doc, "th").map(text),
  quotes: tags(doc, "blockquote").length,
  rules: tags(doc, "hr").length,
};
assert.deepStrictEqual(outline, {
  headings: ["Title"],
  strong: ["bold"],
  em: ["it"],
  code: ["code <b>", "<b>raw</b>"],
  bullets: 2,
  items: 5,
  ordered: 1,
  rows: 2,
  headCells: ["a", "b"],
  quotes: 1,
  rules: 1,
});

const deep = md.render("> ".repeat(60) + "deep\n" + "- a\n".repeat(2000) + "`".repeat(5000), {});
assert.ok(deep.children.length > 0, "pathological input still renders");
console.log("ok");
