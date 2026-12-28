import { stories } from "../stories/stories.ts";
import { Fragment, useState, type FC, type ReactNode } from "react";
import { Button } from "./Button.tsx";
import { EmptyState } from "./EmptyState.tsx";
import { Icon } from "./Icon.tsx";
import { ContextMenu, MenuItem, MenuSection } from "./Menu.tsx";
import { MetaCount, MetaStatus } from "./MetaCount.tsx";
import {
	BranchItem,
	CommitItem,
	type CommitAuthor,
	EmptyItem,
	LoadingItem,
	MachineItem,
	MoreItem,
	NoticeItem,
	RepoItem,
	StackCaption,
	UncommittedItem,
	UpstreamItem,
	WorktreeItem,
} from "./SidebarRow.tsx";
import {
	Card,
	machine,
	push,
	RepoCard,
	Repository,
	update,
} from "./story-assets/workspaceTree.tsx";
import { treeGuides, type Guides } from "./treeGuides.ts";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Workspace tree/Tree",
	id: "components-sidebarrow",
	component: BranchItem,
	parameters: { design: { type: "figma", url: core("2572-3458") }, width: 316 },
	args: {
		title: "fix: retry stalled transfers",
		pr: { number: 377, state: "open" },
		merged: false,
		depth: 1,
		folded: true,
		selected: false,
	},
});

/**
 * A branch with an open pull request: its checks and what is still to push at the row's end. Under
 * the pointer the next step takes their place. Its menu opens with a right-click, or Shift-F10 on
 * the focused row: the row is a `ContextMenu`'s `trigger`.
 */
export const Default = meta.story({
	args: { title: "fix: retry stalled transfers" },
	render: (args) => (
		<ContextMenu
			aria-label="Branch actions"
			trigger={
				<BranchItem
					{...args}
					meta={<MetaStatus variant="working">CI</MetaStatus>}
					actions={<>{push(4)}</>}
				/>
			}
		>
			<MenuSection>
				<MenuItem>Push</MenuItem>
				<MenuItem>Open pull request</MenuItem>
				<MenuItem>Copy branch name</MenuItem>
			</MenuSection>
			<MenuSection>
				<MenuItem>Delete branch</MenuItem>
			</MenuSection>
		</ContextMenu>
	),
});

/** A machine: two repositories, one with two worktrees and a stack. */
const Tree: FC<{ selected?: string }> = ({ selected }) => {
	const age = (value: string) => <MetaCount type="age">{value}</MetaCount>;
	const [stackFolded, setStackFolded] = useState(false);
	return (
		<>
			<Repository>
				<RepoItem name="but-dev" folded={false} />
				<WorktreeItem
					main
					name="Main worktree"
					depth={1}
					folded={false}
					meta={<>{age("1d")}</>}
					actions={update(4)}
				/>
				<UncommittedItem count={19} depth={2} selected={selected === "uncommitted"} />
				<BranchItem
					title="ios-push-handoff"
					depth={2}
					folded
					selected={selected === "ios-push-handoff"}
					actions={push(7)}
				/>
				<StackCaption
					count={2}
					tip="fix: retry stalled transfers"
					depth={2}
					folded={stackFolded}
					onToggleFolded={() => setStackFolded(!stackFolded)}
					meta={stackFolded && <MetaCount type="age">8m</MetaCount>}
					actions={stackFolded && push(11)}
				/>
				{!stackFolded && (
					<>
						<BranchItem
							title="fix: retry stalled transfers"
							pr={{ number: 377, state: "open" }}
							depth={3}
							folded
							meta={
								<>
									<MetaStatus variant="working">CI</MetaStatus>
									{age("8m")}
								</>
							}
							actions={<>{push(4)}</>}
						/>
						<BranchItem
							title="feat: resume work on another machine"
							pr={{ number: 280, state: "open" }}
							depth={3}
							folded={false}
							meta={<MetaStatus variant="working">CI</MetaStatus>}
							actions={<>{push(7)}</>}
						/>
						<CommitItem message="chore: separator tokens" pushed={false} depth={4} />
						<CommitItem
							message="feat: 28px hunk separator"
							depth={4}
							selected={selected === "commit"}
						/>
						<CommitItem message="feat: elapsed time for agents" depth={4} />
					</>
				)}
				<BranchItem
					title="chore: bump dependencies"
					pr={{ number: 292, state: "merged" }}
					depth={2}
					folded
					meta={
						<>
							<MetaCount type="commits">12</MetaCount>
							<MetaCount type="age">8m</MetaCount>
						</>
					}
				/>
				<MoreItem label="3 more" depth={2} />
				<WorktreeItem
					name="mesh-archive"
					depth={1}
					folded={false}
					meta={<>{age("5h")}</>}
					actions={update(2)}
				/>
				<UncommittedItem count={2} depth={2} />
				<BranchItem title="resume-on-laptop" depth={2} folded actions={push(9)} />
				<BranchItem title="offline-cache" depth={2} folded="empty" />
			</Repository>
			<Repository last>
				<RepoItem
					name="berlin-brutalism"
					folded={false}
					meta={<>{age("2h")}</>}
					actions={update(8)}
				/>
				<BranchItem
					title="daemon-idle-cpu"
					depth={1}
					folded
					meta={
						<>
							<MetaCount type="commits">27</MetaCount>
							{age("5h")}
						</>
					}
					actions={<Button size="small">Create PR</Button>}
				/>
			</Repository>
		</>
	);
};

/**
 * Grouped by machine: one line a row, its state at the end, and its next step after it, always:
 * Push and Update in place of the count they act on. The time is optional: a branch as fresh as its
 * worktree leaves it out.
 */
export const ByMachine = meta.story({
	parameters: { design: { type: "figma", url: core("2594-15724") } },
	render: () => (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<Tree />
		</Card>
	),
});

/** One repository's card when the sidebar is grouped by repository: its machines, folded or open,
 * a `RowDivider` between one and the next. */
