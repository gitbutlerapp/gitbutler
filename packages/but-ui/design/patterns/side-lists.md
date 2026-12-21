# Side lists

The lists beside a project's pages, as its Overview, Branches and Operations
history have them: a filter row over the rows, the page of what's picked
beside them.

**One wrapper, in 🍑 But UI: "SideList".** Its filters slot holds the
`FilterInput` and any buttons after it (the list's menu, a fetch, a
snapshot); its rows slot holds the rows. Every side list is one, so the three
read as one kind of list and an inset changed once changes all of them.

**The file list's inset.** The field and the rows stand 12 in from the list's
edges, as `FileList`'s rows do, the rows flush, as every list's are. A row's
glyph lands where a file row's does.

**Groups part by space, not a line.** Each day's `GroupLabel` after the first
opens on an 8 gap, the divider's empty variant. The first sits right under the
filters, with nothing between them.

**Scrolled, a line says so.** Once the rows have moved under the filters, a
hairline in `border` runs across the list's top edge, edge to edge, and stays
put as the rows pass under it; at rest there is none. With it, the day the
list is scrolled into pins under the filters as a `ListStickyHeader`, until
the next day's label pushes it up and takes its place: the label, not the gap
over it. A list that scrolls without the line reads as if it starts mid-way.
