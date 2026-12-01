import { stories } from "../stories/stories.ts";
import { CopyableId } from "./CopyableId.tsx";

const meta = stories({
	title: "Actions/CopyableId",
	id: "components-copyableid",
	component: CopyableId,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=5728-1620",
		},
	},
	// It takes its line's colour, so it is shown in a meta line, as a header has it.
	decorators: [
		(Story) => (
			<div className="text-13" style={{ color: "var(--but-muted-foreground)" }}>
				<Story />
			</div>
		),
	],
});

const copyToClipboard = (value: string) => void navigator.clipboard.writeText(value);

export const Default = meta.story({
	args: {
		label: "Copy commit ID",
		icon: "hash",
		value: "1cd28ec4f0a9b3e1d2c7a6f5e4b3a2918d7c6b5a",
		display: "1cd28ec",
		onCopy: copyToClipboard,
	},
});

/** A commit's two IDs side by side, as its author line shows them. */
export const ChangeAndCommit = meta.story({
	render: () => (
		<div style={{ display: "flex", gap: 8 }}>
			<CopyableId
				label="Copy change ID"
				icon="finger-print"
				value="kzqtpwoylnsrkrkmxqzvwtuoyrpslmnk"
				display="kzqtpwo"
				onCopy={copyToClipboard}
			/>
			<CopyableId
				label="Copy commit ID"
				icon="hash"
				value="1cd28ec4f0a9b3e1d2c7a6f5e4b3a2918d7c6b5a"
				display="1cd28ec"
				onCopy={copyToClipboard}
			/>
		</div>
	),
});
