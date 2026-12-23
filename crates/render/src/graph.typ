// Graphs typed as text. A snippet loads these with
//
//   #import "graph.typ": *
//
// and draws with #graph(..), which takes the things to draw, in this file's
// order: areas and boxes go under the axes, curves and marks over them.
//
// A curve is a function: x => x * x, or through((0, 1), (2, 3), ..) for a smooth
// one through some points, or pieces(..) for one made of lines and other parts.
// It may be none where it is undefined; nothing is drawn there.

/// A smooth function through points, given in order of x. It goes on in a
/// straight line past the first and last.
#let through(..points) = {
  let p = points.pos()
  let n = p.len()
  assert(n >= 2, message: "through: needs at least two points")
  for i in range(n - 1) {
    assert(p.at(i).at(0) < p.at(i + 1).at(0), message: "through: points must go from left to right")
  }
  let slopes = range(n).map(i => {
    let (a, b) = (p.at(calc.max(i - 1, 0)), p.at(calc.min(i + 1, n - 1)))
    (b.at(1) - a.at(1)) / (b.at(0) - a.at(0))
  })
  x => {
    if x <= p.first().at(0) { return p.first().at(1) + (x - p.first().at(0)) * slopes.first() }
    if x >= p.last().at(0) { return p.last().at(1) + (x - p.last().at(0)) * slopes.last() }
    let i = 0
    while x > p.at(i + 1).at(0) { i += 1 }
    let ((x0, y0), (x1, y1)) = (p.at(i), p.at(i + 1))
    let h = x1 - x0
    let t = (x - x0) / h
    let (t2, t3) = (t * t, t * t * t)
    (2 * t3 - 3 * t2 + 1) * y0 + (3 * t2 - 2 * t3) * y1 + h * ((t3 - 2 * t2 + t) * slopes.at(i) + (t3 - t2) * slopes.at(i + 1))
  }
}

/// A function in pieces, read from left to right like a pen: points are joined by
/// straight lines, and parabola(..) or until(..) go on from where the last piece
/// ended. Two points with one x make a jump; there, f has the first one's height.
/// Undefined before the first piece and after the last.
#let pieces(..items) = {
  let shown(p) = "(" + p.map(v => str(calc.round(v, digits: 4))).join(", ") + ")"
  let parts = ()
  let pen = none
  for item in items.pos() {
    // A parabola's own left end is like a point before it.
    let steps = if type(item) != array and item.kind == "parabola" and item.left != none { (item.left, item) } else { (item,) }
    for it in steps {
      let end = if type(it) == array { it } else if it.kind == "parabola" { it.right } else { (it.x, none) }
      if pen == none {
        assert(type(it) == array, message: "pieces: starts with a point, or a parabola with both ends")
        pen = it
        continue
      }
      assert(end.at(0) >= pen.at(0), message: "pieces: must go from left to right, but " + shown(pen) + " is followed by x = " + str(end.at(0)))
      let start = pen
      if type(it) == array {
        pen = it
        if it.at(0) == start.at(0) { continue }
        let slope = (it.at(1) - start.at(1)) / (it.at(0) - start.at(0))
        parts.push((start.at(0), it.at(0), x => start.at(1) + slope * (x - start.at(0))))
        continue
      }
      assert(end.at(0) > start.at(0), message: "pieces: a curve must end to the right of " + shown(start))
      if it.kind == "until" {
        parts.push((start.at(0), it.x, it.f))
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
      parts.push((start.at(0), end.at(0), f))
      pen = end
    }
  }
  assert(parts.len() > 0, message: "pieces: needs at least two points")
  let (low, high) = (parts.first().at(0), parts.last().at(1))
  let slack = (high - low) * 1e-6
  x => {
    if x < low - slack or x > high + slack { return none }
    let part = parts.find(p => x <= p.at(1))
    if part == none { part = parts.last() }
    (part.at(2))(calc.clamp(x, low, high))
  }
}
/// For pieces: a parabola by its vertex, wherever that is, and its left and right
/// ends. With one end, the right, it starts where the last piece ended.
#let parabola(vertex, ..ends) = {
  let ends = ends.pos()
  assert(ends.len() in (1, 2), message: "parabola: needs its vertex, then its left and right ends (or just the right)")
  (kind: "parabola", vertex: vertex, left: if ends.len() == 2 { ends.first() }, right: ends.last())
}
/// For pieces: any function, from where the last piece ended to x.
#let until(x, f) = (kind: "until", x: x, f: f)

