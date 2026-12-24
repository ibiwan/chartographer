// Colors in the source editor: Markdown, with its equations and embeds, and
// Typst. Columns, between "&"s in Typst or "|"s in a Markdown table, each have
// their own. The colors themselves are in style.css.

const COLUMN_COLORS = 8; // then they repeat

const EQUATION = /\$\$[^$]+\$\$|\$(?![\s$])[^$]*[^\s$]\$(?!\d)/y;

// The editor extensions for a kind of file.
function coloring(kind) {
  if (kind === "document") return [markdownLanguage(), drawn(markdownMarks)];
  if (kind === "formula") return drawn((state) => typstMarks(state.doc.toString()));
  return [];
}

// Markdown as this app reads it, with $equations$.
function markdownLanguage() {
  const { tags: t, Tag } = CodeMirror;
  const embed = Tag.define();
  const math = {
    defineNodes: ["Equation"],
    parseInline: [{
      name: "Equation",
      before: "Emphasis",
      parse(cx, next, pos) {
        if (next !== 36 /* $ */) return -1;
        EQUATION.lastIndex = pos - cx.offset;
        const found = EQUATION.exec(cx.text);
        return found ? cx.addElement(cx.elt("Equation", pos, pos + found[0].length)) : -1;
      },
    }],
  };
  const parser = CodeMirror.markdownParser.configure([
    CodeMirror.Table, CodeMirror.Strikethrough, math,
    { props: [CodeMirror.styleTags({ "Image/...": embed })] },
  ]);
  const language = new CodeMirror.Language(CodeMirror.defineLanguageFacet(), parser);
  const style = CodeMirror.HighlightStyle.define([
    { tag: t.heading, class: "src-heading" },
    { tag: t.strong, class: "src-strong" },
    { tag: t.emphasis, class: "src-emphasis" },
    { tag: t.strikethrough, class: "src-strikethrough" },
    { tag: [t.monospace, t.string], class: "src-string" },
    { tag: embed, class: "src-embed" },
    { tag: t.link, class: "src-link" },
    { tag: [t.url, t.processingInstruction, t.contentSeparator], class: "src-quiet" },
  ]);
  return [new CodeMirror.LanguageSupport(language), CodeMirror.syntaxHighlighting(style)];
}

function markdownMarks(state) {
  const marks = [];
  const read = (node) => state.doc.sliceString(node.from, node.to);
  CodeMirror.syntaxTree(state).iterate({
    enter(node) {
      if (node.name === "Equation") {
        const text = read(node);
        const dollars = text.startsWith("$$") ? 2 : 1;
        marks.push({ from: node.from, to: node.from + dollars, type: "quiet" });
        marks.push(...typstMarks(text.slice(dollars, -dollars), node.from + dollars));
        marks.push({ from: node.to - dollars, to: node.to, type: "quiet" });
      } else if (node.name === "Table") {
        const first = state.doc.lineAt(node.from).number;
        const last = state.doc.lineAt(node.to).number;
        for (let n = first; n <= last; n += 1) marks.push(...rowMarks(state.doc.line(n)));
      }
    },
  });
  return marks;
}

// The columns of one line of a table.
function rowMarks({ text, from }) {
  const marks = [];
  let col = /^\s*\|/.test(text) ? -1 : 0;
  let start = 0;
  const end = (at) => {
    if (col >= 0 && at > start) marks.push({ from: from + start, to: from + at, type: "cell", col });
  };
  for (let i = 0; i < text.length; i += 1) {
    if (text[i] === "\\") i += 1;
    else if (text[i] === "|") {
      end(i);
      col += 1;
      start = i + 1;
      marks.push({ from: from + i, to: from + i + 1, type: "col", col });
    }
  }
  end(text.length);
  return marks;
}

// Draws the marks `find(state)` returns.
function drawn(find) {
  const { Decoration, ViewPlugin, syntaxTree } = CodeMirror;
  const looks = new Map();
  const look = ({ type, col }) => {
    const name = col == null ? `src-${type}` : `src-${type} column-${col % COLUMN_COLORS}`;
    if (!looks.has(name)) looks.set(name, Decoration.mark({ class: name }));
    return looks.get(name);
  };
  const draw = (state) => Decoration.set(find(state).map((m) => look(m).range(m.from, m.to)), true);
  return ViewPlugin.fromClass(class {
    constructor(view) {
      this.decorations = draw(view.state);
    }
    update({ docChanged, state, startState }) {
      if (docChanged || syntaxTree(state) !== syntaxTree(startState)) this.decorations = draw(state);
    }
  }, { decorations: (plugin) => plugin.decorations });
}
