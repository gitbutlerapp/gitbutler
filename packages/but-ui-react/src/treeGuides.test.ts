import { describe, expect, test } from "vitest";
import { pointedGroup, treeGuides } from "./treeGuides.ts";

describe("treeGuides", () => {
	test("a top-level row has no guides", () => {
		expect(treeGuides([{ depth: 0 }, { depth: 0 }])).toEqual([[], []]);
	});

	test("the last row under its parent ends its guide", () => {
		expect(treeGuides([{ depth: 0 }, { depth: 1 }, { depth: 1 }])).toEqual([
			[],
			["line"],
			["last"],
		]);
	});

	test("a level that has ended draws nothing under the last row", () => {
		// repo › worktree › branch › commit, then a second worktree with a branch.
		expect(
			treeGuides([
				{ depth: 0 },
				{ depth: 1 },
				{ depth: 2 },
				{ depth: 3 },
				{ depth: 3 },
				{ depth: 1 },
				{ depth: 2 },
			]),
		).toEqual([
			[],
			["line"],
			["line", "last"],
			["line", "none", "line"],
			["line", "none", "last"],
			["last"],
			["none", "last"],
		]);
	});

	test("a shallower row ends the levels under it", () => {
		expect(treeGuides([{ depth: 1 }, { depth: 2 }, { depth: 1 }, { depth: 2 }])).toEqual([
			["line"],
			["line", "last"],
			["last"],
			["none", "last"],
		]);
	});

	test("a chained row sits on its parent's line, which ends at the last one", () => {
		// A stack's caption, its branches on its line, and the commits of the middle one hanging off
		// that branch's guide.
		expect(
			treeGuides([
				{ depth: 0 },
				{ depth: 1, chained: true },
				{ depth: 1, chained: true },
				{ depth: 2 },
				{ depth: 2 },
				{ depth: 1, chained: true },
				{ depth: 0 },
			]),
		).toEqual([[], ["node"], ["node"], ["line", "line"], ["line", "last"], ["nodeLast"], []]);
	});
});

describe("pointedGroup", () => {
	// repo › worktree › branch › two commits, then a second branch, then a second worktree.
	const rows = [
		{ depth: 0 },
		{ depth: 1 },
		{ depth: 2 },
		{ depth: 3 },
		{ depth: 3 },
		{ depth: 2 },
		{ depth: 1 },
	];

	test("nothing pointed lights nothing", () => {
		expect(pointedGroup(rows, undefined)).toEqual(rows.map(() => undefined));
	});

	test("an open row lights the rows under it", () => {
		expect(pointedGroup(rows, 2)).toEqual([
			undefined,
			undefined,
			undefined,
			2,
			2,
			undefined,
			undefined,
		]);
	});

	test("a row that isn't open lights the rows beside it, and the rows under those", () => {
		expect(pointedGroup(rows, 5)).toEqual([undefined, undefined, 1, 1, 1, 1, undefined]);
		expect(pointedGroup(rows, 3)).toEqual([
			undefined,
			undefined,
			undefined,
			2,
			2,
			undefined,
			undefined,
		]);
	});

	test("a top-level row that isn't open lights nothing", () => {
		expect(pointedGroup([{ depth: 0 }, { depth: 0 }], 0)).toEqual([undefined, undefined]);
	});
});
