/**
 * @file Based on https://base-ui.com/react/components/autocomplete#command-palette
 */

import { Autocomplete, Dialog } from "@base-ui/react";
import { Modal, PopupEmpty, PopupSearch, PopupSectionLabel } from "./Popup.tsx";
import { getRangeExtractorWithIndices } from "./virtual.ts";
import { type Range, useVirtualizer } from "@tanstack/react-virtual";
import {
	type CSSProperties,
	type ReactNode,
	type RefObject,
	useCallback,
	useDeferredValue,
	useImperativeHandle,
	useMemo,
	useRef,
	useState,
} from "react";
import { formatForDisplaySorted } from "./formatHotkey.ts";
import { Icon } from "./Icon.tsx";
import { ScrollArea } from "./ScrollArea.tsx";
import styles from "./PickerDialog.module.css";

export type PickerDialogGroup<T> = {
	value: string;
	items: Array<T>;
};

type VirtualRow<T> =
	| { _tag: "Group"; group: PickerDialogGroup<T> }
	| { _tag: "Item"; group: PickerDialogGroup<T>; item: T; itemIndex: number };

type VirtualizerHandle = {
	itemCount: number;
	highlightEdgeItem: (edge: "start" | "end") => void;
	highlightPageItem: (currentItemIndex: number | null, direction: -1 | 1) => void;
	scrollToItemIndex: (
		index: number,
		options: Parameters<ReturnType<typeof useVirtualizer>["scrollToIndex"]>[1],
	) => void;
};

type VirtualizedListAreaProps<T> = {
	nothingFoundLabel: string;
	nothingToListLabel: string;
	/** What the rows are filtered on, so the empty state can say whether anything was searched for. */
	query: string;
	onClearSearch: () => void;
	getItemKey: (item: T) => string;
	getItemLabel: (item: T) => string;
	getItemType: (item: T, group: PickerDialogGroup<T>) => ReactNode;
	isItemCurrent?: (item: T) => boolean;
	highlightedItemIndex: number | null;
	onSelectItem: (item: T) => void;
	statusLabel?: string;
	virtualizerRef: RefObject<VirtualizerHandle | null>;
};

