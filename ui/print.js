// Lays out a page for paper, in a window that is never shown, for the backend to
// print to a PDF.

const { invoke } = window.__TAURI__.core;
const page = document.getElementById("page");

// Light, whatever the system's setting.
function dropDark() {
  for (const sheet of document.styleSheets) {
    for (let i = sheet.cssRules.length - 1; i >= 0; i--) {
      if (sheet.cssRules[i].conditionText?.includes("prefers-color-scheme: dark")) sheet.deleteRule(i);
    }
  }
}

// Put each heading and all that is under it, up to the next as high, in a section,
// with those of lower headings inside it. Each is kept on one page if it fits, so
// that text is beside the graph it is about.
function makeSections(parent) {
  const open = []; // { level, section }, outermost first
  for (const node of [...parent.childNodes]) {
    const level = Number(/^H([1-6])$/.exec(node.nodeName)?.[1] ?? 0);
    if (level) {
      while (open.length > 0 && open.at(-1).level >= level) open.pop();
      const section = document.createElement("section");
      (open.at(-1)?.section ?? parent).append(section);
      open.push({ level, section });
    }
    (open.at(-1)?.section ?? parent).append(node);
  }
}

// WebKit breaks pages right after a heading, or a sidebar's title, whatever
// break-after says. So make each one as tall as it and what comes next, which is
// then drawn over it: it has to go on a page with room for both. In a section that
// fits on a page there is no need.
const TITLES = "h1, h2, h3, h4, h5, h6, summary";
const BLOCKS = "p, li, tr, pre, .embed-row, .embed.formula, .embed.graphic, .embed-error, .math";
const MOST = 820; // px; a little less than a page

function keepTitlesWithNext() {
  const box = (el) => el.getBoundingClientRect();
  const follows = (a, b) => a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING;
  const blocks = [...page.querySelectorAll(BLOCKS)].filter((el) => !el.closest(TITLES));
  const loose = new Set(); // sections that may be on two pages after all
  const whole = (section) => box(section).height <= MOST && !loose.has(section);

  // What a title has to be on a page with: the next section if that is kept whole
  // and there is room for both, or else the first thing in it.
  const nextTo = (title) => {
    const fits = (el) => box(el).bottom - box(title).top <= MOST;
    let first = blocks.findIndex((el) => follows(title, el));
    if (first < 0) return null;
    const sections = [];
    for (let el = blocks[first].closest("section"); el && !el.contains(title); el = el.parentElement.closest("section")) {
      sections.unshift(el);
    }
    for (const section of sections.filter(whole)) {
      if (fits(section)) return section;
      section.style.breakInside = "auto";
      loose.add(section);
    }
    while (!fits(blocks[first])) {
      if (!blocks[first].contains(blocks[first + 1] ?? null)) return null;
      first += 1;
    }
    return blocks[first];
  };

  const keeps = [];
  for (const title of page.querySelectorAll(TITLES)) {
    const own = title.parentElement;
    if (own.matches("section") && whole(own)) continue;
    const next = nextTo(title);
    if (next) keeps.push({ title, next, at: box(next).top - box(title).top, room: box(next).bottom - box(title).bottom });
  }
  for (const { title, next, at, room } of keeps) {
    if (room <= 0) continue;
    title.style.paddingBottom = `${room}px`;
    title.style.marginBottom = `${-room}px`;
    // Margins that met no longer do: put what follows back where it was.
    const moved = box(next).top - box(title).top - at;
    title.style.marginBottom = `${-room - moved}px`;
  }
}

async function layOut() {
  const html = await invoke("page_to_export");
  dropDark();
  const template = document.createElement("template");
  template.innerHTML = html; // backend escapes raw HTML in Markdown
  const { content } = template;
  for (const source of content.querySelectorAll("picture > source")) source.remove();
  for (const details of content.querySelectorAll("details")) details.open = true;
  // A link to a snippet leads nowhere from a PDF.
  for (const link of content.querySelectorAll("a[href]")) {
    if (/^[0-9a-z]{6}$/.test(link.getAttribute("href"))) link.replaceWith(...link.childNodes);
  }
  for (const embed of content.querySelectorAll(".embed.document, .embed.document .sidebar-body")) makeSections(embed);
  makeSections(content);
  page.append(content);
  await Promise.all([...page.querySelectorAll("img")].map((img) => img.complete || new Promise((resolve) => {
    img.onload = img.onerror = resolve; // one that is missing shows as that
  })));
  keepTitlesWithNext();
  return page.querySelectorAll(".embed-error, .option-error").length;
}

layOut().then(
  (errors) => invoke("page_laid_out", { errors, failure: null }),
  (e) => invoke("page_laid_out", { errors: 0, failure: `could not lay out the page: ${e}` }),
);
