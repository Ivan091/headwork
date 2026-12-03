"use strict";

(function () {
  const MAX_DEPTH = 8;
  const MAX_INLINE = 20000;
  const INLINE = new RegExp(
    [
      "(`+)([\\s\\S]+?)\\1(?!`)",
      "!\\[([^\\]]*)\\]\\(([^)\\s]+)(?:\\s+\"[^\"]*\")?\\)",
      "\\[([^\\]]+)\\]\\(([^)\\s]+)(?:\\s+\"[^\"]*\")?\\)",
      "\\*\\*([^*]+)\\*\\*",
      "__([^_]+)__",
      "\\*([^*\\s][^*]*)\\*",
      "(?:^|(?<=[^A-Za-z0-9]))_([^_\\s][^_]*)_(?![A-Za-z0-9])",
      "(https?:\\/\\/[^\\s<>)\\]]+)",
    ].join("|"),
    "g",
  );
  const LIST_ITEM = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
  const FENCE = /^\s*(```|~~~)/;
  const RULE = /^\s*([-*_])(\s*\1){2,}\s*$/;
  const HEADING = /^(#{1,6})\s+(.*?)\s*#*\s*$/;
  const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

  function make(tag, text) {
    const element = document.createElement(tag);
    if (text !== undefined) {
      element.textContent = text;
    }
    return element;
  }

  /**
   * The address a link may point at: `http(s)` or relative, else `null`. Any blank or control character refuses it, since
   * a browser drops tabs and newlines inside a scheme; so do a leading `//` (another host), `\` and `#`.
   */
  function safeHref(href) {
    const text = String(href).trim();
    if (text === "" || /[\u0000- \u007f-\u009f]/.test(text)) {
      return null;
    }
    if (text.startsWith("//") || text.startsWith("\\") || text.startsWith("#")) {
      return null;
    }
    if (/^https?:\/\//i.test(text)) {
      return text;
    }
    return /^[a-z][a-z0-9+.-]*:/i.test(text) ? null : text;
  }

  function link(parent, label, href, options, depth, inAnchor) {
    const safe = safeHref(href);
    if (safe === null) {
      inline(parent, label, options, depth + 1, inAnchor);
      return;
    }
    const anchor = make("a");
    anchor.href = safe;
    anchor.rel = "noopener noreferrer";
    anchor.target = "_blank";
    inline(anchor, label, options, depth + 1, true);
    parent.append(anchor);
  }

  function image(parent, alt, source, options) {
    const url = options && options.image ? options.image(source) : null;
    if (!url) {
      parent.append(make("span", alt ? "[image: " + alt + "]" : "[image]"));
      return;
    }
    const picture = make("img");
    picture.src = url;
    picture.alt = alt;
    picture.loading = "lazy";
    parent.append(picture);
  }

  function inline(parent, text, options, depth, inAnchor) {
    if (depth > MAX_DEPTH || text.length > MAX_INLINE) {
      parent.append(make("span", text));
      return;
    }
    let last = 0;
    INLINE.lastIndex = 0;
    let match = INLINE.exec(text);
    while (match !== null) {
      if (match[0] === "") {
        INLINE.lastIndex += 1;
        match = INLINE.exec(text);
        continue;
      }
      if (match.index > last) {
        parent.append(make("span", text.slice(last, match.index)));
      }
      if (match[1] !== undefined) {
        parent.append(make("code", match[2].trim()));
      } else if (match[4] !== undefined) {
        image(parent, match[3], match[4], options);
      } else if (match[6] !== undefined) {
        link(parent, match[5], match[6], options, depth, inAnchor);
      } else if (match[7] !== undefined || match[8] !== undefined) {
        const strong = make("strong");
        inline(strong, match[7] !== undefined ? match[7] : match[8], options, depth + 1, inAnchor);
        parent.append(strong);
      } else if (match[9] !== undefined || match[10] !== undefined) {
        const emphasis = make("em");
        inline(emphasis, match[9] !== undefined ? match[9] : match[10], options, depth + 1, inAnchor);
        parent.append(emphasis);
      } else if (inAnchor) {
        parent.append(make("span", match[11]));
      } else {
        link(parent, match[11], match[11], options, depth, false);
      }
      last = match.index + match[0].length;
      INLINE.lastIndex = last;
      match = INLINE.exec(text);
    }
    if (last < text.length) {
      parent.append(make("span", text.slice(last)));
    }
  }

  function cells(line) {
    let text = line.trim();
    if (text.startsWith("|")) {
      text = text.slice(1);
    }
    if (text.endsWith("|")) {
      text = text.slice(0, -1);
    }
    return text.split("|").map((cell) => cell.trim());
  }

  function indentOf(line) {
    return line.length - line.trimStart().length;
  }

  function startsTable(lines, at) {
    return lines[at].includes("|") && at + 1 < lines.length && TABLE_RULE.test(lines[at + 1]) && lines[at + 1].includes("-");
  }

  function startsBlock(lines, at) {
    const line = lines[at];
    return FENCE.test(line) || HEADING.test(line) || RULE.test(line) || /^\s*>/.test(line) || LIST_ITEM.test(line) || startsTable(lines, at);
  }

  function table(parent, lines, at, options) {
    const grid = make("table");
    const top = make("tr");
    cells(lines[at]).forEach((cell) => {
      const th = make("th");
      inline(th, cell, options, 0);
      top.append(th);
    });
    const thead = make("thead");
    thead.append(top);
    grid.append(thead);
    const body = make("tbody");
    let next = at + 2;
    while (next < lines.length && lines[next].trim() !== "" && lines[next].includes("|")) {
      const row = make("tr");
      cells(lines[next]).forEach((cell) => {
        const td = make("td");
        inline(td, cell, options, 0);
        row.append(td);
      });
      body.append(row);
      next += 1;
    }
    grid.append(body);
    parent.append(grid);
    return next;
  }

  function list(parent, lines, at, options, depth) {
    const first = LIST_ITEM.exec(lines[at]);
    const base = first[1].length;
    const ordered = /\d/.test(first[2]);
    const container = make(ordered ? "ol" : "ul");
    let next = at;
    while (next < lines.length) {
      const item = LIST_ITEM.exec(lines[next]);
      if (item === null || item[1].length !== base || /\d/.test(item[2]) !== ordered) {
        break;
      }
      const li = make("li");
      const inner = [item[3]];
      next += 1;
      while (next < lines.length) {
        const line = lines[next];
        if (line.trim() === "") {
          if (next + 1 < lines.length && lines[next + 1].trim() !== "" && indentOf(lines[next + 1]) > base) {
            inner.push("");
            next += 1;
            continue;
          }
          break;
        }
        if (indentOf(line) <= base) {
          break;
        }
        inner.push(line.slice(Math.min(indentOf(line), base + 2)));
        next += 1;
      }
      blocks(li, inner, options, depth + 1);
      container.append(li);
      if (next < lines.length && lines[next].trim() === "" && LIST_ITEM.test(lines[next + 1] || "")) {
        next += 1;
      }
    }
    parent.append(container);
    return next;
  }

  function blocks(parent, lines, options, depth) {
    if (depth > MAX_DEPTH) {
      parent.append(make("pre", lines.join("\n")));
      return;
    }
    let at = 0;
    while (at < lines.length) {
      const line = lines[at];
      if (line.trim() === "") {
        at += 1;
        continue;
      }
      const fence = FENCE.exec(line);
      if (fence) {
        const code = [];
        at += 1;
        while (at < lines.length && !lines[at].trim().startsWith(fence[1])) {
          code.push(lines[at]);
          at += 1;
        }
        at += 1;
        const pre = make("pre");
        pre.append(make("code", code.join("\n")));
        parent.append(pre);
        continue;
      }
      const heading = HEADING.exec(line);
      if (heading) {
        const element = make("h" + Math.min(6, heading[1].length + 1));
        inline(element, heading[2], options, 0);
        parent.append(element);
        at += 1;
        continue;
      }
      if (RULE.test(line)) {
        parent.append(make("hr"));
        at += 1;
        continue;
      }
      if (/^\s*>/.test(line)) {
        const quoted = [];
        while (at < lines.length && /^\s*>/.test(lines[at])) {
          quoted.push(lines[at].replace(/^\s*>\s?/, ""));
          at += 1;
        }
        const quote = make("blockquote");
        blocks(quote, quoted, options, depth + 1);
        parent.append(quote);
        continue;
      }
      if (LIST_ITEM.test(line)) {
        at = list(parent, lines, at, options, depth);
        continue;
      }
      if (startsTable(lines, at)) {
        at = table(parent, lines, at, options);
        continue;
      }
      const paragraph = [line.trim()];
      at += 1;
      while (at < lines.length && lines[at].trim() !== "" && !startsBlock(lines, at)) {
        paragraph.push(lines[at].trim());
        at += 1;
      }
      const element = make("p");
      inline(element, paragraph.join(" "), options, 0);
      parent.append(element);
    }
  }

  /** Renders `text` into a `div.md`; `options.image(source)` maps an image source to a served address, else `null`. */
  function render(text, options) {
    const root = make("div");
    root.className = "md";
    blocks(root, String(text).replace(/\r\n?/g, "\n").split("\n"), options || {}, 0);
    return root;
  }

  window.headworkMarkdown = { render: render, safeHref: safeHref };
})();
