import { useState, type FC } from "react";
import { stories } from "../stories/stories.ts";
import { Avatar } from "./Avatar.tsx";
import { Button } from "./Button.tsx";
import { Icon } from "./Icon.tsx";
import { RankBar, RankCaption, RankFigure, RankHeading, RankRow } from "./RankRow.tsx";
import { MoreItem } from "./SidebarRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/RankRow",
	id: "components-rankrow",
	component: RankRow,
	parameters: { design: { type: "figma", url: core("5790-5030") }, width: 320 },
});

/** A person and their merges: a glyph, a label, a bar for their share and the figure. */
export const Default = meta.story({
	args: {
		lead: <Avatar src={null} seed="Pavel Laptev" />,
		label: "Pavel Laptev",
		end: (
			<>
				<RankBar share={100} />
				<RankFigure value="96" />
			</>
		),
	},
});

const people = [
	["Pavel Laptev", 96],
	["Kiril Videlov", 88],
	["David Pedersen", 71],
	["Jonathan Tan", 24],
	["Juan Ibiapina", 18],
] as const;

const PeopleList: FC = () => {
	const [picked, setPicked] = useState<string | null>("Pavel Laptev");
	const most = people[0][1];
	return (
		<div data-selection-focused="true">
			<RankHeading
				title="People"
				end={
					picked === null ? (
						<RankCaption caption="merges" />
					) : (
						<Button variant="ghost" size="small" onClick={() => setPicked(null)}>
							Clear
						</Button>
					)
				}
			/>
			{people.map(([name, merges]) => (
				<RankRow
					key={name}
					lead={<Avatar src={null} seed={name} />}
					label={name}
					selected={picked === name}
					onClick={() => setPicked(picked === name ? null : name)}
					end={
						<>
							<RankBar share={(merges / most) * 100} />
							<RankFigure value={merges} />
						</>
					}
				/>
			))}
			<MoreItem label="Show all 12" />
		</div>
	);
};

const areas = [
	["crates/but-gpui", 96],
	["packages/but-ui-react", 41],
	["packages/but-ui", 33],
	["crates/but", 9],
	["Top level", 6],
] as const;

const WhereItMergedList: FC = () => (
	<div>
		<RankHeading title="Where it merged" end={<RankCaption caption="merges" />} />
		{areas.map(([area, merges], index) => (
			<RankRow
				key={area}
				lead={<Icon name="folder" />}
				label={area}
				selected={index === 0}
				end={
					<>
						<RankBar share={(merges / areas[0][1]) * 100} />
						<RankFigure value={merges} />
					</>
				}
			/>
		))}
		<MoreItem label="Show all 17" />
	</div>
);

const largest = [
	["feat(but-gpui): the navigator's rows are SidebarRows", "Pavel Laptev", 95, "4.7d"],
	["Hidden projects scroll with the cards", "Pavel Laptev", 28, "3h"],
	["The Terminals drawer drags from its edge", "Pavel Laptev", 26, "1.1d"],
] as const;

const LargestList: FC = () => (
	<div>
		<RankHeading
			title="Largest"
			end={
				<>
					<RankCaption caption="commits" />
					<RankCaption caption="to merge" column="time" />
				</>
			}
		/>
		{largest.map(([title, author, commits, took]) => (
			<RankRow
				key={title}
				lead={<Icon name="pr" />}
				label={title}
				end={
					<>
						<Avatar src={null} seed={author} />
						<RankFigure value={commits} />
						<RankFigure value={took} column="time" />
					</>
				}
			/>
		))}
	</div>
);

const releases = [
	["nightly/0.5.2297", 1, "3d"],
	["nightly/0.5.2296", 4, "4d"],
	["nightly/0.5.2295", 2, "5d"],
] as const;

const ReleasesList: FC = () => (
	<div>
		<RankHeading
			title="Releases"
			end={
				<>
					<RankCaption caption="pull requests" />
					<RankCaption caption="released" column="time" />
				</>
			}
		/>
		{releases.map(([tag, pulls, age], index) => (
			<RankRow
				key={tag}
				lead={
					<Icon name="tag" style={index === 0 ? { color: "var(--but-primary-text)" } : undefined} />
				}
				label={tag}
				end={
					<>
						<RankFigure value={pulls} />
						<RankFigure value={age} column="time" />
					</>
				}
			/>
		))}
		<MoreItem label="Show all 41" />
	</div>
);

/**
 * People, as the Shipped overview lists them: its top five, one picked as a filter, while the
 * list holds the focus. Clear lets go of the pick, and Show all lists the rest in place.
 */
export const People = meta.story({ render: () => <PeopleList /> });
/** Where it merged, picked while the focus is elsewhere: the quiet fill. */
export const WhereItMerged = meta.story({ render: () => <WhereItMergedList /> });
/** Largest: two figures, a count and a time, each under its own caption. */
export const Largest = meta.story({ render: () => <LargestList /> });
/** Releases: no bar, the newest one's tag in the primary colour. */
export const Releases = meta.story({ render: () => <ReleasesList /> });
