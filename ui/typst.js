// What to color in Typst source. No side effects here; coloring.js draws it.
//
// A light reading of the syntax, not a parser: it never fails, and what it does
// not know is left plain.

const TYPST_KEYWORDS = new Set("let set show import include if else for while in return break continue context as and or not none auto true false".split(" "));
const TYPST_STATEMENTS = new Set("let set show import include if for while context return".split(" "));
const TYPST_NAME = /[\p{L}_][\p{L}\p{N}_-]*/uy;
const TYPST_MATH_NAME = /\p{L}[\p{L}\p{N}]+(?:\.\p{L}+)*/uy; // two letters or more: a symbol or function
const TYPST_NUMBER = /\d+(?:\.\d+)?(?:em|pt|mm|cm|in|deg|rad|fr|%)?/y;

// Marks for `src`, which is math (as in a .typ snippet, or between dollars), as
// { from, to, type } with `offset` added. Types: string, comment, number, name,
// keyword, break (a "\" that ends a row), and, for "&" columns, "col" with
// `col`: an "&" and the column it starts; or "cell" with `col`: what is in it.
function typstMarks(src, offset = 0) {
  const marks = [];
  let i = 0;
  const mark = (from, to, type, extra) => {
    if (to > from) marks.push({ from: from + offset, to: to + offset, type, ...extra });
  };
  const match = (regex) => {
    regex.lastIndex = i;
    return regex.exec(src)?.[0];
  };
  const take = (text, type) => {
    if (type) mark(i, i + text.length, type);
    i += text.length;
  };

  // A string or comment starting here, in any mode.
  function common({ strings = true } = {}) {
    if (src.startsWith("//", i) && src[i - 1] !== ":") {
      const end = src.indexOf("\n", i);
      take(src.slice(i, end < 0 ? src.length : end), "comment");
    } else if (src.startsWith("/*", i)) {
      const end = src.indexOf("*/", i + 2);
      take(src.slice(i, end < 0 ? src.length : end + 2), "comment");
    } else if (strings && src[i] === '"') {
      let end = i + 1;
      while (end < src.length && src[end] !== '"') end += src[end] === "\\" ? 2 : 1;
      take(src.slice(i, Math.min(end + 1, src.length)), "string");
    } else return false;
    return true;
  }

  // Math, to the end or (`inner`) a closing "$".
  function math(inner) {
    const cells = [];
    let columns = false;
    let cell = { from: i, col: 0 };
    // For each open bracket, the column reached in it. In mat(…), "," starts a
    // column and ";" a row, and `from` is where the cell started.
    let nested = [];
    const endMatrixCell = () => {
      const group = nested.at(-1);
      if (group?.from == null) return;
      const text = src.slice(group.from, i);
      group.named = /^\s*[\p{L}-]+\s*:/u.test(text); // an option, such as delim: none
      const from = group.from + text.length - text.trimStart().length;
      if (!group.named) mark(from, from + text.trim().length, "cell", { col: group.col });
      group.from = i + 1;
    };
    const endCell = (col, next) => {
      cells.push({ ...cell, to: i });
      cell = { from: next, col };
    };
    while (i < src.length) {
      const c = src[i];
      if (inner && c === "$") break;
      if (common()) continue;
      if (c === "#") hash();
      else if (c === "\\") {
        if (i + 1 < src.length && !/\s/.test(src[i + 1])) i += 2; // an escaped character
        else {
          nested = [];
          endCell(0, i + 1);
          take(c, "break");
        }
      } else if (c === "&") {
        const col = nested.length ? (nested.at(-1).amp += 1) : cell.col + 1;
        if (!nested.length) {
          columns = true;
          endCell(col, i + 1);
        }
        mark(i, i + 1, "col", { col });
        i += 1;
      } else if ("([{".includes(c)) {
        const matrix = c === "(" && /(^|[^\p{L}\p{N}.])mat$/u.test(src.slice(Math.max(0, i - 4), i));
        i += 1;
        nested.push({ amp: 0, col: 0, from: matrix ? i : null });
      } else if (")]}".includes(c)) {
        endMatrixCell();
        nested.pop();
        i += 1;
      } else if (",;".includes(c)) {
        endMatrixCell();
        const group = nested.at(-1);
        if (group) {
          group.amp = 0;
          if (c === ";") group.col = 0;
          else if (!group.named) group.col += 1;
        }
        i += 1;
      } else {
        const name = match(TYPST_MATH_NAME);
        const number = name ? null : match(TYPST_NUMBER);
        if (name) take(name, "name");
        else if (number) take(number, "number");
        else i += 1;
      }
    }
    endCell(0, i);
    if (columns) for (const { from, to, col } of cells) mark(from, to, "cell", { col });
  }

  // Code after a "#".
  function hash() {
    const start = i;
    i += 1;
    const name = match(TYPST_NAME);
    if (name) {
      const keyword = TYPST_KEYWORDS.has(name);
      i += name.length;
      mark(start, i, keyword ? "keyword" : "name");
      if (TYPST_STATEMENTS.has(name)) return code("\n");
    } else if (src[i] === "(" || src[i] === "{") code(null);
    else if (src[i] === "[") content();
    // What follows a value: .field, (arguments), [content].
    for (;;) {
      if (src[i] === "(") code(null);
      else if (src[i] === "[") content();
      else if (src[i] === "." && /\p{L}/u.test(src[i + 1] ?? "")) {
        i += 1;
        take(match(TYPST_NAME) ?? "", "name");
      } else return;
    }
  }

  // Code: one bracketed group, or (`until` a line break) a statement.
  function code(until) {
    let depth = 0;
    while (i < src.length) {
      const c = src[i];
      if (common()) continue;
      if (depth === 0 && until && (c === until || c === ";")) return;
      if (c === "$") {
        i += 1;
        math(true);
        i += 1;
      } else if (c === "[") content();
      else if (c === "(" || c === "{") {
        depth += 1;
        i += 1;
      } else if (c === ")" || c === "}") {
        if (depth === 0) return; // someone else's
        depth -= 1;
        i += 1;
        if (depth === 0 && !until) return;
      } else {
        const name = match(TYPST_NAME);
        const number = name ? null : match(TYPST_NUMBER);
        if (name) {
          const called = src[i + name.length] === "(";
          take(name, TYPST_KEYWORDS.has(name) ? "keyword" : called ? "name" : null);
        } else if (number) take(number, "number");
        else i += 1;
      }
    }
  }

  // Content in square brackets.
  function content() {
    let depth = 0;
    while (i < src.length) {
      const c = src[i];
      if (common({ strings: false })) continue;
      if (c === "\\") i += 2;
      else if (c === "#") hash();
      else if (c === "$") {
        i += 1;
        math(true);
        i += 1;
      } else {
        i += 1;
        if (c === "[") depth += 1;
        else if (c === "]" && (depth -= 1) === 0) return;
      }
    }
  }

  math(false);
  return marks.filter((m) => m.to <= src.length + offset);
}