const ByRepositoryTree: FC<{ open: boolean }> = ({ open }) => {
	const age = (value: string) => <MetaCount type="age">{value}</MetaCount>;
	return (
		<>
			<Repository>
				<MachineItem
					name="pavel--macbook-pro-2"
					online
					folded={!open}
					icon={<Icon name="laptop" />}
					meta={
						open ? undefined : (
							<>
								<MetaCount type="uncommitted">12</MetaCount>
								<MetaCount type="unpushed">8</MetaCount>
								<MetaCount type="behind">3</MetaCount>
								<MetaCount type="worktrees">2</MetaCount>
								<MetaCount type="age">8m</MetaCount>
							</>
						)
					}
				/>
				{open && (
					<>
						<WorktreeItem
							main
							name="Main worktree"
							depth={1}
							folded={false}
							meta={<>{age("8m")}</>}
							actions={update(3)}
						/>
						<UncommittedItem count={12} depth={2} />
						<BranchItem
							title="mesh-archive"
							depth={2}
							folded
							meta={<MetaCount type="agent-working">12m</MetaCount>}
							actions={push(4)}
						/>
						<BranchItem
							title="fix: redact remote credentials"
							pr={{ number: 32, state: "open" }}
							depth={2}
							folded
							meta={
								<>
									<MetaStatus variant="working">CI</MetaStatus>
									{age("3d")}
								</>
							}
							actions={<>{push(4)}</>}
						/>
						<WorktreeItem
							name="review-ios"
							depth={1}
							folded
							meta={<MetaCount type="age">1d</MetaCount>}
						/>
					</>
				)}
			</Repository>
			<Repository>
				<MachineItem
					name="studio-desktop"
					online={false}
					folded={!open}
					icon={<Icon name="desktop" />}
					meta={
						open ? (
							<>
								<MetaCount type="behind">3</MetaCount>
								<MetaCount type="age">2d</MetaCount>
							</>
						) : (
							<>
								<MetaCount type="unpushed">4</MetaCount>
								<MetaCount type="age">2d</MetaCount>
							</>
						)
					}
					actions={update(3)}
				/>
				{open && (
					<>
						<BranchItem title="resume-on-laptop" depth={1} folded actions={push(4)} />
						<BranchItem
							title="feat: archive old worktrees"
							pr={{ number: 31, state: "merged" }}
							depth={1}
							folded
							meta={
								<>
									<MetaCount type="commits">5</MetaCount>
									<MetaCount type="age">3d</MetaCount>
								</>
							}
						/>
					</>
				)}
			</Repository>
			<Repository last>
				<MachineItem
					name="cloud"
					online
					folded
					icon={<Icon name="cloud" />}
					meta={
						<>
							<MetaCount type="worktrees">3</MetaCount>
							<MetaCount type="agent-waiting">2m</MetaCount>
						</>
					}
				/>
			</Repository>
		</>
	);
};

const repository = <RepoItem name="but-dev" folded={false} />;

/**
 * Grouped by repository: the repository heads the card and its machines are rows inside it, each
 * over its own worktrees, or straight over the branches of its only one, divided from the next. Folded, a machine sums up
 * its worktrees and its age, and a cloud machine shows its agents' time. Open, a row over several
 * worktrees shows no age, as each says its own.
 */
export const ByRepository = meta.story({
	parameters: { design: { type: "figma", url: core("4664-11724") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<RepoCard label="but-dev" header={repository}>
				<ByRepositoryTree open={false} />
			</RepoCard>
			<RepoCard label="but-dev" header={repository}>
				<ByRepositoryTree open />
			</RepoCard>
		</div>
	),
});

/**
 * The repository's row heads its card with a `RowDivider` under it, in the same block as its
 * worktrees and branches, rather than in a header section ruled off edge to edge.
 */
export const DividedHeader = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
			<RepoCard label="but-dev" header={<RepoItem name="but-dev" folded={false} />}>
				<WorktreeItem
					main
					name="Main worktree"
					folded={false}
					meta={
						<>
							<MetaCount type="uncommitted">22</MetaCount>
							{since("3d")}
						</>
					}
				/>
				<BranchItem
					title="review-cards"
					depth={1}
					folded
					meta={
						<>
							<MetaCount type="unpushed">8</MetaCount>
							<MetaCount type="agent-waiting">12m</MetaCount>
						</>
					}
				/>
				<BranchItem
					title="fix: unique cursor names"
					pr={{ number: 454, state: "open" }}
					depth={1}
					folded
					meta={
						<>
							<MetaStatus variant="working">CI</MetaStatus>
							<MetaCount type="unpushed">5</MetaCount>
							<MetaCount type="agent-working">2m</MetaCount>
						</>
					}
				/>
				<BranchItem
					title="perf: cheaper diff stats"
					pr={{ number: 410, state: "open" }}
					depth={1}
					folded={false}
					meta={
						<>
							<MetaStatus variant="working">CI</MetaStatus>
							<MetaCount type="unpushed">5</MetaCount>
							{since("8m")}
						</>
					}
				/>
				<CommitItem message="feat: 28px hunk separator" depth={2} pushed={false} />
				<CommitItem message="docs: handoff notes" depth={2} />
				<CommitItem message="chore: separator tokens" depth={2} />
				<BranchItem
					title="feat: archive old worktrees"
					pr={{ number: 132, state: "merged" }}
					depth={2}
					folded
					meta={
						<>
							<MetaCount type="commits">7</MetaCount>
							{since("2d")}
						</>
					}
				/>
				<WorktreeItem
					name="review-ios"
					folded={false}
					meta={
						<>
							<MetaCount type="uncommitted">17</MetaCount>
							<MetaCount type="behind">8</MetaCount>
							{since("3d")}
						</>
					}
				/>
				<BranchItem
					title="ios-push-handoff"
					depth={1}
					folded
					meta={
						<>
							<MetaCount type="unpushed">4</MetaCount>
							<MetaCount type="agent-waiting">40m</MetaCount>
						</>
					}
				/>
			</RepoCard>
			<RepoCard
				label="berlin-brutalism"
				header={<RepoItem name="berlin-brutalism" folded={false} meta={since("3d")} />}
			>
				<BranchItem
					title="cursor-unique-names"
					folded
					meta={
						<>
							<MetaCount type="commits">23</MetaCount>
							{since("2h")}
						</>
					}
				/>
			</RepoCard>
		</div>
	),
});

