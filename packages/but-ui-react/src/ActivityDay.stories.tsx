import { stories } from "../stories/stories.ts";
import { ActivityDay } from "./ActivityChart.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/ActivityDay",
	id: "components-activityday",
	component: ActivityDay,
	parameters: { design: { type: "figma", url: core("5812-5400") } },
	decorators: [
		(Story) => (
			<div
				style={{ display: "flex", alignItems: "flex-end", gap: 3, inlineSize: 18, blockSize: 56 }}
			>
				<Story />
			</div>
		),
	],
});

/** A day in the last week, at 70% of the busiest day. */
export const Default = meta.story({ args: { tone: "solid", share: 70 } });

/** A day before the last week, or outside the days picked. */
export const Faint = meta.story({ args: { tone: "faint", share: 70 } });

/** A day with nothing. */
export const Quiet = meta.story({ args: { tone: "quiet" } });
