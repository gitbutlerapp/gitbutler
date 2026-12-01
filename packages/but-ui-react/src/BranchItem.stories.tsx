import { stories } from "../stories/stories.ts";
import { useState, type FC, type ReactNode } from "react";
import { Button } from "./Button.tsx";
import { MetaCount, MetaStatus } from "./MetaCount.tsx";
import {
	BranchItem,
	CommitItem,
	RepoItem,
	StackCaption,
	TerminalItem,
	UncommittedItem,
	WorktreeItem,
} from "./SidebarRow.tsx";
import {
	Card,
	Column,
	machine,
	push,
	RepoCard,
	Repository,
} from "./story-assets/workspaceTree.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Workspace tree/Branches",
	id: "components-sidebarrow-branch",
	component: BranchItem,
	parameters: { width: 316 },
	args: { title: "ios-push-handoff", depth: 1, folded: true },
});

/**
 * A branch with no pull request: its name as `title`, and what is still to push at the row's end.
 * Under the pointer the next step takes their place.
 */
export const Default = meta.story({
	render: (args) => <BranchItem {...args} actions={push(7)} />,
});

/** A stack's caption over its branches, which it hides while folded and sums up instead. */
const stack = ({
	tip,
	branches,
	summary,
	folded,
	onToggleFolded,
}: {
	tip: string;
	branches: Array<ReactNode>;
	summary: ReactNode;
	folded: boolean;
	onToggleFolded: () => void;
}) => (
	<>
		<StackCaption
			count={branches.length}
			tip={tip}
			depth={1}
			folded={folded}
			onToggleFolded={onToggleFolded}
			meta={folded && summary}
		/>
		{!folded && branches}
	</>
);

/** One repository's branches: two stacks around a branch of its own. */
const Stacks: FC<{ folded: [boolean, boolean] }> = ({ folded: initiallyFolded }) => {
	const [folded, setFolded] = useState(initiallyFolded);
	return (
		<Repository last>
			<RepoItem name="but-dev" folded={false} />
			<UncommittedItem count={10} depth={1} />
			<BranchItem
				title="mesh-archive"
				depth={1}
				folded
				meta={<MetaCount type="age">1d</MetaCount>}
				actions={push(2)}
			/>
			{stack({
				tip: "feat: archive UI",
				folded: folded[0],
				onToggleFolded: () => setFolded([!folded[0], folded[1]]),
				summary: (
					<>
						<MetaCount type="unpushed">5</MetaCount>
						<MetaCount type="age">12m</MetaCount>
					</>
				),
				branches: [
					<BranchItem
						key="ui"
						title="feat: archive UI"
						pr={{ number: 34, state: "open" }}
						depth={2}
						folded
						meta={
							<>
								<MetaStatus variant="working">CI</MetaStatus>
								<MetaCount type="age">12m</MetaCount>
							</>
						}
						actions={push(2)}
					/>,
					<BranchItem
						key="api"
						title="archive-api"
						depth={2}
						folded
						meta={<MetaCount type="age">1h</MetaCount>}
						actions={push(3)}
					/>,
					<BranchItem
						key="schema"
						title="feat: archive schema"
						pr={{ number: 31, state: "open" }}
						depth={2}
						folded
						meta={
							<>
								<MetaStatus variant="working">CI</MetaStatus>
								<MetaCount type="age">5h</MetaCount>
							</>
						}
					/>,
				],
			})}
			<BranchItem
				title="fix: redact remote credentials"
				pr={{ number: 32, state: "open" }}
				depth={1}
				folded
				meta={
					<>
						<MetaStatus variant="working">CI</MetaStatus>
						<MetaCount type="age">8m</MetaCount>
					</>
				}
				actions={push(3)}
			/>
			{stack({
				tip: "feat: unique cursor names",
				folded: folded[1],
				onToggleFolded: () => setFolded([folded[0], !folded[1]]),
				summary: (
					<>
						<MetaCount type="unpushed">1</MetaCount>
						<MetaCount type="age">35m</MetaCount>
					</>
				),
				branches: [
					<BranchItem
						key="names"
						title="feat: unique cursor names"
						pr={{ number: 36, state: "open" }}
						depth={2}
						folded
						meta={
							<>
								<MetaStatus variant="working">CI</MetaStatus>
								<MetaCount type="age">35m</MetaCount>
							</>
						}
						actions={push(1)}
					/>,
					<BranchItem
						key="api"
						title="cursor-api"
						depth={2}
						folded
						meta={
							<>
								<MetaCount type="commits">5</MetaCount>
								<MetaCount type="age">2d</MetaCount>
							</>
						}
					/>,
				],
			})}
		</Repository>
	);
};

/**
 * Stacks of branches, with no divider around them: a stack's branches sit one level under its
 * caption. Folded, the caption names the branch at the top of the stack and sums up the rest; open,
 * it steps back. A click anywhere on it folds the stack.
 */