/// The curve of f. The label goes beside it at x = at, on the side given.
/// arrows: "start", "end" or "both" for arrowheads that end where it does.
#let plot(f, label: none, at: auto, side: top, arrows: none, color: auto) = {
  assert(arrows in (none, "start", "end", "both"), message: "plot: arrows is \"start\", \"end\" or \"both\"")
  (kind: "plot", f: f, label: label, at: at, side: side, arrows: arrows, color: color)
}
/// The area between f and the x axis (or the curve `to`), from a to b.
#let area(f, a, b, to: none, color: auto) = (kind: "area", f: f, a: a, b: b, to: to, color: color)
/// n rectangles from a to b, as high as f at their "left", "right" or "middle".
#let boxes(f, a, b, n, from: "left") = {
  assert(from in ("left", "right", "middle"), message: "boxes: from is \"left\", \"right\" or \"middle\"")
  (kind: "boxes", f: f, a: a, b: b, n: n, from: from)
}
/// n trapezoids from a to b, with their corners on f.
#let traps(f, a, b, n) = (kind: "boxes", f: f, a: a, b: b, n: n, from: "both")
/// A dot at (x, y); an empty one if open.
#let mark(x, y, label: none, side: top, open: false) = (
  kind: "mark", x: x, y: y, label: label, side: side, open: open,
)
/// A tick on the x axis, labeled with its number unless told otherwise.
#let tick(x, label: auto) = (kind: "tick", axis: "x", at: x, label: label)
/// A tick on the y axis.
#let ytick(y, label: auto) = (kind: "tick", axis: "y", at: y, label: label)

