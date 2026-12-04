import { useState, type FC } from "react";
import { stories } from "../stories/stories.ts";
import { type ActivityRange, ActivityChart } from "./ActivityChart.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Lists/ActivityChart",
	id: "components-activitychart",
	component: ActivityChart,
	parameters: { design: { type: "figma", url: core("5813-5499") }, width: 570 },
});

/** Thirty days of merges, oldest first: the last week's solid. */
const merges = [
	5, 7, 3, 6, 4, 1, 0, 4, 6, 7, 3, 2, 1, 2, 1, 1, 2, 2, 0, 1, 1, 3, 2, 1, 1, 0, 1, 0, 2, 3,
];

/** The 30 days up to 3 December, for the tooltips. */
const date = (index: number) =>
	new Date(2026, 11, 3 - (merges.length - 1 - index)).toLocaleDateString("en-GB", {
		weekday: "short",
		day: "numeric",
		month: "short",
	});

const pullRequests = (n: number) => (n === 1 ? "1 pull request" : `${n} pull requests`);

/** The last week's merges, nothing picked. */
export const Default = meta.story({
	args: {
		days: merges,
		caption: "8 in the last 7 days",
		dayLabel: (index: number) => `${date(index)} · ${pullRequests(merges[index] ?? 0)}`,
	},
});

const Picking: FC<{ initial: ActivityRange | null }> = ({ initial }) => {
	const [picked, setPicked] = useState<ActivityRange | null>(initial);
	const held =
		picked === null ? 0 : merges.slice(picked[0], picked[1] + 1).reduce((a, b) => a + b, 0);
	const span =
		picked === null
			? ""
			: picked[0] === picked[1]
				? date(picked[0])
				: `${date(picked[0])} – ${date(picked[1])}`;
	return (
		<ActivityChart
			days={merges}
			picked={picked}
			onPick={setPicked}
			caption={picked === null ? "8 in the last 7 days" : `${span} · ${pullRequests(held)}`}
			dayLabel={(index) => `${date(index)} · ${pullRequests(merges[index] ?? 0)}`}
		/>
	);
};

/**
 * Five days picked, as the Shipped overview filters by them: solid, the rest faint, and the
 * heading says what they held beside Clear. Press, shift-press or drag across the days to pick
 * others.
 */
export const DaysPicked = meta.story({ render: () => <Picking initial={[7, 11]} /> });
