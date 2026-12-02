import { stories } from "../stories/stories.ts";
import { MetaCount } from "./MetaCount.tsx";
import { NavItem, RepoItem, RowDivider, WorktreeItem } from "./SidebarRow.tsx";
import { RepoCard } from "./story-assets/workspaceTree.tsx";

const core = (node: string) =>
	`https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=${node}`;

const meta = stories({
	title: "Sidebar/RowDivider",
	id: "components-rowdivider",
	component: RowDivider,
	parameters: { design: { type: "figma", url: core("5377-207249") }, width: 316 },
});

/** The line alone: a 14px row with a faint line through its middle. */
export const Default = meta.story({});

/** Under a docs card's leading row, with the pages after it at the top level. */
export const UnderALeadingRow = meta.story({
	render: () => (
		// In a card, as every sidebar row is: never loose on a panel's ground.
		<nav
			aria-label="Pages"
			style={{
				overflow: "hidden",
				border: "1px solid var(--but-border-subtle)",
				borderRadius: "var(--but-radius-card)",
				backgroundColor: "var(--but-background)",
			}}
		>
			<div style={{ display: "flex", flexDirection: "column", gap: 1, padding: 8 }}>
				<NavItem leadingRow name="Docs" icon="docs" />
				<RowDivider />
				<NavItem name="Overview" icon="docs" />
				<NavItem name="Emphasis" icon="bullseye" />
				<NavItem name="Icons" icon="file-text" />
			</div>
		</nav>
	),
});

/** Under the `RepoItem` that heads a repository's card, above its worktrees. */
export const UnderARepository = meta.story({
	render: () => (
		<RepoCard label="but-dev" header={<RepoItem name="but-dev" folded={false} />}>
			<WorktreeItem
				main
				name="Main worktree"
				folded
				meta={<MetaCount type="uncommitted">22</MetaCount>}
			/>
			<WorktreeItem name="review-ios" folded meta={<MetaCount type="uncommitted">17</MetaCount>} />
		</RepoCard>
	),
});
