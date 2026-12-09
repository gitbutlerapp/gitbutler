/**
 * How each level's guide draws on a tree's row, outermost first; a level left out is a `line`.
 * `line` runs on through the row; `last`, on the last row under its parent, turns into the row's
 * glyph and ends there; `none` on the rows under a `last` one, where that level has ended.
 *
 * A row on a chain, a stack's branch, is a `node` on its parent's guide, the last a `nodeLast`.
 * The rows draw them as `line` and `last`, with no mark on the line, which a dot would make read
 * as unread; the kinds keep saying which rows build on each other.
 */
export type Guides = ReadonlyArray<"line" | "last" | "none" | "node" | "nodeLast">;

/**
 * Each row's guides, worked out from the rows of a tree in the order they draw: how deep each sits
 * (`depth`, as the row takes it). A row can't see the rows after it, so a host works its guides
 * out here, from the rows it shows, rather than by hand. `chained` puts a row on its parent's line
 * as a node: a stack's branches, which build on each other. A branch's commits hang off its guide
 * with their own glyphs.
 *
 * @import import { treeGuides } from "@gitbutler/but-ui-react/treeGuides.ts";
 */
export const treeGuides = (
	rows: ReadonlyArray<{ depth: number; chained?: boolean }>,
): Array<Guides> => {
	// From the end: a row is last when no row at its depth follows before a shallower one.
	const last: Array<boolean> = [];
	const followed: Array<boolean> = [];
	for (let index = rows.length - 1; index >= 0; index--) {
		const { depth } = rows[index] ?? { depth: 0 };
		last[index] = followed[depth] !== true;
		followed.length = depth;
		followed[depth] = true;
	}
	// From the start: a level has ended under a row whose ancestor at the next depth was last.
	const ancestorLast: Array<boolean> = [];
	return rows.map(({ depth, chained = false }, index) => {
		const isLast = last[index] === true;
		const guides = Array.from({ length: depth }, (_, level) =>
			level < depth - 1
				? ancestorLast[level + 1] === true
					? "none"
					: "line"
				: isLast
					? chained
						? "nodeLast"
						: "last"
					: chained
						? "node"
						: "line",
		);
		ancestorLast.length = depth;
		ancestorLast[depth] = isLast;
		return guides;
	});
};

/**
 * The guide each row lights in a tree that shows its guides for one group at a time: the group
 * under the pointer, or the focused row's while the keys move the selection (`pointed`, an index
 * into `rows`). An open row's group is the rows under it; any other row's is the rows beside it,
 * under its parent. Each row of the group, and each row under those, lights the group's level;
 * the rest light none. A top-level row that isn't open has no group. Give each row its entry as
 * `litGuide`, and put `data-guides="pointer"` on the tree, which hides the guides that aren't lit.
 *
 * @import import { pointedGroup } from "@gitbutler/but-ui-react/treeGuides.ts";
 */
export const pointedGroup = (
	rows: ReadonlyArray<{ depth: number }>,
	pointed: number | undefined,
): Array<number | undefined> => {
	const lit = rows.map((): number | undefined => undefined);
	const row = pointed === undefined ? undefined : rows[pointed];
	if (pointed === undefined || row === undefined) return lit;
	const opens = (rows[pointed + 1]?.depth ?? 0) > row.depth;
	// The group's head: the open row itself, else the row it sits under.
	let head = pointed;
	if (!opens) {
		if (row.depth === 0) return lit;
		do head--;
		while (head >= 0 && (rows[head]?.depth ?? 0) >= row.depth);
	}
	const level = opens ? row.depth : row.depth - 1;
	for (let index = head + 1; index < rows.length; index++) {
		if ((rows[index]?.depth ?? 0) <= level) break;
		lit[index] = level;
	}
	return lit;
};
