# Buttons

**One solid button, at most, for the act that finishes the work.** Ask of each
button what it does to the work the surface is about. The act that finishes it,
taking it somewhere it counts, is `pop`: Commit, Merge, Create pull request, a
resolution's Apply, a modal's answer. Everything else is quiet: an act someone
opens the view for that moves the work rather than finishing it (Apply to
workspace, Send to), a step on the way, a rarer choice. A surface has one pop at
most, so nothing competes with it, and many have none. See
[Emphasis](../foundations/emphasis.md).

- **`pop`** — solid, in `--but-primary`. The act that finishes the surface's
  work, one at most.
- **`outline`** — the default; a `Button` with no `variant` is one. Every other
  button on open ground.
- **`ghost`** — no ground, no border. For actions inside a container (a row, a
  toolbar, a card header, a popup), Cancel, and the `⋯` menu.
- **`danger-solid`** — takes pop's place when the act that finishes the work
  destroys something: the answer to "Discard 3 files?" (see
  [Modals](../patterns/modals.md)).
- **`info`, `warning`, `success`** — `outline` in a colour, for the next step
  of a coloured count (below).

That is the whole set. A spot that seems to need a button of its own is one of
two things: another component, since a control that's pressed isn't always a
button (a count is a `MetaCount`, a warning with an act a `StatusNote`, words
that open a page a link, a button with a menu a `DropdownButton`, a setting a
`SwitchButton`, a set of choices a `SegmentedControl`); or something `Button`
lacks, as an icon after the label or a shortcut, which is added to `Button` for
everyone rather than styled where it's used.

**No second solid, and no soft button.** `gray`, a solid ground of its own,
competed with pop and is retired: what it lifted is pop when it finishes the
work and outline when it doesn't. So is the soft `danger` button: an act that
can't be taken back goes in the `⋯` menu (see [View headers](view-headers.md)),
and the confirmation it asks answers with `danger-solid`.

**A coloured outline is a count's next step, and only that.** Push beside an
unpushed count is `info`, Update beside a behind count is `warning`, Merge once
the checks pass is `success`: the step takes the colour of what it acts on, so
the two read as one. Anywhere else a button doesn't take a status: going ahead
despite a risk is said in the words around the button. Their edge is the
colour at 40%, and under the pointer a faint see-through tint
(`--but-*-outline-hover`).

**Inversion is the ground's, not a choice.** On an inverted ground, a light
page's selected row whose fill is dark, ghost and outline turn light
(`ghost-inverted`, `outline-inverted`), and the host switches them, as a row
does through CSS on selection, without a re-render: the choice is still ghost
or outline. There a coloured outline's edge goes to 55%, as outline's goes to
35% from 26%: a faint light line on a dark fill reads fainter than the same
dark line on a light one. Blue's goes to 70%, as it reads darker than amber and
green, so that it matches theirs. A dark page's selection is light and keeps
40% and 26%.

**Two weights of a colour.** Every colour has the same two: soft, a pale tint
(step 3) with coloured text (step 11); and solid (step 9, with its
`foreground`) for checked controls, pop and `danger-solid`. A badge labels and
a button acts, so a pop badge is soft while the pop button is solid.

**Soft comes two ways, by size.** A mark that sits on a ground (a badge, a
status note) takes `--but-*-soft`, which is see-through: its hue at one
lightness and one opacity, the same for every colour, so the colours weigh the same, and it blends with a card or a bar
under it and reads as one tint wherever it sits. An area (a banner, a
callout, a tile) is a ground itself and takes `--but-*-surface`, step 3 opaque,
so a whole strip of it stays clean on any ground. Both carry
`--but-*-soft-foreground`.

**Mixing the quiet two.** Ghost and outline side by side tell kinds of control
apart, never rank them; whichever is rarer in the group reads as distinct. In
the pull request toolbar, the overflow menu is a ghost, the Auto-merge toggle
is an outline because it holds state, and Merge is the single pop.

**Sizes.** Buttons on one row share a size, whatever their variant, so the
row reads as one line of controls. A view header's pop action and its `⋯`
menu are both `regular`. An icon-only button is no exception: it takes its
neighbours' size, not a smaller one because it holds less. `medium` is for a
dense header, a card's or a pane's, and for buttons beside a small
`SegmentedControl` or a medium `ToggleGroup`, which share its height. `small`
is for a row denser than that, such as a list row or a file card's header, and
every button in that row is small. Fields stay `regular` whatever their
neighbours: a field shorter than a regular button is too small to type in. So a
button on a field's line is `regular` too, the field's height, never `small`:
Save beside a name, Cancel and Add beside a token, the filter menu beside a
list's filter. One inside the field, as its clear ×, is `small`, within it.

**Icons: what it is before the label, where it goes after.** An icon before
the label names the action — a plus on New branch, a refresh arrow on Refresh
— and is read first, so a toolbar scans by its icons and a stack of buttons
lines them up on one edge. Give a button one only when it helps the eye find
it. An icon after the label says what the click leads to: a down chevron opens
a menu or a picker, a right arrow goes to the next step, an up-right arrow
leaves the app, and a shortcut's `Kbd` sits there too. A button can carry one
of each, as a filter's funnel, its label and a chevron, but never two on one
side, and an icon that names the action never goes after the label.

**Busy: quieted, a spinner where the icon was.** While a button's own act
runs, give it `busy`, never a spinner of its own beside the label. It can't be
pressed again but keeps focus and its tooltip. After 300ms, so a quick act
never flashes it, the spinner takes the leading icon's place, or leads the
label of a button with none, and the label, icons and spinner step back to
under half together, while the frame keeps its colour: the button is still
there, its act in hand, just quieter. The GPUI client shows the clock there,
still, and at once ([Work under way](../patterns/work-under-way.md)).