/** Where a row sits: its level, and its guides, worked out from where it is in the tree. */
type Place = {
	depth: number;
	guides: Guides;
};
/** A row that opens: whether it is folded, and how to fold it. */
type Fold = { folded?: boolean; onToggleFolded?: () => void };

/** A row of the tree and the rows under it, as a host holds them before laying them out. */
type TreeNode = {
	id: string;
	row: (place: Place, fold: Fold) => ReactNode;
	children?: ReadonlyArray<TreeNode>;
	/** A stack's caption: its branches sit on its line. */
	stack?: boolean;
};

/** Lays the tree out as the flat list of rows it is drawn as, skipping what is folded, and gives
 * each row its guides from that list with `treeGuides`: a stack's branches `chained` on the line
 * they hang from. */
const layOut = (
	nodes: ReadonlyArray<TreeNode>,
	folded: ReadonlySet<string>,
	toggle: (id: string) => void,
): Array<ReactNode> => {
	const shown: Array<{ node: TreeNode; depth: number; stacked: boolean }> = [];
	const visit = (list: ReadonlyArray<TreeNode>, depth: number, stacked: boolean) => {
		for (const node of list) {
			shown.push({ node, depth, stacked });
			if (node.children !== undefined && !folded.has(node.id))
				visit(node.children, depth + 1, node.stack === true);
		}
	};
	visit(nodes, 0, false);
	const guides = treeGuides(shown.map(({ depth, stacked }) => ({ depth, chained: stacked })));
	return shown.map(({ node, depth }, index) => (
		<Fragment key={node.id}>
			{node.row(
				{ depth, guides: guides[index] ?? [] },
				node.children === undefined
					? {}
					: { folded: folded.has(node.id), onToggleFolded: () => toggle(node.id) },
			)}
		</Fragment>
	));
};

const since = (value: string) => <MetaCount type="age">{value}</MetaCount>;

/** A branch's commits, newest first: the first `unpushed` are only here, the first `unread` new. */
const commits = (
	id: string,
	messages: ReadonlyArray<string>,
	unpushed = 0,
	unread = 0,
): Array<TreeNode> =>
	messages.map((message, index) => ({
		id: `${id}-${index}`,
		row: (place) => (
			<CommitItem {...place} message={message} pushed={index >= unpushed} unread={index < unread} />
		),
	}));

/** The same machine as the tree above, as data, so every row with something under it folds. */
const repositories: ReadonlyArray<TreeNode> = [
	{
		id: "but-dev",
		row: (place, fold) => (
			<RepoItem
				{...place}
				{...fold}
				name="but-dev"
				meta={
					fold.folded && (
						<>
							<MetaCount type="worktrees">3</MetaCount>
							{since("8m")}
						</>
					)
				}
			/>
		),
		children: [
			{
				id: "main",
				row: (place, fold) => (
					<WorktreeItem
						{...place}
						{...fold}
						main
						name="Main worktree"
						meta={
							<>
								{fold.folded && (
									<>
										<MetaCount type="uncommitted">19</MetaCount>
										<MetaCount type="branch">7</MetaCount>
									</>
								)}
								{since("1d")}
							</>
						}
						actions={update(4)}
					/>
				),
				children: [
					{
						id: "main-uncommitted",
						row: (place) => <UncommittedItem {...place} count={19} />,
					},
					{
						id: "ios-push-handoff",
						row: (place, fold) => (
							<BranchItem
								{...place}
								{...fold}
								title="ios-push-handoff"
								unread={fold.folded}
								meta={<>{since("1d")}</>}
								actions={push(7)}
							/>
						),
						children: commits(
							"ios-push-handoff",
							["feat: hand off pushes to the phone", "chore: push entitlements"],
							2,
							1,
						),
					},
					{
						id: "stack",
						stack: true,
						row: (place, fold) => (
							<StackCaption
								{...place}
								{...fold}
								count={2}
								tip="fix: retry stalled transfers"
								meta={
									fold.folded && (
										<>
											<MetaCount type="unpushed">11</MetaCount>
											{since("8m")}
										</>
									)
								}
							/>
						),
						children: [
							{
								id: "pr-377",
								row: (place, fold) => (
									<BranchItem
										{...place}
										{...fold}
										title="fix: retry stalled transfers"
										pr={{ number: 377, state: "open" }}
										meta={
											<>
												<MetaStatus variant="working">CI</MetaStatus>
												{since("8m")}
											</>
										}
										actions={<>{push(4)}</>}
									/>
								),
								children: commits(
									"pr-377",
									["fix: back off between retries", "fix: retry stalled transfers"],
									2,
								),
							},
							{
								id: "pr-280",
								row: (place, fold) => (
									<BranchItem
										{...place}
										{...fold}
										title="feat: resume work on another machine"
										pr={{ number: 280, state: "open" }}
										unread={fold.folded}
										meta={<MetaStatus variant="working">CI</MetaStatus>}
										actions={<>{push(7)}</>}
									/>
								),
								children: commits(
									"pr-280",
									[
										"chore: separator tokens",
										"feat: 28px hunk separator",
										"feat: elapsed time for agents",
									],
									1,
									2,
								),
							},
						],
					},
					{
						id: "pr-292",
						row: (place, fold) => (
							<BranchItem
								{...place}
								{...fold}
								title="chore: bump dependencies"
								pr={{ number: 292, state: "merged" }}
								meta={
									<>
										<MetaCount type="commits">12</MetaCount>
										{since("8m")}
									</>
								}
							/>
						),
						children: commits("pr-292", ["chore: bump vite", "chore: bump react"]),
					},
					{ id: "main-more", row: (place) => <MoreItem {...place} label="3 more" /> },
				],
			},
			{
				id: "mesh-archive",
				row: (place, fold) => (
					<WorktreeItem
						{...place}
						{...fold}
						name="mesh-archive"
						meta={
							<>
								{fold.folded && (
									<>
										<MetaCount type="uncommitted">2</MetaCount>
										<MetaCount type="branch">2</MetaCount>
									</>
								)}
								{since("5h")}
							</>
						}
						actions={update(2)}
					/>
				),
				children: [
					{
						id: "mesh-uncommitted",
						row: (place) => <UncommittedItem {...place} count={2} />,
					},
					{
						id: "resume-on-laptop",
						row: (place, fold) => (
							<BranchItem
								{...place}
								{...fold}
								title="resume-on-laptop"
								meta={<>{since("5h")}</>}
								actions={push(9)}
							/>
						),
						children: commits(
							"resume-on-laptop",
							["feat: pick up where the laptop left off", "feat: sync open files"],
							2,
						),
					},
					{
						id: "offline-cache",
						row: (place) => <BranchItem {...place} title="offline-cache" folded="empty" />,
					},
				],
			},
			{
				id: "scratch",
				row: (place) => (
					<WorktreeItem
						{...place}
						name="scratch"
						folded="empty"
						meta={
							<>
								<MetaCount type="head">empty</MetaCount>
								{since("3d")}
							</>
						}
					/>
				),
			},
		],
	},
	{
		id: "berlin-brutalism",
		row: (place, fold) => (
			<RepoItem
				{...place}
				{...fold}
				name="berlin-brutalism"
				meta={<>{since("2h")}</>}
				actions={update(8)}
			/>
		),
		children: [
			{
				id: "daemon-idle-cpu",
				row: (place, fold) => (
					<BranchItem
						{...place}
						{...fold}
						title="daemon-idle-cpu"
						meta={
							<>
								<MetaCount type="commits">27</MetaCount>
								{since("5h")}
							</>
						}
						actions={<Button size="small">Create PR</Button>}
					/>
				),
				children: commits("daemon-idle-cpu", [
					"perf: sleep while the daemon is idle",
					"perf: batch file events",
				]),
			},
		],
	},
];

