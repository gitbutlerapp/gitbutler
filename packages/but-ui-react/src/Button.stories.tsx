import { stories } from "../stories/stories.ts";
import { Button, type ButtonProps } from "./Button.tsx";
import { Icon } from "./Icon.tsx";
import { Kbd } from "./Kbd.tsx";
import { Segment, SegmentedControl } from "./SegmentedControl.tsx";
import { ToggleGroupStyles, ToggleStyles } from "./ToggleGroup.tsx";
import { Toggle, ToggleGroup } from "@base-ui/react";
import React from "react";

const meta = stories({
	title: "Actions/Button",
	id: "components-button",
	component: Button,
});

const invertedDemoStyle: React.CSSProperties = {
	display: "inline-flex",
	padding: 8,
	borderRadius: 8,
	backgroundColor: "var(--but-inverse)",
};

export const Default = meta.story({
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=217-317",
		},
	},
	args: {
		children: "Button",
		variant: "pop",
		size: "regular",
		showIcon: false,
		busy: false,
	},
	render: (args: ButtonProps & { showIcon?: boolean }) => {
		const { showIcon, children, ...buttonArgs } = args;

		const button = (
			<Button {...buttonArgs}>
				{showIcon ? (
					<>
						<Icon name="plus" />
						{children}
					</>
				) : (
					children
				)}
			</Button>
		);

		if (args.variant === "ghost-inverted") return <div style={invertedDemoStyle}>{button}</div>;

		return button;
	},
});

export const Variants = meta.story({
	render: () => (
		<div style={{ display: "grid", gridTemplateColumns: "repeat(6, max-content)", gap: 12 }}>
			<Button variant="pop">Button</Button>
			<Button variant="outline">Button</Button>
			<div style={invertedDemoStyle}>
				<Button variant="outline-inverted">Button</Button>
			</div>
			<Button variant="ghost">Button</Button>
			<div style={invertedDemoStyle}>
				<Button variant="ghost-inverted">Button</Button>
			</div>
			<Button variant="danger-solid">Button</Button>
		</div>
	),
});

/**
 * The three sizes: `regular` at 28px for forms, toolbars and modal footers, `medium` at 24px for a
 * dense header, and `small` at 20px inside a row or a line of text.
 */
export const Sizes = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
			{(["regular", "medium", "small"] as const).map((size) => (
				<div key={size} style={{ display: "flex", gap: 12, alignItems: "center" }}>
					<Button variant="pop" size={size}>
						Button
					</Button>
					<Button variant="outline" size={size}>
						<Icon name="plus" />
						New branch
					</Button>
					<Button variant="ghost" size={size} iconOnly aria-label="More">
						<Icon name="kebab" />
					</Button>
				</div>
			))}
		</div>
	),
});

/**
 * The coloured outlines, each a count's next step in a row: Push beside the unpushed count in blue,
 * Update beside what's behind in amber, Merge once checks pass in green. The number and the count's
 * glyph say what the step acts on.
 */
export const Colours = meta.story({
	render: () => (
		<div style={{ display: "flex", gap: 12, alignItems: "center" }}>
			<Button size="small" variant="info" aria-label="Push 8 commits">
				<Icon name="arrow-up" />8
			</Button>
			<Button size="small" variant="warning" aria-label="Update 3 commits">
				<Icon name="arrow-down" />3
			</Button>
			<Button size="small" variant="success">
				Merge
			</Button>
			<Button variant="info">Push</Button>
			<Button variant="warning">Update</Button>
			<Button variant="success">Merge</Button>
		</div>
	),
});

/**
 * The same steps on a selected row's solid fill, beside an `outline-inverted` action: the colours
 * take the other scheme's values, and every edge is stronger than on a plain row, as a faint light
 * line on a dark fill reads fainter than the same dark line on a light one.
 */
export const ColoursOnASelection = meta.story({
	render: () => (
		<div
			style={{
				["--selection-inverted" as string]: "true",
				display: "inline-flex",
				gap: 8,
				alignItems: "center",
				padding: 8,
				borderRadius: 8,
				backgroundColor: "var(--but-inverse)",
				color: "var(--but-inverse-foreground)",
			}}
		>
			<Button size="small" variant="info" aria-label="Push 8 commits">
				<Icon name="arrow-up" />8
			</Button>
			<Button size="small" variant="warning" aria-label="Update 3 commits">
				<Icon name="arrow-down" />3
			</Button>
			<Button size="small" variant="success">
				Merge
			</Button>
			<Button size="small" variant="outline-inverted" iconOnly aria-label="Stop watching">
				<Icon name="eye-closed" />
			</Button>
		</div>
	),
});

const BusySteps = () => {
	const [running, setRunning] = React.useState<string | null>(null);
	const run = (name: string) => () => {
		setRunning(name);
		setTimeout(() => setRunning(null), 3000);
	};
	const steps = (busy: (name: string) => boolean, press?: (name: string) => () => void) => (
		<>
			<Button
				size="small"
				variant="info"
				aria-label="Push 8 commits"
				busy={busy("push")}
				onClick={press?.("push")}
			>
				<Icon name="arrow-up" />8
			</Button>
			<Button
				size="small"
				variant="warning"
				aria-label="Update 3 commits"
				busy={busy("update")}
				onClick={press?.("update")}
			>
				<Icon name="arrow-down" />3
			</Button>
			<Button variant="outline" busy={busy("fetch")} onClick={press?.("fetch")}>
				<Icon name="refresh" />
				Fetch
			</Button>
			<Button variant="outline" busy={busy("retry")} onClick={press?.("retry")}>
				Try again
			</Button>
			<Button
				variant="ghost"
				iconOnly
				aria-label="More"
				busy={busy("more")}
				onClick={press?.("more")}
			>
				<Icon name="kebab" />
			</Button>
			<Button variant="pop" busy={busy("commit")} onClick={press?.("commit")}>
				Commit
			</Button>
		</>
	);
	return (
		<div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
			<div style={{ display: "flex", gap: 12, alignItems: "center" }}>
				{steps((name) => running === name, run)}
			</div>
			<div style={{ display: "flex", gap: 12, alignItems: "center" }}>{steps(() => true)}</div>
		</div>
	);
};

