#!/usr/bin/env node

/**
 * Checks that the GPUI client's components (crates/but-ui-gpui) keep the variants and sizes of
 * their but-ui-react counterparts, as that crate's CLAUDE.md asks.
 *
 * PARITY says, for each value of a component's variant or size type here, how the crate draws
 * it, or `null` where it doesn't yet. The check fails when:
 *
 * - a value is added here, or renamed, and PARITY doesn't say how GPUI draws it;
 * - PARITY names a value that's gone from here;
 * - PARITY names something the crate's file doesn't have, as after a rename there;
 * - an enum PARITY names has a variant no value here maps to: GPUI drawing what React can't.
 *
 * So a new variant on either side fails until the other gets it, or until it's written down
 * here as a gap. The gaps are listed on every run.
 *
 * How GPUI draws a value, one or more of:
 * - `Enum::Variant`, a variant of a `pub enum` in the file;
 * - `fn name`, a `pub fn` in the file, a builder or the component's own function;
 * - `default`, what the component is with nothing asked of it;
 * - any other text, which the file has to contain, as an argument (`small: bool`).
 *
 * Usage: node scripts/check-gpui-parity.mjs   (exit 1 on any problem)
 */

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const src = join(dirname(fileURLToPath(import.meta.url)), "..", "src");
const crate = join(src, "..", "..", "..", "crates", "but-ui-gpui", "src");

/**
 * @type {{
 *   component: string;
 *   react: string;
 *   type: string;
 *   keys?: true;
 *   gpui: string;
 *   values: Record<string, string[] | null>;
 * }[]}
 */