/** The machine's card with every row that holds others folding, as a host draws it. */
const FoldingCard: FC = () => {
	const [folded, setFolded] = useState<ReadonlySet<string>>(
		() => new Set(["ios-push-handoff", "pr-377", "pr-292", "resume-on-laptop", "daemon-idle-cpu"]),
	);
	const [machineFolded, setMachineFolded] = useState(false);
	const toggle = (id: string) =>
		setFolded((current) => {
			const next = new Set(current);
			if (!next.delete(id)) next.add(id);
			return next;
		});
	return (
		<Card
			label="pavel--macbook-pro-2"
			header={
				<MachineItem
					name="pavel--macbook-pro-2"
					online
					folded={machineFolded}
					onToggleFolded={() => setMachineFolded(!machineFolded)}
					icon={<Icon name="laptop" />}
					meta={
						machineFolded && (
							<>
								<MetaCount type="repos">2</MetaCount>
								{since("8m")}
							</>
						)
					}
				/>
			}
		>
			{!machineFolded &&
				repositories.map((repository, index) => (
					<Repository key={repository.id} last={index === repositories.length - 1}>
						{layOut([repository], folded, toggle)}
					</Repository>
				))}
		</Card>
	);
};

/**
 * Every row that holds others folds, its chevron in its glyph's place under the pointer; a branch
 * with no commits yet shows none. Every guide shows, faint, and the last row's tail turns into its
 * glyph (`guides`), which the host works out from the tree.
 */
export const Folding = meta.story({
	render: () => <FoldingCard />,
});

const pavel = { seed: "pavel@gitbutler.com" };
const kiril = { seed: "kiril@gitbutler.com" };

/** A branch with no commits of its own yet, as a stack's often are. */
const emptyBranch = (id: string, title: string): TreeNode => ({
	id,
	row: (place) => <BranchItem {...place} title={title} folded="empty" />,
});

/** A branch with commits only it has, `count` of them, folding. */
const unpushedBranch = (id: string, title: string, messages: ReadonlyArray<string>): TreeNode => ({
	id,
	row: (place, fold) => (
		<BranchItem {...place} {...fold} title={title} actions={push(messages.length)} />
	),
	children: commits(id, messages, messages.length),
});

/** What a branch's remote has that it doesn't, folding over its commits. */
const newOnOrigin = (
	id: string,
	commitsOnOrigin: ReadonlyArray<{ message: string; author: CommitAuthor }>,
	withAction = false,
): TreeNode => ({
	id,
	row: (place, fold) => (
		<UpstreamItem
			{...place}
			{...fold}
			remote="origin"
			count={commitsOnOrigin.length}
			authors={[...new Set(commitsOnOrigin.map(({ author }) => author))]}
			actions={withAction && update(commitsOnOrigin.length, "origin")}
		/>
	),
	children: commitsOnOrigin.map(({ message, author }, index) => ({
		id: `${id}-${index}`,
		row: (place) => <CommitItem {...place} message={message} upstream author={author} />,
	})),
});

/** A repository as a long-lived one gets: changes, branches that do nothing yet, branches to push,
 * and a stack of eleven, two of whose branches have commits waiting on origin. */
const busyRepository: ReadonlyArray<TreeNode> = [
	{ id: "r2-uncommitted", row: (place) => <UncommittedItem {...place} count={36} /> },
	emptyBranch("pl-branch-25", "pl-branch-25"),
	emptyBranch("auth", "feature/add-new-user-authentication"),
	unpushedBranch("pl-branch-4", "pl-branch-4asdasda-dsfsdfsdfsdfsdf", [
		"feat: sign in with a passkey",
		"feat: passkey prompt",
		"chore: webauthn types",
		"fix: session refresh",
		"test: passkey sign-in",
		"chore: bump auth deps",
	]),
	unpushedBranch("pl-branch-2", "pl-branch-2", ["fix: empty state copy", "chore: tidy imports"]),
	unpushedBranch("pl-branch-26", "pl-branch-26", ["docs: readme"]),
	{
		id: "r2-stack",
		stack: true,
		row: (place, fold) => (
			<StackCaption
				{...place}
				{...fold}
				count={11}
				tip="change a few (1-3) files. Just want to check"
			/>
		),
		children: [
			{
				id: "pr-24",
				row: (place, fold) => (
					<BranchItem
						{...place}
						{...fold}
						title="change a few (1-3) files. Just want to check"
						pr={{ number: 24, state: "open" }}
						authors={fold.folded ? [kiril] : undefined}
					/>
				),
				children: [
					newOnOrigin(
						"pr-24-origin",
						[{ message: "fix: typo in the readme", author: kiril }],
						true,
					),
				],
			},
			emptyBranch("pl-branch-10", "pl-branch-10"),
			{
				id: "pl-branch-12",
				row: (place, fold) => <BranchItem {...place} {...fold} title="pl-branch-12" />,
				children: [
					newOnOrigin("pl-branch-12-origin", [
						{ message: "chore: rename the config key", author: kiril },
					]),
				],
			},
			...["14", "15", "17", "5", "7asdasd", "7asdasd-1", "7asdasd-2", "8"].map((name) =>
				emptyBranch(`pl-branch-${name}`, `pl-branch-${name}`),
			),
		],
	},
	{
		id: "unnamed",
		row: (place, fold) => (
			<BranchItem
				{...place}
				{...fold}
				title="Unnamed branch"
				meta={<MetaCount type="unpushed">1</MetaCount>}
			/>
		),
		children: commits("unnamed", ["wip"], 1),
	},
];

