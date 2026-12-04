import { useState, type FC } from "react";
import { stories } from "../stories/stories.ts";
import { FilterInput } from "./FilterInput.tsx";
import type { IconName } from "./iconNames.ts";
import { Tag } from "./Tag.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/FilterInput",
	id: "components-filterinput",
	component: FilterInput,
	parameters: { design: { type: "figma", url: core("5782-217943") }, width: 373 },
});

/** The field alone, before anything is picked. */
export const Default = meta.story({
	args: { placeholder: "Filter commits", "aria-label": "Filter commits" },
});

type Picks = ReadonlyArray<readonly [IconName, string]>;

const Filtering: FC<{ picks: Picks }> = ({ picks }) => {
	const [picked, setPicked] = useState<Picks>(picks);
	return (
		<FilterInput
			placeholder="Filter commits"
			aria-label="Filter commits"
			tags={
				picked.length > 0 &&
				picked.map(([icon, label]) => (
					<Tag
						key={label}
						label={label}
						icon={icon}
						onRemove={() => setPicked(picked.filter(([, other]) => other !== label))}
						removeLabel={`Remove ${label}`}
					/>
				))
			}
			onClearAll={() => setPicked([])}
		/>
	);
};

/**
 * The history's field on the Shipped overview, with an area and some days picked off it: each
 * tag's cross takes it away, and the bin clears them all.
 */
export const Filters = meta.story({
	render: () => (
		<Filtering
			picks={[
				["folder", "crates/but-gpui"],
				["calendar", "10 – 14 Nov"],
			]}
		/>
	),
});

/**
 * More picks than the field is wide: the tags and the bin scroll sideways together, fading out at
 * either edge of the field while more of them are past it.
 */
export const Overflowing = meta.story({
	render: () => (
		<Filtering
			picks={[
				["folder", "crates/but-gpui"],
				["folder", "packages/but-ui-react"],
				["calendar", "10 – 14 Nov"],
			]}
		/>
	),
});
