// Graphs typed as text. A snippet loads these with
//
//   #import "graph.typ": *
//
// and draws with #graph(..), which takes the things to draw, in this file's
// order: areas and boxes go under the axes, straight lines (vline, hline) over
// those, then curves, marks, arrows
// and notes.
//
// A curve is a function: x => x * x, or through((0, 1), (2, 3), ..) for a smooth
// one through some points, or pieces(..) for one made of lines and other parts.
// It may be none where it is undefined; nothing is drawn there.

/// A smooth function through points, given in order of x. It goes on in a
/// straight line past the first and last. Its peaks may be beside the points, and
/// higher: this is a natural cubic spline, which has no sudden changes of bend.
#let through(..points) = {
  let p = points.pos()
  let n = p.len()
  assert(n >= 2, message: "through: needs at least two points")
  for i in range(n - 1) {
    assert(p.at(i).at(0) < p.at(i + 1).at(0), message: "through: points must go from left to right")
  }
  // Of each gap: its width, and the slope straight across it.
  let h = range(n - 1).map(i => p.at(i + 1).at(0) - p.at(i).at(0))
  let across = range(n - 1).map(i => (p.at(i + 1).at(1) - p.at(i).at(1)) / h.at(i))
  // The second derivative at each point, 0 at the ends. That the slopes on both
  // sides of a point agree gives one equation for each point between, with its
  // neighbors' in it: solved from the first to the last, then back.
  let (c, d) = ((0,), (0,))
  for i in range(1, n - 1) {
    let m = 2 * (h.at(i - 1) + h.at(i)) - h.at(i - 1) * c.at(i - 1)
    c.push(h.at(i) / m)
    d.push((6 * (across.at(i) - across.at(i - 1)) - h.at(i - 1) * d.at(i - 1)) / m)
  }
  let bend = (0,) * n
  for i in range(1, n - 1).rev() { bend.at(i) = d.at(i) - c.at(i) * bend.at(i + 1) }
  let first-slope = across.first() - h.first() * bend.at(1) / 6
  let last-slope = across.last() + h.last() * bend.at(n - 2) / 6
  let curve-through-points(x) = {
    if x == "range" { return (p.first().at(0), p.last().at(0)) }
    if x <= p.first().at(0) { return p.first().at(1) + (x - p.first().at(0)) * first-slope }
    if x >= p.last().at(0) { return p.last().at(1) + (x - p.last().at(0)) * last-slope }
    let i = 0
    while x > p.at(i + 1).at(0) { i += 1 }
    let (since, left) = (x - p.at(i).at(0), p.at(i + 1).at(0) - x)
    let part(i, gap, t) = bend.at(i) * t * (t * t / gap - gap) / 6 + p.at(i).at(1) * t / gap
    part(i, h.at(i), left) + part(i + 1, h.at(i), since)
  }
  curve-through-points
}