/** A repository whose stack nests deepest: a branch with its remote's merge open under it, and a
 * second stack last, so the card ends on a stack's tail. */
const deepRepository: ReadonlyArray<TreeNode> = [
	{ id: "r3-uncommitted", row: (place) => <UncommittedItem {...place} count={4} /> },
	{
		id: "r3-stack",
		stack: true,
		row: (place, fold) => <StackCaption {...place} {...fold} count={3} tip="feat: faint guides" />,
		children: [
			{
				id: "pr-412",
				row: (place, fold) => (
					<BranchItem
						{...place}
						{...fold}
						title="feat: faint guides"
						pr={{ number: 412, state: "open" }}
						meta={<MetaStatus variant="working">CI</MetaStatus>}
						actions={push(2)}
					/>
				),
				children: commits("pr-412", ["feat: faint guides", "feat: one guide colour"], 2),
			},
			{
				id: "pr-405",
				row: (place, fold) => (
					<BranchItem
						{...place}
						{...fold}
						title="refactor: tree guides from the list"
						pr={{ number: 405, state: "draft" }}
					/>
				),
				children: [
					{
						id: "pr-405-origin",
						row: (place, fold) => (
							<UpstreamItem
								{...place}
								{...fold}
								remote="origin"
								count={2}
								authors={[kiril, pavel]}
								actions={update(2, "origin")}
							/>
						),
						children: [
							{
								id: "pr-405-merge",
								row: (place, fold) => (
									<CommitItem
										{...place}
										{...fold}
										message="Merge #401: chained guides"
										upstream
										merge
										authors={[kiril]}
									/>
								),
								children: [
									{
										id: "pr-405-merged",
										row: (place) => (
											<CommitItem
												{...place}
												message="feat: chained guides"
												upstream
												author={kiril}
											/>
										),
									},
								],
							},
							{
								id: "pr-405-test",
								row: (place) => (
									<CommitItem
										{...place}
										message="test: guides for a stack"
										upstream
										author={pavel}
									/>
								),
							},
						],
					},
					...commits("pr-405", ["refactor: one pass over the rows", "chore: guide kinds"]),
				],
			},
			{
				id: "pr-398",
				row: (place, fold) => (
					<BranchItem
						{...place}
						{...fold}
						title="chore: guide colour tokens"
						pr={{ number: 398, state: "merged" }}
					/>
				),
				children: commits("pr-398", ["chore: guide colour tokens"]),
			},
		],
	},
	unpushedBranch("hotfix", "hotfix/unread-bar", ["fix: unread bar height"]),
	{
		id: "r3-stack-2",
		stack: true,
		row: (place, fold) => <StackCaption {...place} {...fold} count={2} tip="docs: sidebar notes" />,
		children: [
			emptyBranch("pr-421", "docs: sidebar notes"),
			emptyBranch("pr-420", "fix: folded rows carry unread"),
		],
	},
];

/** A repository's card with every row that holds others folding, the repository on top. */
const RepositoryCard: FC<{
	name: string;
	nodes: ReadonlyArray<TreeNode>;
	initiallyFolded: ReadonlyArray<string>;
}> = ({ name, nodes, initiallyFolded }) => {
	const [folded, setFolded] = useState<ReadonlySet<string>>(() => new Set(initiallyFolded));
	const [repoFolded, setRepoFolded] = useState(false);
	const toggle = (id: string) =>
		setFolded((current) => {
			const next = new Set(current);
			if (!next.delete(id)) next.add(id);
			return next;
		});
	return (
		<RepoCard
			label={name}
			header={
				<RepoItem
					name={name}
					folded={repoFolded}
					onToggleFolded={() => setRepoFolded(!repoFolded)}
				/>
			}
		>
			{!repoFolded && layOut(nodes, folded, toggle)}
		</RepoCard>
	);
};

/**
 * A repository as one gets after a while: changes, branches with nothing on them yet, branches to
 * push, and a stack of eleven whose line runs past its branches and ends in a tail into the last.
 * Two of its branches have commits waiting on origin, under them.
 */
export const LongStack = meta.story({
	render: () => (
		<RepositoryCard
			name="test-repo-2"
			nodes={busyRepository}
			initiallyFolded={[
				"pl-branch-4",
				"pl-branch-2",
				"pl-branch-26",
				"pr-24-origin",
				"pl-branch-12-origin",
				"unnamed",
			]}
		/>
	),
});

/**
 * A stack nested as deep as a tree goes: a branch with its remote's merge open under it, the
 * merge's own commit under that. A second stack is last, so the card ends on its tail.
 */
export const DeepStack = meta.story({
	render: () => (
		<RepositoryCard
			name="but-dev"
			nodes={deepRepository}
			initiallyFolded={["pr-412", "pr-398", "hotfix"]}
		/>
	),
});

/**
 * A selected row: the solid fill while the list holds the selection focus, inverting what it
 * shows, and the quiet one in a list that has lost it. A selected row keeps its state at its
 * end.
 */
