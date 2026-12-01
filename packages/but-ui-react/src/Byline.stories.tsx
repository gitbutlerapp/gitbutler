import { stories } from "../stories/stories.ts";
import { Byline } from "./Byline.tsx";
import { CopyableId } from "./CopyableId.tsx";
import { Icon } from "./Icon.tsx";
import { MetaPart } from "./MetaPart.tsx";
import { ViewHeader } from "./ViewHeader.tsx";

const pavel = {
	name: "Pavel Laptev",
	seed: "PavelLaptev",
	src: "https://avatars.githubusercontent.com/u/7453394?v=4",
};
const claude = { name: "Claude", seed: "Claude", src: null };

const meta = stories({
	title: "Content & status/Byline",
	id: "components-byline",
	component: Byline,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=5728-1659",
		},
	},
	args: { author: pavel, time: "18:34" },
});

/** Someone's own commit: their picture, their name, when. */
export const Default = meta.story({});

/** An agent wrote it and they committed it: the agent's picture at the corner of theirs, its
 * initial here, as the agent has no photo to load. */
export const WithAnAgent = meta.story({ args: { agent: claude } });

/** No picture: the initial on the person's colour, as Avatar draws it, the agent's too. */
export const NoPicture = meta.story({
	args: {
		author: { name: "Caleb Owens", seed: "caleb@gitbutler.com", src: null },
		agent: { name: "Codex", seed: "codex", src: null },
		time: "09:12",
	},
});

/** Leading a commit's meta line, before its ID and where it stands. */
export const InAHeader = meta.story({
	parameters: { layout: "bar" },
	render: () => (
		<ViewHeader
			icon={<Icon name="commit" />}
			title="chore: separator tokens"
			meta={
				<>
					<Byline author={pavel} agent={claude} time="12.09.2026, 18:34" />
					<CopyableId
						label="Copy change ID"
						icon="finger-print"
						value="pynskdlxqzvwtuoyrpslmnkkzqtpwoyl"
						display="pynskdlx"
						onCopy={() => undefined}
					/>
					<MetaPart icon="arrow-up" tone="blue">
						Not pushed
					</MetaPart>
					<MetaPart icon="signed">Signed</MetaPart>
				</>
			}
		/>
	),
});
