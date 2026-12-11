import type { HotkeySequence } from "@tanstack/react-hotkeys";
import type { ComponentProps, FC, ReactNode } from "react";
import { classes } from "./classes.ts";
import { Icon } from "./Icon.tsx";
import type { IconName } from "./iconNames.ts";
import { Kbd } from "./Kbd.tsx";
import styles from "./StatusBar.module.css";

type StatusBarProps = {
	/** What needs attention: notes, a {@link StatusAlert}, a {@link StatusLocation}, a {@link StatusText}; or, while something is under way, one {@link StatusOperation}. */
	start?: ReactNode;
	/** What you can do: {@link StatusHint}s for the selection, then a note that opens the commands, then at most one small outline `Button` the window offers on its own, as "Build and restart" in a dev build. */
	end?: ReactNode;
} & Omit<ComponentProps<"footer">, "children">;

/**
 * The window's footer, as 🍑 But UI's StatusBar draws it: what needs attention at the start, what
 * you can do at the end. The start holds "Fetched 2m ago", then a {@link StatusAlert} with the
 * conflicts, then the other notes (1 unread, CI failed), then a {@link StatusLocation} or a
 * {@link StatusText}. While a drag, a cut or an operation is under way it holds a
 * {@link StatusOperation} instead. The end holds the keys, then ⌘K Commands, then, only when the
 * window has one of its own, a small outline `Button` (Build and restart in a dev build).
 *
 * A note that doesn't fit drops whole from the end of the start, so put them in the order they
 * matter. An operation doesn't drop: its subject and place are ellipsed instead.
 *
 * A failed fetch replaces "Fetched" with a warning {@link StatusNote}, "Couldn't fetch": it waits on
 * a retry, nothing is broken.
 *
 * @figma The GPUI client draws it with `status_bar` in `crates/but-ui-gpui/src/status_bar.rs`.
 * @import import { StatusBar } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusBar: FC<StatusBarProps> = ({ start, end, ...props }) => (
	<footer {...props} className={classes(props.className, styles.bar)}>
		<div className={styles.start}>{start}</div>
		{end !== undefined && <div className={styles.end}>{end}</div>}
	</footer>
);

type StatusNoteProps = {
	/**
	 * `warning` for what waits on you: what an action would leave conflicted (With conflicts, while
	 * committing or amending), the counts in a {@link StatusAlert}, and a fetch to try again
	 * (Couldn't fetch). `danger` for something broken (CI failed). @default "default"
	 */
	tone?: "default" | "warning" | "danger";
	/** The glyph before the label. */
	icon?: IconName;
	/** The glyph after the label. */
	iconEnd?: IconName;
} & ComponentProps<"button">;

/**
 * A footer button: quiet text/3 at rest, text/2 under the pointer, so the bar stays calm until
 * something needs attention.
 * The default tone is for status and the ways in (Fetched 2m ago, 1 unread, ⌘K Commands);
 * `warning` takes the warning colour's soft fill, as a badge does, for what an action would leave
 * conflicted, never danger; `danger` takes danger's. Its label states a count and what it is, never a verb.
 *
 * With an `icon` and no children it's the glyph alone, square, and its `aria-label` says what the
 * label would have.
 *
 * @import import { StatusNote } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusNote: FC<StatusNoteProps> = ({
	tone = "default",
	icon,
	iconEnd,
	children,
	...props
}) => (
	<button
		type="button"
		{...props}
		className={classes(
			props.className,
			"text-12",
			styles.note,
			children == null && iconEnd === undefined && styles.iconOnly,
			tone === "warning" && styles.warning,
			tone === "danger" && styles.danger,
		)}
	>
		{icon !== undefined && <Icon name={icon} size={14} />}
		{children}
		{iconEnd !== undefined && <Icon name={iconEnd} size={14} />}
	</button>
);

/**
 * What needs resolving, behind one warning glyph in the warning note's soft fill so its counts
 * read as one thing to do: the conflicts, in amber, since they wait on the user rather than having
 * failed. Its children are
 * warning {@link StatusNote}s, one per place, as "3 commits" and "2 uncommitted
 * files". Leave out a note whose count is 0, and the whole alert when both are.
 *
 * @import import { StatusAlert } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusAlert: FC<ComponentProps<"span">> = ({ children, ...props }) => (
	<span {...props} className={classes(props.className, styles.alert)}>
		{/* oxlint-disable-next-line jsx_a11y/prefer-tag-over-role -- A glyph with a name, not a picture with a source. */}
		<span role="img" aria-label="Conflicts" className={styles.badge}>
			<Icon name="warning" size={14} />
		</span>
		{children}
	</span>
);

type StatusLocationProps = {
	/** @default "Editing in" */
	verb?: ReactNode;
	/** The worktree's name, as "Main worktree" or "feature-x", never a path. */
	place: ReactNode;
} & Omit<ComponentProps<"span">, "children">;

