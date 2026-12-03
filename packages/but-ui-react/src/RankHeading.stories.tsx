import { stories } from "../stories/stories.ts";
import { Button } from "./Button.tsx";
import { RankCaption, RankHeading } from "./RankRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/RankHeading",
	id: "components-rankheading",
	component: RankHeading,
	parameters: { design: { type: "figma", url: core("5808-5386") }, width: 320 },
});

/** A list's name, and what its one column of figures counts. */
export const Default = meta.story({
	args: { title: "People", end: <RankCaption caption="merges" /> },
});

/** Over two columns: each caption as wide as its figures, so it ends where they end. */
export const TwoColumns = meta.story({
	args: {
		title: "Largest",
		end: (
			<>
				<RankCaption caption="commits" />
				<RankCaption caption="to merge" column="time" />
			</>
		),
	},
});

/** While a filter on the list is picked, Clear stands where the caption was. */
export const WithClear = meta.story({
	args: {
		title: "People",
		end: (
			<Button variant="ghost" size="small">
				Clear
			</Button>
		),
	},
});