export const StacksFolded = meta.story({
	parameters: { design: { type: "figma", url: core("4664-11727") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<Stacks folded={[true, false]} />
			</Card>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<Stacks folded={[true, true]} />
			</Card>
		</div>
	),
});

/**
 * Rows that could hold something and hold nothing yet: a branch with no commits, a worktree with
 * no branches and no changes, and a repository whose only worktree is such a one. Each has a dash
 * in its chevron's place, so nothing offers to open and it lines up with the rows that fold, and
 * says why first in its state: `empty` for a branch without commits, and for a worktree what it
 * is on, `empty` with nothing applied or `detached`.
 */
export const Empty = meta.story({
	parameters: { design: { type: "figma", url: core("4664-11725") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<Repository last>
					<RepoItem name="but-dev" folded={false} />
					<UncommittedItem count={10} depth={1} />
					<BranchItem
						title="redact-remote-creds"
						depth={1}
						folded
						meta={
							<>
								<MetaCount type="commits">11</MetaCount>
								<MetaCount type="age">1d</MetaCount>
							</>
						}
					/>
					<BranchItem
						title="offline-cache"
						depth={1}
						folded="empty"
						meta={<MetaCount type="empty">empty</MetaCount>}
					/>
				</Repository>
			</Card>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<Repository last>
					<RepoItem name="but-dev" folded={false} />
					<WorktreeItem
						main
						name="Main worktree"
						depth={1}
						folded={false}
						meta={<MetaCount type="behind">2</MetaCount>}
					/>
					<UncommittedItem count={9} depth={2} />
					<BranchItem
						title="ios-push-handoff"
						depth={2}
						folded
						meta={<MetaCount type="unpushed">9</MetaCount>}
					/>
					<WorktreeItem
						name="scratch"
						depth={1}
						folded="empty"
						meta={
							<>
								<MetaCount type="head">detached</MetaCount>
								<MetaCount type="age">3d</MetaCount>
							</>
						}
					/>
				</Repository>
			</Card>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<Repository>
					<RepoItem name="but-dev" folded={false} />
					<UncommittedItem count={12} depth={1} />
					<BranchItem
						title="ios-push-handoff"
						depth={1}
						folded
						meta={<MetaCount type="unpushed">4</MetaCount>}
					/>
				</Repository>
				<Repository last>
					<RepoItem
						name="skill-soup"
						folded="empty"
						meta={
							<>
								<MetaCount type="head">empty</MetaCount>
								<MetaCount type="behind">2</MetaCount>
								<MetaCount type="age">3d</MetaCount>
							</>
						}
					/>
				</Repository>
			</Card>
		</div>
	),
});

/**
 * A pull request merging from the branch's menu: the row takes the merged look as the merge starts,
 * and `busy` turns a spinner in its glyph's place until it is done. Its checks step aside; what is
 * still to push and its age stay.
 */
export const Merging = meta.story({
	render: () => (
		<BranchItem
			title="fix: redact remote URLs in logs"
			pr={{ number: 32, state: "merged" }}
			busy
			depth={1}
			folded
			meta={
				<>
					<MetaCount type="unpushed">3</MetaCount>
					<MetaCount type="age">8m</MetaCount>
				</>
			}
		/>
	),
});

/**
 * Merged work reads as merged whether or not its pull request is known: both take the merge glyph,
 * a request shows its number in a badge, and a branch with none known shows no badge, with how it
 * landed in its tooltip. Open, its commits are `integrated`, in the target already, in purple. A
 * worktree whose only branch merged is done with: it shows its age, and Delete.
 */
export const Merged = meta.story({
	parameters: { design: { type: "figma", url: core("2572-3458") } },
	render: () => (
		<Column>
			<WorktreeItem
				name="mesh-archive"
				depth={1}
				folded={false}
				meta={<MetaCount type="age">2h</MetaCount>}
			/>
			<BranchItem
				title="feat: archive old worktrees"
				pr={{ number: 31, state: "merged" }}
				depth={2}
				folded
				meta={<MetaCount type="age">3d</MetaCount>}
			/>
			<BranchItem
				title="tidy-sidebar-rows"
				merged
				tooltip="Merged into master"
				depth={2}
				folded={false}
				meta={<MetaCount type="age">5d</MetaCount>}
			/>
			<CommitItem message="fix: rows keep their end padding" integrated depth={3} />
			<CommitItem message="feat: tidy the sidebar's rows" integrated depth={3} />
			<WorktreeItem
				name="retry-transfers"
				depth={1}
				folded={false}
				meta={<MetaCount type="age">1d</MetaCount>}
				actions={<Button size="small">Delete</Button>}
			/>
			<BranchItem
				title="retry-transfers"
				merged
				depth={2}
				folded
				meta={<MetaCount type="age">1d</MetaCount>}
			/>
		</Column>
	),
});

/** A worktree whose branches stopped on conflicts, for {@link Conflicts}. */
const ConflictsTree: FC<{ selected?: boolean }> = ({ selected = false }) => {
	const resolve = (
		<Button size="small" key="resolve">
			Resolve
		</Button>
	);
	return (
		<Repository last>
			<RepoItem name="but-dev" folded={false} />
			<WorktreeItem
				main
				name="Main worktree"
				depth={1}
				folded={false}
				meta={<MetaCount type="age">3d</MetaCount>}
			/>
			<UncommittedItem count={22} depth={2} />
			<BranchItem
				title="fix: unique cursor names"
				pr={{ number: 454, state: "open" }}
				depth={2}
				folded
				meta={
					<>
						<MetaCount type="conflicts">2</MetaCount>
						<MetaStatus variant="working">CI</MetaStatus>
						<MetaCount type="unpushed">5</MetaCount>
					</>
				}
				actions={resolve}
			/>
			<BranchItem
				title="perf: cheaper status polling"
				pr={{ number: 410, state: "open" }}
				depth={2}
				folded={false}
				meta={
					<>
						<MetaStatus variant="working">CI</MetaStatus>
						<MetaCount type="unpushed">5</MetaCount>
					</>
				}
				actions={resolve}
			/>
			<CommitItem message="docs: handoff notes" conflicted depth={3} selected={selected} />
			<CommitItem
				message="feat: 28px hunk separator"
				pushed={false}
				conflicted={selected}
				depth={3}
			/>
			<CommitItem message="chore: separator tokens" pushed={false} depth={3} />
		</Repository>
	);
};

/**
 * A branch that stopped on conflicts. Folded, it counts its conflicted commits first in its meta
 * and offers Resolve as its next step; open, each conflicted commit takes the warning in its
 * glyph's place, and the branch drops the count. Selected, the warning keeps its red, inverted.
 */
export const Conflicts = meta.story({
	parameters: { design: { type: "figma", url: core("4827-70089") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<ConflictsTree />
			</Card>
			<Card label="pavel--macbook-pro-2" header={machine} focused>
				<ConflictsTree selected />
			</Card>
		</div>
	),
});

/** One repository with a stack of three and a pull request, as a host lists it. */
const MeshTree: FC = () => {
	const [stackFolded, setStackFolded] = useState(false);
	const [experimentFolded, setExperimentFolded] = useState(false);
	const [previewFolded, setPreviewFolded] = useState(false);
	return (
		<RepoCard label="mesh" header={<RepoItem name="mesh" folded={false} />}>
			<UncommittedItem count={1} />
			<TerminalItem name="Terminal" />
			<StackCaption
				count={3}
				tip="mesh-on-enroute"
				folded={stackFolded}
				onToggleFolded={() => setStackFolded(!stackFolded)}
				meta={stackFolded && <MetaCount type="unpushed">3</MetaCount>}
			/>
			{!stackFolded && (
				<>
					<BranchItem title="mesh-on-enroute" depth={1} folded="empty" />
					<BranchItem
						title="enroute-experiment"
						depth={1}
						folded={experimentFolded}
						onToggleFolded={() => setExperimentFolded(!experimentFolded)}
						actions={push(3)}
					/>
					{!experimentFolded && (
						<>
							<CommitItem message="Signing is optional" pushed={false} depth={2} />
							<CommitItem message="Split enroute repositories" pushed={false} depth={2} />
							<CommitItem message="Answer enroute's authorization" pushed={false} depth={2} />
						</>
					)}
					<BranchItem title="co-branch-1" depth={1} folded="empty" selected />
				</>
			)}
			<BranchItem
				title="Preview of enroute experiment"
				pr={{ number: 778, state: "draft" }}
				folded={previewFolded}
				onToggleFolded={() => setPreviewFolded(!previewFolded)}
				meta={<MetaStatus variant="failed">CI</MetaStatus>}
			/>
			{!previewFolded && (
				<>
					<CommitItem message="Enable GA again" depth={1} />
					<CommitItem message="Port enroute-compute module" depth={1} />
					<CommitItem message="Disable enroute compute and mesh" depth={1} />
					<CommitItem message="Add back preview mesh" depth={1} />
					<CommitItem message="Add enroute experiment" depth={1} />
				</>
			)}
		</RepoCard>
	);
};

/**
 * A stack's branches and a branch's commits build on each other, so they sit on the line they
 * hang from (`treeGuides`' `chained`) rather than off it, where the tree's tails say its rows sit
 * side by side. The line runs through each stack branch's dot and each commit's own mark, and
 * ends at the last.
 */
export const Chained = meta.story({
	render: () => <MeshTree />,
});
