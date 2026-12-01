# Meta lines

The line under a header's title, and a row's meta: small facts, each a glyph
and its words (`MetaPart`) or a glyph and a number (`MetaCount`).

**Colour says what it asks of you.** Amber is work waiting on you (behind,
uncommitted, an agent waiting), blue is work to send (unpushed, Needs force
push), green is a state that's fine (Checks passed, an open pull request), red
is what failed, and purple is work that has landed (In master, a merged pull
request). The rest are gray, an agent at work among them: it needs nothing from
you, and its robot moving says so. So is a branch this one follows, or one that
follows it: a relation, not a state, and its underline already marks it.

**A header's line says what needs you.** Then one fact about the thing and its
age: three or four parts at most. What the page shows below the header, or a
hover explains, stays off it: a worktree's branches and diff stats, a branch's
place in its stack, a plain Pushed, a machine's OS. A branch's header says its
worktree's uncommitted files only on a plain checkout, where a commit lands on
that branch; in a GitButler workspace they belong to no branch until they're
committed, so the worktree's header says them instead. A branch's age is its
newest commit's, last: Updated 2h ago.

**A header names what it counts; a row doesn't.** A header has room a sidebar
row lacks, so each part says what it counts, and stays short:

- A count takes one word after the number: 4 unpushed, 3 behind, 12 files,
  2 branches, 1/3 in stack.
- A state with no count is two or three words, a time last: Agent waiting 2m,
  Following branch-b. A plain state that needs nothing, such as Pushed, takes
  no part.
- No sentences, no articles, no "you" or "for". Anything longer goes in the
  part's tooltip.

A row's `MetaCount` keeps only the glyph and the number.

**A count is never pressed.** It says how much and doesn't act, so it has no
hover and no focus, and a reader never has to guess which numbers are buttons.
When a count has a next step, as pushing what's unpushed or updating what's
behind, the step is a small `Button` in the count's colour in its place (`info`
for unpushed, `warning` for behind): the count's glyph, then the number, with a
tooltip saying what it does ("Push 5 commits").

**A narrow pane keeps what the glyph can't say.** In a pane under 640px wide, a
part drops to what its glyph doesn't already say, as a row does: 4 for
4 unpushed, 1/3 for 1/3 in stack, branch-a for Followed by branch-a, 2m for
Agent waiting 2m. A part with no glyph keeps its words, and so does Needs force
push, which its glyph alone doesn't say. The tooltip still says it in full.

**An underline means it opens something.** A part that opens what it describes
is underlined, dotted, in its own colour: Following, Followed by, a branch's
uncommitted files, a machine's last change, a repo's age. A part that only
explains on hover has none.

**Checks describe the latest commit.** Checks passed, Checks running, 2 checks
failed (or the one check's name: test-macos failed). When the branch moved
after they ran, they're Checks outdated, and the tooltip names both commits. A
narrow pane keeps the glyph and a count. A branch with a pull request shows its
checks in the pull request's tab, not on its meta line.

**A rewritten branch needs a force push.** It shows Needs force push in blue,
where unpushed would stand, in both widths, since it's work to send all the
same; the tooltip says why: rewritten here, so pushing replaces the remote.

**A machine shows its CLI.** After the uptime on its header: CLI 0.2.1662 in
gray when it matches the latest release, CLI 0.2.1521 outdated in amber when a
newer one is out (a narrow pane drops "outdated"). The tooltip says the latest
version.

**A row says where its work is, only when the page doesn't.** A plain part with
no underline, since the row is what opens the work. Nothing on a worktree or
branch page, the branch on a repo page, repo › branch on a machine page with
more than one repo, and nothing when the title names the place. It stands last
and is what truncates, never a fact before it; a narrow pane keeps the branch.

**Agents show as one.** While an agent works or waits, its row shows how long
it has been working or waiting in place of the age. Several agents show as one,
and waiting wins.

**A running row says who and what.** Who comes first, since every row there is
running and only the doer differs: the agent's logo and name, or a code glyph
and Command for a check or plain command. What it's doing now comes before the
place: its current command, in mono beside a code glyph. A narrow pane keeps
the logo, and the command's first word or two.

**A commit's line starts with who made it.** A `Byline` comes first: their
picture, with the agent's small at its corner when an agent wrote it, then
"Pavel Laptev with Claude at 18:34". Its ID follows as a `CopyableId`, then
what needs you: Not pushed in blue, where a branch would say 4 unpushed, and
Conflicted in amber. A commit already in the target says In master in purple,
and one only the remote has says Only on origin in amber. Signed comes last,
in gray, since it's read after the rest.

**A pull request's state shows only where its tab doesn't.** A branch in a
list of branches says Open #512 in green, Draft #512 in gray, Merged #512 in
purple or Closed #512 in red, its glyph the state's. A branch's own page has
the pull request's tab instead.

**A path is cut in its middle.** A worktree's or a repo's folder keeps its own
name at the end and gives way first: ~/Documents/…/gitbutler. A narrow pane
keeps the name alone.

**Every part's glyph stands at its edge.** A count on a header's meta line
drops its row padding, so the gap alone parts the facts and they line up
whether they're a `MetaCount` or a `MetaPart`.

**No dots between parts.** Each part opens with its own glyph, which already
marks where one fact ends and the next begins, so the line's gap is all that
stands between them; a dot beside each glyph would be two marks for one break.
A middle dot parts facts only where no glyph does: inside one part, as
2 PRs · 1 failing, or on a line of words alone. Nor do two facts share a part
with a comma: 1 worktree on other machines, 2 branches is two parts, or one
with the rest in its tooltip.