export const Selection = meta.story({
	parameters: { design: { type: "figma", url: core("2594-15770") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<Card label="pavel--macbook-pro-2" header={machine} focused>
				<Tree selected="commit" />
			</Card>
			<Card label="pavel--macbook-pro-2" header={machine}>
				<Tree selected="ios-push-handoff" />
			</Card>
		</div>
	),
});

/** A sidebar of repositories, a card each, where a click selects a row. */
const NextStepSidebar: FC<{ initial: string; focused?: boolean }> = ({
	initial,
	focused = true,
}) => {
	const [selected, setSelected] = useState(initial);
	const row = (id: string) => ({ selected: selected === id, onClick: () => setSelected(id) });
	return (
		<div
			data-selection-focused={focused}
			style={{ display: "flex", flexDirection: "column", gap: 8 }}
		>
			<RepoCard
				label="mesh-archive"
				header={<RepoItem name="mesh-archive" folded={false} {...row("mesh-archive")} />}
			>
				<BranchItem title="review-cards" folded {...row("review-cards")} actions={push(1)} />
				<BranchItem title="cursor-api" folded {...row("cursor-api")} actions={push(3)} />
			</RepoCard>
			<RepoCard
				label="berlin-brutalism"
				header={
					<RepoItem
						name="berlin-brutalism"
						folded={false}
						{...row("berlin-brutalism")}
						actions={update(3)}
					/>
				}
			>
				<UncommittedItem count={1} {...row("uncommitted")} />
				<BranchItem
					title="fix: retry stalled transfers"
					pr={{ number: 104, state: "open" }}
					folded
					{...row("104")}
					meta={<MetaStatus variant="passed">CI</MetaStatus>}
					actions={push(2)}
				/>
				<BranchItem
					title="chore: bump dependencies"
					pr={{ number: 92, state: "merged" }}
					folded
					{...row("92")}
				/>
			</RepoCard>
			<RepoCard
				label="but-dev"
				header={<RepoItem name="but-dev" folded={false} {...row("but-dev")} actions={update(23)} />}
			>
				<BranchItem title="hunk-separator" folded {...row("hunk-separator")} actions={push(1)} />
			</RepoCard>
		</div>
	);
};

/**
 * The next step on a selected row: Push and Update keep their colour on the row's solid fill, in
 * the other scheme's values. A branch to push, a repository behind its target, a pull request with
 * its checks, and the same row in a list that has lost the focus. Click any row to select it.
 */
export const SelectedNextStep = meta.story({
	parameters: { layout: "wide" },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<NextStepSidebar initial="cursor-api" />
			<NextStepSidebar initial="berlin-brutalism" />
			<NextStepSidebar initial="104" />
			<NextStepSidebar initial="104" focused={false} />
		</div>
	),
});

const PAGE = 12;
const tail = [
	"mesh-archive",
	"review-cards",
	"daemon-idle-cpu",
	"redact-remote-creds",
	"offline-cache",
	"docs-mesh-setup",
	"android-paging",
	"stale-worktree",
	"ios-share-sheet",
	"cursor-api",
	"archive-api",
	"retry-transfers",
	"push-handoff",
	"entry-avatar-pic",
	"hunk-separator",
	"agent-elapsed",
	"skill-soup",
	"ci-state",
	"pr-state-after-merge",
	"resume-on-laptop",
];

/** A repository's twenty branches: the five most recent, then the rest a page at a time. */
const PagedBranches: FC = () => {
	const [pages, setPages] = useState(0);
	const shown = Math.min(tail.length, 5 + pages * PAGE);
	const left = tail.length - shown;
	return (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<Repository last>
				<RepoItem name="but-dev" folded={false} />
				<UncommittedItem count={10} depth={1} />
				{tail.slice(0, shown).map((title, i) => (
					<BranchItem
						key={title}
						title={title}
						depth={1}
						folded
						meta={
							<>
								<MetaCount type="commits">{(i % 7) + 1}</MetaCount>
								<MetaCount type="age">{i + 1}h</MetaCount>
							</>
						}
					/>
				))}
				<MoreItem
					depth={1}
					label={left > 0 ? `${Math.min(left, PAGE)} more branches` : "Show fewer branches"}
					expanded={left === 0}
					onClick={() => setPages(left > 0 ? pages + 1 : 0)}
				/>
			</Repository>
		</Card>
	);
};

const moreRepos = [
	"skill-soup",
	"figma-plugin",
	"gitbutler",
	"mesh-lab",
	"dotfiles",
	"blog",
	"photo-sorter",
	"tiny-ci",
	"notes",
	"pnpm-patches",
	"ui-kit",
	"playground",
];

/** A machine's repositories: the recent two open, the other twelve behind a row of their own. */
const PagedRepos: FC = () => {
	const [pages, setPages] = useState(0);
	const shown = Math.min(moreRepos.length, pages * PAGE);
	const left = moreRepos.length - shown;
	return (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<Repository>
				<RepoItem name="but-dev" folded={false} />
				<UncommittedItem count={10} depth={1} />
				<BranchItem
					title="mesh-archive"
					depth={1}
					folded
					meta={
						<>
							<MetaCount type="unpushed">2</MetaCount>
							<MetaCount type="age">8m</MetaCount>
						</>
					}
				/>
			</Repository>
			<Repository>
				<RepoItem
					name="berlin-brutalism"
					folded={false}
					meta={
						<>
							<MetaCount type="behind">1</MetaCount>
							<MetaCount type="age">1h</MetaCount>
						</>
					}
				/>
				<UncommittedItem count={6} depth={1} />
				<BranchItem
					title="Upgrade to Next 16, React 19 and three r186; reduce GPU usage"
					pr={{ number: 1, state: "merged" }}
					depth={1}
					folded
					meta={
						<>
							<MetaCount type="commits">2</MetaCount>
							<MetaCount type="age">1d</MetaCount>
						</>
					}
				/>
			</Repository>
			{moreRepos.slice(0, shown).map((name, i) => (
				<Repository key={name}>
					<RepoItem name={name} folded meta={<MetaCount type="age">{i + 2}d</MetaCount>} />
				</Repository>
			))}
			<Repository last>
				<MoreItem
					label={left > 0 ? `${Math.min(left, PAGE)} more repos` : "Show fewer repos"}
					expanded={left === 0}
					onClick={() => setPages(left > 0 ? pages + 1 : 0)}
				/>
			</Repository>
		</Card>
	);
};

/** A branch in {@link Unread}: its commits, newest first, and which of them are new to the reader. */
type UnreadBranch = {
	id: string;
	title: string;
	pr?: { number: number; state: "open" | "merged" };
	pushed: boolean;
	commits: ReadonlyArray<{ message: string; unread?: boolean }>;
	push?: number;
};

