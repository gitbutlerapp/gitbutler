import type { ReactNode } from "react";
import styles from "./marked.module.css";

/** What a filter found in a piece of text, as `[start, end)` offsets into it, in order. */
export type Ranges = ReadonlyArray<readonly [start: number, end: number]>;

/** `text` with the letters `found` covers underlined; `offset` is where `text` starts in what was
 * matched. */
export const marked = (text: string, found: Ranges | undefined, offset = 0): ReactNode => {
	if (found === undefined || found.length === 0) return text;
	const parts: Array<ReactNode> = [];
	let at = 0;
	for (const [start, end] of found) {
		const [from, to] = [Math.max(start - offset, at), Math.min(end - offset, text.length)];
		if (to <= from) continue;
		if (from > at) parts.push(text.slice(at, from));
		parts.push(
			<span key={from} className={styles.match}>
				{text.slice(from, to)}
			</span>,
		);
		at = to;
	}
	if (at < text.length) parts.push(text.slice(at));
	return parts;
};
