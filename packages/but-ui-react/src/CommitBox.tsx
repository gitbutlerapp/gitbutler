import { Button } from "./Button.tsx";
import { classes } from "./classes.ts";
import styles from "./CommitBox.module.css";
import { Icon } from "./Icon.tsx";
import { Select, type SelectItem } from "./Select.tsx";
import { Tooltip } from "./Tooltip.tsx";
import { useRef, type FC, type KeyboardEvent } from "react";
import { flushSync } from "react-dom";

/** @public */
export type CommitBoxProps = {
	/** Unfolded, to write the message in. */
	open: boolean;
	/** Commit unfolds it; Cancel and Escape fold it. */
	onOpenChange: (open: boolean) => void;
	/** The branch the commit goes to, a `value` in `branches`. */
	branch: string;
	/** Where the commit can go. A new branch is an item too, led by `plus`. */
	branches: ReadonlyArray<SelectItem<string>>;
	onBranchChange: (branch: string) => void;
	summary: string;
	onSummaryChange: (summary: string) => void;
	message: string;
	onMessageChange: (message: string) => void;
	/** Commits: the unfolded box's Commit, or ⌘↩ from anywhere in it. */
	onCommit: () => void;
	/** Writes the message with AI. Omit it to leave its button out. */
	onWrite?: () => void;
	/** The commit is being made. */
	busy?: boolean;
	className?: string;
};

/**
 * Where a commit is made, at the foot of the changes it takes. Folded, it's one line: the branch the
 * commit goes to, and Commit. Commit unfolds it, with the branch to pick, the summary and the
 * message, and Commit again, now where the pointer already is, makes the commit.
 *
 * The host picks what goes in, as with checkboxes on the {@link FileList} above, and folds the box
 * once the commit is made. With nothing picked it still commits: an empty commit is allowed.
 *
 * @figma `State=Unfolded` is `open`; `Folded` without.
 * @see packages/but-ui/design/foundations/emphasis.md
 * @import import { CommitBox } from "@gitbutler/but-ui-react/CommitBox.tsx";
 */
export const CommitBox: FC<CommitBoxProps> = ({
	open,
	onOpenChange,
	branch,
	branches,
	onBranchChange,
	summary,
	onSummaryChange,
	message,
	onMessageChange,
	onCommit,
	onWrite,
	busy = false,
	className,
}) => {
	const summaryRef = useRef<HTMLInputElement>(null);
	const messageRef = useRef<HTMLTextAreaElement>(null);
	const unfoldRef = useRef<HTMLButtonElement>(null);
	const branchLabel = branches.find((item) => item.value === branch)?.label ?? branch;

	// Focus follows the fold: what held it is gone once the box has changed.
	const unfold = () => {
		flushSync(() => onOpenChange(true));
		summaryRef.current?.focus();
	};
	const fold = () => {
		flushSync(() => onOpenChange(false));
		unfoldRef.current?.focus();
	};

	if (!open) {
		return (
			<div className={classes(styles.box, styles.folded, className)}>
				<Tooltip content={branchLabel} side="top">
					<span className={classes("text-13 text-semibold", styles.branch)}>
						<Icon name="branch" size={14} />
						<span className={styles.branchName}>{branchLabel}</span>
					</span>
				</Tooltip>
				<Button ref={unfoldRef} variant="pop" busy={busy} aria-expanded={false} onClick={unfold}>
					<Icon name="commit" />
					Commit changes
				</Button>
			</div>
		);
	}

	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		// The branch list is drawn elsewhere, but its keys come through here too; so do an input
		// method's, which are its own.
		if (event.nativeEvent.isComposing || event.defaultPrevented) return;
		if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)) return;
		if (event.key === "Escape") {
			event.preventDefault();
			event.stopPropagation();
			fold();
		} else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
			event.preventDefault();
			if (!busy) onCommit();
		} else if (event.key === "Enter" && event.target === summaryRef.current) {
			event.preventDefault();
			messageRef.current?.focus();
		}
	};

	return (
		// oxlint-disable-next-line jsx_a11y/no-static-element-interactions -- Shortcuts for the buttons in it.
		<div className={classes(styles.box, styles.unfolded, className)} onKeyDown={onKeyDown}>
			<Select
				aria-label="Commit to"
				items={branches}
				value={branch}
				onValueChange={(value) => {
					if (value !== null) onBranchChange(value);
				}}
			/>
			<div className={styles.text}>
				<div className={styles.summaryRow}>
					<input
						ref={summaryRef}
						className={classes("text-14 text-semibold", styles.summary)}
						aria-label="Commit summary"
						placeholder="Commit summary"
						value={summary}
						onChange={(event) => onSummaryChange(event.currentTarget.value)}
					/>
					{onWrite !== undefined && (
						<Tooltip content="Write the message with AI">
							<Button
								variant="ghost"
								iconOnly
								aria-label="Write the message with AI"
								onClick={onWrite}
							>
								<Icon name="ai-text" />
							</Button>
						</Tooltip>
					)}
				</div>
				<textarea
					ref={messageRef}
					className={classes("text-13", styles.message)}
					aria-label="Commit message"
					placeholder="Commit message (optional)"
					value={message}
					onChange={(event) => onMessageChange(event.currentTarget.value)}
				/>
			</div>
			<div className={styles.actions}>
				<Tooltip content="Close without committing" kbd="Escape">
					<Button variant="outline" onClick={fold}>
						Cancel
					</Button>
				</Tooltip>
				<Tooltip content={`Commit to ${branchLabel}`} kbd="Mod+Enter">
					<Button variant="pop" busy={busy} onClick={onCommit}>
						<Icon name="commit" />
						Commit changes
					</Button>
				</Tooltip>
			</div>
		</div>
	);
};
