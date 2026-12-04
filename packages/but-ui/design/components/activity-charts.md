# Activity charts

How busy something has been, a bar a day: an `ActivityChart`, oldest day
first, today last, filling its column's width.

**Recent is solid.** The last week's days are solid and the days before faint,
so the eye lands on now. A day with nothing is a quiet 2px rule, never a faint
bar, so an empty day doesn't read as a small one.

**Bars are only relative.** A day is as tall as its count against the busiest
day's; the chart has no y-axis and no gridlines. The figures are in the
heading's caption and each day's tooltip, which names the day and its count:
Wed 12 Nov · 11 pull requests.

**Picking days filters.** Pressing a day, shift-pressing another or dragging
across them picks the days between, and what the view shows narrows to them.
The days picked are solid and the rest faint, the caption says the days and
what they held, and a small ghost Clear `Button` beside it lets go. The
heading stays as tall either way, so nothing under it moves.
