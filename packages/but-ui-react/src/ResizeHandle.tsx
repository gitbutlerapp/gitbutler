import { classes } from "./classes.ts";
import type { FC } from "react";
import { Separator, type SeparatorProps } from "react-resizable-panels";
import styles from "./ResizeHandle.module.css";

/**
 * The hairline between resizable panels: its whole length thickens on hover and
 * darkens while dragged. It picks its own axis from the separator's
 * `aria-orientation`, so the same handle works in both horizontal and vertical
 * `Group`s. `grab="after"` puts the whole grab area past the hairline, for a
 * previous panel whose scrollbar meets it. `gap` draws no hairline at rest: the
 * handle is the space between panels set apart as cards.
 *
 * @import import { ResizeHandle } from "@gitbutler/but-ui-react/ResizeHandle.tsx";
 */
export const ResizeHandle: FC<SeparatorProps & { grab?: "after"; gap?: boolean }> = ({
	grab,
	gap,
	...p
}) => (
	<Separator
		{...p}
		className={classes(
			styles.resizeHandle,
			grab === "after" && styles.grabAfter,
			gap && styles.gap,
			p.className,
		)}
	/>
);
