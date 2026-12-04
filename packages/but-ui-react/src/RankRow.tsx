import { mergeProps, useRender } from "@base-ui/react";
import type { ComponentProps, FC, ReactNode } from "react";
import { classes } from "./classes.ts";
import styles from "./RankRow.module.css";

/** Which column a figure, and the caption over it, stands in: 40px for a count, 48px for a time. */
export type RankColumn = "count" | "time";

/**
 * A row of a ranked list, as an overview's People, Where it merged, Largest and Releases: its
 * glyph in `lead`, its label, and in `end` what measures it, a {@link RankBar} for its share of
 * the largest and a {@link RankFigure} per figure, in the order the {@link RankHeading} over the
 * list captions them. Pressing it picks it as a filter on what the overview shows.
 *
 * Selected, it takes the quiet fill, or the solid one while its list holds the selection focus
 * (`data-selection-focused="true"` on an element around the rows, as for `FileList`), and its
 * bar, figures and glyph turn with it. Its fill is only ever the selection or the hover, never
 * its share. It is a button by default.
 *
 * An `Icon` in `lead` is drawn at 14, as the sidebar's rows draw theirs, whatever it's given; an
 * `Avatar` keeps its own size.
 *
 * @figma `state=selected` is the fill a focused list shows; `selected-inactive` the quiet one. An
 * icon put in the `lead` slot is resized to 14 by hand, as a slot can't size what goes in it.
 * @see packages/but-ui/design/components/ranked-lists.md
 * @import import { RankRow } from "@gitbutler/but-ui-react/RankRow.tsx";
 */
export const RankRow: FC<
	{
		label: ReactNode;
		/** The row's glyph: an `Avatar` for a person, the `folder` `Icon` for an area, the `pr` or
		 * `tag` `Icon` for a pull request or a release. */
		lead?: ReactNode;
		/** What measures the row, in its columns: an author's `Avatar`, a `RankBar`, then each
		 * `RankFigure`. */
		end?: ReactNode;
		/** A picked filter: the quiet fill, or the solid one while the list holds the selection focus. */
		selected?: boolean;
	} & useRender.ComponentProps<"button">
> = ({ label, lead, end, selected = false, render, ...props }) =>
	useRender({
		// oxlint-disable-next-line jsx_a11y/control-has-associated-label -- Labelled by its children.
		render: render ?? <button type="button" aria-pressed={selected} />,
		state: { selected },
		props: mergeProps<"button">(props, {
			className: styles.row,
			children: (
				<>
					{lead !== undefined && <span className={styles.lead}>{lead}</span>}
					<span className={classes("text-13", styles.label)}>{label}</span>
					{end !== undefined && <span className={styles.end}>{end}</span>}
				</>
			),
		}),
	});

/**
 * The heading over a ranked list: the list's `title`, and in `end` what its columns hold, a
 * {@link RankCaption} over each column of figures, in the rows' order and widths, so each caption
 * ends where its figures end. Or one caption for the whole list, or a small ghost Clear `Button`
 * while a filter on it is picked. It only names the list: no hover, no selection, no glyph.
 *
 * @see packages/but-ui/design/components/ranked-lists.md
 * @import import { RankHeading } from "@gitbutler/but-ui-react/RankRow.tsx";
 */
export const RankHeading: FC<
	{ title: ReactNode; end?: ReactNode } & Omit<ComponentProps<"div">, "title">
> = ({ title, end, className, ...props }) => (
	<div {...props} className={classes(styles.heading, className)}>
		<span className={classes("text-12", "text-semibold", styles.title)}>{title}</span>
		{end !== undefined && <span className={styles.end}>{end}</span>}
	</div>
);

/**
 * What one column of a ranked list counts, in a {@link RankHeading}'s `end`: flush right over its
 * column and as wide as the {@link RankFigure}s under it, so it ends where they end. A caption
 * for the whole list, as Releases' "41 this month", grows past its column.
 *
 * @figma `column=time` is 48px, over a time; `count` is 40px.
 * @see packages/but-ui/design/components/ranked-lists.md
 * @import import { RankCaption } from "@gitbutler/but-ui-react/RankRow.tsx";
 */
export const RankCaption: FC<
	{ caption: ReactNode; column?: RankColumn } & ComponentProps<"span">
> = ({ caption, column = "count", className, ...props }) => (
	<span
		{...props}
		className={classes("text-11", styles.caption, column === "time" && styles.time, className)}
	>
		{caption}
	</span>
);

/**
 * A figure at a {@link RankRow}'s end, a count or a time, flush right in a column of its own so
 * it lines up with the rows above and below and with the {@link RankCaption} over it.
 *
 * @figma `column=time` is 48px, for a time; `count` is 40px. `state=selected` is how it reads in a
 * row with the solid fill.
 * @see packages/but-ui/design/components/ranked-lists.md
 * @import import { RankFigure } from "@gitbutler/but-ui-react/RankRow.tsx";
 */
export const RankFigure: FC<{ value: ReactNode; column?: RankColumn } & ComponentProps<"span">> = ({
	value,
	column = "count",
	className,
	...props
}) => (
	<span
		{...props}
		className={classes("text-12", styles.figure, column === "time" && styles.time, className)}
	>
		{value}
	</span>
);

/**
 * A row's share of the largest in its list, as a 72px track with its fill, in a
 * {@link RankRow}'s `end` before its figures. The figure beside it says the number, so the bar
 * says nothing to a screen reader.
 *
 * @figma `share` is in tenths, rounded; code draws it exactly. `state=selected` is how it reads
 * in a row with the solid fill.
 * @see packages/but-ui/design/components/ranked-lists.md
 * @import import { RankBar } from "@gitbutler/but-ui-react/RankRow.tsx";
 */
export const RankBar: FC<
	{
		/** The row's share of the largest, from 0 to 100. */
		share: number;
	} & ComponentProps<"span">
> = ({ share, className, ...props }) => (
	<span {...props} aria-hidden className={classes(styles.bar, className)}>
		<span className={styles.fill} style={{ inlineSize: `${Math.min(100, Math.max(0, share))}%` }} />
	</span>
);
