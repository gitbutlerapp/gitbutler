import styles from "./FileIcon.module.css";
import { classes } from "./classes.ts";
import type { ComponentProps, FC } from "react";

const marks = import.meta.glob<string>(
	["./file-icons/svg/folder.svg", "./file-icons/svg/folder-open.svg"],
	{ query: "?raw", import: "default", eager: true },
);

type Props = {
	/** The folder is open, its contents shown: an open tree row's. */
	open?: boolean;
} & ComponentProps<"i">;

/**
 * The folder mark, wherever a folder is named: the workspace header and every directory row in
 * the file tree, closed, or `open` while its contents show. It's drawn as a file's mark is, in the
 * file icons' grey, in the same 14px box, so files and folders line up down a tree.
 *
 * @import import { FolderIcon } from "@gitbutler/but-ui-react/FolderIcon.tsx";
 */
export const FolderIcon: FC<Props> = ({ open = false, ...props }) => (
	<i
		{...props}
		className={classes(props.className, styles.fileIcon)}
		aria-hidden
		// oxlint-disable-next-line react/no-danger -- SVGs are bundled app assets.
		dangerouslySetInnerHTML={{
			__html: marks[`./file-icons/svg/${open ? "folder-open" : "folder"}.svg`] ?? "",
		}}
	/>
);
