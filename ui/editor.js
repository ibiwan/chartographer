// The source editor of a document window: CodeMirror (vendor/codemirror.js, see
// editor/), and the few things document.js does with it.

// `parent` is the element it fills. `onChange({ typed })` runs after each edit;
// `typed` is false for undo and redo. `onSelect()` runs when the caret or
// selection moves. Neither runs for text put in with `setText`. `onOpen()` runs
// for Cmd/Ctrl+Enter and `onEscape()` for an Escape nothing else used; they
// return whether they did anything.
function makeEditor({ parent, onChange, onSelect, onOpen = () => false, onEscape = () => false }) {
  const CM = CodeMirror;
  const { EditorView, EditorState } = CM;
  const INDENT = "  ";

  const fromFile = CM.Annotation.define(); // text put in with `setText`
  const setBox = CM.StateEffect.define(); // { start, end } or null
  const box = CM.StateField.define({
    create: () => CM.Decoration.none,
    update(marks, tr) {
      marks = marks.map(tr.changes);
      for (const e of tr.effects) {
        if (!e.is(setBox)) continue;
        marks = e.value ? CM.Decoration.set(CM.Decoration.mark({ class: "picked-source" }).range(e.value.start, e.value.end)) : CM.Decoration.none;
      }
      return marks;
    },
    provide: (field) => EditorView.decorations.from(field),
  });

  // Insets: elements shown between lines, each { dom, at }, below the line that
  // the position `at` is on. They stay when the text there is deleted.
  class Inset extends CM.WidgetType {
    constructor(dom) {
      super();
      this.dom = dom;
    }
    eq(other) { return other.dom === this.dom; }
    toDOM() { return this.dom; }
    get estimatedHeight() { return this.dom.offsetHeight || -1; }
    ignoreEvent() { return true; } // what happens in it is its own business
  }
  const setInsets = CM.StateEffect.define();
  const insets = CM.StateField.define({
    create: () => [],
    update(list, tr) {
      if (tr.docChanged && list.length) list = list.map(({ dom, at }) => ({ dom, at: tr.changes.mapPos(at, 1) }));
      for (const e of tr.effects) if (e.is(setInsets)) list = e.value;
      return list;
    },
  });
  const drawnInsets = EditorView.decorations.compute([insets, "doc"], (state) => {
    const place = ({ dom, at }) => CM.Decoration.widget({ widget: new Inset(dom), block: true, side: 1 }).range(state.doc.lineAt(at).to);
    return CM.Decoration.set(state.field(insets).map(place), true);
  });
  const ownEvent = (e) => e.target.closest(".cm-content, .inset") === view.contentDOM;

  // Tab indents the selected lines, or adds spaces at the caret.
  const tab = (view) => {
    if (view.state.readOnly) return false;
    if (view.state.selection.ranges.some((r) => !r.empty)) return CM.indentMore(view);
    view.dispatch(view.state.replaceSelection(INDENT), { userEvent: "input", scrollIntoView: true });
    return true;
  };

  // Copy or cut with nothing selected takes the caret's whole line, line break
  // included. On a blank line it does nothing, keeping what was copied before.
  const caretLine = (view) => {
    const { ranges, main } = view.state.selection;
    if (ranges.length !== 1 || !main.empty) return null;
    return view.state.doc.lineAt(main.head);
  };
  const copyLine = (event, view) => {
    const line = caretLine(view);
    if (!line) return false; // a selection, or several carets: CodeMirror's own
    event.preventDefault();
    event.clipboardData.setData("text/plain", `${line.text}\n`);
    if (event.type === "cut" && !view.state.readOnly) {
      const to = Math.min(view.state.doc.length, line.to + 1);
      view.dispatch({ changes: { from: line.from, to }, userEvent: "delete.cut", scrollIntoView: true });
    }
    return true;
  };
  // WebKit turns Copy and Cut off when nothing is selected, unless these are canceled.
  const allowCopy = (event, view) => {
    if (caretLine(view)?.text.trim()) event.preventDefault();
    return false;
  };

  const locked = new CM.Compartment(); // read-only, and with no hint, until the file is loaded
  const view = new EditorView({
    parent,
    state: EditorState.create({
      extensions: [
        locked.of(EditorState.readOnly.of(true)),
        CM.history(),
        EditorState.allowMultipleSelections.of(true),
        CM.drawSelection(),
        // Option-click (Alt-click) adds a caret; dragging with it selects a block.
        EditorView.clickAddsSelectionRange.of((e) => e.altKey),
        CM.rectangularSelection(),
        CM.highlightSelectionMatches(),
        CM.search(),
        CM.keymap.of([{ key: "Tab", run: tab, shift: CM.indentLess }, { key: "Mod-Enter", run: () => onOpen() }, ...CM.searchKeymap, ...CM.historyKeymap, ...CM.defaultKeymap, { key: "Escape", run: () => onEscape() }]),
        EditorView.lineWrapping,
        EditorView.contentAttributes.of({ "aria-label": "Source" }),
        EditorView.domEventHandlers({ copy: copyLine, cut: copyLine, beforecopy: allowCopy, beforecut: allowCopy }),
        box,
        insets,
        drawnInsets,
        EditorView.updateListener.of((update) => {
          const own = update.transactions.filter((tr) => !tr.annotation(fromFile));
          if (own.some((tr) => tr.docChanged)) {
            onChange({ typed: !own.some((tr) => tr.isUserEvent("undo") || tr.isUserEvent("redo")) });
          }
          if (update.selectionSet) onSelect();
          // "Select all matches" in the search panel: typing goes to them.
          if (own.some((tr) => tr.isUserEvent("select.search.matches"))) view.focus();
        }),
      ],
    }),
  });

  // On a blank line, stopped here: canceling it would empty the clipboard.
  for (const type of ["copy", "cut"]) {
    parent.addEventListener(type, (e) => {
      if (ownEvent(e) && caretLine(view)?.text.trim() === "") e.stopPropagation();
    }, { capture: true });
  }

  let read = { doc: null, text: "" }; // the last text read, kept while it is current
  return {
    view,
    get text() {
      const { doc } = view.state;
      if (read.doc !== doc) read = { doc, text: doc.toString() };
      return read.text;
    },
    // Show the file's text. Only the part that differs is replaced, so carets and
    // the undo history elsewhere are kept.
    setText(text) {
      const old = this.text;
      let start = 0;
      while (start < old.length && start < text.length && old[start] === text[start]) start += 1;
      let end = 0;
      while (end < old.length - start && end < text.length - start && old.at(-1 - end) === text.at(-1 - end)) end += 1;
      view.dispatch({
        changes: { from: start, to: old.length - end, insert: text.slice(start, text.length - end) },
        annotations: [fromFile.of(true), CM.Transaction.addToHistory.of(false)],
      });
    },
    // Let the file be edited: `hint` shows while it is empty, `kind` sets its colors.
    unlock(hint, kind) {
      view.dispatch({ effects: locked.reconfigure([CM.placeholder(hint), coloring(kind)]) });
    },
    // The selection if there is just one, as { from, to }; null with several carets.
    get selection() {
      const { ranges, main } = view.state.selection;
      return ranges.length === 1 ? { from: main.from, to: main.to } : null;
    },
    select(from, to = from) {
      view.dispatch({ selection: { anchor: from, head: to } });
      view.focus();
    },
    // Replace a range, leaving the caret after it. Undone on its own.
    replace(from, to, text) {
      view.dispatch({
        changes: { from, to, insert: text },
        selection: { anchor: from + text.length },
        annotations: CM.isolateHistory.of("full"),
        userEvent: "input",
        scrollIntoView: true,
      });
      view.focus();
    },
    // Whether an event in the text is this editor's, not one of an inset's.
    ownEvent,
    addInset(dom, at) {
      view.dispatch({ effects: setInsets.of([...view.state.field(insets), { dom, at }]) });
    },
    removeInset(dom) {
      view.dispatch({ effects: setInsets.of(view.state.field(insets).filter((i) => i.dom !== dom)) });
    },
    // Scroll to an inset. It is only in the page while it is near what shows.
    async revealInset(dom) {
      const inset = view.state.field(insets).find((i) => i.dom === dom);
      if (inset && !dom.isConnected) {
        view.dispatch({ effects: EditorView.scrollIntoView(inset.at) });
        await new Promise((measured) => view.requestMeasure({ read() {}, write: measured }));
      }
      dom.scrollIntoView({ block: "nearest" });
    },
    // Draw a box around a range of the source, or none.
    box(range) {
      view.dispatch({ effects: setBox.of(range) });
    },
  };
}
