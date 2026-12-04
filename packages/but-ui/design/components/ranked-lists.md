# Ranked lists

A list of what ranks highest by one measure, as an overview's People, Where it
merged, Largest and Releases: a `RankHeading`, then a `RankRow` each.

**Five, then Show all.** A list shows its top five, and the picked row too when
it ranks lower, so a filter never hides itself. A `MoreItem` under them lists
the rest in place: "Show all 12".

**Figures stand in columns.** Each figure is a `RankFigure` in a column of its
own, 40px for a count and 48px for a time, so the numbers line up down the
list. The heading names each column with a `RankCaption` as wide as it, so a
caption ends where its figures end: commits over 95, to merge over 4.7d. A
caption names what it counts, in a word or two; the heading's title already
says what the rows are.

**The bar is the share, the row's fill never is.** A `RankBar` shows a row's
share of the largest in its list, before its figure; a list with no one
measure to compare, as Releases, has none. A row's fill is only its hover or
its selection.

**Pressing a row picks it.** A picked row is a filter on what the overview
shows, `selected` as every list's row is: the quiet fill, or the solid one while
its list holds the focus. While a pick stands, a small ghost Clear `Button`
takes the heading's captions' place.