/// Draw a graph. x and y are the ranges shown; y fits the curves if not given.
/// numbers: 1 puts a number at every 1 along both axes, and so on, but not at the
/// ends of the ranges (tick and ytick can add those).
/// grid: 1 draws faint lines at every 1, and makes the graph's units square
/// unless it is given a size. names: ($x$, $y$) labels the ends of the axes.
#let graph(x: (0, 4), y: auto, size: auto, grid: none, numbers: none, names: none, ..items) = context {
  let items = items.pos()
  let ink = text.fill
  let colors = (rgb("#3a9a2a"), rgb("#4a86e0"), rgb("#d9622b"), rgb("#a855c7"))
  let (x0, x1) = x
  assert(x0 < x1, message: "graph: x must go from low to high")

  // A little off 0, where functions such as 1/x have no value.
  let value(f, v) = f(if v == 0 { (x1 - x0) * 1e-9 } else { v })
  let samples(f, a, b, n: 160) = range(n + 1).map(i => {
    let v = a + (b - a) * i / n
    (v, value(f, v))
  })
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
      if it.kind == "plot" { ys += defined(samples(it.f, x0, x1)).map(p => p.at(1)) }
      if it.kind == "mark" { ys.push(it.y) }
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

  // Curves without a color take the next one; areas, that of the first curve.
  let next = 0
  let all = ()
  for it in items {
    if it.kind == "plot" {
      if it.color == auto { it.color = colors.at(calc.rem(next, colors.len())) }
      next += 1
    } else if it.kind == "area" and it.color == auto { it.color = colors.first() }
    all.push(it)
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

  let drawing = box(width: w, height: h, {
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
            line-through(((l, ay), (l, hl), (r, hr), (r, ay), (l, ay)), stroke: 0.7pt + ink, fill: ink.transparentize(90%))
          }
        }
      }
    }))

    // Axes, a little longer than the ranges, with arrows.
    let axis = 0.8pt + ink
    let (over, head) = (0.6em.to-absolute(), 0.35em.to-absolute())
    let (ox, oy) = (X(ax), Y(ay))
    place(top + left, line(start: (0pt, oy), end: (w + over, oy), stroke: axis))
    place(top + left, line(start: (ox, h), end: (ox, -over), stroke: axis))
    let arrow(..points) = place(top + left, curve(fill: ink, curve.move(points.pos().first()), ..points.pos().slice(1).map(p => curve.line(p)), curve.close()))
    arrow((w + over + head, oy), (w + over - head, oy - 0.6 * head), (w + over - head, oy + 0.6 * head))
    arrow((ox, -over - head), (ox - 0.6 * head, head - over), (ox + 0.6 * head, head - over))

    for it in items {
      if it.kind != "plot" { continue }
      // In strokes, leaving out what is undefined or off the graph, with a gap at
      // each jump.
      let strokes = ()
      let stroke = ()
      for (a, b) in samples(it.f, x0, x1, n: 400).windows(2) {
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
      let style = (paint: it.color, thickness: 1.6pt, cap: "round", join: "round")
      // An arrowhead with its tip on the first of these points, facing away from
      // the others: the curve that is left, from inside the head on, and the head.
      let headed(points) = {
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
          place(top + left, curve(fill: it.color, curve.move(at(0, 0)), curve.line(at(2.1, 0.8)), curve.line(at(2.1, -0.8)), curve.close())),
        )
      }
      let heads = ()
      if strokes.len() > 0 {
        // Both from the whole curve, before either end is cut short.
        let (first, last) = (strokes.first(), strokes.last().rev())
        if it.arrows in ("start", "both") {
          let (rest, drawn) = headed(first)
          strokes.first() = strokes.first().filter(p => p in rest)
          heads.push(drawn)
        }
        if it.arrows in ("end", "both") {
          let (rest, drawn) = headed(last)
          strokes.last() = strokes.last().filter(p => p in rest)
          heads.push(drawn)
        }
      }
      place(top + left, box(width: w, height: h, clip: true, for points in strokes {
        if points.len() > 1 { line-through(points, stroke: style) }
      }))
      heads.join()
    }

    if names != none {
      let reach = over + head
      beside(w + reach, oy, 1, 0, 0.25em.to-absolute(), names.at(0))
      beside(ox, -reach, 0, -1, 0.25em.to-absolute(), names.at(1))
    }

    let small(body) = text(size: 0.85em, body)
    for it in items {
      if it.kind == "tick" {
        let label = if it.label == auto { small[$#it.at$] } else { it.label }
        let t = 0.2em.to-absolute()
        if it.axis == "x" {
          place(top + left, line(start: (X(it.at), oy - t), end: (X(it.at), oy + t), stroke: axis))
          beside(X(it.at), oy, 0, 1, 0.4em.to-absolute(), label)
        } else {
          place(top + left, line(start: (ox - t, Y(it.at)), end: (ox + t, Y(it.at)), stroke: axis))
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
        let near = defined(samples(it.f, x0, x1)).map(P)
        let away = calc.abs(dx) * m.width / 2 + calc.abs(dy) * m.height / 2 + 0.3em.to-absolute()
        let (px, py) = P((at, value(it.f, at)))
        for _ in range(24) {
          let (cx, cy) = (px + dx * away, py + dy * away)
          let hit((a, b)) = calc.abs(a - cx) < m.width / 2 + 2pt and calc.abs(b - cy) < m.height / 2 + 2pt
          if not near.any(hit) { break }
          away += 2pt
        }
        put(px + dx * away, py + dy * away, label)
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