const PARITY = [
	{
		component: "Button",
		react: "Button.tsx",
		type: "ButtonVariant",
		gpui: "button.rs",
		values: {
			pop: ["ButtonStyle::Pop"],
			outline: ["ButtonStyle::Outline"],
			"outline-inverted": ["ButtonStyle::Outline", "fn inverted"],
			"danger-solid": ["ButtonStyle::DangerSolid"],
			info: ["ButtonStyle::Info"],
			warning: ["ButtonStyle::Warning"],
			success: ["ButtonStyle::Success"],
			ghost: ["ButtonStyle::Ghost"],
			"ghost-inverted": ["ButtonStyle::Ghost", "fn inverted"],
		},
	},
	{
		component: "Button",
		react: "Button.tsx",
		type: "ButtonSize",
		gpui: "button.rs",
		values: { regular: ["default"], medium: ["fn medium"], small: ["fn small"] },
	},
	{
		component: "DropdownButton",
		react: "DropdownButton.tsx",
		type: "DropdownButtonVariant",
		gpui: "button.rs",
		values: {
			pop: ["fn dropdown_button", "ButtonStyle::Pop"],
			outline: ["fn dropdown_button", "ButtonStyle::Outline"],
		},
	},
	{
		component: "MetaPart",
		react: "MetaPart.tsx",
		type: "MetaPartTone",
		gpui: "meta_part.rs",
		values: {
			neutral: ["MetaPartTone::Neutral"],
			green: ["MetaPartTone::Green"],
			amber: ["MetaPartTone::Amber"],
			blue: ["MetaPartTone::Blue"],
			red: ["MetaPartTone::Red"],
			purple: ["MetaPartTone::Purple"],
		},
	},
	{
		component: "MetaPart",
		react: "MetaPart.tsx",
		type: "MetaPartCut",
		gpui: "meta_part.rs",
		values: { end: ["fn meta_part", "fn meta_words"], middle: ["fn meta_path"] },
	},
	{
		component: "RankRow",
		react: "RankRow.tsx",
		type: "RankColumn",
		gpui: "rank_row.rs",
		values: { count: ["RankColumn::Count"], time: ["RankColumn::Time"] },
	},
	{
		component: "Tag",
		react: "Tag.tsx",
		type: "TagSize",
		gpui: "tag.rs",
		values: { small: ["TagSize::Small"], regular: ["TagSize::Regular"] },
	},
	{
		component: "OperationItem",
		react: "SidebarRow.tsx",
		type: "OperationKind",
		gpui: "sidebar_row.rs",
		values: {
			commit: ["OperationKind::Commit"],
			rewrite: ["OperationKind::Rewrite"],
			discard: ["OperationKind::Discard"],
			"take-back": ["OperationKind::TakeBack"],
			branch: ["OperationKind::Branch"],
			update: ["OperationKind::Update"],
			snapshot: ["OperationKind::Snapshot"],
			other: ["OperationKind::Other"],
		},
	},
	{
		component: "ActivityDay",
		react: "ActivityChart.tsx",
		type: "ActivityDayVariant",
		gpui: "activity_chart.rs",
		values: {
			solid: ["ActivityDayVariant::Solid"],
			faint: ["ActivityDayVariant::Faint"],
			quiet: ["ActivityDayVariant::Quiet"],
		},
	},
	{
		component: "MetaCount",
		react: "MetaCount.tsx",
		type: "MetaCountType",
		gpui: "meta_count.rs",
		values: {
			behind: ["MetaCountType::Behind"],
			conflicts: ["MetaCountType::Conflicts"],
			unpushed: ["MetaCountType::Unpushed"],
			rebased: ["MetaCountType::Rebased"],
			commits: ["MetaCountType::Commits"],
			empty: ["MetaCountType::Empty"],
			head: ["MetaCountType::Head"],
			uncommitted: ["MetaCountType::Uncommitted"],
			clean: ["MetaCountType::Clean"],
			age: ["MetaCountType::Age"],
			branch: ["MetaCountType::Branch"],
			worktrees: ["MetaCountType::Worktrees"],
			repos: ["MetaCountType::Repos"],
			"agent-working": ["MetaCountType::AgentWorking"],
			"agent-waiting": ["MetaCountType::AgentWaiting"],
			running: ["MetaCountType::Running"],
			stack: ["MetaCountType::Stack"],
			cpu: ["MetaCountType::Cpu"],
			"cpu-danger": ["MetaCountType::CpuDanger"],
		},
	},
	{
		component: "MetaStatus",
		react: "MetaCount.tsx",
		type: "MetaStatusVariant",
		gpui: "meta_count.rs",
		values: {
			working: ["MetaStatusVariant::Working"],
			passed: ["MetaStatusVariant::Passed"],
			failed: ["MetaStatusVariant::Failed"],
			warning: ["MetaStatusVariant::Warning"],
			neutral: ["MetaStatusVariant::Neutral"],
		},
	},
	{
		component: "StatusLed",
		react: "StatusLed.tsx",
		type: "StatusLedVariant",
		gpui: "status_led.rs",
		values: {
			safe: ["StatusLedVariant::Safe"],
			warning: ["StatusLedVariant::Warning"],
			gray: ["StatusLedVariant::Gray"],
		},
	},
	{
		component: "BranchItem",
		react: "SidebarRow.tsx",
		type: "PullRequestState",
		gpui: "sidebar_row.rs",
		values: {
			draft: ["PullRequestState::Draft"],
			open: ["PullRequestState::Open"],
			closed: ["PullRequestState::Closed"],
			merged: ["PullRequestState::Merged"],
		},
	},
	{
		component: "Badge",
		react: "Badge.tsx",
		type: "BadgeVariant",
		gpui: "badge.rs",
		values: {
			fillGray: ["BadgeVariant::FillGray"],
			lightGray: ["BadgeVariant::LightGray", "fn count_badge"],
			safe: ["BadgeVariant::Safe"],
			warn: ["BadgeVariant::Warn"],
			danger: ["BadgeVariant::Danger"],
			purple: ["BadgeVariant::Purple"],
			blue: ["BadgeVariant::Blue"],
			pop: ["BadgeVariant::Pop"],
		},
	},
	{
		component: "Badge",
		react: "Badge.tsx",
		type: "BadgeSize",
		gpui: "badge.rs",
		values: { regular: ["BadgeSize::Regular"], large: ["BadgeSize::Large"] },
	},
	{
		component: "FileStatusBadge",
		react: "FileStatusBadge.tsx",
		type: "FileStatusType",
		gpui: "file_status_badge.rs",
		values: {
			Addition: ["FileStatus::Addition"],
			Deletion: ["FileStatus::Deletion"],
			Modification: ["FileStatus::Modification"],
			Rename: ["FileStatus::Rename"],
		},
	},
	{
		component: "StatusOperation",
		react: "StatusBar.tsx",
		type: "StatusOperationKind",
		gpui: "status_bar.rs",
		values: {
			move: ["StatusOperationKind::Move"],
			squash: ["StatusOperationKind::Squash"],
			amend: ["StatusOperationKind::Amend"],
			commit: ["StatusOperationKind::Commit"],
			"cherry-pick": ["StatusOperationKind::CherryPick"],
			cut: ["StatusOperationKind::Cut"],
		},
	},
	{
		component: "SegmentedControl",
		react: "SegmentedControl.tsx",
		type: "SegmentedControlSize",
		gpui: "segmented.rs",
		values: { regular: ["fn segmented"], small: ["fn segmented", "small: bool"] },
	},
	{
		component: "Snackbar",
		react: "Snackbar.tsx",
		type: "SnackbarVariant",
		gpui: "snackbar.rs",
		values: {
			info: ["SnackbarVariant::Info"],
			warning: ["SnackbarVariant::Warning"],
			danger: ["SnackbarVariant::Danger"],
			safe: ["SnackbarVariant::Safe"],
		},
	},
	{
		component: "Toasts",
		react: "Toasts.tsx",
		type: "ToastType",
		gpui: "toast.rs",
		values: {
			info: ["ToastType::Info"],
			warning: ["ToastType::Warning"],
			error: ["ToastType::Error"],
			success: ["ToastType::Success"],
		},
	},
	{
		component: "Switch",
		react: "Switch.tsx",
		type: "SwitchSize",
		gpui: "switch.rs",
		values: { default: ["default"], large: ["fn large"] },
	},
	{
		component: "SwitchButton",
		react: "SwitchButton.tsx",
		type: "SwitchButtonVariant",
		gpui: "switch_button.rs",
		values: {
			ghost: ["SwitchButtonStyle::Ghost"],
			outline: ["SwitchButtonStyle::Outline"],
		},
	},
	{
		component: "Modal",
		react: "Popup.tsx",
		type: "ModalSize",
		gpui: "modal.rs",
		values: {
			xsmall: null,
			small: null,
			medium: ["ModalSize::Medium"],
			large: ["ModalSize::Large"],
		},
	},
	{
		component: "Illustration",
		react: "illustrations.ts",
		type: "illustrations",
		keys: true,
		gpui: "illustration.rs",
		values: {
			cactus: ["Illustration::Cactus"],
			"id-card": null,
			papers: ["Illustration::Papers"],
			sleep: null,
			terminal: ["Illustration::Terminal"],
			waving: ["Illustration::Waving"],
		},
	},
];

