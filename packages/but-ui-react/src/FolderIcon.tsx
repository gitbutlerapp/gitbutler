import styles from "./FolderIcon.module.css";
import { useId, type ComponentProps, type FC } from "react";

type Props = {
	/** The folder is open, its contents shown: an open tree row's. */
	open?: boolean;
} & ComponentProps<"svg">;

/**
 * The folder mark, wherever a folder is named: the workspace header and every directory row in
 * the file tree, closed, or `open` while its contents show. It sits in the 14px box a file's
 * mark has, so files and folders line up down a tree. Callers may size it with CSS.
 *
 * @figma The drawing shows the light theme's teal; the code takes each stop from the accent, so
 * the folder follows the accent setting and both themes.
 * @import import { FolderIcon } from "@gitbutler/but-ui-react/FolderIcon.tsx";
 */
export const FolderIcon: FC<Props> = ({ open = false, ...props }) => {
	// A tree renders one per directory row, so the gradients need ids that can't collide.
	const id = useId();
	const front = `${id}-front`;
	const back = `${id}-back`;

	return (
		<svg width="14" height="14" {...props} viewBox="0 0 14 14" fill="none" aria-hidden>
			{open ? (
				<>
					<path
						d="M0.5 3C0.5 1.89543 1.39543 1 2.5 1H4.34636C4.99193 1 5.5978 1.31161 5.97328 1.83675L7 3.27273H11.5C12.6046 3.27273 13.5 4.16816 13.5 5.27273V7C13.5 8.10457 12.6046 9 11.5 9H2.5C1.39543 9 0.5 8.10457 0.5 7V3Z"
						fill={`url(#${back})`}
					/>
					<path
						d="M0.0828227 6.5767C0.0381463 5.9959 0.497367 5.5 1.07988 5.5H12.9311C13.5096 5.5 13.9674 5.98934 13.9289 6.56652L13.5622 12.0665C13.5272 12.5918 13.0909 13 12.5644 13H1.50295C0.980418 13 0.545975 12.5977 0.505899 12.0767L0.0828227 6.5767Z"
						fill={`url(#${front})`}
					/>
				</>
			) : (
				<path
					d="M0.5 3C0.5 1.89543 1.39543 1 2.5 1H4.13508C4.89463 1 5.58863 1.43025 5.92642 2.11055L7 4.27273H11.5C12.6046 4.27273 13.5 5.16816 13.5 6.27273V11C13.5 12.1046 12.6046 13 11.5 13H2.5C1.39543 13 0.5 12.1046 0.5 11V3Z"
					fill={`url(#${front})`}
				/>
			)}
			<defs>
				<linearGradient
					id={front}
					x1="7"
					y1={open ? 5.5 : 1}
					x2="7"
					y2="13"
					gradientUnits="userSpaceOnUse"
				>
					<stop className={styles.frontTop} />
					<stop offset="1" className={styles.frontBottom} />
				</linearGradient>
				{open && (
					<linearGradient id={back} x1="7" y1="0" x2="7" y2="8" gradientUnits="userSpaceOnUse">
						<stop className={styles.backTop} />
						<stop offset="1" className={styles.backBottom} />
					</linearGradient>
				)}
			</defs>
		</svg>
	);
};