/**
 * Where edits land: the worktree the workspace writes to, last in the start after the notes.
 *
 * @import import { StatusLocation } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusLocation: FC<StatusLocationProps> = ({
	verb = "Editing in",
	place,
	...props
}) => (
	<span {...props} className={classes(props.className, "text-12", styles.location)}>
		<Icon name="edit" size={14} />
		{verb}
		<Icon name="folder" size={14} />
		{place}
	</span>
);

/**
 * Plain words in the start of a {@link StatusBar}, quiet text/3 that isn't a way in: where you are
 * as you step through something, as "File 12 of 36" while going through a diff's files.
 *
 * @import import { StatusText } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusText: FC<ComponentProps<"span">> = (props) => (
	<span {...props} className={classes(props.className, "text-12", styles.text)} />
);

type StatusHintProps = {
	// Not `Hotkey`, for the reason Kbd gives.
	hotkey: string | HotkeySequence;
} & ComponentProps<"span">;

/**
 * A key and what it does, in the end of a {@link StatusBar}. It isn't clickable: the key is the
 * way in. The first hint is the state's own keys (↵ Drop here, ⎋ Cancel while moving), then the
 * selection's; undo names the last action, as "⌘Z Undo move commit".
 *
 * @import import { StatusHint } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusHint: FC<StatusHintProps> = ({ hotkey, children, ...props }) => (
	<span {...props} className={classes(props.className, "text-12", styles.hint)}>
		<Kbd hotkey={hotkey} />
		{children}
	</span>
);

/** What a {@link StatusOperation} does to what it takes. */
export type StatusOperationKind = "move" | "squash" | "amend" | "commit" | "cherry-pick" | "cut";

const operations: Record<StatusOperationKind, { icon: IconName; verb: string }> = {
	move: { icon: "arrow-right", verb: "Moving" },
	squash: { icon: "absorb", verb: "Squashing" },
	amend: { icon: "absorb", verb: "Amending" },
	commit: { icon: "plus", verb: "Committing" },
	"cherry-pick": { icon: "copy", verb: "Cherry-picking" },
	cut: { icon: "cut", verb: "Cut" },
};

type StatusOperationProps = {
	/** @default "move" */
	op?: StatusOperationKind;
	/** The app's own words in place of the op's verb, for what no kind names: a mode, as "Arranging tiles", a selection, as "2 commits selected", or other work under way, as "Pushing main…". The op's glyph goes with it; give `icon` for one, or none. */
	verb?: ReactNode;
	/** The glyph before `verb`. */
	icon?: IconName;
	/** What the operation takes: one commit by its title, several as "3 commits", a branch, file or worktree by its name. Commit and amend have none, as the composer shows what they take. */
	subject?: ReactNode;
	/** The glyph before the subject, as `commit` or `branch`. */
	subjectIcon?: IconName;
	/** Where it lands, relative to the place: "to the top of", "below", "above", "into", "to a new branch below", "to a new stack". */
	where?: ReactNode;
	/** What it lands on or by, as a commit's title or a branch's name. */
	place?: ReactNode;
	/** The glyph before the place. */
	placeIcon?: IconName;
	/** The operation has been asked for and is under way: a clock, and every word in text/2. */
	running?: boolean;
	/** How long a running operation has taken, once that's noticeable, as "3s". */
	elapsed?: ReactNode;
} & Omit<ComponentProps<"span">, "children">;

/**
 * What's under way, in the start of a {@link StatusBar} in place of its notes: what a drag, a cut
 * or a running operation does. The operation's glyph and verb come first in text/pop, then what it
 * takes and where it lands in text/2, as "→ Moving · ⟜ Add test file 18 · to the top of ·
 * ⑂ pl-branch-3". Once asked for it's `running`: a clock in place of the glyph, the verb in text/2
 * too, and the time taken in text/3 once it's noticeable.
 *
 * The subject and the place give way first when the bar runs out of room, each ellipsed on its own.
 *
 * A mode, a selection or other work under way that no `op` names says it in its own `verb`, as
 * "Arranging tiles", "⟜ 2 commits selected" with what to do with them as the subject, or a running
 * "Pushing main…" with "· 2 more" where the place would go.
 *
 * @import import { StatusOperation } from "@gitbutler/but-ui-react/StatusBar.tsx";
 */
export const StatusOperation: FC<StatusOperationProps> = ({
	op = "move",
	verb: ownVerb,
	icon: ownIcon,
	subject,
	subjectIcon,
	where,
	place,
	placeIcon,
	running = false,
	elapsed,
	...props
}) => {
	const kind = operations[op];
	const icon = ownVerb === undefined ? kind.icon : ownIcon;
	const verb = ownVerb ?? kind.verb;
	return (
		<span
			{...props}
			className={classes(props.className, "text-12", styles.operation, running && styles.running)}
		>
			{running ? (
				<Icon name="clock" size={14} className={styles.op} />
			) : (
				icon !== undefined && <Icon name={icon} size={14} className={styles.op} />
			)}
			<span className={styles.op}>{verb}</span>
			{subjectIcon !== undefined && <Icon name={subjectIcon} size={14} />}
			{subject !== undefined && <span className={styles.name}>{subject}</span>}
			{where !== undefined && <span>{where}</span>}
			{placeIcon !== undefined && <Icon name={placeIcon} size={14} />}
			{place !== undefined && <span className={styles.name}>{place}</span>}
			{running && elapsed !== undefined && <span className={styles.elapsed}>{elapsed}</span>}
		</span>
	);
};
