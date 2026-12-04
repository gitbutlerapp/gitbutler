import type { ComponentProps, FC, ReactNode } from "react";
import { Button } from "./Button.tsx";
import { classes } from "./classes.ts";
import { FieldControlWithIcon } from "./Field.tsx";
import styles from "./FilterInput.module.css";
import { Icon } from "./Icon.tsx";
import { Menu } from "./Menu.tsx";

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
 * `menu` adds a ghost button after the field, with the mixer glyph, whose {@link Menu} picks what
 * the list shows: whose branches, how recent, by their pull request. It stays pressed while
 * `narrowed`, those picks leaving some of the list out. The field leads with the filter glyph,
 * for words typed, and the menu takes the mixer, so the two never show one glyph for two things.
 *
 * @figma `Variant=Filters` is the field with `tags`; `Empty` without. `menu` shows the button; set
 * its `state=pressed` for `narrowed`. The frame's padding is the host's.
 * @see packages/but-ui/design/components/filter-inputs.md
 * @import import { FilterInput } from "@gitbutler/but-ui-react/FilterInput.tsx";
 */
export const FilterInput: FC<
	{
		/** The filters picked, as small `Tag`s at `size="regular"`, each with its `onRemove`. */
		tags?: ReactNode;
		/** Clears every filter in `tags`; shows the button that does. */
		onClearAll?: () => void;
		/** The rows of the menu after the field, `MenuRadioGroup`s of what the list shows. */
		menu?: ReactNode;
		/** Names the menu and its button, as "Branch filters". */
		menuLabel?: string;
		/** The menu's picks leave some of the list out: its button stays pressed. */
		narrowed?: boolean;
	} & ComponentProps<"input">
> = ({ tags, onClearAll, menu, menuLabel = "Filters", narrowed = false, className, ...props }) => {
	const filtered = tags !== undefined && tags !== null && tags !== false;
	const field = <FieldControlWithIcon {...props} type="search" icon={<Icon name="filter" />} />;
	return (
		<div className={classes(styles.filterInput, className)}>
			{menu === undefined ? (
				field
			) : (
				<div className={styles.field}>
					{field}
					<Menu
						aria-label={menuLabel}
						align="end"
						trigger={
							<Button
								variant="ghost"
								iconOnly
								aria-label={menuLabel}
								data-pressed={narrowed || undefined}
							>
								<Icon name="mixer" />
							</Button>
						}
					>
						{menu}
					</Menu>
				</div>
			)}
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
