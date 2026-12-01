import type { ComponentProps, FC } from "react";
import { classes } from "./classes.ts";
import { Icon } from "./Icon.tsx";
import type { IconName } from "./iconNames.ts";
import styles from "./MetaPart.module.css";

/** The colour of a {@link MetaPart}, which says whose move it is. */
export type MetaPartTone = "neutral" | "green" | "amber" | "blue" | "red" | "purple";

/** Where a {@link MetaPart}'s words give way when the line runs out of room. */
export type MetaPartCut = "end" | "middle";

type Props = {
	/** The glyph that leads the part and says what it is about. */
	icon: IconName;
	/** @default "neutral" */
	tone?: MetaPartTone;
	/** Makes the part a link to what it describes, its words underlined in dots. */
	href?: string;
	/**
	 * `middle` keeps the end of words that are a path, its last folder, and cuts before it:
	 * "~/Documents/…/gitbutler". Only plain text is cut there; anything else is cut at its end.
	 * @default "end"
	 */
	cut?: MetaPartCut;
} & Omit<ComponentProps<"a">, "href">;

/**
 * One part of a meta line, as 🍑 But UI's MetaPart draws it: a glyph, then the words, in a header's
 * meta line or a row's where {@link MetaCount} has no type for what the part says, such as "2 PRs
 * · 1 failing", "CLI 0.2.1662 outdated" or "Needs force push". Amber is work waiting on you, blue is
 * work to send, green is a state that is fine, red is something that failed, purple work that
 * has landed, "In master" or a merged pull request; neutral is the rest, an agent at work and a
 * branch it follows among them.
 *
 * A part that opens what it describes takes `href`, and only then is it underlined, dotted, in its
 * own colour; a part that only explains on hover is a plain part in a `Tooltip`. Wrap the words a
 * narrow pane can do without in {@link MetaWord}, so "2 PRs · 1 failing" reads "2 · 1" there.
 *
 * @figma `type` picks one of the parts the meta lines note describes, with its glyph, colour and
 * words; several wrap a MetaCount. `width=narrow` is a pane under 640px. `agent-working` and
 * `agent-waiting` are two of those. `pr-open`, `pr-draft`, `pr-merged` and `pr-closed` name a pull
 * request where the page doesn't show it in a tab, as a branch in a list of branches; `path` is
 * `cut="middle"`.
 * @see packages/but-ui/design/components/meta-lines.md
 * @import import { MetaPart } from "@gitbutler/but-ui-react/MetaPart.tsx";
 */
export const MetaPart: FC<Props> = ({
	icon,
	tone = "neutral",
	href,
	cut = "end",
	children,
	...props
}) => {
	const className = classes(
		props.className,
		"text-13",
		styles.part,
		styles[tone],
		cut === "middle" && styles.cut,
	);
	const content = (
		<>
			<Icon name={icon} size={14} className={styles.glyph} />
			{cut === "middle" && typeof children === "string" ? (
				<MiddleCut text={children} />
			) : (
				<span className={styles.words}>{children}</span>
			)}
		</>
	);
	return href !== undefined ? (
		<a {...props} href={href} className={classes(className, styles.link)}>
			{content}
		</a>
	) : (
		<span {...(props as ComponentProps<"span">)} className={className}>
			{content}
		</span>
	);
};

/**
 * `text` cut in its middle when it runs out of room: its head gives way, its last folder stays.
 * Text with no folder in it keeps its second half. The two halves read as one to a screen reader.
 */
const MiddleCut: FC<{ text: string }> = ({ text }) => {
	const slash = text.lastIndexOf("/", text.length - 2);
	const at = slash > 0 ? slash : Math.ceil(text.length / 2);
	return (
		<span className={styles.middle}>
			<span className={styles.words}>{text.slice(0, at)}</span>
			<span className={styles.tail}>{text.slice(at)}</span>
		</span>
	);
};

/**
 * Words in a meta part that its glyph already says. A pane under 640px wide drops them, so
 * "↑ 2 unpushed" reads "↑ 2" as on a sidebar row; a screen reader still says them, and the part's
 * tooltip keeps the full story. The pane is the nearest size container: the host makes its page
 * pane one with `container-type: inline-size`, and without one the words always show.
 *
 * @import import { MetaWord } from "@gitbutler/but-ui-react/MetaPart.tsx";
 */
export const MetaWord: FC<ComponentProps<"span">> = (props) => (
	<span {...props} className={classes(props.className, styles.word)} />
);
