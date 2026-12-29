#import "graph.typ": *

#let f = through((0, 1), (1, 3), (2, 2), (3, 2.5), (4, 1))  // or: x => x * x
#graph(
  plot(f, label: $f(x)$),
)

// Others to put in #graph:
//   x: (-2, 2), y: (0, 5), grid: 1, numbers: 1, names: ($x$, $y$),
//   axes: none (or "x", "y"),
//   area(f, 1, 3), boxes(f, 0, 4, 4, from: "right"), traps(f, 0, 4, 4),
//   mark(1, f(1), label: $P$), tick(2, label: $c$), ytick(3),
//   vline(2, label: $c$, dashed: true), vline(3, to: f), vline(3, from: f),
//   hline(2, label: $L$, dashed: true), hline(f(3), to: 3),
//   note(2, 1, $A$), arrowline((1, 1), (2, 3), label: $v$),
// Instead of through, straight lines and other parts:
//   pieces((0, 2), (2, 2), parabola((3, 1), (4, 2)), until(6, x => 8 / x))
