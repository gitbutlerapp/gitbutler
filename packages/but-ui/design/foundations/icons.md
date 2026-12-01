# Icons

**Source.** Icons come from the 🍑 But UI Figma library. Don't draw new ones, and
don't borrow from 💎 Core or the shared Svelte UI package, a different set for
the Svelte desktop app.

**Grid and weight.** Icons are drawn 16×16 on a 16px grid with 1.5px strokes,
constant in screen pixels, so a 16px and a 24px icon read at the same weight.
Keep coordinates on the pixel grid and geometry inside the `0 0 16 16` frame.

**Color.** Icons are monochrome and inherit the text color around them, so one
asset works in light, dark, hover, disabled and accent buttons. Never give an
icon its own color; to change it in a state, change its container's.

**Sizing.** Size is owned by CSS (`--icon-size`, default 16px), not the asset.
Don't size an icon by editing the SVG.

**A glyph means one thing.** Where a glyph has a job, use it for that job and
nothing else, so it reads the same everywhere:

- `chart-bar` is stats and overviews: the tab or page that sums something up,
  as a project's or a branch's overview.
- `history` is the operations history: the list of what was done that can be
  taken back. A plain time, as when a commit was made, takes `clock`.

**The exception: file icons.** `packages/but-ui-react/src/file-icons/` holds
language/filetype glyphs in their brand colors (the Rust gear, the TypeScript
square), the only icons that don't inherit `currentColor`. Use them for files
and file-shaped things only.

**A person without a picture gets their initial, never a blank.** `Avatar` and
`ProfileImage` are one design at two sizes: the person's picture, else the
real Gravatar photo for their email, else their colour, picked from their email
or login so a person looks the same everywhere. `Avatar` puts their initial on
it in `--but-foreground`; `ProfileImage` puts the camera there instead. The colour also
shows while a picture loads. No generated faces: Gravatar URLs from the server
and the backend ask for the real photo only.
