// Arranging the corpus's files into the rows of the file list: a tree of which
// document embeds what, or a flat list. No drawing here; home.js does that.
//
// A row is { key, depth, ancestors, expandable, open } and one of:
//   entry      a file, with `callers` (how many documents embed it), `loop`
//              (it is already above itself, so it stops here) and `hiddenTags`
//              (texts of the tags its parent has)
//   problem    a reference that cannot be followed, with its `id`
//   group      a heading, e.g. "Unplaced"
// `key` is the row's path of ids, so it survives a change of tags.

const UNPLACED = "unplaced:";

const plainRow = (entry) => ({
  key: entry.name, depth: 0, ancestors: [], expandable: false, open: false,
  entry, callers: 0, loop: false, hiddenTags: null,
});

function flatRows(files) {
  return files.map(plainRow);
}

// `collapsed` holds the keys of closed rows.
function treeRows(files, collapsed) {
  const settings = files.filter((f) => f.kind === "settings");
  const snippets = files.filter((f) => f.kind !== "settings");

  const byId = new Map();
  for (const f of snippets) {
    if (f.parsed) byId.set(f.parsed.id, [...(byId.get(f.parsed.id) ?? []), f]);
  }
  // A reference to an id two files share cannot be followed, as when rendering.
  const target = (id) => (byId.get(id)?.length === 1 ? byId.get(id)[0] : null);
  const targets = (f) => f.embeds.map((e) => target(e.id)).filter(Boolean);

  const callers = new Map(snippets.map((f) => [f, []]));
  for (const f of snippets) for (const t of targets(f)) callers.get(t).push(f);

  // Everything reachable from `f` by `next`, `f` included.
  const reach = (f, next) => {
    const seen = new Set([f]);
    for (const at of seen) for (const n of next(at)) seen.add(n);
    return seen;
  };
  // Top level: files nothing embeds, and one file from each loop that nothing
  // outside it embeds, so that every file has a row.
  const covered = new Set();
  const tops = [];
  const unplaced = [];
  for (const f of snippets) {
    const from = callers.get(f);
    if (from.length === 0 && f.embeds.length === 0 && !f.embedsError) {
      unplaced.push(f);
      continue;
    }
    if (covered.has(f)) continue;
    const below = from.length > 0 ? reach(f, targets) : null;
    if (below && ![...reach(f, (x) => callers.get(x))].every((x) => below.has(x))) continue;
    tops.push(f);
    for (const x of below ?? []) covered.add(x);
  }

  const rows = settings.map(plainRow);
  const add = (f, parent, above) => {
    const step = f.parsed && target(f.parsed.id) ? f.parsed.id : f.name;
    const key = parent ? `${parent.key}/${step}` : step;
    const loop = above.includes(f);
    const expandable = !loop && (f.embeds.length > 0 || f.embedsError != null);
    const row = {
      key,
      depth: parent ? parent.depth + 1 : 0,
      ancestors: parent ? [...parent.ancestors, parent.key] : [],
      expandable,
      open: expandable && !collapsed.has(key),
      entry: f,
      callers: callers.get(f).length,
      loop,
      hiddenTags: above.length > 0 ? new Set((above.at(-1).parsed?.tags ?? []).map(tagText)) : null,
    };
    rows.push(row);
    if (!row.open) return;
    const problem = (id, text) =>
      rows.push({
        key: `${key}/!${id ?? ""}`, depth: row.depth + 1, ancestors: [...row.ancestors, key],
        expandable: false, open: false, id, problem: text,
      });
    if (f.embedsError != null) problem(null, `Could not read what it embeds: ${f.embedsError}`);
    for (const { id } of f.embeds) {
      const to = target(id);
      if (to) add(to, row, [...above, f]);
      else problem(id, byId.has(id) ? `${byId.get(id).length} files have this id` : "no file has this id");
    }
  };
  for (const f of tops) add(f, null, []);

  if (unplaced.length > 0) {
    const open = !collapsed.has(UNPLACED);
    const group = {
      key: UNPLACED, depth: 0, ancestors: [], expandable: true, open,
      group: `Unplaced (${unplaced.length})`,
    };
    rows.push(group);
    if (open) for (const f of unplaced) add(f, group, []);
  }
  return rows;
}