/** @param {string} path */
const read = (path) => readFileSync(path, "utf8");

/** A file's code without its comments, which name values they don't define. */
const uncommented = (/** @type {string} */ code) =>
	code.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");

/** The string values of `export type <name> = "a" | "b";`, or the keys of `const <name> = {`. */
const reactValues = (/** @type {(typeof PARITY)[number]} */ entry) => {
	const code = uncommented(read(join(src, entry.react)));
	if (entry.keys !== true) {
		const union = new RegExp(`export type ${entry.type} =([^;]*);`).exec(code)?.[1];
		if (union === undefined) return undefined;
		return [...union.matchAll(/"([^"]+)"/g)].map(([, value]) => value);
	}
	const object = new RegExp(`export const ${entry.type} = \\{([^}]*)\\}`).exec(code)?.[1];
	if (object === undefined) return undefined;
	return [...object.matchAll(/^\s*"?([\w-]+)"?\s*[:,]/gm)].map(([, key]) => key);
};

/** The variants of `pub enum <name> { … }` in a Rust file. */
const rustVariants = (/** @type {string} */ code, /** @type {string} */ name) => {
	const body = new RegExp(`pub enum ${name} \\{([\\s\\S]*?)\\n\\}`).exec(code)?.[1];
	if (body === undefined) return undefined;
	return [...uncommented(body).matchAll(/^\s*([A-Z]\w*)\s*[,({]/gm)].map(([, variant]) => variant);
};

/** @type {string[]} */
const problems = [];
/** @type {string[]} */
const gaps = [];
/** Each enum named, by file, and the variants some value maps to. @type {Map<string, Set<string>>} */
const claimed = new Map();

for (const entry of PARITY) {
	const what = entry.type;
	const values = reactValues(entry);
	if (values === undefined) {
		problems.push(`${entry.react} has no ${what}.`);
		continue;
	}
	for (const value of values.filter((value) => !(value in entry.values))) {
		problems.push(
			`${what} "${value}" (${entry.react}): say how ${entry.gpui} draws it, or null if it doesn't yet.`,
		);
	}
	const rust = read(join(crate, entry.gpui));
	for (const [value, drawn] of Object.entries(entry.values)) {
		if (!values.includes(value))
			problems.push(`${what} has no "${value}" any more (${entry.react}).`);
		if (drawn === null) {
			gaps.push(`${entry.component} ${value}`);
			continue;
		}
		for (const part of drawn) {
			const variantOf = /^(\w+)::(\w+)$/.exec(part);
			const fn = /^fn (\w+)$/.exec(part)?.[1];
			const found =
				part === "default" ||
				(variantOf !== null
					? rustVariants(rust, variantOf[1])?.includes(variantOf[2])
					: fn !== undefined
						? new RegExp(`pub fn ${fn}\\b`).test(rust)
						: rust.includes(part));
			if (!found) problems.push(`${entry.gpui} has no ${part}, which draws ${what} "${value}".`);
			if (variantOf !== null) {
				const key = `${entry.gpui} ${variantOf[1]}`;
				claimed.set(key, (claimed.get(key) ?? new Set()).add(variantOf[2]));
			}
		}
	}
}

for (const [key, variants] of claimed) {
	const [file, enumName] = key.split(" ");
	const unmapped = (rustVariants(read(join(crate, file)), enumName) ?? []).filter(
		(variant) => !variants.has(variant),
	);
	for (const variant of unmapped) {
		problems.push(
			`${file}'s ${enumName}::${variant} draws no but-ui-react value: add it there, or map it here.`,
		);
	}
}

if (problems.length > 0) {
	process.stderr.write("check-gpui-parity:\n");
	for (const problem of problems) process.stderr.write(`  ${problem}\n`);
	process.exit(1);
}
process.stdout.write(`check-gpui-parity: GPUI doesn't draw yet: ${gaps.join(", ")}.\n`);
