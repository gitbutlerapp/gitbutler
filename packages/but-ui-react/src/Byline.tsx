import { Avatar } from "./Avatar.tsx";
import styles from "./Byline.module.css";
import { classes } from "./classes.ts";
import type { FC, ReactNode } from "react";

/** Someone a {@link Byline} names: what it calls them, and what their picture is drawn from. */
export type BylinePerson = {
	name: string;
	/** Their email or login, for their Gravatar photo and their colour, as `Avatar`'s `seed`. */
	seed: string;
	src?: string | null;
};

type Props = {
	author: BylinePerson;
	/** The agent that wrote what `author` committed, whose picture sits at the corner of theirs. */
	agent?: BylinePerson;
	/** When, as the host formats it: "18:34", "12.09.2026, 18:34". */
	time: ReactNode;
	className?: string;
};

/**
 * Who made something and when, as a commit's header says it: their picture, with the agent's small
 * at its corner when an agent wrote what they committed, then "Pavel Laptev with Claude at 18:34".
 * It leads a commit's meta line, and a branch's where a list of branches heads it.
 *
 * @figma `agent` picks none, or which agent's mark sits at the corner.
 * @see packages/but-ui/design/components/meta-lines.md
 * @import import { Byline } from "@gitbutler/but-ui-react/Byline.tsx";
 */
export const Byline: FC<Props> = ({ author, agent, time, className }) => (
	<span className={classes(className, "text-13", styles.byline)}>
		<span className={styles.picture}>
			<Avatar src={author.src} seed={author.seed} size={16} />
			{agent !== undefined && (
				<Avatar src={agent.src} seed={agent.seed} size={10} className={styles.agent} />
			)}
		</span>
		<span className={styles.words}>
			{author.name}
			{agent !== undefined && ` with ${agent.name}`} at {time}
		</span>
	</span>
);
