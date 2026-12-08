import { RadioGroup } from "@base-ui/react";
import { stories } from "../stories/stories.ts";
import { Icon } from "./Icon.tsx";
import { SelectableCard } from "./SelectableCard.tsx";

const meta = stories({
	title: "Actions/SelectableCard",
	id: "components-selectablecard",
	component: SelectableCard,
	parameters: {
		design: {
			type: "figma",
			url: "https://www.figma.com/design/cqdnAotT8n9op8WGYLOHg4/%F0%9F%8D%91-But-UI?node-id=5996-477",
		},
	},
});

const providers = [
	{ name: "OpenAI", icon: "codex" },
	{ name: "Anthropic", icon: "claude" },
	{ name: "Ollama", icon: "laptop" },
	{ name: "LM Studio", icon: "laptop" },
] as const;

/** Cards in Base UI's `RadioGroup`, a glyph for each choice's picture. */
export const Default = meta.story({
	render: () => (
		<RadioGroup
			defaultValue="Anthropic"
			aria-label="AI provider"
			style={{ display: "grid", gridTemplateColumns: "repeat(4, 120px)", gap: 8 }}
		>
			{providers.map(({ name, icon }) => (
				<SelectableCard key={name} value={name} label={name}>
					<Icon name={icon} size={20} />
				</SelectableCard>
			))}
		</RadioGroup>
	),
});

/** A theme's colours, light and dark, side by side. */
const Swatch = ({ ground, ink }: { ground: string; ink: string }) => (
	<span
		style={{
			flex: "1 1 0",
			display: "flex",
			flexDirection: "column",
			gap: 6,
			padding: 10,
			blockSize: 64,
			borderRadius: 6,
			background: ground,
			boxShadow: "inset 0 0 0 1px var(--but-border-subtle)",
		}}
	>
		<span style={{ blockSize: 4, inlineSize: "70%", borderRadius: 2, background: ink }} />
		<span style={{ blockSize: 4, inlineSize: "45%", borderRadius: 2, background: ink }} />
	</span>
);

const schemes = [
	{ name: "GitButler", light: "#fbfaf9", dark: "#1f1e1d", ink: "#7d64b9" },
	{ name: "Nord", light: "#eceff4", dark: "#2e3440", ink: "#5e81ac" },
	{ name: "Solarized", light: "#fdf6e3", dark: "#002b36", ink: "#268bd2" },
];

/** Colour schemes, each shown in a light and a dark preview, one with a `detail`. */
export const Pictures = meta.story({
	render: () => (
		<RadioGroup
			defaultValue="GitButler"
			aria-label="Colour scheme"
			style={{ display: "grid", gridTemplateColumns: "repeat(3, 180px)", gap: 8 }}
		>
			{schemes.map(({ name, light, dark, ink }) => (
				<SelectableCard
					key={name}
					value={name}
					label={name}
					detail={name === "Solarized" ? "dark only" : undefined}
				>
					<Swatch ground={light} ink={ink} />
					<Swatch ground={dark} ink={ink} />
				</SelectableCard>
			))}
		</RadioGroup>
	),
});

export const Disabled = meta.story({
	render: () => (
		<RadioGroup
			defaultValue="OpenAI"
			disabled
			aria-label="AI provider"
			style={{ display: "grid", gridTemplateColumns: "repeat(2, 120px)", gap: 8 }}
		>
			<SelectableCard value="OpenAI" label="OpenAI">
				<Icon name="codex" size={20} />
			</SelectableCard>
			<SelectableCard value="Anthropic" label="Anthropic">
				<Icon name="claude" size={20} />
			</SelectableCard>
		</RadioGroup>
	),
});
