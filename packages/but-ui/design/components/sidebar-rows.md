# What a sidebar row shows

One page to check a row against: what each row of a sidebar tree can show at
its end, in which order, and when one thing takes another's place. The reasons
are in [Sidebar trees](sidebar-trees.md), [Meta lines](meta-lines.md) and
[Conflicts](../patterns/conflicts.md); this page only says what goes where.

**Every row reads the same way.** The unread bar on the card's edge, guides,
glyph, name, then its end: counts in their order, then the next step. Under the
pointer only the glyph of a row that folds gives way, to its chevron; nothing at
the end appears or swaps.

**The end sits 4px in.** A small button at a row's end is 4px from the row's
top and bottom, so the end is 4px from its right edge too: half of what a
control is taller than a small one, which follows the density. Every row ends
there, with a button or not, so the end column stays one line down a tree. A
mark with no edge or padding of its own, a split's map, sits 4px further in, as
a count's glyph does inside its own padding, so it doesn't look stuck to the
edge. A count last on a row, a `MetaCount` or `MetaStatus` with no button or
map after it, sits 4px further in too: its padding sets its text in less than a
button's sets its label, so without it the count reads as pressed to the edge.
A `Badge` has an edge, and stays. In a tree that keeps a map's room the count
isn't at the edge, and stays put.

**The row and its button are concentric.** A row's corners are its card's,
`--but-radius-card`, and a button's on it are 4px less, as it sits 4px in: 8 and
4 as designed. Selected or not, so nothing changes shape on a click. The card
stays at its own radius rather than growing to 17 around the row: it's a thin
line 9px away, where the difference hardly shows, and it matches every other
card. A drawer has no fill, so it and its buttons keep a control's corners.

## The end, row by row

A row shows a count only when it isn't zero, and only what the rows under it
don't already say. A drawer's badge follows the same rule: at zero there's no
badge, and the drawer's empty state says so once it's open.

| Row               | Folded                                                           | Open                                                     |
| ----------------- | ---------------------------------------------------------------- | -------------------------------------------------------- |
| `MachineItem`     | its repositories (or worktrees, grouped by repository), its age  | nothing; as a card's header, no age either               |
| `RepoItem`        | uncommitted, ↑, ↓, its worktrees when several, its age           | one worktree's ↓ and age; nothing over several worktrees |
| `WorktreeItem`    | uncommitted, ↑, ↓, its age                                       | ↓ and its age                                            |
| `UncommittedItem` | how many files changed                                           | (it doesn't fold)                                        |
| `BranchItem`      | conflicts, CI, ↓, ↑ or ⟜, uncommitted, its age; the authors of ↓ | conflicts drop, ⟜ drops; ↓ moves to its heading          |
| `StackCaption`    | what the hidden branches hold: ↑, the latest age, agents         | nothing                                                  |
| `UpstreamItem`    | the authors, ↓                                                   | ↓                                                        |
| `CommitItem`      | a merge: its commits' authors                                    | a commit from someone else: its author                   |

A branch's counts read conflicts, CI, ↓ behind, ↑ unpushed (or ⟜ commits),
uncommitted, then the age. A repository's and a worktree's read uncommitted, ↑,
↓, then the age (see Open questions). An agent working or waiting takes the
age's place.

## The next step

**What acts looks like a button; what doesn't, never does.** A row's end mixes
information and actions, so the difference has to show before the pointer gets
there: every action is a `Button` with its edge, and every count, glyph, age,
CI mark and badge is plain, with no edge, no hover and no press
([Meta lines](meta-lines.md), [Badges](badges.md)). A count that has a next step
doesn't become pressable; a button takes its place.

At most one step per row, after the counts, always shown. A step that acts on a
count takes that count's place, as the number and its glyph in a button of the
count's colour.

| Step      | In place of        | On                                                   |
| --------- | ------------------ | ---------------------------------------------------- |
| Update    | ↓, amber           | a repository, a worktree, a folded branch, a heading |
| Push      | ↑, blue            | a branch, a stack                                    |
| Create PR | (after the counts) | a pushed branch without a request                    |
| Merge     | (after the counts) | a branch whose checks passed                         |
| Delete    | (after the age)    | a linked worktree whose branches all merged          |

## What overrides what

- **Conflicts beat Push.** A conflicted branch keeps its ↑ as a plain count,
  beside its ⚠ conflicts, and takes no step: Resolve is on the branch's page, the
  conflicted commit's page and the status bar, not on its row.
- **Empty beats everything.** A branch with no commits fades its name and glyph
  and shows nothing at its end: no counts, no step, no unread bar.
- **↑ or ⟜, never both.** A step in ↑'s place counts as ↑.
- **The most folded row takes the pictures and the bar.** Authors and the
  unread bar show on the folded branch, else the folded heading, else the folded
  merge, else on each commit. A face or a bar never shows twice, and unfolding
  reads nothing.
- **Open rows leave counts to the rows under them.** An open branch drops ⟜ and
  conflicts; an open machine or repository card header drops its age.

## Names too long for the row

A name that doesn't fit fades out at its end instead of taking an ellipsis. Rest
the pointer on the row and the name runs to its end and back, holding at each so
both can be read; an end with text hidden past it is faded. It snaps back once
the pointer leaves, and stays put when the system asks for less motion. The
counts and the step never move.

## Glyph colours

A commit's glyph and the heading over upstream commits take the commit tokens,
in every client; the table is in [Sidebar trees](sidebar-trees.md). Every other
glyph keeps the row's ink, except a pull request's state on its branch.

## The unread bar

A short bar, 2px by 14, notched into the card's edge beside the row, out in the
card's padding, in quiet grey: something on the row changed since it was last
opened. Square against the edge and rounded into the card. Out there it never
comes near a glyph or a guide, at any depth, where a bar in the row's own
padding sat a pixel from a top-level glyph. A bar, not a dot, which could pass
for a mark on the guides. It moves nothing, so the counts line up whether a row
has one or not, and it stays on the card's ground when the row is selected.
Every sidebar card pads its rows by `--but-space-lg`, which is where it sits.

**Unread rows one after another make one line.** A run's bar runs on from row
to row, square where they meet, and ends where a lone row's bar would: the middle 14px of its first row and of its last. A run reads
as bars merged, and two runs never touch, even with one row between them.

**The bar sits on the most folded row, as the pictures do.** A folded branch
carries it for any new commit inside; open, the bar moves to those commits.
Unfolding reads nothing: a commit is read when it's opened itself, and once a
branch has nothing new inside, its bar goes, folded or not. An empty branch
never has one.

**A terminal's own row takes no bar: its status is what you haven't seen.** A
✓ or ✕ shows once its program finishes or fails and goes once you open the
terminal, and an agent's waiting robot goes once you answer it. New output
alone marks nothing, as a busy terminal prints all the time. Folded away, a
terminal that finished or failed since you last opened it puts the bar on the
most folded row holding it, as a new commit does; a waiting agent takes the
age's place there instead. A working agent or an idle shell adds nothing.

## Never together

Check a drawing or a story against these:

- Push, or ↑, on an empty branch
- Push on a conflicted branch
- ↑ and ⟜ on one row
- the same author's picture on a folded row and on a row under it
- a bar on an open branch for commits that show their own
- a bar on a terminal's row, or on an open row for terminals that show their own
- Update on an open branch (its heading has it)
- a step that shows only under the pointer
- a ⋯ on a row (its menu opens with a right-click)
- a count, badge or glyph that does something when pressed

## Open questions

- **One count order.** Branch rows put ↓ first; repository and worktree rows put
  uncommitted first. One order for every row would let the counts line up by
  kind down a tree.
