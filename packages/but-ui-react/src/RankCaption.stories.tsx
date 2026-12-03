import { stories } from "../stories/stories.ts";
import { RankCaption } from "./RankRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/RankCaption",
	id: "components-rankcaption",
	component: RankCaption,
	parameters: { design: { type: "figma", url: core("5834-1152") } },
});

/** Over a column of counts, 40px wide. */
export const Default = meta.story({ args: { caption: "merges" } });

/** Over a column of times, 48px wide. */
export const Time = meta.story({ args: { caption: "to merge", column: "time" } });
