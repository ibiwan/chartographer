// A space next to words in math, as in 0 & "left", is drawn. Typst puts it at the
// end of the cell before, where it pushes the 0 left, out of line with the rows
// that have no words there. This makes it part of the gap between the columns:
// after &&, in the empty column between; after one &, in every row alike.
#let chartographer-columns(body) = {
  let (sequence, space, point, symbol) = (([a] + [ b]).func(), [ ].func(), $&$.body.func(), $=$.body.func())
  let flat(it) = if it.func() == sequence { it.children.map(flat).flatten() } else { (it,) }
  // What Typst draws spaces around. A number is text too, but not to Typst.
  let words(it) = (
    it.func() in (box, move, rotate, scale)
      or (it.func() == text and it.text.match(regex("^[0-9]*\.?[0-9]*$")) == none)
  )
  // What has its own spacing instead, such as = and +.
  let operator(it) = it.func() == symbol and it.text.match(regex("^[\p{Sm}\p{P}\u{2190}-\u{21FF}--[∞∂∇]]")) != none

  // What is between the &s, with the &s next to each other as one: how many,
  // the number of the first in its row, and whether a space there is drawn.
  let parts = flat(body)
  let made = ()
  let (i, count) = (0, 0)
  while i < parts.len() {
    let (j, points, spaced) = (i, 0, false)
    while j < parts.len() and parts.at(j).func() in (space, point) {
      if parts.at(j).func() == space { spaced = true } else { points += 1 }
      j += 1
    }
    if points > 0 {
      let sides = (made.at(-1, default: none), parts.at(j, default: none))
      let drawn = (
        spaced
          and sides.all(it => type(it) == content and it.func() != linebreak and not operator(it))
          and sides.any(words)
      )
      made.push((points: points, first: count + 1, drawn: drawn, as-is: parts.slice(i, j)))
      count += points
      i = j
    } else {
      if parts.at(i).func() == linebreak { count = 0 }
      made.push(parts.at(i))
      i += 1
    }
  }
  let gaps = made.filter(it => type(it) == dictionary and it.drawn)
  // Before an even one the cell is left-aligned: a space at its end is harmless.
  let shared = gaps.filter(it => it.points == 1 and calc.odd(it.first)).map(it => it.first)
  if gaps.all(it => it.points == 1) and shared.len() == 0 { return body }
  made.map(it => {
    if type(it) != dictionary { return it }
    if it.first in shared or (it.drawn and it.points > 1) {
      return ($&$.body, text(" ")) + ($&$.body,) * (it.points - 1)
    }
    it.as-is
  }).flatten().join()
}
#show math.equation: it => {
  let body = chartographer-columns(it.body)
  if body == it.body { it } else { math.equation(block: it.block, numbering: it.numbering, alt: it.alt, body) }
}
