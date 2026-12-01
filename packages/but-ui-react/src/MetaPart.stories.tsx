import { stories } from "../stories/stories.ts";
import { MetaCount } from "./MetaCount.tsx";
import { MetaPart, MetaWord } from "./MetaPart.tsx";
import { ViewHeader } from "./ViewHeader.tsx";

const meta = stories({
	title: "Content & status/MetaPart",
	id: "components-metapart",
	component: MetaPart,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=3006-44182",
		},
	},
	args: { icon: "pr", tone: "neutral", children: "2 PRs" },
});

/** One part: its glyph, then its words, in the tone of whose move it is. */
export const Default = meta.story({ args: { icon: "pr", children: "2 PRs" } });

/** Each tone, on a part it suits. */
export const Tones = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
			<MetaPart icon="tag">CLI 0.2.1662</MetaPart>
			<MetaPart icon="tick" tone="green">
				CLI 0.2.1662
			</MetaPart>
			<MetaPart icon="arrow-up" tone="amber">
				CLI 0.2.1521 outdated
			</MetaPart>
			<MetaPart icon="arrow-up" tone="blue">
				4 unpushed
			</MetaPart>
			<MetaPart icon="pr" tone="red">
				2 PRs · 1 failing
			</MetaPart>
		</div>
	),
});

/** A pull request's state, where the page names one outside its tab: a branch in a list of branches. */
export const PullRequestStates = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
			<MetaPart icon="pr" tone="green">
				Open #512
			</MetaPart>
			<MetaPart icon="pr-draft">Draft #512</MetaPart>
			<MetaPart icon="branch-merge" tone="purple">
				Merged #512
			</MetaPart>
			<MetaPart icon="pr-close" tone="red">
				Closed #512
			</MetaPart>
		</div>
	),
});

/** What a commit's, a worktree's and a project's headers say of them beyond the counts. */
export const StatesAndPlaces = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
			<MetaPart icon="warning" tone="amber">
				2 conflicted
			</MetaPart>
			<MetaPart icon="branch-merge" tone="purple">
				In master
			</MetaPart>
			<MetaPart icon="cloud" tone="amber">
				Only on origin
			</MetaPart>
			<MetaPart icon="signed">Signed</MetaPart>
			<MetaPart icon="refresh">Fetched 5m ago</MetaPart>
			<MetaPart icon="folder-copy">2 worktrees</MetaPart>
			<MetaPart icon="globe">2 on other machines</MetaPart>
		</div>
	),
});

/**
 * A folder's path with `cut="middle"`: short of room, its head gives way and its last folder
 * stays, "~/Documents/…/gitbutler".
 */
export const Path = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
			<MetaPart icon="folder" cut="middle">
				~/Documents/GitHub/gitbutler
			</MetaPart>
			<div style={{ display: "flex", width: 160 }}>
				<MetaPart icon="folder" cut="middle">
					~/Documents/GitHub/gitbutler
				</MetaPart>
			</div>
		</div>
	),
});

/** With `href` it opens what it describes, and only then are its words underlined. */
export const Link = meta.story({
	args: { icon: "pr", tone: "red", href: "#", children: "2 PRs · 1 failing" },
});

const RepoHeader = () => (
	<ViewHeader
		title="but-dev"
		meta={
			<>
				<MetaCount type="agent-working">
					3<MetaWord> agents working</MetaWord>
				</MetaCount>
				<MetaPart icon="pr" tone="red" href="#">
					2<MetaWord> PRs</MetaWord> · 1<MetaWord> failing</MetaWord>
				</MetaPart>
				<MetaCount type="branch">review-cards 5m</MetaCount>
			</>
		}
	/>
);

/**
 * A repo's header, MetaParts beside MetaCounts in a ViewHeader's meta line. The pane
 * is a size container over 640px wide, so the words show.
 */
export const InAHeader = meta.story({
	parameters: { layout: "bar" },
	render: () => <RepoHeader />,
});

/** The same header in a pane under 640px wide: each MetaWord drops, the glyphs and numbers stay. */
export const NarrowPane = meta.story({
	parameters: { layout: "bar", width: 420 },
	render: () => <RepoHeader />,
});