const unreadBranches: ReadonlyArray<UnreadBranch> = [
	{
		id: "review-cards",
		title: "review-cards",
		pushed: false,
		push: 3,
		commits: [
			{ message: "feat: review card layout", unread: true },
			{ message: "fix: card hover ground", unread: true },
			{ message: "chore: card tokens" },
		],
	},
	{
		id: "454",
		title: "fix: unique cursor names",
		pr: { number: 454, state: "open" },
		pushed: false,
		push: 2,
		commits: [{ message: "fix: unique cursor names" }, { message: "test: cursor names" }],
	},
	{
		id: "cursor-api",
		title: "cursor-api",
		pushed: true,
		commits: [
			{ message: "feat: cursor endpoint", unread: true },
			{ message: "feat: cursor paging" },
			{ message: "docs: cursor api" },
		],
	},
	{
		id: "132",
		title: "feat: archive old worktrees",
		pr: { number: 132, state: "merged" },
		pushed: true,
		commits: [{ message: "feat: archive old worktrees" }, { message: "test: archive" }],
	},
];

/**
 * {@link Unread}'s rows. A folded branch carries the bar for any commit inside it that's new;
 * open, the bar moves to those commits. Selecting a commit reads it, and once none inside is new,
 * the branch has no bar, folded or not.
 */
const UnreadTree: FC = () => {
	const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
	const [read, setRead] = useState<ReadonlySet<string>>(new Set());
	const [selected, setSelected] = useState<string | undefined>();
	const isNew = (branch: UnreadBranch, message: string) =>
		branch.commits.some((c) => c.message === message && c.unread) && !read.has(message);
	const anyNew = (branch: UnreadBranch) => branch.commits.some((c) => isNew(branch, c.message));
	const toggle = (id: string) => () => {
		const next = new Set(open);
		if (next.has(id)) next.delete(id);
		else next.add(id);
		setOpen(next);
	};
	return (
		<Repository last>
			<RepoItem name="but-dev" folded={false} />
			<UncommittedItem count={10} depth={1} />
			{unreadBranches.map((branch) => {
				const isOpen = open.has(branch.id);
				return (
					<Fragment key={branch.id}>
						<BranchItem
							title={branch.title}
							pr={branch.pr}
							depth={1}
							folded={!isOpen}
							onToggleFolded={toggle(branch.id)}
							unread={!isOpen && anyNew(branch)}
							meta={
								branch.pushed &&
								!isOpen && <MetaCount type="commits">{branch.commits.length}</MetaCount>
							}
							actions={branch.push !== undefined && push(branch.push)}
						/>
						{isOpen &&
							branch.commits.map((commit) => (
								<CommitItem
									key={commit.message}
									message={commit.message}
									pushed={branch.pushed}
									depth={2}
									unread={isNew(branch, commit.message)}
									selected={selected === commit.message}
									onClick={() => {
										setSelected(commit.message);
										setRead(new Set(read).add(commit.message));
									}}
								/>
							))}
					</Fragment>
				);
			})}
		</Repository>
	);
};

/**
 * Rows that changed since they were last opened take a notch (`unread`) on the card's edge, out in
 * its padding, where it moves nothing, so the counts line up whether a row has one or not.
 * A folded branch carries the bar for its new commits; open it and the bar moves to them. Select a
 * commit to read it: once a branch has none new, its bar goes.
 */
export const Unread = meta.story({
	render: () => (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<UnreadTree />
		</Card>
	),
});

/** {@link Upstream}'s rows, the heading and a merge folding as the sidebar's do. */
const UpstreamTree: FC = () => {
	const [branch, setBranch] = useState(true);
	const [open, setOpen] = useState(true);
	const [merge, setMerge] = useState(true);
	return (
		<Repository last>
			<RepoItem name="but-dev" folded={false} />
			<BranchItem
				title="perf: cheaper status polling"
				depth={1}
				folded={!branch}
				onToggleFolded={() => setBranch(!branch)}
				meta={<MetaStatus variant="working">CI</MetaStatus>}
				authors={[pavel, kiril]}
				actions={!branch && update(3, "origin")}
			/>
			{branch && (
				<>
					<UpstreamItem
						remote="origin"
						count={3}
						authors={[pavel, kiril]}
						tooltip="3 new commits on origin/perf-cheaper-status-polling, from Pavel Laptev and Kiril Videlov"
						depth={2}
						folded={!open}
						onToggleFolded={() => setOpen(!open)}
						actions={update(3, "origin")}
					/>
					{open && (
						<>
							<CommitItem
								message="Merge #12: retry on timeout"
								upstream
								merge
								authors={[kiril]}
								tooltip="Kiril Videlov · 1h ago"
								depth={3}
								folded={!merge}
								onToggleFolded={() => setMerge(!merge)}
							/>
							{merge && (
								<CommitItem
									message="fix: retry on timeout"
									upstream
									author={kiril}
									tooltip="Kiril Videlov · 1h ago"
									depth={4}
								/>
							)}
							<CommitItem
								message="test: cover a stalled transfer"
								upstream
								author={pavel}
								tooltip="Pavel Laptev · 2h ago"
								depth={3}
							/>
						</>
					)}
					<CommitItem message="docs: handoff notes" depth={2} />
					<CommitItem message="feat: 28px hunk separator" pushed={false} depth={2} />
					<CommitItem message="chore: separator tokens" pushed={false} depth={2} />
				</>
			)}
		</Repository>
	);
};

/**
 * What a branch's remote has that the branch doesn't, as GPUI shows it: a "New on origin" heading
 * one level under the branch, over its own commits, with who the commits come from and Update in
 * place of the count. Open, the commits sit under it, `upstream` and amber, each with its author's
 * picture at its end, a merge folding to the commits it brought in. Fold the heading and its
 * pictures say who; fold the branch and it says both, the pictures and Update in place of its ↓.
 */
export const Upstream = meta.story({
	render: () => (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<UpstreamTree />
		</Card>
	),
});

/**
 * A remote whose commits couldn't load: a NoticeItem says so in their place, with the reason over
 * it and Try again after it.
 */
