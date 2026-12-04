import { stories } from "../stories/stories.ts";
import { Avatar } from "./Avatar.tsx";
import { Tag } from "./Tag.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Actions/Tag",
	id: "components-tag",
	component: Tag,
	parameters: { design: { type: "figma", url: core("5799-1050") } },
});

/** An area picked into a filter: its glyph and its name. */
export const Default = meta.story({ args: { label: "crates/but-gpui", icon: "folder" } });

/** With its cross, which takes it away; the body still doesn't act. */
export const Removable = meta.story({
	args: {
		label: "crates/but-gpui",
		icon: "folder",
		onRemove: () => {},
		removeLabel: "Remove crates/but-gpui",
	},
});

/** A person picked, their Avatar for a glyph. */
export const Person = meta.story({
	args: {
		label: "Pavel Laptev",
		icon: <Avatar src={null} seed="Pavel Laptev" size={16} />,
		onRemove: () => {},
		removeLabel: "Remove Pavel Laptev",
	},
	parameters: { design: { type: "figma", url: core("5865-10136") } },
});

/** Small, at 20px, for a tag in a line of text or a row. */
export const Small = meta.story({
	args: { label: "crates/but-gpui", icon: "folder", size: "small", onRemove: () => {} },
});
