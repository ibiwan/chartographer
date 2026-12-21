// Passing a renamed tag down to the files that inherited it. No side effects
// here; home.js makes the changes.
//
// Which tags were inherited is not recorded. A file made by an @@ command gets
// its parent's tags plus its role, which is also the embed's alt text, so a
// file still owes a tag to each document that embeds it and has the tag, and to
// its own alt text. When none of those is left, the tag was the renamed one.

// `files` is the listing with the rename from `from` to `to` already made on
// the file called `name`. Returns the changes that follow: [{ name, tags }].
function inheritedRenames(files, name, from, to) {
  const byId = new Map();
  for (const f of files) {
    if (f.parsed) byId.set(f.parsed.id, byId.has(f.parsed.id) ? null : f); // null: a shared id
  }
  const tags = new Map(files.map((f) => [f, (f.parsed?.tags ?? []).map(tagText)]));
  const owed = (child) =>
    files.some((f) =>
      f !== child && f.embeds.some((e) =>
        e.id === child.parsed.id && (tags.get(f).includes(from) || e.alts.some((alt) => cleanTag(alt) === from))),
    );

  const changed = new Set();
  const queue = files.filter((f) => f.name === name);
  for (const parent of queue) {
    for (const { id } of parent.embeds) {
      const child = byId.get(id);
      if (!child || child === parent || !tags.get(child).includes(from)) continue;
      const before = tags.get(child);
      const after = before.filter((t) => t !== to && (t !== from || owed(child)));
      after.push(to);
      if (after.length === before.length && before.every((t) => after.includes(t))) continue;
      tags.set(child, after);
      changed.add(child);
      queue.push(child); // its own children may have inherited it in turn
    }
  }
  return [...changed].map((f) => ({ name: f.name, tags: tags.get(f) }));
}
