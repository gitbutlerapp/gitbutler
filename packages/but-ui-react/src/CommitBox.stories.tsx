import { stories } from "../stories/stories.ts";
import { useState } from "react";
import { Checkbox } from "./Checkbox.tsx";
import { CommitBox, type CommitBoxProps } from "./CommitBox.tsx";
import { FileList, FileListItem } from "./FileList.tsx";
import type { FileStatusType } from "./FileStatusBadge.tsx";
import type { SelectItem } from "./Select.tsx";

const branches: Array<SelectItem<string>> = [
	{
		value: "sidebar-greys-and-uncommitted-icon",
		label: "sidebar-greys-and-uncommitted-icon",
		icon: "branch",
	},
	{ value: "token-refresh", label: "token-refresh", icon: "branch" },
	{ value: "settings-cleanup", label: "settings-cleanup", icon: "branch" },
	{ value: "", label: "New branch", icon: "plus" },
];

const meta = stories({
	title: "Files & diffs/CommitBox",
	id: "components-commitbox",
	component: CommitBox,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=6224-71575",
		},
		width: 320,
	},
});

/** What the app holds for the box. Committing folds it and empties the message. */
const useCommitBox = (startsOpen: boolean): CommitBoxProps => {
	const [open, setOpen] = useState(startsOpen);
	const [branch, setBranch] = useState("sidebar-greys-and-uncommitted-icon");
	const [summary, setSummary] = useState("");
	const [message, setMessage] = useState("");
	return {
		open,
		onOpenChange: setOpen,
		branch,
		branches,
		onBranchChange: setBranch,
		summary,
		onSummaryChange: setSummary,
		message,
		onMessageChange: setMessage,
		onCommit: () => {
			setSummary("");
			setMessage("");
			setOpen(false);
		},
		onWrite: () => {
			setSummary("Lighten empty sidebar rows");
			setMessage("Rows with nothing in them now read quieter than the ones with work.");
		},
	};
};

/** Folded: where the commit goes, and Commit, which unfolds it. */
export const Default = meta.story({
	render: function Folded() {
		return <CommitBox {...useCommitBox(false)} />;
	},
});

/** Unfolded: the branch to pick, the message, and Commit where it was. */
export const Unfolded = meta.story({
	render: function Unfolded() {
		return <CommitBox {...useCommitBox(true)} />;
	},
});

const files: Array<{ name: string; directory: string; status: FileStatusType }> = [
	{ name: "useAuthHook.ts", directory: "src/hooks", status: "Modification" },
	{ name: "Button.tsx", directory: "src/components", status: "Modification" },
	{ name: "apiService.ts", directory: "src/services", status: "Addition" },
	{ name: "theme.css", directory: "src/styles", status: "Modification" },
];

/** At the foot of the uncommitted changes, whose rows take checkboxes while it's unfolded. */
export const UnderTheFiles = meta.story({
	parameters: { layout: "fullscreen", width: 320, height: 640 },
	render: function UnderTheFiles() {
		const commit = useCommitBox(false);
		const [left, setLeft] = useState<ReadonlySet<string>>(new Set());
		const toggle = (name: string) =>
			setLeft((was) => {
				const next = new Set(was);
				if (!next.delete(name)) next.add(name);
				return next;
			});
		return (
			<div style={{ display: "flex", flexDirection: "column", height: 640 }}>
				<FileList
					title="Changes"
					count={files.length}
					added={34}
					removed={28}
					focused
					style={{ flex: 1 }}
				>
					{files.map((file) => (
						<FileListItem
							key={file.name}
							{...file}
							selected={file.name === "Button.tsx"}
							checkbox={
								commit.open ? (
									<Checkbox
										aria-label={`Check ${file.name}`}
										checked={!left.has(file.name)}
										onCheckedChange={() => toggle(file.name)}
									/>
								) : undefined
							}
						/>
					))}
				</FileList>
				<CommitBox {...commit} />
			</div>
		);
	},
	play: async ({ canvas, userEvent }) => {
		await userEvent.click(canvas.getByRole("button", { name: "Commit changes" }));
		if (document.activeElement !== canvas.getByLabelText("Commit summary"))
			throw new Error("Unfolding should put the caret in the summary");
		await userEvent.keyboard("Lighten rows{Enter}Quieter");
		if (canvas.queryByDisplayValue("Quieter") !== canvas.getByLabelText("Commit message"))
			throw new Error("Enter in the summary should go on to the message");
		await userEvent.keyboard("{Escape}");
		if (canvas.queryByLabelText("Commit summary") !== null)
			throw new Error("Escape should fold the box");
		if (document.activeElement !== canvas.getByRole("button", { name: "Commit changes" }))
			throw new Error("Folding should give Commit the focus back");
	},
});
