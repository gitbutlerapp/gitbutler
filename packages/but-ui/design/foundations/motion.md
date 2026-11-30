# Motion

**Three speeds, all tokens.** Every duration comes from but-ui.
`--but-transition-fast` is for a control changing state in place: hover and
press on a button, a focused field's outline, a small opacity fade.
`--but-transition-medium` is for something that moves or changes shape: a
switch thumb, a chevron turning, a section folding, the minimap fading in.
`--but-transition-slow` is for something that travels along a list: cards and
rows trading places, a project going to or from the hidden projects. No
hand-written durations; if no tier fits, add a tier in Figma.

**A move across a list takes longer the further it goes.** What travels, as a
project carried to the hidden projects, takes the slow tier for a short hop and
0.4ms more for each pixel it covers, up to one and a half times the tier, so
going across the sidebar reads as a move rather than a jump. The room it leaves and the room it
takes open and close on the slow tier itself.

**Popups are the medium tier with a curve.** `--but-transition-popup` aliases
medium, and `--but-easing-popup` is the one tokenised curve: a hard ease-out that
lands without overshoot, so a modal, dropdown or popover arrives rather than
drifts in. They always go together —
`transform var(--but-transition-popup) var(--but-easing-popup)` — and a modal's
backdrop, a sibling that can't inherit, takes the same pair. Popups close the
way they open.

**Easings are keywords.** Outside popups nothing names a curve: the tiers ride
the browser's default `ease`, and a place that wants another shape writes
`ease-out` after the duration. Don't tokenise `ease`; it would export as a
longer cubic-bezier that says less. In Figma, `ease` is a custom bezier of
0.25, 0.1, 0.25, 1; Ease in, Ease out and Ease in and out match the CSS
keywords of the same name.

**Feel comes from the curve before the tier.** A medium transition that seems
slow wants `ease-out`, not the fast tier.

**Loops and holds are not transitions.** The spinner is a keyframe animation
with its own timing; the pause before a "Copied" label reverts is a delay in
code. Neither takes a token. GPUI is weak at loops: each frame redraws the
whole window, so it steps them on a timer, ten times a second, never every
frame, and we adapt the design to that: the GPUI client keeps its loops to a
terminal's dots, and the rest of its work under way holds still, as the clock
([Work under way](../patterns/work-under-way.md)).

**Anything that moves respects reduced motion.** A fold that changes height
turns its transition off under `prefers-reduced-motion: reduce`. A hover color
needs no such rule.

**An icon that becomes another icon crossfades.** Copy becoming a tick, plus
becoming a check, a placeholder becoming a camera under the pointer: both icons
stay in the DOM, one over the other (a shared grid cell or an absolutely
positioned wrapper), each transitioning `opacity, scale, filter` on the medium
tier with `ease-out`. The leaving one shrinks to `scale(0.25)`, fades to `0`
and blurs to `4px`; the arriving one does the reverse. It is a transition,
not a keyframe, so it reverses cleanly mid-swap, for result and hover swaps
alike.

**The rules live in two places.** The token descriptions in 🍑 But UI carry the
same tiers and pairings; change one and change the other.
