import { stories } from "../stories/stories.ts";
import { RankFigure } from "./RankRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/RankFigure",
	id: "components-rankfigure",
	component: RankFigure,
	parameters: { design: { type: "figma", url: core("5796-5216") } },
});

/** A count, flush right in its 40px column. */
export const Default = meta.story({ args: { value: "96" } });

/** A time, in a 48px column. */
export const Time = meta.story({ args: { value: "4.7d", column: "time" } });