export const UpstreamFailed = meta.story({
	render: () => (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<Repository last>
				<RepoItem name="but-dev" folded={false} />
				<BranchItem title="perf: cheaper status polling" depth={1} folded={false} />
				<UpstreamItem
					remote="origin"
					count={2}
					tooltip="2 new commits on origin/perf-cheaper-status-polling"
					depth={2}
					folded={false}
					actions={update(2, "origin")}
				/>
				<NoticeItem
					message="Can’t show the commits."
					tooltip="The machine didn’t answer"
					action={{ label: "Try again", onClick: () => {} }}
					depth={3}
				/>
				<CommitItem message="feat: 28px hunk separator" pushed={false} depth={2} />
			</Repository>
		</Card>
	),
});

/**
 * A long list ends in a row that pages through the rest: "12 more" opens the next twelve, and once
 * everything shows it reads "Show fewer" and folds the list back. Click it to step through. Under
 * a repository it sits at the branches' depth; a machine's repositories end in one at the top
 * level, ruled off like a repository of its own.
 */
export const Paging = meta.story({
	parameters: { design: { type: "figma", url: core("2585-8164") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<PagedBranches />
			<PagedRepos />
		</div>
	),
});

const inactive = [
	{ name: "dazzling-sinoussi-031b8a", age: "6d" },
	{ name: "quirky-hopper-7f2e10", age: "9d" },
];

/** A repository whose linked worktrees nobody touched lately, folded or not by `open`. */
const InactiveWorktreesCard: FC<{ open: boolean }> = ({ open: initial }) => {
	const [open, setOpen] = useState(initial);
	return (
		<Card label="pavel--macbook-pro-2" header={machine}>
			<Repository last>
				<RepoItem name="but-dev" folded={false} />
				<WorktreeItem main name="Main worktree" depth={1} folded meta={since("1d")} />
				<WorktreeItem name="mesh-archive" depth={1} folded meta={since("5h")} />
				{open &&
					inactive.map((worktree) => (
						<WorktreeItem
							key={worktree.name}
							name={worktree.name}
							depth={1}
							folded
							meta={since(worktree.age)}
						/>
					))}
				<MoreItem
					depth={1}
					label={open ? "Hide inactive worktrees" : `${inactive.length} inactive worktrees`}
					expanded={open}
					onClick={() => setOpen(!open)}
				/>
			</Repository>
		</Card>
	);
};

/**
 * Linked worktrees with nothing uncommitted that nobody touched lately fold away behind a row at
 * the worktrees' depth, after the active ones: "2 inactive worktrees" shows them, and "Hide
 * inactive worktrees" folds them back. Click it to switch.
 */
export const InactiveWorktrees = meta.story({
	parameters: { design: { type: "figma", url: core("2585-8164") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<InactiveWorktreesCard open={false} />
			<InactiveWorktreesCard open />
		</div>
	),
});

/**
 * A repository's card while its rows load: the header as it will be, over rows of bones, each a
 * glyph and a name, so the card holds its place and nothing moves as the rows land.
 */
export const Loading = meta.story({
	parameters: { design: { type: "figma", url: core("5500-237409") } },
	render: () => (
		<RepoCard label="but-dev" header={<RepoItem name="but-dev" folded={false} />}>
			<div aria-busy style={{ display: "flex", flexDirection: "column" }}>
				{[156, 76, 199, 116].map((width) => (
					<LoadingItem key={width} width={width} />
				))}
			</div>
		</RepoCard>
	),
});

/**
 * A repository whose folder isn't there any more: its row takes the crossed-out glyph and its name
 * recedes, and the card under it says so, with Relocate folder to point it at where it is now.
 */
export const Missing = meta.story({
	parameters: { design: { type: "figma", url: core("5579-132844") } },
	render: () => (
		<RepoCard
			label="berlin-brutalism"
			header={<RepoItem name="berlin-brutalism" folded={false} missing />}
		>
			<div style={{ padding: "8px 10px" }}>
				<EmptyState
					variant="tidy"
					align="start"
					description="This project folder isn’t there any more."
				>
					<Button size="medium" variant="outline">
						<Icon name="folder" />
						Relocate folder
					</Button>
				</EmptyState>
			</div>
		</RepoCard>
	),
});

/** A repository's card with nothing under its header: one quiet line saying why, and nothing to press. */
const EmptyRepoCard: FC<{ children: string }> = ({ children }) => (
	<RepoCard label="but-dev" header={<RepoItem name="but-dev" folded={false} />}>
		<EmptyItem>{children}</EmptyItem>
	</RepoCard>
);

/**
 * A repository with no commits at all: open, its card says so in one quiet line; folded, its row
 * reads `empty` and nothing else.
 */
export const NoCommits = meta.story({
	parameters: { design: { type: "figma", url: core("5603-136558") } },
	render: () => (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 24, alignItems: "flex-start" }}>
			<EmptyRepoCard>No commits yet</EmptyRepoCard>
			<RepoCard
				label="but-dev"
				header={<RepoItem name="but-dev" folded meta={<MetaCount type="empty">empty</MetaCount>} />}
			>
				{null}
			</RepoCard>
		</div>
	),
});

/**
 * The tree while a filter lists what it finds, here "al": each row's name underlines wherever it
 * has the words typed, as a `FileList` underlines its finds. A branch shown only because a commit
 * under it matched underlines nothing.
 */
export const Filtered = meta.story({
	render: () => (
		<RepoCard
			label="berlin-brutalism"
			header={<RepoItem name="berlin-brutalism" folded={false} found={[[11, 13]]} />}
		>
			<BranchItem
				title="Sidebar empty states: quiet lines"
				pr={{ number: 17595, state: "open" }}
				folded={false}
			/>
			<CommitItem
				message="feat(gpui): quiet, left-aligned sidebar empty states"
				pushed={false}
				found={[[24, 26]]}
			/>
		</RepoCard>
	),
});

/**
 * Nothing applied: one quiet line, with branches to apply or without. Applying one is the Branches
 * page's job, not the card's.
 */
export const NothingApplied = meta.story({
	parameters: { design: { type: "figma", url: core("5609-136623") } },
	render: () => <EmptyRepoCard>Nothing applied</EmptyRepoCard>,
});
