import { Radio as BaseRadio } from "@base-ui/react";
import { useId, type ComponentProps, type FC, type ReactNode } from "react";
import { classes } from "./classes.ts";
import { Icon } from "./Icon.tsx";
import styles from "./SelectableCard.module.css";

/**
 * A card picked from several, as a radio is: a picture of the choice (`children`), its `label` and
 * an optional `detail` beside it, and a tick in the primary at the end of that line while it's the
 * one picked, which also draws its edge in the primary. For choices a picture explains better than
 * words: a colour scheme shown in a small preview, an AI provider with its glyph.
 *
 * Cards go in Base UI's `RadioGroup`, which holds the value, so arrow keys move between them and a
 * screen reader says how many there are, as with {@link Radio}. The `label` names the card; the
 * picture is left out of its name.
 *
 * `disabled` fades the card to half and stops it answering; say why near the group.
 *
 * @figma `checked` draws the picked card, `disabled` the faded one, and `state` is default, hover
 * or focus. The picture goes in the Picture slot, the label in Label, and Detail, with its middot,
 * shows with Show detail.
 * @public
 * @import import { SelectableCard } from "@gitbutler/but-ui-react/SelectableCard.tsx";
 */
export const SelectableCard: FC<
	Omit<ComponentProps<typeof BaseRadio.Root>, "children"> & {
		/** What the choice is called, in one or two words. */
		label: ReactNode;
		/** A short note after the label, in the same grey after a middot: " · dark only". */
		detail?: ReactNode;
		/** The picture of the choice, filling the card's width above the label. */
		children?: ReactNode;
	}
> = ({ label, detail, children, className, ...props }) => {
	const labelId = useId();
	return (
		<BaseRadio.Root
			aria-labelledby={labelId}
			{...props}
			className={(state) =>
				classes(styles.card, typeof className === "function" ? className(state) : className)
			}
		>
			{children !== undefined && <span className={styles.picture}>{children}</span>}
			<span className={styles.footer}>
				<span className={classes(styles.label, "text-13")}>
					<span id={labelId}>{label}</span>
					{detail !== undefined && <span> · {detail}</span>}
				</span>
				<BaseRadio.Indicator className={styles.tick}>
					<Icon name="tick-circle-fill" />
				</BaseRadio.Indicator>
			</span>
		</BaseRadio.Root>
	);
};