/// A function in pieces, read from left to right like a pen: points are joined by
/// straight lines, and parabola(..), swing(..) or until(..) go on from where the
/// last piece ended. Two points with one x make a jump; there, f has the first
/// one's height. Undefined outside the pieces.
///
/// The pen may also turn back. Where that gives an x several heights, this is no
/// function: f has the first one that the pen reached, and #graph draws the whole
/// curve, with those parts in red, and a warning.
#let pieces(..items) = {
  let shown(p) = "(" + p.map(v => str(calc.round(v, digits: 4))).join(", ") + ")"
  // Each part goes one way: from x = a to x = b, at the heights f.
  let parts = ()
  let jumped = false // the next part does not touch the last
  let pen = none
  let dots = ()
  let warnings = ()
  for item in items.pos() {
    // A parabola's own left end is like a point before it.
    let steps = if type(item) != array and item.kind == "parabola" and item.left != none { (item.left, item) } else { (item,) }
    for it in steps {
      if pen == none {
        assert(type(it) == array, message: "pieces: starts with a point, or a parabola with both ends")
        pen = it
        continue
      }
      let start = pen
      if type(it) == array {
        pen = it
        if it.at(0) == start.at(0) {
          if it.at(1) != start.at(1) { jumped = true }
          continue
        }
        let slope = (it.at(1) - start.at(1)) / (it.at(0) - start.at(0))
        parts.push((a: start.at(0), b: it.at(0), f: x => start.at(1) + slope * (x - start.at(0)), jumped: jumped))
        jumped = false
        continue
      }
      if it.kind == "swing" {
        let (cx, cy) = it.center
        let (dx, dy) = (start.at(0) - cx, start.at(1) - cy)
        let r = calc.sqrt(dx * dx + dy * dy)
        if r < 1e-9 {
          dots.push(start)
          warnings.push("a swing is centered where it starts, " + shown(start) + ", so it is left out")
          continue
        }
        // In degrees, counterclockwise from the right.
        let from = calc.atan2(dx, dy).deg()
        let to = from - it.degrees
        // Rounded, so that a half circle ends exactly where it should.
        let x-at(angle) = calc.round(cx + r * calc.cos(angle * 1deg), digits: 12)
        // It turns back at its left and right edges.
        let (low, high) = (calc.min(from, to), calc.max(from, to))
        let turns = range(calc.ceil((low + 1e-7) / 180), calc.floor((high - 1e-7) / 180) + 1).map(i => i * 180)
        if to < from { turns = turns.rev() }
        for (u, v) in (from, ..turns, to).windows(2) {
          let up = if calc.sin((u + v) / 2 * 1deg) > 0 { 1 } else { -1 }
          let f = x => cy + up * calc.sqrt(calc.max(0, r * r - calc.pow(x - cx, 2)))
          let (a, b) = (if u == from { start.at(0) } else { x-at(u) }, x-at(v))
          if a == b { continue }
          parts.push((a: a, b: b, f: f, jumped: jumped))
          jumped = false
        }
        pen = (x-at(to), calc.round(cy + r * calc.sin(to * 1deg), digits: 12))
        continue
      }
      let end = if it.kind == "parabola" { it.right } else { (it.x, none) }
      assert(end.at(0) != start.at(0), message: "pieces: a curve must end to the left or right of " + shown(start))
      if it.kind == "until" {
        parts.push((a: start.at(0), b: it.x, f: it.f, jumped: jumped))
        jumped = false
        pen = (it.x, (it.f)(it.x))
        continue
      }
      // The vertex and the end farther from it give the parabola; the other end
      // must be on it.
      let (h, k) = it.vertex
      let (far, near) = if calc.abs(end.at(0) - h) >= calc.abs(start.at(0) - h) { (end, start) } else { (start, end) }
      let a = (far.at(1) - k) / calc.pow(far.at(0) - h, 2)
      let f = x => a * calc.pow(x - h, 2) + k
      assert(a != 0, message: "parabola: " + shown(far) + " is level with the vertex " + shown(it.vertex))
      let meets = f(near.at(0))
      assert(
        calc.abs(meets - near.at(1)) <= 1e-6 * (1 + calc.abs(far.at(1) - k)),
        message: "parabola: none fits. With vertex " + shown(it.vertex) + " and through " + shown(far) + ", it passes " + shown((near.at(0), meets)) + ", not " + shown(near),
      )
      parts.push((a: start.at(0), b: end.at(0), f: f, jumped: jumped))
      jumped = false
      pen = end
    }
  }
  assert(parts.len() > 0, message: "pieces: needs at least two points")
  let parts = parts.map(p => p + (low: calc.min(p.a, p.b), high: calc.max(p.a, p.b)))
  let (low, high) = (calc.min(..parts.map(p => p.low)), calc.max(..parts.map(p => p.high)))
  let slack = (high - low) * 1e-6
  let curve-in-pieces(x) = {
    if x == "range" { return (low, high) }
    if x < low - slack or x > high + slack { return none }
    let x = calc.clamp(x, low, high)
    (parts.find(p => p.low <= x and x <= p.high).f)(x)
  }

  // The vertical-line test: where parts are above each other.
  let overlaps = ()
  for (i, p) in parts.enumerate() {
    for q in parts.slice(i + 1) {
      let (from, to) = (calc.max(p.low, q.low), calc.min(p.high, q.high))
      if to - from > slack { overlaps.push((from, to)) }
    }
  }
  let doubled = ()
  for (from, to) in overlaps.sorted() {
    if doubled.len() > 0 and from <= doubled.last().at(1) + slack {
      doubled.last().at(1) = calc.max(doubled.last().at(1), to)
    } else { doubled.push((from, to)) }
  }
  if doubled.len() > 0 {
    let number(v) = {
      let v = calc.round(v, digits: 4)
      str(if v == int(v) { int(v) } else { v })
    }
    warnings.push("not a function for " + doubled.map(((from, to)) => number(from) + " < x < " + number(to)).join(" or "))
  }
  if warnings.len() == 0 { return curve-in-pieces }

  // The curve in the pen's order, as runs of points of one color.
  let runs = ()
  for p in parts {
    let cuts = doubled.flatten().filter(x => p.low + slack < x and x < p.high - slack).dedup().sorted()
    if p.b < p.a { cuts = cuts.rev() }
    for (i, (a, b)) in (p.a, ..cuts, p.b).windows(2).enumerate() {
      let red = doubled.any(((from, to)) => from < (a + b) / 2 and (a + b) / 2 < to)
      // Closer together at the ends, where a circle is steep.
      let points = range(61).map(n => {
        let x = a + (b - a) * (1 - calc.cos(n * 3deg)) / 2
        (x, (p.f)(x))
      }).filter(p => p.at(1) != none)
      if runs.len() > 0 and runs.last().red == red and not (i == 0 and p.jumped) {
        runs.last().points += points
      } else { runs.push((red: red, points: points)) }
    }
  }
  let path = (runs: runs, dots: dots, warnings: warnings)
  let not-a-function(x) = if x == "path" { path } else { curve-in-pieces(x) }
  not-a-function
}
/// Where a curve made here begins and ends, or none for any other function. The
/// curves made here are known by their names, and answer to "range" and "path".
#let range-of(f) = if type(f) == function and repr(f) in ("curve-through-points", "curve-in-pieces", "not-a-function") { f("range") }
/// What #graph draws for a curve that pieces found is not a function, or none.
#let path-of(f) = if type(f) == function and repr(f) == "not-a-function" { f("path") }
/// For pieces: a parabola by its vertex, wherever that is, and its left and right
/// ends. With one end, the right, it starts where the last piece ended.
#let parabola(vertex, ..ends) = {
  let ends = ends.pos()
  assert(ends.len() in (1, 2), message: "parabola: needs its vertex, then its left and right ends (or just the right)")
  (kind: "parabola", vertex: vertex, left: if ends.len() == 2 { ends.first() }, right: ends.last())
}
/// For pieces: part of a circle around `center`, from where the last piece ended,
/// clockwise through that many degrees, or counterclockwise if negative.
#let swing(center, degrees) = {
  (kind: "swing", center: center, degrees: if type(degrees) == angle { degrees.deg() } else { degrees })
}
/// For pieces: any function, from where the last piece ended to x.
#let until(x, f) = (kind: "until", x: x, f: f)

