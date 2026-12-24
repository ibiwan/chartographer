// Which snippets a typed "@query" could mean, best first. No side effects here;
// document.js shows the list.

// "@" starts a query at the start of a word, not in an address, nor in "@@",
// which lists the types of snippet to create. The query runs to the caret.
const QUERY_AT_CARET = /(?:^|[^\w@])@((?:[^\s@][^@\n]{0,60})?)$/;
const TYPE_AT_CARET = /(?:^|[^@])@@([a-z]*)$/i;

// How well one tag (or id) matches: 0 is best, null not at all.
function tagRank(tag, query) {
  if (tag === query) return 0;
  if (tag.startsWith(query)) return 1;
  const at = tag.indexOf(query);
  if (at < 0) return null;
  return /[\s=-]/.test(tag[at - 1]) ? 2 : 3;
}

// Entries that match `query`, best first. The query is a tag or the start of an
// id, or several words, each found in some tag or starting the id. Among equals,
// those that share more tags with `here` (the tags of the document being
// edited) come first, then pages, then the ones with the fewest
// tags, then by tag ("problem 2" before "problem 10").
// Returns [{ entry, tags, alt }], `tags` with those not shared with `here` first.
function suggestions(entries, query, here) {
  const phrase = query.trim().toLowerCase().replace(/\s+/g, " ");
  const words = phrase.split(" ").filter(Boolean);
  const best = (ranks) => ranks.reduce((a, b) => (b != null && (a == null || b < a) ? b : a), null);
  const found = [];
  for (const entry of entries) {
    if (!entry.parsed) continue; // no id to embed it by
    const { id } = entry.parsed;
    const tags = entry.parsed.tags.map(tagText);
    const rank = (q) => best([...tags.map((t) => tagRank(t.toLowerCase(), q)), id.startsWith(q) ? 1 : null]);
    const ranks = words.map(rank);
    const whole = phrase ? rank(phrase) : 0;
    if (whole == null && ranks.includes(null)) continue;
    // Words found apart come after any match of the whole.
    const score = whole ?? 4 + ranks.reduce((a, b) => a + b, 0);

    const own = tags.filter((t) => !here.includes(t));
    const shared = tags.filter((t) => here.includes(t));
    // The alt text is the tag that was typed. Found by its id, a snippet gets a
    // tag that sets it apart here.
    const typed = (list) => {
      const ranked = list.map((t) => [t, phrase ? best([phrase, ...words].map((q) => tagRank(t.toLowerCase(), q))) : null]);
      return ranked.filter(([, r]) => r != null).sort((a, b) => a[1] - b[1])[0]?.[0];
    };
    const alt = typed([...own, ...shared]) ?? own[0] ?? shared[0] ?? id;
    found.push({ entry, tags: [...own, ...shared], own: own.length, alt, score, shared: shared.length });
  }
  const page = (f) => (f.entry.kind === "document" ? 0 : 1);
  return found.sort((a, b) =>
    a.score - b.score || b.shared - a.shared || page(a) - page(b) || a.own - b.own
      || a.tags.join().localeCompare(b.tags.join(), undefined, { numeric: true })
      || (a.entry.name < b.entry.name ? -1 : 1));
}
