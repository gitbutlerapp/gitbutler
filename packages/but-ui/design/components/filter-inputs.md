# Filter inputs

**What's picked shows where it filters.** A list filtered by something picked
elsewhere (an area or a person off an overview, days off its activity) shows
each pick as a `Tag` under its field, so the list says why it's short without
the reader looking back at what they picked. The overview keeps its selection
too; the tag is the same filter, seen from the list.

**A tag takes itself away; its body doesn't act.** The cross at a `Tag`'s end
is the one part that presses. Clicking the body does nothing, so it has no
hover. A tag is not a `Badge`, which only labels, and not a `Button`.

**One button clears them all.** With two or more picks, the outline bin right
after the last tag clears every one, as each tag's cross clears its own. It clears what
was picked, never the words typed in the field.

**More picks than fit scroll sideways.** The tags and the bin stay one line
the field's width, scrolling together and fading out at either edge while
more are past it, so the list under them never moves down.

**A tag names the pick, with its glyph.** The area's folder, the person's
`Avatar`, the activity's chart for days: the same glyph the pick has where it
was made, and its name as there ("crates/but-gpui", "10 – 14 Nov").

**What the list shows is the menu after the field.** Picks that aren't words,
such as whose branches or how recent, go in a `Menu` behind a ghost button
with the `mixer` glyph after the field. While they leave some of the list out
the button stays pressed, so the list says it's narrowed even with the menu
shut. The field keeps `filter`; two `filter` glyphs side by side would mean two
things with one mark (Icons note).
