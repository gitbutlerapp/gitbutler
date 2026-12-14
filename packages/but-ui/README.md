# @gitbutler/but-ui

Design tokens and fonts for GitButler applications. This package provides CSS custom properties, design tokens in JSON format, and web fonts used across GitButler products.

It lived in [gitbutlerapp/design-core](https://github.com/gitbutlerapp/design-core) until 11.3.0, whose history stays there. It is no longer published to npm.

## Installation

Inside this monorepo, depend on the workspace copy:

```json
"@gitbutler/but-ui": "workspace:*"
```

Outside it, pin a commit of this repo, the same commit as `@gitbutler/but-ui-react` when you use both, so the components and the tokens they read always match:

```json
"@gitbutler/but-ui": "github:gitbutlerapp/gitbutler#<sha>&path:packages/but-ui",
"@gitbutler/but-ui-react": "github:gitbutlerapp/gitbutler#<sha>&path:packages/but-ui-react"
```

`tokens/tokens.css` and the fonts are committed, so nothing builds on install. Versions up to 11.3.0 are still on npm for projects that have not moved.

## Usage

### Single Import

The easiest way to get everything — fonts, CSS reset, text utilities, and design tokens:

```css
@import "@gitbutler/but-ui/core";
```

Or in JavaScript/TypeScript:

```javascript
import "@gitbutler/but-ui/core";
```

### Design Tokens (CSS)

Import only the design tokens CSS file:

```css
@import "@gitbutler/but-ui/tokens";
```

Or in JavaScript/TypeScript:

```javascript
import "@gitbutler/but-ui/tokens";
```

This provides CSS custom properties for colors, spacing, typography, and other design tokens with automatic light/dark mode support.

### Names

Every token is `--but-*`: roles for colour (`--but-background`, `--but-primary`, `--but-primary-soft-foreground`) and the scales for the rest (`--but-radius-control`, `--but-space-lg`). The CSS name is the Figma variable's path with dashes, so `primary/soft/foreground` in 🍑 But UI is `--but-primary-soft-foreground`. The ramps, `--but-<hue>-<step>` (`--but-teal-9`), are the steps the roles are built from; components read the roles, not the steps.

### Accent

Teal is the accent. A person can pick another by setting `data-but-accent` on the root element, `<html data-but-accent="blue">` (or `purple`): the `--but-primary` family then points at that hue's steps, and every component follows. It has to be the root, where the tokens are declared, or the tints made from `--but-primary` stay teal. Figma keeps teal; the other accents are generated in the build and held to the same contrast as teal.

Any colour works too: `<html data-but-accent="custom" style="--but-accent-color: #ee5858">`. The family takes the colour's hue and chroma at teal's lightness, a little further from the ground and with the chroma capped, so it reads wherever teal does; the build's contrast check runs it with a full-strength colour every 15° around the wheel. So the accent drawn is the tokens' take on the colour, not the colour itself: `#ee5858` comes out a deeper red. It needs relative colour syntax (Chrome 119, Safari 18, Firefox 128).

### Ground

Gray is the ground: the backgrounds, borders, muted text and the inverse surface are all built on its ramp. A person can pick a tinted one with `data-but-ground` on the root element, `<html data-but-ground="slate">` (or `sage`, `sand`): every step of the gray ramp then points at the same step of that ramp. Each ground has gray's luminance at every step and keeps only its tint, so every pair that reads on gray reads on it, and the contrast check runs them all with every accent. Statuses, diffs and the accent keep their own ramps, so a red line means the same on every ground. The tinted ramps are in Figma's `ramps` collection with the rest; which one the gray steps point at is the setting, in code. [How the grounds are made](#how-the-grounds-are-made) says where their tint comes from.

### Corners

A person can pick sharper or rounder corners with `data-but-radius` on the root element: `<html data-but-radius="sharp">` (or `round`); without it, the corners are soft. The whole radius scale moves 4px, so a control 4px inside a popup keeps its corners concentric; a step no bigger than that, as a checkbox's, moves half its size instead, so sharp never squares it. `--but-radius-full` never changes. The role tokens follow, as they alias the steps, as long as the attribute is on the root. Figma keeps the soft scale; the other two are generated in the build.

| Setting | control | card | popup | section | xs  |
| ------- | ------- | ---- | ----- | ------- | --- |
| sharp   | 2       | 4    | 6     | 10      | 1   |
| soft    | 6       | 8    | 10    | 14      | 2   |
| round   | 10      | 12   | 14    | 18      | 3   |

### Density

A person can pick a denser or roomier screen with `data-but-density` on the root element: `<html data-but-density="compact">` (or `spacious`); without it, the screen is balanced. Heights move most, with the padding beside a control's text following by a smaller step, so a compact control is a little narrower as well as shorter and a spacious one doesn't read as tall and thin; type, icons and corners stay put, so a denser screen holds more lines rather than smaller ones. A height of 28px or more moves 4px and a smaller one 2px, so a small button keeps room for its line. Side padding moves 2px through `--but-density-padding` (0 by default, −2px compact, +2px spacious), which buttons, segments, fields, tabs and popup rows add to their own padding, so a row and the heading over it stay aligned. `--but-size-tag` follows `--but-size-control-sm`. Figma keeps the balanced heights; the other two are generated in the build.

| Setting  | control-sm | control | bar | row | header |
| -------- | ---------- | ------- | --- | --- | ------ |
| compact  | 18         | 24      | 32  | 36  | 40     |
| balanced | 20         | 28      | 36  | 40  | 44     |
| spacious | 22         | 32      | 40  | 44  | 48     |

A component follows only if it takes its height from these tokens and adds `--but-density-padding` to the padding beside its text, so a height that sizes a control, a row or a bar is one of them, never a number.

### Presets

A preset is a named pair of the two settings above, so a person can pick a look in one step. [`presets.json`](./presets.json), exported as `@gitbutler/but-ui/presets`, lists them:

| Preset    | Corners | Density  |
| --------- | ------- | -------- |
| GitButler | soft    | balanced |
| Tight     | sharp   | compact  |
| Bubble    | round   | spacious |

A preset sets shape only: colour and theme stay as the person picked them. It has no attribute or CSS of its own; an app applies one by setting `data-but-radius` and `data-but-density` to its values. `soft` and `balanced` are Figma's, which no block overrides, so setting them works as well as leaving the attribute off. When a person changes either setting by hand, the look is no longer a preset. `scripts/check-presets.mjs`, run by the build, fails when a preset names a setting the build doesn't define.

### Settings as data

Everything a person can pick is also in [`tokens/settings.json`](./tokens/settings.json), exported as `@gitbutler/but-ui/settings`, for whatever can't read CSS: a native client, a settings panel listing the choices. Each of `accent`, `radius` and `density` has its `attribute`, its `default` (Figma's) and `values`: every choice, the default included, as the tokens it sets. Token names are `tokens.css`'s without `--but-`, lengths are px, and an accent's values name the ramp step each token points at. `accent.custom` is any colour: each token is that colour's hue, its chroma capped at `chromaCap` and taken at the `chroma` share, at the `lightness` given, in OKLCH, for light and for dark.

The build works the settings out once, writes this file, and writes the `:root[data-but-…]` blocks of `tokens.css` from the same objects, so the two can't differ. `pnpm check` fails when either is stale.

### Tokens as data

The tokens themselves are in [`tokens/tokens.json`](./tokens/tokens.json), for the same readers. `colors` has what each colour token comes to in light and in dark, as sRGB hex with its alpha last when it has one, `lengths` has each length in px, and `durations` each duration in ms, all named as in `tokens.css` without `--but-`. These are Figma's values, so a client applies what a setting changes, from `settings.json`, on top. Fonts, shadows, easings and opacities stay in `tokens.css` alone, as they're written for CSS.

The GPUI client compiles the colours in as constants (`crates/but-gpui/build.rs`), so its theme draws in the colours the web does, and a token it reads that goes fails its build. It compiles the accents in from `settings.json` too, and draws the any-colour one with the same formula; [`tokens/accent-samples.json`](./tokens/accent-samples.json) holds what 25 picks come to in a browser, which its test checks it against.

`token-map.json` says where each name before but-ui went, and `scripts/rename-tokens.mjs` moves a folder onto the new names:

```bash
node packages/but-ui/scripts/rename-tokens.mjs path/to/src
```

### Fonts

Import all font declarations:

```css
@import "@gitbutler/but-ui/fonts";
```

Or reference individual font files directly:

```css
@import "@gitbutler/but-ui/fonts/inter/Inter-Variable.woff2";
@import "@gitbutler/but-ui/fonts/geist-mono/GeistMono-Variable.woff2";
@import "@gitbutler/but-ui/fonts/but-head/But-Head-Regular.woff2";
```

### Styles

Import individual style sheets:

```css
@import "@gitbutler/but-ui/styles/reset"; /* CSS reset */
@import "@gitbutler/but-ui/styles/text"; /* Text utilities */
```

#### CSS Reset

The reset is scoped to `@layer reset` to avoid specificity conflicts with application styles. It applies the following normalizations:

- **Box sizing** — `box-sizing: border-box` on all elements and pseudo-elements.
- **Font rendering** — `-webkit-font-smoothing: antialiased`, `-moz-osx-font-smoothing: grayscale`, `text-rendering: optimizeLegibility`, and font size inflation prevention on `html`.
- **Body defaults** — zero padding and margin, `overflow-x: hidden`, and base values for `color`, `font-family`, `font-weight`, and `line-height` pulled from design tokens.
- **Form elements** — `input`, `textarea`, `select`, and `button` have their padding, border, and background stripped, and inherit `color` and `font` from the parent.
- **Headings** — `h1`–`h6` have `margin-block` removed.
- **Code & pre** — `code` and `pre` use `var(--but-font-family-mono)`.
- **Lists & paragraphs** — `ul` and `ol` have `padding-left` and `list-style` removed; `ul`, `pre`, and `p` have `margin-block` removed.

#### Text Utilities

Text classes are scoped to `@layer text`. They read the font-family tokens, which carry their generic fallback (`--but-font-family-base` is `"Inter", sans-serif`; mono ends in `monospace`, accent in `serif`), so the text shows in the right kind of font while the font file loads.

**Size classes** set `font-size`, `font-weight: regular`, `line-height`, and `font-family: base` as a self-contained unit:

| Class               | Font size                                          |
| ------------------- | -------------------------------------------------- |
| `.text-11`          | 11px (0.6875rem)                                   |
| `.text-12`          | 12px (0.75rem)                                     |
| `.text-13`          | 13px (0.8125rem)                                   |
| `.text-14`          | 14px (0.875rem)                                    |
| `.text-15`          | 15px (0.938rem)                                    |
| `.text-16`          | 16px (1rem)                                        |
| `.text-accent-head` | 62px (3.875rem) — display / brand heading          |
| `.text-h1`          | 20px (1.25rem), semibold, 130% — markdown heading  |
| `.text-h2`          | 18px (1.125rem), semibold, 130% — markdown heading |
| `.text-h3`          | 16px (1rem), semibold, 130% — markdown heading     |
| `.text-prose`       | 14px (0.875rem), regular, 160% — reading text      |

**Modifier classes** are designed to be composed on top of a size class:

| Class             | Effect                                                                                     |
| ----------------- | ------------------------------------------------------------------------------------------ |
| `.text-semibold`  | `font-weight: var(--but-font-weight-semibold)`                                             |
| `.text-bold`      | `font-weight: var(--but-font-weight-bold)`                                                 |
| `.text-italic`    | `font-style: italic`                                                                       |
| `.text-monospace` | Switches to `var(--but-font-family-mono)`                                                  |
| `.text-body`      | Switches to the looser `var(--but-font-line-height-body)` line height                      |
| `.text-balance`   | `text-wrap: balance` — ideal for short headings                                            |
| `.text-pre`       | `white-space: pre-wrap` + `word-break: break-word` — preserves whitespace without overflow |

Example usage:

```html
<p class="text-13 text-semibold">Label</p>
<code class="text-12 text-monospace">git commit</code>
<h1 class="text-accent-head text-italic">GitButler</h1>
```

## Available Exports

- `@gitbutler/but-ui/core` - Single import: fonts + reset + text utilities + tokens
- `@gitbutler/but-ui/tokens` - CSS custom properties (design tokens)
- `@gitbutler/but-ui/fonts` - All font CSS declarations
- `@gitbutler/but-ui/fonts/*` - Individual font files
- `@gitbutler/but-ui/styles/reset` - CSS reset
- `@gitbutler/but-ui/styles/text` - Text utility classes
- `@gitbutler/but-ui/presets` - The style presets, as JSON
- `@gitbutler/but-ui/settings` - Every accent, corner and density setting, as JSON

## Included Fonts

All fonts are variable fonts unless noted.

- **Inter** — Primary UI font (`Inter-Variable.woff2`, `Inter-Variable-Italic.woff2`)
- **Geist Mono** — Monospace font for code (`GeistMono-Variable.woff2`)
- **But Head** — Brand display font (`But-Head-Regular.woff2`, `But-Head-Italic.woff2`)

## Development

This package is the source of truth for tokens: every app reads what is committed here, and a token change is a pull request here. Values edited in 🍑 But UI's variables come in through a fixed pipeline:

```
Figma variables  ──tokens-bruecke──▶  tokens/json/*.tokens.json  ──terrazzo──▶  tokens/tokens.css
```

Nothing in `tokens/` is edited by hand. `tokens/json/*.tokens.json` is generated by the
export, and `tokens/tokens.css` is generated from it by the build.

### Component tokens

A component's own values, the ones every app that draws it must agree on, are written by hand
in `components/<component>.tokens.json`, in the same format as the export. Code is their source,
and Figma's drawing follows. The build reads them with the rest, so `button.small.gap` is
`--but-button-small-gap` in `tokens.css` and `button-small-gap` in `tokens.json`. A value that
is a token points at it (`{core.size.control}`), which keeps it following the settings: CSS gets
`var(--but-size-control)`, and `tokens.json` lists it under `aliases`. but-ui-react's CSS and
the GPUI client read these, never their own copy, so a change here reaches both. Only values go
here; how a component behaves stays in its code. A new file goes in `terrazzo.config.js` and
`COMPONENT_JSON_PATHS` in `scripts/postprocess-light-dark.mjs`.

### Building

Run these from `packages/but-ui`, after a `pnpm install` at the repo root:

```bash
# Build tokens.css from tokens/json
pnpm build

# Rebuild on every token change
pnpm dev:tokens

# Build, and fail if the committed tokens.css is stale (CI runs this through `pnpm check`)
pnpm check
```

`pnpm run build` runs [`scripts/postprocess-light-dark.mjs`](./scripts/postprocess-light-dark.mjs), which:

1. runs Terrazzo (`tz build`) over `core`, `semantic` and `ramps.tokens.json`, and the component tokens — see [`terrazzo.config.js`](./terrazzo.config.js) — to write `tokens/tokens.css`. A color that aliases another and adds its own opacity (Figma's "opacity at scale") isn't valid DTCG, and Terrazzo rejects it, so [`scripts/composed-colors.mjs`](./scripts/composed-colors.mjs) first lifts those out of copies in `.terrazzo/`, and they come back in step 2 as `color-mix(in srgb, var(--base) var(--opacity), transparent)`, keeping both links;
2. merges the `:root` and `:root.dark` blocks into single `light-dark(…)` declarations, so light and dark mode need no class switching, and adds the lifted colors;
3. appends box-shadow custom properties generated from `fx.tokens.json` by [`scripts/generate-shadow-vars.mjs`](./scripts/generate-shadow-vars.mjs);
4. writes each token's Figma description as a comment above its declaration, so `tokens.css` says when to use a token;
5. works out what a person can pick, as data: each accent in [`scripts/generate-accents.mjs`](./scripts/generate-accents.mjs), the `--but-primary` family pointed at that hue or drawn from any colour; each corner setting in [`scripts/generate-radius.mjs`](./scripts/generate-radius.mjs), the radius scale moved sharper or rounder; and each density in [`scripts/generate-density.mjs`](./scripts/generate-density.mjs), the control, row and bar heights moved shorter or taller, and the density padding step;
6. writes that data to `tokens/settings.json`, and appends it to `tokens.css` as an `:root[data-but-accent=…]`, `[data-but-ground=…]`, `[data-but-radius=…]` or `[data-but-density=…]` block for each choice but Figma's;
7. writes `tokens/tokens.json` in [`scripts/tokens-data.mjs`](./scripts/tokens-data.mjs): what each colour token comes to in light and in dark, and each length in px;
8. writes `tokens/accent-samples.json` in [`scripts/accent-samples.mjs`](./scripts/accent-samples.mjs): the any-colour accent for 25 picks, as a browser draws it.

Aliases stay aliases: a variable that points at another in Figma comes out as `var(--target)`, for sizes as well as colors.

### Token files

| File                               | Source                                                                                                                           | Consumed by                                      |
| ---------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------ |
| `tokens/json/core.tokens.json`     | `core` variable collection — sizes, spacing, radii, type, motion                                                                 | Terrazzo                                         |
| `tokens/json/semantic.tokens.json` | `semantic` variable collection — aliases onto ramps, with `light`/`dark` modes                                                   | Terrazzo                                         |
| `tokens/json/ramps.tokens.json`    | `ramps` variable collection — twelve steps per hue, and a3/a4 soft fills at one lightness and opacity, with `light`/`dark` modes | Terrazzo                                         |
| `tokens/json/fx.tokens.json`       | Figma **effect styles** — shadows                                                                                                | `generate-shadow-vars.mjs`                       |
| `components/*.tokens.json`         | Written by hand — each component's own values                                                                                    | Terrazzo                                         |
| `tokens/settings.json`             | The build — every accent, corner and density setting, as data                                                                    | Clients that can't read CSS                      |
| `tokens/tokens.json`               | The build — each colour for light and dark, each length in px                                                                    | The GPUI client, and clients that can't read CSS |
| `tokens/accent-samples.json`       | The build — the any-colour accent for 25 picks, as a browser draws it                                                            | GPUI's accent test                               |

### Pulling tokens from Figma

Exports use the [tokens-bruecke](https://github.com/tokens-bruecke/figma-plugin) CLI, the
same tool as the Figma plugin, in [DTCG 2025.10](https://www.designtokens.org/tr/2025.10/format/) format.
It has to be 3.12 or later: older versions skip colors that alias another with their own opacity.

Credentials go in a gitignored `.env` in `packages/but-ui`:

```bash
FIGMA_API_KEY=figd_…      # personal access token, must include the file_variables:read scope
FIGMA_FILE_KEY=…          # the design tokens Figma file
```

```bash
set -a && . ./.env && set +a
npx tokens-bruecke \
  -a "$FIGMA_API_KEY" \
  -f "$FIGMA_FILE_KEY" \
  -c figma-export.config.json \
  -o tokens/json \
  --split-by-collection
```

The config file pins the export settings the committed tokens were generated with — hex
colors, no scopes, no Figma metadata, effect styles as `fx`. Changing it rewrites every
token file, so leave it alone unless that is the intent.

Two gotchas:

- The Figma **variables REST API requires an Enterprise plan** and a token carrying the
  `file_variables:read` scope. Without it the export fails with `403`. Personal access
  tokens also expire every 90 days.
- Every export rewrites a `createdAt` stamp in each file, so a diff alone does not mean
  the tokens changed. Check with:

  ```bash
  git diff -U0 tokens/json | grep '^[+-]' | grep -v '^[+-][+-]' | grep -v createdAt
  ```

  No output means only timestamps moved: revert, there is nothing to change.

The plugin can also push the export from Figma as a pull request, with its **GitHub PR**
server. Point it at `gitbutlerapp/gitbutler`, base branch `master`, a branch of its own such
as `tokens-bruecke/update-tokens`, and file name `packages/but-ui/tokens/json` with
_Split collections into separate files_ on, plus the settings in
[`figma-export.config.json`](./figma-export.config.json). The PR carries only the JSON, so
check out its branch, run `pnpm build` and commit `tokens/tokens.css` before it can pass.

### Changing tokens

A token change is one pull request in this repo, made the usual way: export, `pnpm build`,
commit `tokens/json` and `tokens/tokens.css` together. In the same PR:

- CI's `pnpm check` rebuilds `tokens.css` and fails if the committed one is stale, and [`scripts/check-contrast.mjs`](./scripts/check-contrast.mjs) fails when a pair meant to be read stops reading in light or dark: text on its grounds at 4.5:1, marks and faint details at 3:1.
- `@gitbutler/but-ui-react`'s `check:tokens` fails on any `var(--…)` a component still reads but
  no stylesheet declares any more, so fix those components in that PR.

Removing or renaming a variable breaks whatever reads it, here and in every project that
pins this package. Projects outside the monorepo pick a change up when they move their pin.

There is no version to bump: `version` stays at 11.3.0, the last npm release, so peer
ranges like `^11.3.0` keep resolving.

## Colour ramps

Each hue is a ramp of twelve steps, in light and dark, made by [`scripts/generate-ramps.mjs`](./scripts/generate-ramps.mjs) on Radix Colors' curves (through dittoTones) and nudged until text and labels read. Each colour (not gray or a ground) also has `a3` and `a4`, the soft fill and its hover: the colour's own hue at one OKLCH lightness, as vivid as sRGB allows there, at one opacity, per mode (0.70 at 18% in light, green at 14% where its vivid hue reads loud, 0.85 at 16% in dark, and 8 points more for the hover). How much a tint shows is the lightness of the colour under the opacity, so every hue's tint weighs the same; tinted from each hue's own colour, blue and purple vanished on the dark ground and stood out on the light one. Every soft fill (`--but-*-soft` and its hover) is one of these, and `--but-neutral-soft` is the foreground at the same opacity in dark and 10% in light, where the dark foreground tints as much at less, so a badge, a soft button, a status note and a count draw the same tint, and the build checks their text over canvas, the darkest ground they meet, and on the hover over the page. An area (a banner, a callout, a tile) is a ground itself, so it takes `--but-*-surface` instead: steps 3 and 4 opaque, which stay clean on any ground. It writes `tokens/ramps.json`, which goes into 🍑 But UI's `ramps` collection and comes back with the export, so the generator decides the ramps, not Figma. `pnpm check` fails when `ramps.json` is older than the script, and [`scripts/check-ramps.mjs`](./scripts/check-ramps.mjs) fails when Figma's exported ramps and `ramps.json` disagree on any step, or one has a ramp the other hasn't, so an edit in Figma can't drift from the generator.

### Text, marks and fills

Each colour also has `text` and `mark`: the colour itself, moved only as far from the plain grounds (gray 1–3, and an outline button's hover) as text needs at 4.5:1 and a mark at 3:1. A mark is an icon, a dot, a switch or a light with no words beside it, never text. `--but-*-text` points at `text`, and `--but-*-mark` at `mark`. Text on a colour's soft fill or surface, which are darker than the plain grounds, takes `--but-*-soft-foreground`, step 11, which reads on those too.

A light mode fill under a white label (a solid button, a solid badge; step 9 and its hover, 10) reads by APCA, at Lc 70, rather than by WCAG 2's 4.5:1. Held to 4.5:1, teal and green had to darken until they looked muddy, as they can't be more colourful that dark on an sRGB screen. Lc 70 is halfway between that and Figma's own Lc 61: teal and green labels come to about 3.8:1 by WCAG 2. Each fill then takes most of the colour left at its lightness, which leaves its contrast as it is. Dark mode's fills, and amber's dark label, still read at 4.5:1. [`scripts/check-contrast.mjs`](./scripts/check-contrast.mjs) holds a label on a fill to 4.5:1, or to Lc 70 in light.

### How the grounds are made

A ground (Slate, Sage, Sand) is a gray with a tint, not a hue, so it's made differently from teal or red:

1. **The tint comes from Radix's own tinted gray, step by step.** Radix publishes slate, sage and sand as twelve-step ramps whose tint is tapered: almost none on the backgrounds (steps 1–3) and on body text (step 12), most around the lines and marks (steps 6–9). The generator takes each step's hue and chroma from there.
2. **The lightness comes from Gray, step by step.** Each step is moved to the luminance of the same step of Gray, by its OKLCH lightness, keeping the hue and chroma. So every pair the semantic names make reads exactly as well on a ground as on Gray, and switching ground changes the tint and nothing else.

How tinted each comes out, as OKLCH chroma (0 is gray):

| Light mode                     | Step 1, the page | Step 3, the canvas | Step 9, marks | Step 12, text |
| ------------------------------ | ---------------- | ------------------ | ------------- | ------------- |
| Slate                          | 0.000            | 0.003              | 0.016         | 0.009         |
| Sage                           | 0.002            | 0.003              | 0.010         | 0.012         |
| Sand                           | 0.001            | 0.002              | 0.010         | 0.008         |
| Tailwind stone, for comparison | 0.001            | 0.003              | 0.012         | 0.006         |

**Don't build a ground from one seed colour**, as the hues are. A ramp grown from a seed carries the seed's tint at about the same strength into every step: right for an accent, which should stay blue from light to dark, but on a ground it puts the marks' tint on the page, which then reads cream rather than gray. The first version did that, and its backgrounds were 3–10 times as tinted as Radix's. Judge a ground by its tint at each step, steps 1–3 and 12 above all, not by its strongest step.

To add one, add Radix's ramp name to `HUES` with `ground`, run the generator, put the new steps into Figma's `ramps` collection, export, and add it to `GROUNDS` in [`scripts/generate-grounds.mjs`](./scripts/generate-grounds.mjs). `check-ramps` fails until Figma has it, and `check-contrast` runs it with every accent.
