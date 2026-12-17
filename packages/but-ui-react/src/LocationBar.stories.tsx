import { stories } from "../stories/stories.ts";
import { useState, type FC } from "react";
import { Breadcrumbs, CrumbMenuButton, type Crumb } from "./Breadcrumbs.tsx";
import { Button } from "./Button.tsx";
import { Icon } from "./Icon.tsx";
import { LocationBar, LocationBarDivider } from "./LocationBar.tsx";
import { MenuRadioGroup, MenuRadioItem } from "./Menu.tsx";
import { StatusLed } from "./StatusLed.tsx";
import { Tooltip } from "./Tooltip.tsx";

const meta = stories({
	title: "Preview/LocationBar",
	id: "components-locationbar",
	component: LocationBar,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=3069-37473",
		},
		layout: "bar",
	},
});

/** Mesh, machine, repo; the machine's ⌃⌄ jumps to the mesh's other machines. */
const Trail: FC<{ below?: Array<Crumb> }> = ({ below = [] }) => {
	const [machine, setMachine] = useState("pavel--macbook-pro-2");
	return (
		<Breadcrumbs
			items={[
				{ label: "mesh", href: "#mesh" },
				{
					label: machine,
					href: "#machine",
					menu: (
						<MenuRadioGroup value={machine} onValueChange={setMachine}>
							<MenuRadioItem value="pavel--macbook-pro-2">pavel--macbook-pro-2</MenuRadioItem>
							<MenuRadioItem value="studio-desktop">studio-desktop</MenuRadioItem>
							<MenuRadioItem value="mac-mini">mac-mini</MenuRadioItem>
						</MenuRadioGroup>
					),
				},
				{ label: "but-dev", href: "#repo" },
				...below,
			]}
		/>
	);
};

/** Its glyph shows the panes that are open: both, or the preview alone once the sidebar is folded
 * away. */
const SidebarToggle: FC<{ hidden?: boolean }> = ({ hidden = false }) => (
	<Tooltip content="Toggle sidebar" kbd=".">
		<Button variant="ghost" iconOnly aria-label="Toggle sidebar" aria-pressed={!hidden}>
			<Icon name={hidden ? "preview-pane" : "sidebar-preview-pane"} />
		</Button>
	</Tooltip>
);

const Back: FC = () => (
	<Tooltip content="Back">
		<Button variant="ghost" iconOnly aria-label="Back">
			<Icon name="arrow-left" />
		</Button>
	</Tooltip>
);

/** The repo's other checkouts: how many, how many differ, and a ⌃⌄ to list them. */
const Elsewhere: FC = () => (
	<span style={{ display: "inline-flex", alignItems: "center", columnGap: 4 }}>
		Also in 2 places
		<span aria-hidden style={{ color: "var(--but-subtle-foreground)" }}>
			·
		</span>
		<span style={{ color: "var(--but-warning-text)" }}>1 differs</span>
		<CrumbMenuButton aria-label="Other places" />
	</span>
);

/** The machine's state: a dot and a word, then Refresh. */
const Live: FC = () => (
	<>
		<span style={{ display: "inline-flex", alignItems: "center", columnGap: 6 }}>
			<StatusLed variant="safe" aria-hidden />
			live
		</span>
		<Tooltip content="Refresh">
			<Button variant="ghost" iconOnly aria-label="Refresh">
				<Icon name="refresh" />
			</Button>
		</Tooltip>
	</>
);

/** With the sidebar showing: its toggle, where the page sits, and the machine's state. */
export const Default = meta.story({
	args: {
		leading: <SidebarToggle />,
		children: <Trail />,
		state: (
			<>
				<Elsewhere />
				<Live />
			</>
		),
	},
});

/** With the sidebar hidden, Back follows its toggle, so there is a way up without it. */
export const SidebarHidden = meta.story({
	args: {
		leading: (
			<>
				<SidebarToggle hidden />
				<LocationBarDivider />
				<Back />
			</>
		),
		children: <Trail />,
		state: <Live />,
	},
});

/** In a narrow pane the state keeps its size and the trail folds into "…". */
export const Narrow = meta.story({
	parameters: { width: 420 },
	args: {
		leading: <SidebarToggle />,
		children: <Trail below={[{ label: "Main worktree", href: "#worktree" }]} />,
		state: <Live />,
	},
});

/**
 * On a phone the view fills the screen and there is no sidebar beside it to toggle: Back alone
 * leads, the way out of the view.
 */
export const Phone = meta.story({
	parameters: { width: 375 },
	args: {
		leading: <Back />,
		children: <Trail />,
		state: <Live />,
	},
});