const VirtualizedListArea = <T,>({
	nothingFoundLabel,
	nothingToListLabel,
	getItemKey,
	getItemLabel,
	getItemType,
	isItemCurrent,
	highlightedItemIndex,
	onSelectItem,
	query,
	onClearSearch,
	statusLabel,
	virtualizerRef,
}: VirtualizedListAreaProps<T>) => {
	const scrollElementRef = useRef<HTMLDivElement | null>(null);
	const filteredGroups = Autocomplete.useFilteredItems<PickerDialogGroup<T>>();

	// React Compiler leaves components using useVirtualizer uncompiled because its returned
	// functions cannot be memoised safely:
	//   https://github.com/TanStack/virtual/issues/1119
	const { virtualRows, virtualRowIndexByItemIndex } = useMemo(() => {
		let itemIndex = 0;
		const virtualRows: Array<VirtualRow<T>> = [];
		const virtualRowIndexByItemIndex = new Map<number, number>();

		for (const group of filteredGroups) {
			virtualRows.push({ _tag: "Group", group });
			for (const item of group.items) {
				virtualRowIndexByItemIndex.set(itemIndex, virtualRows.length);
				virtualRows.push({ _tag: "Item", group, item, itemIndex: itemIndex++ });
			}
		}

		return { virtualRows, virtualRowIndexByItemIndex };
	}, [filteredGroups]);

	const getVirtualRowKey = useCallback(
		(index: number) => {
			const row = virtualRows[index];
			if (row === undefined) return index;
			return row._tag === "Group"
				? `group:${row.group.value}`
				: `item:${row.group.value}:${getItemKey(row.item)}`;
		},
		[getItemKey, virtualRows],
	);

	const itemCount = virtualRows.length - filteredGroups.length;
	const highlightedVirtualRowIndex =
		highlightedItemIndex === null
			? undefined
			: virtualRowIndexByItemIndex.get(highlightedItemIndex);
	const rangeExtractorWithHighlighted = useCallback(
		(range: Range) =>
			getRangeExtractorWithIndices(
				range,
				highlightedVirtualRowIndex === undefined ? [] : [highlightedVirtualRowIndex],
			),
		[highlightedVirtualRowIndex],
	);

	const virtualizer = useVirtualizer({
		directDomUpdates: true,
		directDomUpdatesMode: "transform",
		count: virtualRows.length,
		getScrollElement: () => scrollElementRef.current,
		// A heading is its 8px and 4px around one line of 12px type; a divided one adds the 5px
		// of divider and inset above. Measured after the first paint, so close is enough.
		estimateSize: (index) => (virtualRows[index]?._tag === "Group" ? (index > 0 ? 31 : 26) : 28),
		getItemKey: getVirtualRowKey,
		rangeExtractor: rangeExtractorWithHighlighted,
		// The list opens on a section heading, which carries the 8px a section puts above its
		// title, so the list adds nothing of its own on top. Below the last row it stands off by
		// the 4px a section's rows are inset by.
		paddingStart: 0,
		paddingEnd: 4,
		scrollPaddingStart: 8,
		scrollPaddingEnd: 8,
	});
	const highlightRequestRef = useRef(0);

	const highlightItemIndex = (index: number) => {
		const virtualRowIndex = virtualRowIndexByItemIndex.get(index);
		if (virtualRowIndex === undefined) return;

		const request = ++highlightRequestRef.current;
		virtualizer.scrollToIndex(virtualRowIndex, { align: "auto" });
		let remainingFrames = 2;

		const highlightMountedItem = () => {
			if (request !== highlightRequestRef.current) return;
			const item = scrollElementRef.current?.querySelector<HTMLElement>(
				`[data-item-index="${index}"]`,
			);
			if (item) {
				// Base UI has no public highlighted-index setter, so use its item handler once
				// the virtualizer has mounted the target option.
				item.dispatchEvent(new MouseEvent("mousemove", { bubbles: true }));
				return;
			}
			if (remainingFrames-- > 0) requestAnimationFrame(highlightMountedItem);
		};

		queueMicrotask(highlightMountedItem);
	};

	useImperativeHandle(virtualizerRef, () => ({
		itemCount,
		highlightEdgeItem: (edge) => {
			if (itemCount > 0) highlightItemIndex(edge === "start" ? 0 : itemCount - 1);
		},
		highlightPageItem: (currentItemIndex, direction) => {
			if (itemCount === 0) return;

			const scrollElement = scrollElementRef.current;
			const visibleItemCount = scrollElement
				? virtualizer
						.getVirtualItems()
						.filter(
							(row) =>
								virtualRows[row.index]?._tag === "Item" &&
								row.end > scrollElement.scrollTop &&
								row.start < scrollElement.scrollTop + scrollElement.clientHeight,
						).length
				: 1;
			const currentIndex = currentItemIndex ?? (direction === 1 ? 0 : itemCount - 1);
			const pageItemCount = Math.max(1, visibleItemCount - 1);
			const targetIndex = Math.max(
				0,
				Math.min(itemCount - 1, currentIndex + direction * pageItemCount),
			);
			highlightItemIndex(targetIndex);
		},
		scrollToItemIndex: (index, options) => {
			const virtualRowIndex = virtualRowIndexByItemIndex.get(index);
			if (virtualRowIndex !== undefined) virtualizer.scrollToIndex(virtualRowIndex, options);
		},
	}));

	return (
		<ScrollArea
			viewportRef={scrollElementRef}
			className={styles.listArea}
			viewportClassName={styles.listViewport}
		>
			<div className={styles.listContent}>
				<Autocomplete.Status>
					{statusLabel !== undefined ? <div className={styles.status}>{statusLabel}</div> : null}
				</Autocomplete.Status>
				<Autocomplete.Empty>
					{statusLabel === undefined ? (
						<PopupEmpty
							query={query}
							nothingFound={nothingFoundLabel}
							nothingToList={nothingToListLabel}
							onClearSearch={onClearSearch}
						/>
					) : null}
				</Autocomplete.Empty>

				<Autocomplete.List className={styles.list}>
					{virtualRows.length > 0 && (
						<div
							role="presentation"
							ref={virtualizer.containerRef}
							className={styles.virtualContainer}
						>
							{virtualizer.getVirtualItems().map((virtualItem) => {
								const row = virtualRows[virtualItem.index];
								if (row === undefined) return null;

								// Only where the row sits. A row spans the list, insets itself as its own
								// styling says, and is as tall as its content: the virtualizer measures the
								// rendered box, so pinning a height here would only hand its own estimate
								// back to it.
								const style: CSSProperties = {
									position: "absolute",
									top: 0,
									left: 0,
									right: 0,
								};

								if (row._tag === "Group") {
									return (
										<PopupSectionLabel
											key={virtualItem.key}
											ref={virtualizer.measureElement}
											data-index={virtualItem.index}
											role="presentation"
											divided={virtualItem.index > 0}
											style={style}
										>
											{row.group.value}
										</PopupSectionLabel>
									);
								}

								const itemType = getItemType(row.item, row.group);
								const current = isItemCurrent?.(row.item) ?? false;
								return (
									<Autocomplete.Item
										key={virtualItem.key}
										index={row.itemIndex}
										data-index={virtualItem.index}
										data-item-index={row.itemIndex}
										ref={virtualizer.measureElement}
										className={styles.item}
										value={row.item}
										onClick={() => onSelectItem(row.item)}
										aria-setsize={itemCount}
										aria-posinset={row.itemIndex + 1}
										aria-current={current || undefined}
										style={style}
									>
										<span className={styles.itemLabel}>{getItemLabel(row.item)}</span>
										{itemType !== undefined && <span className={styles.itemType}>{itemType}</span>}
										{/* Every row keeps the tick's room, so the types line up past it. */}
										{isItemCurrent !== undefined && (
											<span className={styles.itemTick}>
												{current && <Icon name="tick" size={14} />}
											</span>
										)}
									</Autocomplete.Item>
								);
							})}
						</div>
					)}
				</Autocomplete.List>
			</div>
		</ScrollArea>
	);
};

