import { stories } from "../stories/stories.ts";
import { Button } from "./Button.tsx";
import { Icon } from "./Icon.tsx";
import { GroupLabel } from "./SidebarRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Sidebar/GroupLabel",
	id: "components-grouplabel",
	component: GroupLabel,
	parameters: { design: { type: "figma", url: core("4791-4201") }, width: 373 },
});

/** The label over a group: its name, small and quiet. */
export const Default = meta.story({ args: { name: "Getting started" } });

/**
 * Over the history's commits not in the workspace yet, with Update at its end: amber, as work
 * waiting on you is.
 */
export const NotInYourWorkspaceYet = meta.story({
	args: {
		name: "Not in your workspace yet",
		trailing: (
			<Button variant="warning" size="small">
				<Icon name="arrow-down" />
				Update
			</Button>
		),
	},
});
