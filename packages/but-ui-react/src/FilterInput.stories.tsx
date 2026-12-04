import { useState, type FC } from "react";
import { stories } from "../stories/stories.ts";
import { FilterInput } from "./FilterInput.tsx";
import type { IconName } from "./iconNames.ts";
import { MenuRadioGroup, MenuRadioItem } from "./Menu.tsx";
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

const BranchFilters: FC<{ whose?: string; recency?: string }> = (initial) => {
	const [whose, setWhose] = useState(initial.whose ?? "everyone");
	const [recency, setRecency] = useState(initial.recency ?? "any");
	// On the list's own ground, 10 in as over the branches, where the pressed button shows.
	return (
		<div style={{ padding: 10, background: "var(--but-background)" }}>
			<FilterInput
				placeholder="Filter branches"
				aria-label="Filter branches"
				menuLabel="Branch filters"
				narrowed={whose !== "everyone" || recency !== "any"}
				menu={
					<>
						<MenuRadioGroup label="Whose" value={whose} onValueChange={setWhose}>
							<MenuRadioItem value="everyone">Everyone's</MenuRadioItem>
							<MenuRadioItem value="mine">Mine</MenuRadioItem>
						</MenuRadioGroup>
						<MenuRadioGroup label="How recent" value={recency} onValueChange={setRecency}>
							<MenuRadioItem value="any">Any time</MenuRadioItem>
							<MenuRadioItem value="week">This week</MenuRadioItem>
							<MenuRadioItem value="month">Last 30 days</MenuRadioItem>
						</MenuRadioGroup>
					</>
				}
			/>
		</div>
	);
};

/**
 * The branches list's field: the words typed narrow it, and the mixer's menu after it picks whose
 * branches and how recent. Pick something other than everyone's, any time, and the button stays
 * pressed.
 */
export const WithMenu = meta.story({
	parameters: { design: { type: "figma", url: core("5888-98151") }, width: 393 },
	render: () => <BranchFilters />,
});

/** The menu's picks leave some branches out, so its button stays pressed. */
export const Narrowed = meta.story({
	parameters: { design: { type: "figma", url: core("5888-98151") }, width: 393 },
	render: () => <BranchFilters whose="mine" />,
});