type Props<T> = {
	ariaLabel: string;
	closeLabel: string;
	/** What the list says when a search matched nothing — "No hotkeys found". */
	nothingFoundLabel: string;
	/**
	 * What the list says when it had nothing in it before anything was typed — "Nothing to restore
	 * yet". Nothing was searched for, so this is not a "found" line.
	 */
	nothingToListLabel: string;
	footerAction?: ReactNode;
	getItemKey: (item: T) => string;
	getItemLabel: (item: T) => string;
	getItemType: (item: T, group: PickerDialogGroup<T>) => ReactNode;
	/**
	 * The item set now, as the font in use or the branch checked out: ticked at the row's end, as
	 * a `Select`'s list ticks its choice. Never a word in `getItemType` for it.
	 */
	isItemCurrent?: (item: T) => boolean;
	itemToStringValue?: (item: T) => string;
	items: Array<PickerDialogGroup<T>>;
	onOpenChange: (open: boolean) => void;
	onSelectItem: (item: T) => void;
	open: boolean;
	placeholder: string;
	/** What pressing Enter does here — "Restore", "Apply", "Run". Named per picker rather than
	 * defaulted, because "Select" tells the reader nothing they did not already assume. */
	selectLabel: string;
	statusLabel?: string;
};

/**
 * A searchable list of grouped items in a modal: type to filter, arrows to move, Enter to act on
 * the highlighted one. For branch pickers, an operations log or a command palette.
 *
 * @import import { PickerDialog } from "@gitbutler/but-ui-react/PickerDialog.tsx";
 */
