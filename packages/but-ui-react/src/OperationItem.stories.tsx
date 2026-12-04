import { useState, type FC } from "react";
import { stories } from "../stories/stories.ts";
import type { IconName } from "./iconNames.ts";
import { GroupLabel, OperationItem, type OperationKind } from "./SidebarRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Sidebar/OperationItem",
	id: "components-operationitem",
	component: OperationItem,
	parameters: { design: { type: "figma", url: core("5913-4928") }, width: 376 },
});

/** An operation: what it did, and what it was done to. */
export const Default = meta.story({
	args: {
		title: "feat(but-gpui): the project's Shipped overview, in GPUI",
		icon: "commit",
		kind: "commit",
		iconTooltip: "Created a commit",
	},
});

/** The operation open beside the list: the quiet fill, or the solid one while the list has the keys. */
export const Selected = meta.story({
	parameters: { design: { type: "figma", url: core("5915-4638") } },
	args: {
		title: "feat(but-ui-gpui): Tag, FilterInput, ActivityChart and RankRow, as React's",
		icon: "absorb",
		kind: "rewrite",
		iconTooltip: "Amended a commit",
		selected: true,
	},
});

type Operation = readonly [IconName, OperationKind, string, boolean?];

const days: ReadonlyArray<readonly [string, ReadonlyArray<Operation>]> = [
	[
		"Today",
		[
			["absorb", "rewrite", "feat(but-ui-gpui): Tag, FilterInput, ActivityChart and RankRow"],
			["commit", "commit", "feat(but-gpui): the project's Shipped overview, in GPUI"],
			["arrow-line-down", "update", "9 commits from origin/master, 3 commits in your branches"],
			["undo", "discard", "feat(but-gpui): the project's Shipped overview, in GPUI"],
		],
	],
	[
		"Yesterday",
		[
			["commit", "commit", "feat(but-ui-react): RankRow and its parts, for ranked lists"],
			["branch", "branch", "but-ui-react-rank"],
		],
	],
	[
		"Wed, 2 Dec",
		[
			["commit", "commit", "docs(but-ui-react): give RowDivider a pantry page"],
			["bin", "discard", "Discarded changes", false],
			["camera", "snapshot", "Snapshot", false],
		],
	],
];

const History: FC = () => {
	const [picked, setPicked] = useState(
		"absorb feat(but-ui-gpui): Tag, FilterInput, ActivityChart and RankRow",
	);
	return (
		// A side list's rows, 2 apart, each day after the first 8 under the last: a list a day.
		<div data-selection-focused="true" style={{ display: "flex", flexDirection: "column", gap: 2 }}>
			{days.map(([day, operations], ix) => (
				<section
					key={day}
					aria-label={day}
					style={{ display: "flex", flexDirection: "column", gap: 2, paddingTop: ix > 0 ? 8 : 0 }}
				>
					<GroupLabel name={day} />
					<ul style={{ display: "flex", flexDirection: "column", gap: 2, margin: 0, padding: 0 }}>
						{operations.map(([icon, kind, title, said]) => (
							<OperationItem
								key={`${icon} ${title}`}
								render={<li />}
								icon={icon}
								kind={kind}
								title={title}
								said={said}
								selected={picked === `${icon} ${title}`}
								onClick={() => setPicked(`${icon} ${title}`)}
							/>
						))}
					</ul>
				</section>
			))}
		</div>
	);
};

/**
 * The project's Operations history: a day's operations under its label, each glyph tinted by what
 * it did, as an undone commit reads as a discard. Discarded changes and a snapshot say only their
 * names, quieter than the operations that name what they were done to. Press a row to select it.
 */
export const OperationsHistory = meta.story({
	parameters: { design: { type: "figma", url: core("5915-4644") }, width: 400 },
	render: () => <History />,
});
