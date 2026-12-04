import type { ComponentProps, FC, ReactElement, ReactNode } from "react";
import { Button } from "./Button.tsx";
import { classes } from "./classes.ts";
import { Icon } from "./Icon.tsx";
import type { IconName } from "./iconNames.ts";
import styles from "./Tag.module.css";

/** How big a {@link Tag} is. */
export type TagSize =
	/** 20px, its label 12 semibold and its glyph 14px: a tag in a line of text or a row. */
	| "small"
	/** 28px, its label 13 semibold and its glyph 16px, a control's height: a tag in a
	 * {@link FilterInput}. */
	| "regular";

/**
 * A word or two picked into a filter, such as an area or a person: an outline Button's border
 * around its glyph and label, the glyph nearer the edge than words would be. Its body doesn't act,
 * so it has no hover. With `onRemove` it ends in a small ghost icon Button with a cross, close
 * after the label, the one part that presses, which takes it away.
 *
 * Not a `Badge`, which only labels, and not a `Button`, which acts with its whole body.
 *
 * @figma `removable=true` is the tag with `onRemove`, and `icon=true` the one with `icon`, set
 * nearer the edge. Its `glyph` slot holds that: an icon, or an `Avatar` at the label's size.
 * @see packages/but-ui/design/components/filter-inputs.md
 * @import import { Tag } from "@gitbutler/but-ui-react/Tag.tsx";
 */
export const Tag: FC<
	{
		label: ReactNode;
		/** Its glyph: an icon's name, drawn at the label's size, or an element of its own. */
		icon?: IconName | ReactElement;
		size?: TagSize;
		/** Takes the tag away; shows the cross that does. */
		onRemove?: () => void;
		/** What the cross says to a screen reader: "Remove crates/but-gpui". */
		removeLabel?: string;
	} & ComponentProps<"span">
> = ({ label, icon, size = "regular", onRemove, removeLabel, className, ...props }) => (
	<span
		{...props}
		className={classes(
			styles.tag,
			styles[size],
			onRemove !== undefined && styles.removable,
			icon !== undefined && styles.glyphed,
			size === "small" ? "text-12" : "text-13",
			"text-semibold",
			className,
		)}
	>
		{icon !== undefined && (
			<span className={styles.glyph}>
				{typeof icon === "string" ? <Icon name={icon} size={size === "small" ? 14 : 16} /> : icon}
			</span>
		)}
		<span className={styles.end}>
			<span className={styles.label}>{label}</span>
			{onRemove !== undefined && (
				<Button
					variant="ghost"
					size="small"
					iconOnly
					aria-label={removeLabel ?? "Remove"}
					onClick={onRemove}
				>
					<Icon name="cross" size={14} />
				</Button>
			)}
		</span>
	</span>
);