/**
 * `busy` while a button's own act runs. It can't be pressed again but keeps focus and its tooltip.
 * After 300ms, so a quick act never flashes it, a spinner takes the leading icon's place, or leads
 * a label with none, and the label, icons and spinner step back together while the frame keeps its
 * colour. Press one to run it for three seconds; the row below stays busy.
 */
export const Busy = meta.story({
	render: () => <BusySteps />,
});

/**
 * `danger-solid` takes pop's place when the act that finishes the work destroys something: the
 * answer to "Discard 3 files?", after a ghost Cancel. An act that can't be taken back is never a
 * button of its own elsewhere; it goes in the `⋯` menu and asks first.
 */
export const Danger = meta.story({
	render: () => (
		<div style={{ display: "flex", gap: 8 }}>
			<Button variant="ghost">Cancel</Button>
			<Button variant="danger-solid">Discard</Button>
		</div>
	),
});

export const IconOnly = meta.story({
	render: () => (
		<div style={{ display: "flex", gap: 12 }}>
			<Button variant="pop" iconOnly aria-label="Pop action">
				<Icon name="plus" />
			</Button>
			<Button variant="outline" iconOnly aria-label="Outline action">
				<Icon name="plus" />
			</Button>
			<div style={invertedDemoStyle}>
				<Button variant="outline-inverted" iconOnly aria-label="Outline inverted action">
					<Icon name="plus" />
				</Button>
			</div>
			<Button variant="ghost" iconOnly aria-label="Ghost action">
				<Icon name="plus" />
			</Button>
			<div style={invertedDemoStyle}>
				<Button variant="ghost-inverted" iconOnly aria-label="Ghost inverted action">
					<Icon name="plus" />
				</Button>
			</div>
			<Button variant="danger-solid" iconOnly aria-label="Danger action">
				<Icon name="plus" />
			</Button>
		</div>
	),
});

/**
 * An icon before the label names the action; one after it says where the click leads: a menu, the
 * next step, or out of the app. A filter carries both.
 */
export const WithIconStartAndEnd = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
			<div style={{ display: "flex", gap: 12, alignItems: "center" }}>
				<Button variant="outline">
					<Icon name="plus" />
					New branch
				</Button>
				<Button variant="ghost">
					<Icon name="refresh" />
					Refresh
				</Button>
			</div>
			<div style={{ display: "flex", gap: 12, alignItems: "center" }}>
				<Button variant="outline">
					Sort by date
					<Icon name="chevron-down" />
				</Button>
				<Button variant="pop">
					Continue
					<Icon name="arrow-right" />
				</Button>
				<Button variant="ghost">
					Open on GitHub
					<Icon name="arrow-up-right" />
				</Button>
			</div>
			<div style={{ display: "flex", gap: 12, alignItems: "center" }}>
				<Button variant="outline">
					<Icon name="filter" />
					Author
					<Icon name="chevron-down" />
				</Button>
			</div>
		</div>
	),
});

const kbdExamples = [
	{ variant: "pop", label: "Commit", hotkey: "Mod+Enter" },
	{ variant: "outline", label: "Toggle files", hotkey: "F" },
	{ variant: "ghost", label: "Amend", hotkey: "Shift+A" },
	{ variant: "danger-solid", label: "Delete", hotkey: "Mod+Backspace" },
] as const;

export const WithKbd = meta.story({
	render: () => (
		<div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
			{(["regular", "medium", "small"] as const).map((size) => (
				<div key={size} style={{ display: "flex", gap: 12, alignItems: "center" }}>
					{kbdExamples.map(({ variant, label, hotkey }) => (
						<Button key={variant} variant={variant} size={size}>
							{label}
							<Kbd hotkey={hotkey} variant="button" />
						</Button>
					))}
				</div>
			))}
		</div>
	),
});

/**
 * A dense header's controls, all 24px: a small `SegmentedControl`, a `ToggleGroup` of medium
 * toggles and medium buttons, so the row reads as one line.
 */
export const DenseHeader = meta.story({
	render: () => (
		<div style={{ display: "flex", gap: 8, alignItems: "center" }}>
			<SegmentedControl size="small" aria-label="Range" defaultValue="24h">
				<Segment value="1h">1h</Segment>
				<Segment value="24h">24h</Segment>
				<Segment value="7d">7d</Segment>
			</SegmentedControl>
			<ToggleGroup render={<ToggleGroupStyles />} defaultValue={["humans"]} aria-label="Show">
				<Toggle render={<ToggleStyles size="medium" />} value="humans">
					Humans
				</Toggle>
				<Toggle render={<ToggleStyles size="medium" />} value="agents">
					Agents
				</Toggle>
			</ToggleGroup>
			<Button variant="outline" size="medium">
				<Icon name="plus" />
				New branch
			</Button>
			<Button variant="ghost" size="medium" iconOnly aria-label="More">
				<Icon name="kebab" />
			</Button>
		</div>
	),
});