export const PickerDialog = <T,>({
	ariaLabel,
	closeLabel,
	nothingFoundLabel,
	nothingToListLabel,
	footerAction,
	getItemKey,
	getItemLabel,
	getItemType,
	isItemCurrent,
	itemToStringValue,
	items,
	onOpenChange,
	onSelectItem,
	open,
	placeholder,
	selectLabel,
	statusLabel,
}: Props<T>) => {
	const inputRef = useRef<HTMLInputElement | null>(null);
	const virtualizerRef = useRef<VirtualizerHandle | null>(null);
	const [highlightedItemIndex, setHighlightedItemIndex] = useState<number | null>(null);
	const [inputValue, setInputValue] = useState("");
	const deferredInputValue = useDeferredValue(inputValue);
	const clearSearch = () => setInputValue("");

	return (
		<Modal
			size="small"
			align="top"
			open={open}
			onOpenChange={onOpenChange}
			aria-label={ariaLabel}
			initialFocus={inputRef}
			className={styles.popup}
		>
			<Autocomplete.Root
				items={items}
				inline
				open
				value={deferredInputValue}
				onValueChange={setInputValue}
				virtualized
				onItemHighlighted={(_, { reason, index }) => {
					setHighlightedItemIndex(index < 0 ? null : index);
					const virtualizer = virtualizerRef.current;
					if (!virtualizer || index < 0) return;

					const isStart = index === 0;
					const isEnd = index === virtualizer.itemCount - 1;
					const shouldScroll = reason === "none" || (reason === "keyboard" && (isStart || isEnd));
					if (shouldScroll) {
						queueMicrotask(() => {
							virtualizerRef.current?.scrollToItemIndex(index, {
								align: isEnd ? "start" : "end",
							});
						});
					}
				}}
				autoHighlight="always"
				keepHighlight
				itemToStringValue={itemToStringValue ?? getItemLabel}
			>
				<PopupSearch
					placeholder={placeholder}
					aria-label={placeholder}
					onClear={inputValue === "" ? undefined : clearSearch}
					render={
						// The key handling reaches for Base UI's own event extensions, so it belongs on
						// the autocomplete's input rather than on the row that dresses it.
						<Autocomplete.Input
							ref={inputRef}
							value={inputValue}
							onKeyDown={(event) => {
								const virtualizer = virtualizerRef.current;
								if (!virtualizer) return;

								// `Mod` is ⌘ on macOS and Ctrl elsewhere, which is what the footer hint
								// says it is; accepting both keeps the binding honest on every platform
								// without a platform check, since neither is bound to anything else here.
								const mod = event.metaKey || event.ctrlKey;

								if (mod && event.key === "ArrowUp") {
									event.preventDefault();
									event.preventBaseUIHandler();
									virtualizer.highlightEdgeItem("start");
								} else if (mod && event.key === "ArrowDown") {
									event.preventDefault();
									event.preventBaseUIHandler();
									virtualizer.highlightEdgeItem("end");
								} else if (event.key === "PageUp") {
									event.preventDefault();
									event.preventBaseUIHandler();
									virtualizer.highlightPageItem(highlightedItemIndex, -1);
								} else if (event.key === "PageDown") {
									event.preventDefault();
									event.preventBaseUIHandler();
									virtualizer.highlightPageItem(highlightedItemIndex, 1);
								}
							}}
						/>
					}
				/>
				<Dialog.Close className={styles.visuallyHiddenClose}>{closeLabel}</Dialog.Close>

				<VirtualizedListArea
					nothingFoundLabel={nothingFoundLabel}
					nothingToListLabel={nothingToListLabel}
					getItemKey={getItemKey}
					getItemLabel={getItemLabel}
					getItemType={getItemType}
					isItemCurrent={isItemCurrent}
					highlightedItemIndex={highlightedItemIndex}
					onSelectItem={onSelectItem}
					query={deferredInputValue}
					onClearSearch={clearSearch}
					statusLabel={statusLabel}
					virtualizerRef={virtualizerRef}
				/>

				<div className={styles.footer}>
					{/* Two hints is what a 420px bar holds. They go to the key nobody would guess and
					    the word that changes with the picker; arrows and Esc do here what they do in
					    every list, and paging yields the slot to the shortcut that has no equivalent
					    anywhere else in the app. */}
					<div className={styles.hints}>
						<span className={styles.hint}>
							<kbd className={styles.hintKey}>
								{formatForDisplaySorted("Mod+ArrowUp")} {formatForDisplaySorted("Mod+ArrowDown")}
							</kbd>{" "}
							First / last
						</span>
						<span className={styles.hint}>
							<kbd className={styles.hintKey}>{formatForDisplaySorted("Enter")}</kbd> {selectLabel}
						</span>
					</div>
					{footerAction}
				</div>
			</Autocomplete.Root>
		</Modal>
	);
};
