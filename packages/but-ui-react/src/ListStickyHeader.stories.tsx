import { stories } from "../stories/stories.ts";
import { GroupLabel, ListStickyHeader } from "./SidebarRow.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Sidebar/ListStickyHeader",
	id: "components-liststickyheader",
	component: ListStickyHeader,
	parameters: { design: { type: "figma", url: core("5782-210612") }, width: 430 },
});

/** The label of the day the history is scrolled into, pinned over its top. */
export const Default = meta.story({
	render: () => (
		<ListStickyHeader>
			<GroupLabel name="Yesterday" />
		</ListStickyHeader>
	),
});

/**
 * The commits not in the workspace yet, scrolled into: it names the group only, as Update stays on
 * the label in the list.
 */
export const NotInYourWorkspaceYet = meta.story({
	render: () => (
		<ListStickyHeader>
			<GroupLabel name="Not in your workspace yet" />
		</ListStickyHeader>
	),
});
