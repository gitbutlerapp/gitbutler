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

**A glyph in a row is 14.** A sidebar row's, a ranked row's, a file's: the row
sets it, so a caller passes a plain `Icon` and never sizes it. Headers,
buttons and fields keep 16.

**A glyph means one thing.** Where a glyph has a job, use it for that job and
nothing else, so it reads the same everywhere:

- `chart-bar` is stats and overviews: the tab or page that sums something up,
  as a project's or a branch's overview.
- `history` is the operations history: the list of what was done that can be
  taken back. A plain time, as when a commit was made, takes `clock`.
- `filter` is narrowing the list on screen by typing: it leads every list's
  filter field, and it's the button that opens one, as a file list's header.
- `mixer` is a menu of what a list shows: whose branches, how recent, how it's
  grouped or sorted. Beside a filter field it's the field's menu, never a
  second `filter`.
- `search` is finding what isn't on screen, as a popup's or the command
  palette's field. A field that only narrows the list under it takes `filter`.
- `sidebar` and `sidebar-hidden` are the button that shows or hides the
  sidebar: the first while it shows, the second once it's hidden.
- `sidebar-preview-pane`, `sidebar-only`, `preview-pane` and `sidebar-top` are
  pictures of the window in each layout, for a menu that picks one. Only
  `sidebar-top` is on the button too, while the sidebar is across the top.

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
