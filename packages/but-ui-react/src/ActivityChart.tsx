import {
	useRef,
	type ComponentProps,
	type FC,
	type KeyboardEvent,
	type PointerEvent,
	type ReactNode,
} from "react";
import styles from "./ActivityChart.module.css";
import { Button } from "./Button.tsx";
import { classes } from "./classes.ts";
import { RankCaption, RankHeading } from "./RankRow.tsx";
import { Tooltip } from "./Tooltip.tsx";

/** How a day's bar reads. */
export type ActivityDayVariant =
	/** A day in the last week, or among the days picked while some are. */
	| "solid"
	/** A day before the last week, or outside the days picked. */
	| "faint"
	/** A day with nothing: a 2px rule, never a faint bar. */
	| "quiet";

/**
 * One day's bar in an {@link ActivityChart}: as tall as its count against the busiest day's,
 * standing on the baseline, rounded at the top only. The chart draws its days; this is for a
 * chart of another shape.
 *
 * @figma `tone` is the variant; the bar's height is its instance's, up to 56px.
 * @see packages/but-ui/design/components/activity-charts.md
 * @import import { ActivityDay } from "@gitbutler/but-ui-react/ActivityChart.tsx";
 */
export const ActivityDay: FC<
	{
		tone: ActivityDayVariant;
		/** The day's count against the busiest day's, from 0 to 100. A `quiet` day ignores it. */
		share?: number;
	} & ComponentProps<"span">
> = ({ tone, share = 100, className, style, ...props }) => (
	<span
		{...props}
		className={classes(styles.day, styles[tone], className)}
		style={
			tone === "quiet"
				? style
				: { ...style, blockSize: `max(2px, ${Math.min(100, Math.max(0, share))}%)` }
		}
	/>
);

/** The first and last day picked, as indexes into `days`, first ≤ last. */
export type ActivityRange = readonly [number, number];

const ordered = (a: number, b: number): ActivityRange => (a <= b ? [a, b] : [b, a]);

/**
 * How busy something has been, a bar a day, oldest first: the last week's solid and the days
 * before faint, under a heading named Activity whose `caption` says what the last week held.
 *
 * Pressing a day picks it, shift-pressing another or dragging across them picks the days
 * between, and the arrow keys move along the days, with Shift to stretch the pick. While days
 * are picked they are solid and the rest faint, the caption says what they held, and Clear
 * beside it lets go of them. The host keeps the pick and filters what it shows by it.
 *
 * @figma `state=picked` is the chart while `picked` holds days; `default` without.
 * @see packages/but-ui/design/components/activity-charts.md
 * @import import { ActivityChart } from "@gitbutler/but-ui-react/ActivityChart.tsx";
 */
export const ActivityChart: FC<
	{
		/** Each day's count, oldest first, today last. */
		days: ReadonlyArray<number>;
		/** What the heading says: the last week's count, or, while days are picked, those days
		 * and what they held, as "10 – 14 Nov · 35 pull requests". */
		caption: ReactNode;
		/** The days picked, as indexes into `days`. */
		picked?: ActivityRange | null;
		/** Called with the days picked, or `null` when Clear lets go of them. */
		onPick?: (range: ActivityRange | null) => void;
		/** A day's tooltip, as "Wed 12 Nov · 11 pull requests". */
		dayLabel?: (index: number) => string;
		/** The axis under the days: where they start and where they end. */
		axis?: readonly [ReactNode, ReactNode];
	} & ComponentProps<"div">
> = ({
	days,
	caption,
	picked = null,
	onPick,
	dayLabel,
	axis = [`${days.length} days ago`, "Today"],
	className,
	...props
}) => {
	const strip = useRef<HTMLFieldSetElement>(null);
	// Where a drag or a shift-press stretches the pick from.
	const anchor = useRef<number | null>(null);
	const dragging = useRef(false);
	const most = Math.max(1, ...days);
	const last = days.length - 1;
	const focusable = picked?.[1] ?? last;

	const dayAt = (x: number) => {
		const box = strip.current?.getBoundingClientRect();
		if (box === undefined || box.width === 0) return null;
		return Math.min(last, Math.max(0, Math.floor(((x - box.left) / box.width) * days.length)));
	};

	const pick = (day: number, stretch: boolean) => {
		if (stretch && anchor.current !== null) {
			onPick?.(ordered(anchor.current, day));
			return;
		}
		anchor.current = day;
		onPick?.(picked?.[0] === day && picked[1] === day ? null : [day, day]);
	};

	const onPointerDown = (event: PointerEvent<HTMLFieldSetElement>) => {
		const day = dayAt(event.clientX);
		if (day === null || event.button !== 0) return;
		event.preventDefault();
		event.currentTarget.setPointerCapture(event.pointerId);
		dragging.current = true;
		if (event.shiftKey && picked !== null && anchor.current === null) anchor.current = picked[0];
		pick(day, event.shiftKey);
	};

	const onPointerMove = (event: PointerEvent<HTMLFieldSetElement>) => {
		if (!dragging.current || anchor.current === null) return;
		const day = dayAt(event.clientX);
		if (day === null) return;
		const range = ordered(anchor.current, day);
		if (range[0] !== picked?.[0] || range[1] !== picked[1]) onPick?.(range);
	};

	const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, day: number) => {
		const step = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
		if (step === 0) return;
		event.preventDefault();
		const next = Math.min(last, Math.max(0, day + step));
		strip.current?.querySelectorAll("button")[next]?.focus();
		if (event.shiftKey) {
			anchor.current ??= picked?.[0] ?? day;
			onPick?.(ordered(anchor.current, next));
		}
	};

	return (
		<div {...props} className={classes(styles.chart, className)}>
			<RankHeading
				className={styles.heading}
				title="Activity"
				end={
					<>
						<RankCaption caption={caption} />
						{picked !== null && (
							<Button
								variant="ghost"
								size="small"
								onClick={() => {
									anchor.current = null;
									onPick?.(null);
								}}
							>
								Clear
							</Button>
						)}
					</>
				}
			/>
			<fieldset
				ref={strip}
				aria-label="Activity by day"
				className={styles.days}
				onPointerDown={onPointerDown}
				onPointerMove={onPointerMove}
				onPointerUp={() => {
					dragging.current = false;
				}}
				onPointerCancel={() => {
					dragging.current = false;
				}}
			>
				{days.map((count, day) => {
					const inside = picked !== null && day >= picked[0] && day <= picked[1];
					const tone: ActivityDayVariant =
						count === 0 ? "quiet" : (picked === null ? last - day < 7 : inside) ? "solid" : "faint";
					const label = dayLabel?.(day) ?? `${count}`;
					return (
						// oxlint-disable-next-line react/no-array-index-key -- A day is its place in the range, oldest first.
						<Tooltip key={day} content={label}>
							<button
								type="button"
								className={styles.slot}
								aria-label={label}
								aria-pressed={inside}
								tabIndex={day === focusable ? 0 : -1}
								onKeyDown={(event) => onKeyDown(event, day)}
								onClick={(event) => {
									// A press by pointer picked on pointerdown; this is Enter or Space.
									if (event.detail === 0) pick(day, event.shiftKey);
								}}
							>
								<ActivityDay tone={tone} share={(count / most) * 100} />
							</button>
						</Tooltip>
					);
				})}
			</fieldset>
			<div className={classes("text-11", styles.axis)}>
				<span>{axis[0]}</span>
				<span>{axis[1]}</span>
			</div>
		</div>
	);
};