/// The curve of f. The label goes beside it at x = at, on the side given.
/// arrows: "start", "end" or "both" for arrowheads that end where it does.
#let plot(f, label: none, at: auto, side: top, arrows: none, color: auto) = {
  assert(arrows in (none, "start", "end", "both"), message: "plot: arrows is \"start\", \"end\" or \"both\"")
  (kind: "plot", f: f, label: label, at: at, side: side, arrows: arrows, color: color)
}
/// The area between f and the x axis (or the curve `to`), from a to b. The first
/// under a curve has its color, and others under it have the next ones not in use.
#let area(f, a, b, to: none, color: auto) = (kind: "area", f: f, a: a, b: b, to: to, color: color)
/// n rectangles from a to b, as high as f at their "left", "right" or "middle".
/// They are outlines, shaded if given a color.
#let boxes(f, a, b, n, from: "left", color: none) = {
  assert(from in ("left", "right", "middle"), message: "boxes: from is \"left\", \"right\" or \"middle\"")
  (kind: "boxes", f: f, a: a, b: b, n: n, from: from, color: color)
}
/// n trapezoids from a to b, with their corners on f.
#let traps(f, a, b, n, color: none) = (kind: "boxes", f: f, a: a, b: b, n: n, from: "both", color: color)
/// A dot at (x, y); an empty one if open.
#let mark(x, y, label: none, side: top, open: false) = (
  kind: "mark", x: x, y: y, label: label, side: side, open: open,
)
/// A vertical line at x, all the way up the graph; or between two ends, each a
/// height or a curve. With only `to`, it starts at the x axis. Its label goes above it, or below with side: bottom.
#let vline(x, from: auto, to: auto, label: none, side: top, dashed: false, color: auto) = {
  assert(side in (top, bottom), message: "vline: side is top or bottom")
  (kind: "vline", x: x, from: from, to: to, label: label, side: side, dashed: dashed, color: color)
}
/// A horizontal line at height y, all the way across the graph; or between two xs.
/// With only `to`, it starts at the y axis. Its label goes at its right end.
#let hline(y, from: auto, to: auto, label: none, dashed: false, color: auto) = {
  (kind: "hline", y: y, from: from, to: to, label: label, dashed: dashed, color: color)
}
/// An arrow from one point to another, each (x, y), in any direction. The label goes
/// beside its middle: above it, or to the right of an upright one, unless given a
/// side. arrows: "start" or "both" for heads elsewhere.
#let arrowline(from, to, label: none, side: auto, arrows: "end", dashed: false, color: auto) = {
  assert(arrows in ("start", "end", "both"), message: "arrowline: arrows is \"start\", \"end\" or \"both\"")
  assert(from != to, message: "arrowline: starts and ends at the same point")
  (kind: "arrowline", from: from, to: to, label: label, side: side, arrows: arrows, dashed: dashed, color: color)
}
/// Text, or anything else, centered at (x, y).
#let note(x, y, body, color: auto) = (kind: "note", x: x, y: y, label: body, color: color)
/// A tick on the x axis, labeled with its number unless told otherwise.
#let tick(x, label: auto) = (kind: "tick", axis: "x", at: x, label: label)
/// A tick on the y axis.
#let ytick(y, label: auto) = (kind: "tick", axis: "y", at: y, label: label)

