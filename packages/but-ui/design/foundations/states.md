# States

**Every interactive component has a hover and a focus state.** A button, row,
tab, field, menu item, clickable badge or count: if it responds to a click or a key,
hover says "this reacts" and focus says "the keyboard is here". Hover alone is
invisible to anyone not on a mouse. Neither is optional or a separate ticket.

**Hover is a ground, not a cursor.** The cursor never signals clickability
(see [Cursors](../foundations/cursors.md)). `Button` takes its variant's
`--button-hover-bg`; a list row, a tab and anything else without a fill of its
own `--but-hover`, or `--but-inverse-ghost-hover` on a dark surface. A disabled control
shows no hover.

**A button's label is full strength; its icons are not.** Icons sit at 0.7 and
lift to 0.8 on hover, so the label leads at rest and the button answers the
pointer beyond its ground. One opacity rather than a muted colour per variant,
because it works on every ground — pop and `danger-solid` have no quieter text
token to reach for. The coloured outlines are the exception, 0.8
lifting to 0.9: a coloured glyph is too faint at 0.7.

**Hover changes the ground, never the text.** A label keeps its colour under
the pointer, so it never fades and never jumps to another colour. A control
drawn in a colour of its own, without a fill, as the coloured outline buttons
(`info`, `warning`, `success`) are, takes a faint see-through tint of its colour
under the pointer (`--but-*-outline-hover`, the ramp's a2 or a3), as Radix's
outline buttons do: tuned per hue and mode, so it stays clean where the text
colour at a low opacity would mix with the gray under it into mud.

**Focus is the one ring.** `--but-focus-ring` (1.5px of `--but-ring`) is the
only focus outline. The host's global stylesheet puts it on every `button` and `a`
under `:focus-visible`; a component that draws its own — a field, a switch, a
segmented toggle — uses the same token, never a literal or the browser's accent
ring. Buttons and rows use
`:focus-visible`, so a click leaves no ring; a text field uses `:focus`, so a
field being edited looks edited.

**The ring can move, but not vanish.** `outline: none` only when focus is shown
elsewhere — a tree item highlighting its row, a popup handing focus to its
first control — with a comment saying so; otherwise it is a bug.

**Hover and focus transition; they don't snap.** They ride the fast tier (see
[Motion](../foundations/motion.md)). Ground and text changes take
`--transition-button`; a ring takes `outline-color var(--but-transition-fast)`, a
dim `opacity var(--but-transition-fast)`. Name the property, never `all`, which
picks up layout and lags. Nothing hover- or focus-related uses the medium tier
except an icon giving way to another icon (see Motion), and nothing writes a
duration by hand.

**List rows snap.** A row's hover and its selection share one ground, and the
selection moves with the arrow keys, so a transition would trail the cursor
down the list. Rows change their ground at once, hover included.

**A resizer is the seam itself.** What parts two panes, a hairline or a gap,
shows along its whole length that it can be dragged: a 3px line with round ends,
`--but-border-hover` under the pointer, `--but-muted-foreground` for as long as
it's dragged. No grips. `ResizeHandle` draws it, and a double-click puts the
pane back to its default size.
