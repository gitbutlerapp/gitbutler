import styles from "./Button.module.css";
import { classes } from "./classes.ts";
import { Button as BaseButton } from "@base-ui/react/button";
import { Match } from "effect";
import type { FC, Ref } from "react";

/**
 * One solid button at most, for the act that finishes the surface's work: `pop`, or `danger-solid`
 * when that act destroys something. Everything else is quiet: `outline` on open ground, `ghost`
 * inside a container. The coloured outlines are a count's next step. See
 * `packages/but-ui/design/components/buttons.md`.
 *
 * @public
 */
export type ButtonVariant =
	/** Solid: the act that finishes the surface's work — Commit, Merge, Create pull request, a modal's answer. At most one per surface: if two things pop, neither does. */
	| "pop"
	/**
	 * The default. A ghost with an edge, for every other button on open ground, a view's other primary actions among them.
	 * Ranks equally with `ghost`: mixing the two in one group separates kinds of control (the PR
	 * toolbar outlines its Auto-merge toggle among ghost actions), never levels of importance.
	 */
	| "outline"
	/** `outline` for a button on an inverted ground — a selected row, not dark mode. */
	| "outline-inverted"
	/** Pop's place when the act that finishes the work destroys something: the answer to "Discard 3 files?". */
	| "danger-solid"
	/** `outline` in blue, for work to send: a branch's Push, with its unpushed count. */
	| "info"
	/** `outline` in amber, for work waiting on you: Update for what's behind, Resolve. */
	| "warning"
	/** `outline` in green, for what an agent or a check finished: Merge once it's green. */
	| "success"
	/** No ground, no border. For actions inside something already a container: a row, a toolbar, a popup. */
	| "ghost"
	/** `ghost` for a button on an inverted ground — a selected row, not dark mode. */
	| "ghost-inverted";
/** @public */
export type ButtonSize =
	/** The default, 28px: a form's buttons, a toolbar, a modal's footer. */
	| "regular"
	/** 24px: a row of buttons in a dense header, or beside a small `SegmentedControl` at its height. */
	| "medium"
	/** 20px: a button inside a row or a line of text, beside counts and badges. */
	| "small";

/** @public */
export type ButtonStyleProps = {
	variant?: ButtonVariant;
	size?: ButtonSize;
	iconOnly?: boolean;
	disableTransition?: boolean;
};

// oxlint-disable-next-line react/only-export-components -- The button and the styles other components borrow to look like one belong together.
export const getButtonClassName = ({
	variant = "outline",
	size = "regular",
	iconOnly = false,
	disableTransition = false,
}: ButtonStyleProps) =>
	classes(
		"text-semibold",
		styles.button,
		styles[variant],
		Match.value(size).pipe(
			Match.when("small", () => classes(styles.small, "text-12")),
			Match.when("medium", () => classes(styles.medium, "text-12")),
			Match.when("regular", () => classes(styles.regular, "text-13")),
			Match.exhaustive,
		),
		iconOnly && styles.iconOnly,
		disableTransition && styles.disableTransition,
	);

/** @public */
export type ButtonProps = BaseButton.Props & ButtonStyleProps & { ref?: Ref<HTMLElement> };

/**
 * The button: Base UI's, so `focusableWhenDisabled` and `render` work, styled by variant and size.
 * An icon goes in as a child, before or after the label, and so does a `Kbd variant="button"`; an
 * icon-only button takes `iconOnly` and needs an `aria-label`. It is `type="button"` unless told otherwise, so one inside a form doesn't
 * submit it by accident.
 *
 * To make another component look like a button — a toolbar item, a number field's stepper — give it
 * `getButtonClassName` instead; to make a Base UI trigger one, pass this as its `render`.
 *
 * @figma `state` is the drawing's only: hover is the button under the pointer, which the code
 * draws from CSS rather than a prop.
 * @see packages/but-ui/design/components/buttons.md
 * @see packages/but-ui/design/foundations/emphasis.md
 * @import import { Button } from "@gitbutler/but-ui-react/Button.tsx";
 */
export const Button: FC<ButtonProps> = ({
	variant,
	size,
	iconOnly,
	disableTransition,
	className,
	type = "button",
	...props
}) => {
	const own = getButtonClassName({ variant, size, iconOnly, disableTransition });
	return (
		<BaseButton
			{...props}
			type={type}
			className={
				typeof className === "function"
					? (state) => classes(own, className(state))
					: classes(own, className)
			}
		/>
	);
};