/// Draw a graph. x and y are the ranges shown; they fit the
/// curves if not given, with 0 always in them. A curve that is just a function, such
/// as x => x * x, has no ends to fit: x is then (0, 4).
/// numbers: 1 puts a number at every 1 along both axes, and so on, but not at the
/// ends of the ranges (tick and ytick can add those).
/// grid: 1 draws faint lines at every 1, and makes the graph's units square
/// unless it is given a size. names: ($x$, $y$) labels the ends of the axes.
/// axes: "x" or "y" draws only that one, and none neither. Ticks on one that is not
/// drawn are only their labels.
#let graph(x: auto, y: auto, size: auto, grid: none, numbers: none, names: none, axes: "both", ..items) = context {
  assert(axes in ("both", "x", "y", none), message: "graph: axes is \"both\", \"x\", \"y\" or none")
  let (has-x, has-y) = (axes in ("both", "x"), axes in ("both", "y"))
  let items = items.pos()
  let ink = text.fill
  let red = rgb("#e5142b") // for what is wrong
  let colors = (rgb("#3a9a2a"), rgb("#4a86e0"), rgb("#d9622b"), rgb("#a855c7"))
  let (x0, x1) = if x != auto { x } else {
    let plots = items.filter(it => it.kind == "plot").map(it => it.f)
    let ranges = plots.map(range-of).filter(r => r != none)
    if ranges.len() == 0 { ranges = ((0, 4),) }
    let (low, high) = (calc.min(0, ..ranges.map(r => r.first())), calc.max(0, ..ranges.map(r => r.last())))
    // Room past the ends of pieces, where the curve stops; others go on.
    let stops = plots.filter(f => repr(f) in ("curve-in-pieces", "not-a-function")).map(range-of)
    let room = (high - low) * 0.08
    if low < 0 and stops.any(r => r.first() == low) { low -= room }
    if high > 0 and stops.any(r => r.last() == high) { high += room }
    // And whatever else is drawn.
    for it in items {
      let at = if it.kind in ("mark", "note", "vline") { (it.x,) } else if it.kind in ("area", "boxes") { (it.a, it.b) }
        else if it.kind == "hline" { (it.from, it.to).filter(v => v != auto) }
        else if it.kind == "arrowline" { (it.from.at(0), it.to.at(0)) } else { () }
      (low, high) = (calc.min(low, ..at), calc.max(high, ..at))
    }
    (low, high)
  }
  assert(x0 < x1, message: "graph: x must go from low to high")

  // A little off 0, where functions such as 1/x have no value.
  let value(f, v) = f(if v == 0 { (x1 - x0) * 1e-9 } else { v })
  let samples(f, a, b, n: 160) = range(n + 1).map(i => {
    let v = a + (b - a) * i / n
    (v, value(f, v))
  })
  // Points along a curve.
  let shape(f) = {
    let path = path-of(f)
    if path == none { samples(f, x0, x1) } else {
      path.runs.map(run => run.points).join().filter(p => x0 <= p.at(0) and p.at(0) <= x1)
    }
  }
  let defined(points) = points.filter(p => p.at(1) != none)
  // For what cannot be drawn with a part of f missing.
  let whole(what, points) = {
    let hole = points.find(p => p.at(1) == none)
    assert(hole == none, message: what + ": the function is undefined at x = " + if hole != none { str(calc.round(hole.at(0), digits: 4)) })
    points
  }

  let (y0, y1) = if y != auto { y } else {
    let ys = (0,)
    for it in items {
      if it.kind == "plot" { ys += defined(shape(it.f)).map(p => p.at(1)) }
      if it.kind in ("mark", "note", "hline") { ys.push(it.y) }
      if it.kind == "arrowline" { ys += (it.from.at(1), it.to.at(1)) }
      if it.kind == "vline" {
        for end in (it.from, it.to) {
          if type(end) == function { ys += defined(((it.x, value(end, it.x)),)).map(p => p.at(1)) }
          else if end != auto { ys.push(end) }
        }
      }
    }
    let (low, high) = (calc.min(..ys), calc.max(..ys))
    if low == high { high = low + 1 }
    let room = (high - low) * 0.08
    (if low < 0 { low - room } else { low }, if high > 0 { high + room } else { high })
  }
  assert(y0 < y1, message: "graph: y must go from low to high")

  // Where f jumps between two nearby points of it: the points just before and
  // after, or none. Closing in on a jump leaves it as high as it was.
  let jump(f, a, b) = {
    if a.at(1) == none or b.at(1) == none { return none }
    let high = calc.abs(b.at(1) - a.at(1))
    if high < (y1 - y0) / 20 { return none }
    for _ in range(24) {
      let v = (a.at(0) + b.at(0)) / 2
      let middle = (v, value(f, v))
      if middle.at(1) == none { return none }
      if calc.abs(middle.at(1) - a.at(1)) > calc.abs(b.at(1) - middle.at(1)) { b = middle } else { a = middle }
    }
    if calc.abs(b.at(1) - a.at(1)) > high / 2 { (a, b) }
  }

  let size = if size != auto { size } else if grid == none { (16em, 10em) } else {
    let unit = calc.min(18 / (x1 - x0), 14 / (y1 - y0)) * 1em
    (unit * (x1 - x0), unit * (y1 - y0))
  }
  // The last point of f before it stops being defined, going from a toward b.
  let edge(f, a, b) = {
    for _ in range(24) {
      let v = (a.at(0) + b.at(0)) / 2
      let middle = (v, value(f, v))
      if middle.at(1) == none { b = middle } else { a = middle }
    }
    a
  }

  let (w, h) = size.map(s => s.to-absolute())
  // Far outside is as good as infinitely far, and Typst can draw it.
  let far(v) = calc.clamp(v, y0 - (y1 - y0), y1 + (y1 - y0))
  let X(v) = w * ((v - x0) / (x1 - x0))
  let Y(v) = h * (1 - (far(v) - y0) / (y1 - y0))
  let P(p) = (X(p.at(0)), Y(p.at(1)))
  let line-through(points, ..style) = place(top + left, curve(
    ..style, curve.move(P(points.first())), ..points.slice(1).map(p => curve.line(P(p))),
  ))
  // Where the axes are: at 0, or the nearest edge.
  let (ax, ay) = (calc.clamp(0, x0, x1), calc.clamp(0, y0, y1))
  let put(px, py, body) = {
    let m = measure(body)
    place(top + left, dx: px - m.width / 2, dy: py - m.height / 2, box(width: m.width, height: m.height, body))
  }
  // A label just clear of the point (px, py), in the direction (dx, dy).
  let beside(px, py, dx, dy, gap, body) = {
    let m = measure(body)
    let away = calc.abs(dx) * m.width / 2 + calc.abs(dy) * m.height / 2 + gap
    put(px + dx * away, py + dy * away, body)
  }
  let toward(side) = if side == left { (-1, 0) } else if side == right { (1, 0) } else if side == bottom { (0, 1) } else { (0, -1) }

  // Curves without a color take the next one.
  let next = 0
  let all = ()
  for it in items {
    if it.kind == "plot" {
      if it.color == auto { it.color = colors.at(calc.rem(next, colors.len())) }
      next += 1
    }
    all.push(it)
  }
  // An area takes the color of its curve (the first color, if that is not drawn),
  // unless another under the same curve has it: then the next that nothing has.
  let drawn = all.filter(it => it.kind == "plot")
  let curve-of(it) = drawn.position(plot => plot.f == it.f)
  let used = all.filter(it => it.kind in ("plot", "area") and it.color != auto).map(it => it.color)
  let shaded = all.filter(it => it.kind == "area" and it.color != auto).map(it => (curve-of(it), it.color))
  let extra = 0
  for (i, it) in all.enumerate() {
    if it.kind != "area" or it.color != auto { continue }
    let curve = curve-of(it)
    let color = if curve == none { colors.first() } else { drawn.at(curve).color }
    if (curve, color) in shaded {
      color = colors.find(c => c not in used)
      if color == none {
        color = colors.at(calc.rem(extra, colors.len()))
        extra += 1
      }
    }
    all.at(i).color = color
    used.push(color)
    shaded.push((curve, color))
  }
  let items = all
  if numbers != none {
    for (axis, low, high) in (("x", x0, x1), ("y", y0, y1)) {
      for i in range(calc.ceil(low / numbers), calc.floor(high / numbers) + 1) {
        let edge = calc.abs(i * numbers - low) < 1e-9 or calc.abs(i * numbers - high) < 1e-9
        if i != 0 and not edge { items.push((kind: "tick", axis: axis, at: i * numbers, label: auto)) }
      }
    }
  }

  let warnings = items.map(it => (it.at("f", default: none), it.at("to", default: none))).flatten()
    .map(path-of).filter(path => path != none).map(path => path.warnings).flatten().dedup()

  let drawing = box(width: w, height: h, {
    // For the app to find (see lib.rs) and show outside the picture.
    for warning in warnings { place(top + left, metadata("chartographer-warning: graph: " + warning)) }
    if grid != none {
      let faint = 0.5pt + ink.transparentize(75%)
      for i in range(calc.ceil(x0 / grid), calc.floor(x1 / grid) + 1) { line-through(((i * grid, y0), (i * grid, y1)), stroke: faint) }
      for i in range(calc.ceil(y0 / grid), calc.floor(y1 / grid) + 1) { line-through(((x0, i * grid), (x1, i * grid)), stroke: faint) }
    }
    place(top + left, box(width: w, height: h, clip: true, {
      for it in items {
        if it.kind == "area" {
          let under = if it.to == none { ((it.b, ay), (it.a, ay)) } else { whole("area", samples(it.to, it.a, it.b)).rev() }
          line-through(whole("area", samples(it.f, it.a, it.b)) + under, fill: it.color.transparentize(70%))
        } else if it.kind == "boxes" {
          let d = (it.b - it.a) / it.n
          for i in range(it.n) {
            let (l, r) = (it.a + i * d, it.a + (i + 1) * d)
            let (hl, hr) = if it.from == "both" { (value(it.f, l), value(it.f, r)) } else {
              let v = value(it.f, if it.from == "left" { l } else if it.from == "right" { r } else { (l + r) / 2 })
              (v, v)
            }
            let _ = whole("boxes", ((l, hl), (r, hr)))
            line-through(((l, ay), (l, hl), (r, hr), (r, ay), (l, ay)), stroke: 0.7pt + ink, fill: if it.color != none { it.color.transparentize(70%) })
          }
        }
      }
    }))

    // Axes, a little longer than the ranges, with arrows.
    let axis = 0.8pt + ink
    let (over, head) = (0.6em.to-absolute(), 0.35em.to-absolute())
    let (ox, oy) = (X(ax), Y(ay))
    if has-x { place(top + left, line(start: (0pt, oy), end: (w + over, oy), stroke: axis)) }
    if has-y { place(top + left, line(start: (ox, h), end: (ox, -over), stroke: axis)) }
    let arrow(..points) = place(top + left, curve(fill: ink, curve.move(points.pos().first()), ..points.pos().slice(1).map(p => curve.line(p)), curve.close()))
    if has-x { arrow((w + over + head, oy), (w + over - head, oy - 0.6 * head), (w + over - head, oy + 0.6 * head)) }
    if has-y { arrow((ox, -over - head), (ox - 0.6 * head, head - over), (ox + 0.6 * head, head - over)) }

    // Level or upright, and cut to the graph here: a clip would halve one on its edge.
    let straight(it, from, to) = {
      let inside(v, low, high) = low <= v and v <= high
      let cut(p) = (calc.clamp(p.at(0), x0, x1), calc.clamp(p.at(1), y0, y1))
      if it.kind == "hline" and not inside(it.y, y0, y1) or it.kind == "vline" and not inside(it.x, x0, x1) { return }
      let stroke = (paint: if it.color == auto { ink } else { it.color }, thickness: 0.8pt, dash: if it.dashed { "dashed" })
      line-through((cut(from), cut(to)), stroke: stroke)
    }
    let colored(it) = if it.color == auto { it.label } else { text(fill: it.color, it.label) }
    for it in items {
      if it.kind == "hline" {
        let from = if it.from != auto { it.from } else if it.to != auto { ax } else { x0 }
        let to = if it.to != auto { it.to } else { x1 }
        straight(it, (from, it.y), (to, it.y))
        if it.label != none {
          beside(X(calc.clamp(calc.max(from, to), x0, x1)), Y(it.y), 1, 0, 0.3em.to-absolute(), colored(it))
        }
      }
      if it.kind != "vline" { continue }
      let (from, to) = (it.from, it.to).map(end => if type(end) == function { value(end, it.x) } else { end })
      assert(none not in (from, to), message: "vline: the function is undefined at x = " + str(it.x))
      if from == auto { from = if to == auto { y0 } else { ay } }
      if to == auto { to = y1 }
      let (low, high) = (calc.min(from, to), calc.max(from, to))
      straight(it, (it.x, low), (it.x, high))
      if it.label != none {
        let (y, down) = if it.side == top { (high, -1) } else { (low, 1) }
        beside(X(it.x), Y(calc.clamp(y, y0, y1)), 0, down, 0.3em.to-absolute(), colored(it))
      }
    }

    for it in items {
      if it.kind != "plot" { continue }
      // In strokes, leaving out what is undefined or off the graph, with a gap at
      // each jump.
      let strokes = ()
      let stroke = ()
      let path = path-of(it.f)
      if path != none { strokes = path.runs.map(run => run.points) }
      for (a, b) in if path == none { samples(it.f, x0, x1, n: 400).windows(2) } else { () } {
        if a.at(1) == none and b.at(1) == none { continue }
        if a.at(1) == none { a = edge(it.f, b, a) }
        let ends = b.at(1) == none
        if ends { b = edge(it.f, a, b) }
        let off = (a.at(1) > y1 and b.at(1) > y1) or (a.at(1) < y0 and b.at(1) < y0)
        let gap = if not off { jump(it.f, a, b) }
        if not off {
          if stroke.len() == 0 { stroke.push(a) }
          stroke.push(if gap != none { gap.first() } else { b })
        }
        if off or ends or gap != none {
          if stroke.len() > 1 { strokes.push(stroke) }
          stroke = if gap != none { (gap.last(), b) } else { () }
        }
      }
      if stroke.len() > 1 { strokes.push(stroke) }
      let paints = if path == none { strokes.map(_ => it.color) } else {
        path.runs.map(run => if run.red { red } else { it.color })
      }
      let style = (thickness: 1.6pt, cap: "round", join: "round")
      // An arrowhead with its tip on the first of these points, facing away from
      // the others: the curve that is left, from inside the head on, and the head.
      let headed(points, paint) = {
        let (tx, ty) = P(points.first())
        let apart(p) = calc.sqrt(calc.pow((P(p).at(0) - tx).pt(), 2) + calc.pow((P(p).at(1) - ty).pt(), 2))
        let long = 2.1 * head.pt()
        let back = points.find(p => apart(p) >= long)
        if back == none { back = points.last() }
        let (bx, by) = P(back)
        let (ux, uy) = ((bx - tx).pt() / apart(back), (by - ty).pt() / apart(back))
        let at(along, across) = (tx + (ux * along - uy * across) * head, ty + (uy * along + ux * across) * head)
        (
          points.filter(p => apart(p) >= 0.8 * long),
          place(top + left, curve(fill: paint, curve.move(at(0, 0)), curve.line(at(2.1, 0.8)), curve.line(at(2.1, -0.8)), curve.close())),
        )
      }
      let heads = ()
      if strokes.len() > 0 {
        // Both from the whole curve, before either end is cut short.
        let (first, last) = (strokes.first(), strokes.last().rev())
        if it.arrows in ("start", "both") {
          let (rest, drawn) = headed(first, paints.first())
          strokes.first() = strokes.first().filter(p => p in rest)
          heads.push(drawn)
        }
        if it.arrows in ("end", "both") {
          let (rest, drawn) = headed(last, paints.last())
          strokes.last() = strokes.last().filter(p => p in rest)
          heads.push(drawn)
        }
      }
      place(top + left, box(width: w, height: h, clip: true, {
        for (points, paint) in strokes.zip(paints) {
          if points.len() > 1 { line-through(points, stroke: (paint: paint, ..style)) }
        }
        if path != none {
          for p in path.dots { put(..P(p), circle(radius: 2.6pt, fill: red)) }
        }
      }))
      heads.join()
    }

    if names != none {
      let reach = over + head
      if has-x { beside(w + reach, oy, 1, 0, 0.25em.to-absolute(), names.at(0)) }
      if has-y { beside(ox, -reach, 0, -1, 0.25em.to-absolute(), names.at(1)) }
    }

    let small(body) = text(size: 0.85em, body)
    for it in items {
      if it.kind == "tick" {
        let label = if it.label == auto { small[$#it.at$] } else { it.label }
        let t = 0.2em.to-absolute()
        if it.axis == "x" {
          if has-x { place(top + left, line(start: (X(it.at), oy - t), end: (X(it.at), oy + t), stroke: axis)) }
          beside(X(it.at), oy, 0, 1, 0.4em.to-absolute(), label)
        } else {
          if has-y { place(top + left, line(start: (ox - t, Y(it.at)), end: (ox + t, Y(it.at)), stroke: axis)) }
          beside(ox, Y(it.at), -1, 0, 0.4em.to-absolute(), label)
        }
      } else if it.kind == "plot" and it.label != none {
        // Straight out from the curve, so it clears a steep one too.
        let at = if it.at == auto { x0 + (x1 - x0) * 0.8 } else { it.at }
        assert(value(it.f, at) != none, message: "plot: the function is undefined at its label, x = " + str(at))
        let d = (x1 - x0) / 200
        // Not past the end of the curve.
        let (before, after) = (at - d, at + d).map(v => if value(it.f, v) == none { at } else { v })
        let run = X(after) - X(before)
        let rise = Y(value(it.f, after)) - Y(value(it.f, before))
        let long = calc.sqrt(calc.pow(run.pt(), 2) + calc.pow(rise.pt(), 2))
        let (dx, dy) = (rise.pt() / long, -run.pt() / long)
        if it.side == bottom { (dx, dy) = (-dx, -dy) }
        let label = text(fill: it.color, it.label)
        // Then further, until none of the curve runs through it.
        let m = measure(label)
        let near = defined(shape(it.f)).map(P)
        let away = calc.abs(dx) * m.width / 2 + calc.abs(dy) * m.height / 2 + 0.3em.to-absolute()
        let (px, py) = P((at, value(it.f, at)))
        for _ in range(24) {
          let (cx, cy) = (px + dx * away, py + dy * away)
          let hit((a, b)) = calc.abs(a - cx) < m.width / 2 + 2pt and calc.abs(b - cy) < m.height / 2 + 2pt
          if not near.any(hit) { break }
          away += 2pt
        }
        put(px + dx * away, py + dy * away, label)
      } else if it.kind == "arrowline" {
        let paint = if it.color == auto { ink } else { it.color }
        let ((ax, ay), (bx, by)) = (P(it.from), P(it.to))
        let long = calc.sqrt(calc.pow((bx - ax).pt(), 2) + calc.pow((by - ay).pt(), 2)) * 1pt
        let (ux, uy) = ((bx - ax) / long, (by - ay) / long)
        // Smaller on an arrow too short for them.
        let head = calc.min(1.7 * head, long / if it.arrows == "both" { 2 } else { 1 })
        let at(along, across) = (ax + ux * along - uy * across, ay + uy * along + ux * across)
        let tip(end, back) = place(top + left, curve(fill: paint, curve.move(at(end, 0pt)), curve.line(at(back, 0.4 * head)), curve.line(at(back, -0.4 * head)), curve.close()))
        // The line stops inside the heads, or it would blunt them.
        let (start, stop) = (0pt, long)
        if it.arrows != "end" { start = 0.8 * head; tip(0pt, head) }
        if it.arrows != "start" { stop = long - 0.8 * head; tip(long, long - head) }
        let stroke = (paint: paint, thickness: 1.1pt, dash: if it.dashed { "dashed" })
        if stop > start { place(top + left, curve(stroke: stroke, curve.move(at(start, 0pt)), curve.line(at(stop, 0pt)))) }
        if it.label != none {
          let (dx, dy) = if it.side != auto { toward(it.side) } else if calc.abs(ux) < 1e-6 { (1, 0) } else if ux > 0 { (uy, -ux) } else { (-uy, ux) }
          beside(..at(long / 2, 0pt), dx, dy, 0.3em.to-absolute(), colored(it))
        }
      } else if it.kind == "note" {
        put(X(it.x), Y(it.y), colored(it))
      } else if it.kind == "mark" {
        let r = 2.6pt
        put(X(it.x), Y(it.y), circle(radius: r, stroke: 1pt + ink, fill: if it.open { none } else { ink }))
        if it.label != none { beside(X(it.x), Y(it.y), ..toward(it.side), 0.4em.to-absolute(), it.label) }
      }
    }
  })
  // Room for what is outside the ranges: arrows, and labels on the axes.
  let extra = if names == none { (0pt, 0pt) } else { (measure(names.at(0)).width, measure(names.at(1)).height) }
  pad(left: 1.4em, right: 1.2em + extra.at(0), top: 1.2em + extra.at(1), bottom: 1.4em, drawing)
}
