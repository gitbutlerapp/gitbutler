import type { ComponentProps, FC, ReactNode } from "react";
import { Button } from "./Button.tsx";
import { classes } from "./classes.ts";
import { FieldControlWithIcon } from "./Field.tsx";
import styles from "./FilterInput.module.css";
import { Icon } from "./Icon.tsx";

/**
 * The field over a list that narrows it, with the filters picked elsewhere under it: a
 * {@link Tag} for each, as the area or person picked off an overview, each taken away by its
 * cross, then right after the last an outline button that clears them all. Without `tags` it
 * is the field alone. Past the field's width the tags and the button scroll sideways together,
 * fading out at either edge of the field while there's more past it.
 *
 * The field is the surface, so its placeholder says what it filters ("Filter commits") and an
 * `aria-label` names it.
 *
 * @figma `Variant=Filters` is the field with `tags`; `Empty` without. The frame's padding is the
 * host's.
 * @see packages/but-ui/design/components/filter-inputs.md
 * @import import { FilterInput } from "@gitbutler/but-ui-react/FilterInput.tsx";
 */
export const FilterInput: FC<
	{
		/** The filters picked, as small `Tag`s at `size="regular"`, each with its `onRemove`. */
		tags?: ReactNode;
		/** Clears every filter in `tags`; shows the button that does. */
		onClearAll?: () => void;
	} & ComponentProps<"input">
> = ({ tags, onClearAll, className, ...props }) => {
	const filtered = tags !== undefined && tags !== null && tags !== false;
	return (
		<div className={classes(styles.filterInput, className)}>
			<FieldControlWithIcon {...props} type="search" icon={<Icon name="filter" />} />
			{filtered && (
				<div className={styles.tags}>
					{tags}
					{onClearAll !== undefined && (
						<Button variant="outline" iconOnly aria-label="Clear all filters" onClick={onClearAll}>
							<Icon name="bin" />
						</Button>
					)}
				</div>
			)}
		</div>
	);
};
