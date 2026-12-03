import { stories } from "../stories/stories.ts";
import { RankBar } from "./RankRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/RankBar",
	id: "components-rankbar",
	component: RankBar,
	parameters: { design: { type: "figma", url: core("5756-3848") } },
});

/** A row's share of the largest in its list. */
export const Default = meta.story({ args: { share: 70 } });

/** The largest itself, and one far behind it. */
export const LargestAndSmallest = meta.story({
	render: () => (
		<div style={{ display: "grid", rowGap: 8 }}>
			<RankBar share={100} />
			<RankBar share={6} />
		</div>
	),
});
