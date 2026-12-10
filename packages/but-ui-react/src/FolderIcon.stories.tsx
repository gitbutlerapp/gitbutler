import { stories } from "../stories/stories.ts";
import { FolderIcon } from "./FolderIcon.tsx";

const meta = stories({
	title: "Icons/FolderIcon",
	id: "components-foldericon",
	component: FolderIcon,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=229-2700",
		},
	},
});

/** A closed folder: a folded tree row's, and the workspace header's. */
export const Default = meta.story({});

/** An open folder, its contents shown. */
export const Open = meta.story({
	args: { open: true },
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=6095-75058",
		},
	},
});
