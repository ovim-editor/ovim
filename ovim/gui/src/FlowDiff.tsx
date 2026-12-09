import {
    createDiffComments,
    type CommentInput,
    type CommentTarget,
} from "./FlowDiffComments";
import {
    For,
    Show,
    createEffect,
    createMemo,
    createSignal,
    onCleanup,
    onMount,
} from "solid-js";
import type { JSX } from "solid-js";
import {
    GAP_EXPAND_ALL_MAX,
    mappedScrollTop,
    hideEqualChanges,
    isEqualOnly,
    sectionsForFile,
    unifiedSections as combineUnifiedSections,
    unifiedLeftLines,
    sectionsWithMoves,
    type FlowDiffLine,
    type FlowDiffFile,
    type FlowDiffReview,
    type FlowSection,
    type Reconstruction,
} from "./FlowDiffModel";
import { FileLine, type Side } from "./FlowDiffCode";
import { createDiffCursor, isCommentRow } from "./FlowDiffCursor";
import { createDiffKeymap } from "./FlowDiffKeymap";
import { DiffKeyReference } from "./FlowDiffKeys";
import { createDiffSearch } from "./FlowDiffSearch";
import type { GuiKeyInput } from "./types";
import { MoveOverlay, pairedMoveLine } from "./FlowDiffMove";
import { sectionPairing } from "./FlowDiffPairing";
import {
    buildDiffExportImage,
    rasterizeDiffExportImage,
} from "./FlowDiffExport";
import { downloadDiffImages, type DiffImageFile } from "./diffImageDownload";
import "./FlowDiff.css";

export type FlowDiffProps = {
    review: FlowDiffReview;
    syntax?: Record<string, string>;
    onNavigateReviewLine?: (line: number) => void;
    onOpenSource?: (path: string, line: number, side: Side) => void;
    onDefinition?: (
        path: string,
        line: number,
        side: Side,
        column: number,
    ) => void;
    onComment?: (comment: CommentInput) => Promise<void>;
    onLayoutChange?: (layout: "split" | "unified") => void;
    onExport?: (file: DiffImageFile) => Promise<boolean>;
    onAction?: (
        key:
            | "show_checked"
            | `check:${string}`
            | "q"
            | "r"
            | "clear_comments"
            | `remove_comment:${number}`
            | "toggle_overlay"
            | "open_saved_overlay"
            | "return_to_live_diff",
    ) => void;
    onExpandContext?: (id: string, up: boolean, all?: boolean) => void;
    /** Keys the editor owns: `:`, the leader, window and tab commands. */
    onCoreKey?: (keys: GuiKeyInput[]) => void;
};

function defaultReviewView(review: FlowDiffReview): "files" | "guided" {
    return review.custom &&
        review.overlay?.mode === "saved" &&
        review.guidedFiles?.length
        ? "guided"
        : "files";
}

export default function FlowDiff(props: FlowDiffProps) {
    let panel: HTMLElement | undefined;
    const comments = createDiffComments({
        comments: () => props.review.comments ?? [],
        save: props.onComment,
        remove: (id) => props.onAction?.(`remove_comment:${id}`),
        onPick: (target) => activateLine(target),
    });
    const [hideEqual, setHideEqual] = createSignal(false);
    const [showNotes, setShowNotes] = createSignal(true);
    const [exporting, setExporting] = createSignal(false);
    const [exportMessage, setExportMessage] = createSignal("");
    const [exportFailed, setExportFailed] = createSignal(false);
    const [selectedId, setSelectedId] = createSignal("");
    const [view, setView] = createSignal<"files" | "guided">(
        defaultReviewView(props.review),
    );
    const [layout, setLayout] = createSignal<"split" | "unified">(
        props.review.layout,
    );
    const [ribbons, setRibbons] = createSignal<
        Array<{ id: string; path: string; kind: string }>
    >([]);
    const [activeHunk, setActiveHunk] = createSignal(0);
    const [activeSectionId, setActiveSectionId] = createSignal("");
    const [reconstruction, setReconstruction] =
        createSignal<Reconstruction>("old");
    const [traceMoves, setTraceMoves] = createSignal(false);
    const [activeMoveId, setActiveMoveId] = createSignal("");
    const effectiveView = createMemo<"files" | "guided">(() =>
        view() === "guided" &&
        props.review.custom &&
        props.review.guidedFiles?.length
            ? "guided"
            : "files",
    );
    const hasNotes = createMemo(
        () =>
            effectiveView() === "guided" &&
            props.review.guidedFiles?.some((item) => item.message) === true,
    );

    let exportMessageTimer: ReturnType<typeof setTimeout> | undefined;
    onCleanup(() => clearTimeout(exportMessageTimer));
    const announceExport = (message: string) => {
        clearTimeout(exportMessageTimer);
        setExportMessage(message);
        // Success confirmations are transient; failures stay until dismissed
        // by the next export attempt.
        exportMessageTimer = setTimeout(() => setExportMessage(""), 5000);
    };

    async function exportImages() {
        if (exporting()) return;
        clearTimeout(exportMessageTimer);
        const review = props.review;
        const options = {
            view: effectiveView(),
            layout: layout(),
            reconstruction: reconstruction(),
            traceMoves: traceMoves(),
            hideEqual: hideEqual(),
            showNotes: showNotes(),
        };
        setExporting(true);
        setExportMessage("");
        setExportFailed(false);
        try {
            await document.fonts?.ready;
            const image = buildDiffExportImage(review, options);
            const file = await rasterizeDiffExportImage(image);
            if (props.onExport) {
                if (await props.onExport(file))
                    announceExport(`Saved ${file.filename}`);
            } else {
                downloadDiffImages(file);
                announceExport(`Download started · ${file.filename}`);
            }
        } catch (error) {
            setExportFailed(true);
            setExportMessage(
                error instanceof Error ? error.message : String(error),
            );
        } finally {
            setExporting(false);
        }
    }
    let reviewIdentity = "";
    let leftScroller: HTMLDivElement | undefined;
    let rightScroller: HTMLDivElement | undefined;
    let bridge: HTMLDivElement | undefined;
    let unifiedScroller: HTMLDivElement | undefined;
    const expectedScrolls = new WeakMap<HTMLElement, number>();
    const [helpOpen, setHelpOpen] = createSignal(false);
    let resizeObserver: ResizeObserver | undefined;
    const leftSections = new Map<string, HTMLElement>();
    const rightSections = new Map<string, HTMLElement>();
    const unifiedSections = new Map<string, HTMLElement>();
    const cursor = createDiffCursor({
        panel: () => panel,
        scroller: () =>
            layout() === "unified" ? unifiedScroller : rightScroller,
        inset: stickyInset,
        scrollTo: scrollPane,
        onMove: cursorMoved,
    });

    const sourceFiles = createMemo(() =>
        effectiveView() === "guided" && props.review.guidedFiles?.length
            ? props.review.guidedFiles
            : props.review.files,
    );
    const sectionKey = (fileId: string, sectionId: string) =>
        `${fileId}\0${sectionId}`;
    const sectionsByFile = createMemo(
        () =>
            new Map(
                sourceFiles().map((item) => {
                    const sections =
                        props.review.custom &&
                        effectiveView() === "files" &&
                        traceMoves() &&
                        props.review.moves?.length
                            ? sectionsWithMoves(
                                  item,
                                  props.review.moves,
                                  reconstruction(),
                              )
                            : sectionsForFile(item);
                    return [
                        item.id,
                        hideEqual()
                            ? hideEqualChanges(
                                  item,
                                  sections,
                                  effectiveView() === "files"
                                      ? props.review.moves
                                      : [],
                              )
                            : sections,
                    ];
                }),
            ),
    );
    const fileSections = (item: FlowDiffFile) =>
        sectionsByFile().get(item.id) ?? [];
    const checkItem = (item: FlowDiffFile) => {
        props.onAction?.(
            `check:${effectiveView() === "guided" ? "section" : "file"}:${item.id}`,
        );
        panel?.focus();
    };
    const checkedCount = createMemo(
        () => sourceFiles().filter((item) => item.checked).length,
    );
    const visibleFiles = createMemo(() =>
        sourceFiles().filter(
            (item) =>
                (!item.checked || props.review.showChecked) &&
                (!hideEqual() || !isEqualOnly(item, fileSections(item))),
        ),
    );
    const allSections = createMemo(() =>
        visibleFiles().flatMap((item) =>
            fileSections(item).map((section) => ({ file: item, section })),
        ),
    );
    const unplacedComments = createMemo(() =>
        (props.review.comments ?? []).filter(
            (comment) =>
                !visibleFiles().some((item) =>
                    // Place against what the current layout actually renders:
                    // unified shows shared context once (on the new side).
                    (layout() === "unified"
                        ? combineUnifiedSections(fileSections(item))
                        : fileSections(item)
                    ).some((section) =>
                        (comment.side === "old"
                            ? layout() === "unified"
                                ? unifiedLeftLines(item, section)
                                : section.left
                            : section.right
                        ).some(
                            (line) =>
                                (comment.side === "old"
                                    ? item.oldPath || item.path
                                    : item.path) === comment.path &&
                                (comment.side === "old"
                                    ? line.oldLine
                                    : line.newLine) === comment.line &&
                                line.text === comment.excerpt,
                        ),
                    ),
                ),
        ),
    );
    const file = createMemo(
        () =>
            visibleFiles().find((item) => item.id === selectedId()) ||
            visibleFiles()[0],
    );
    const sections = createMemo(() => (file() ? fileSections(file()!) : []));
    const changes = createMemo(() =>
        visibleFiles().flatMap((item) =>
            fileSections(item)
                .filter((section) => section.kind === "change")
                .map((section) => ({
                    fileId: item.id,
                    sectionId: section.id,
                    hunkIndex: section.hunkIndex,
                })),
        ),
    );
    const activeChange = createMemo(() =>
        changes().findIndex(
            (change) =>
                change.fileId === file()?.id &&
                change.sectionId === activeSectionId(),
        ),
    );

    createEffect(() => setLayout(props.review.layout));
    createEffect(() => {
        const review = props.review;
        const identity = [
            review.title,
            review.custom,
            review.overlay?.mode ?? "",
            review.overlay?.mode === "saved"
                ? (review.provenance?.snapshotId ?? "")
                : "",
        ].join("\0");
        if (reviewIdentity && identity !== reviewIdentity) {
            setSelectedId("");
            setActiveSectionId("");
            setActiveHunk(0);
            setView(defaultReviewView(review));
            cursor.clear();
        }
        reviewIdentity = identity;
    });
    createEffect(() => {
        const first = changes()[0];
        if (!visibleFiles().some((item) => item.id === selectedId())) {
            setSelectedId(first?.fileId ?? visibleFiles()[0]?.id ?? "");
        }
        if (
            !changes().some(
                (change) =>
                    change.fileId === selectedId() &&
                    change.sectionId === activeSectionId(),
            )
        ) {
            const next =
                changes().find((change) => change.fileId === selectedId()) ??
                first;
            setActiveSectionId(next?.sectionId ?? "");
            setActiveHunk(next?.hunkIndex ?? 0);
        }
    });

    function boxes(side: Side) {
        const scroller = side === "old" ? leftScroller : rightScroller;
        if (!scroller) return [];
        return Array.from(
            scroller.querySelectorAll<HTMLElement>(
                ".flow-file-heading, .flow-file-metadata, .flow-section, .flow-empty",
            ),
        ).map((element) => {
            // A stuck heading reports its pinned position; its place in the
            // content is where its group starts.
            const top = elementTop(
                element.matches(".flow-file-heading")
                    ? (element.parentElement ?? element)
                    : element,
                scroller,
            );
            return {
                top,
                height: element.offsetHeight || 1,
                viewportTop: top - scroller.scrollTop,
            };
        });
    }

    function sectionBoxes(side: Side) {
        const scroller = side === "old" ? leftScroller : rightScroller;
        const elements = side === "old" ? leftSections : rightSections;
        return allSections().map(({ file: item, section }) => {
            const element = elements.get(sectionKey(item.id, section.id));
            return {
                top: element && scroller ? elementTop(element, scroller) : 0,
                height: element?.offsetHeight ?? 1,
                viewportTop:
                    (element && scroller ? elementTop(element, scroller) : 0) -
                    (scroller?.scrollTop ?? 0),
            };
        });
    }

    function elementTop(element: HTMLElement, scroller: HTMLElement) {
        const elementRect = element.getBoundingClientRect();
        const scrollerRect = scroller.getBoundingClientRect();
        if (!elementRect.top && !scrollerRect.top && element.offsetTop)
            return element.offsetTop;
        return elementRect.top - scrollerRect.top + scroller.scrollTop;
    }

    /** Room the pinned file heading takes at the top of a scroller. A long
     * path wraps, so it is the heading pinned now that counts. */
    function stickyInset(scroller: HTMLElement) {
        const edge = scroller.getBoundingClientRect().top + 1;
        let pinned: HTMLElement | undefined;
        for (const heading of scroller.querySelectorAll<HTMLElement>(
            ".flow-file-heading",
        )) {
            if (pinned && heading.getBoundingClientRect().top > edge) break;
            pinned = heading;
        }
        return pinned?.offsetHeight ?? 0;
    }

    function setScrollTop(scroller: HTMLElement, top: number) {
        scroller.scrollTop = top;
        expectedScrolls.set(scroller, scroller.scrollTop);
    }

    function consumeExpectedScroll(scroller: HTMLElement) {
        const expected = expectedScrolls.get(scroller);
        if (expected === undefined) return false;
        expectedScrolls.delete(scroller);
        return Math.abs(scroller.scrollTop - expected) < 1;
    }

    /** Scrolls one pane for the keyboard and keeps the other one level. The
     * scroll is expected, so it does not re-derive the active change. */
    function scrollPane(scroller: HTMLElement, top: number) {
        setScrollTop(scroller, top);
        if (scroller !== leftScroller && scroller !== rightScroller) return;
        const source: Side = scroller === leftScroller ? "old" : "new";
        const other = source === "old" ? rightScroller : leftScroller;
        if (other)
            setScrollTop(
                other,
                mappedScrollTop(
                    scroller.scrollTop,
                    boxes(source),
                    boxes(source === "old" ? "new" : "old"),
                ),
            );
        measure();
    }

    const rowTarget = (row: HTMLElement): CommentTarget | undefined =>
        row.dataset.sourcePath && row.dataset.sourceLine
            ? {
                  path: row.dataset.sourcePath,
                  line: Number(row.dataset.sourceLine),
                  side: row.dataset.sourceSide as Side,
              }
            : undefined;

    const rowEntry = (row: HTMLElement) => {
        const holder = row.closest<HTMLElement>("[data-section]");
        return allSections().findIndex(
            ({ file: item, section }) =>
                item.id === holder?.dataset.fileId &&
                section.id === holder?.dataset.section,
        );
    };

    /** The cursor decides which file and change the review keys act on:
     * its own change, or between two changes the nearest one. */
    function cursorMoved(row: HTMLElement) {
        comments.select(isCommentRow(row) ? undefined : rowTarget(row));
        const entries = allSections();
        const index = rowEntry(row);
        if (index < 0) return;
        const fileId = entries[index].file.id;
        const isChange = (at: number) =>
            entries[at]?.file.id === fileId &&
            entries[at].section.kind === "change";
        let change = index;
        while (change >= 0 && entries[change].file.id === fileId) {
            if (isChange(change)) break;
            change--;
        }
        if (!isChange(change)) {
            change = index;
            while (change < entries.length && !isChange(change)) {
                if (entries[change].file.id !== fileId) break;
                change++;
            }
        }
        setSelectedId(fileId);
        if (!isChange(change)) return;
        const section = entries[change].section;
        setActiveSectionId(section.id);
        setActiveHunk(section.hunkIndex);
        if (section.move) setActiveMoveId(section.move.id);
    }

    /** The first changed row of a change: its first added line, or for a
     * pure removal its first removed line. */
    function changeRow(fileId: string, sectionId: string) {
        const key = sectionKey(fileId, sectionId);
        const find = (holder: HTMLElement | undefined, selector: string) =>
            Array.from(
                holder?.querySelectorAll<HTMLElement>(selector) ?? [],
            ).find((row) => !row.closest(".flow-move-overlay"));
        if (layout() === "unified") {
            const holder = unifiedSections.get(key);
            return (
                find(holder, ".flow-code-line.added") ??
                find(holder, ".flow-code-line.removed") ??
                find(holder, ".flow-code-line")
            );
        }
        return (
            find(rightSections.get(key), ".flow-code-line.added") ??
            find(leftSections.get(key), ".flow-code-line.removed") ??
            find(rightSections.get(key), ".flow-code-line") ??
            find(leftSections.get(key), ".flow-code-line")
        );
    }

    function measure() {
        if (!bridge || layout() !== "split") return;
        const left = sectionBoxes("old");
        const right = sectionBoxes("new");
        const height = bridge.clientHeight;
        setRibbons(
            allSections().flatMap(({ file: item, section }, index) => {
                if (section.kind !== "change") return [];
                const a = left[index];
                const b = right[index];
                if (
                    !a ||
                    !b ||
                    (a.viewportTop > height && b.viewportTop > height) ||
                    (a.viewportTop + a.height < 0 &&
                        b.viewportTop + b.height < 0)
                )
                    return [];
                const topA = a.viewportTop;
                const topB = b.viewportTop;
                const bottomA = topA + Math.max(a.height, 3);
                const bottomB = topB + Math.max(b.height, 3);
                const width = bridge.clientWidth;
                const curve = width * 0.48;
                return [
                    {
                        id: sectionKey(item.id, section.id),
                        kind:
                            section.left.length && section.right.length
                                ? "replace"
                                : section.left.length
                                  ? "remove"
                                  : "add",
                        path: `M 0 ${topA} C ${curve} ${topA}, ${width - curve} ${topB}, ${width} ${topB} L ${width} ${bottomB} C ${width - curve} ${bottomB}, ${curve} ${bottomA}, 0 ${bottomA} Z`,
                    },
                ];
            }),
        );
    }

    function syncScroll(source: Side) {
        if (!leftScroller || !rightScroller) return;
        const from = source === "old" ? leftScroller : rightScroller;
        const to = source === "old" ? rightScroller : leftScroller;
        if (consumeExpectedScroll(from)) return;
        const elements = source === "old" ? leftSections : rightSections;
        const entries = allSections().filter(
            ({ section }) => section.kind === "change",
        );
        const visible =
            [...entries].reverse().find(({ file: item, section }) => {
                const element = elements.get(sectionKey(item.id, section.id));
                return (
                    element &&
                    elementTop(element, from) <=
                        from.scrollTop + 8 + stickyInset(from)
                );
            }) ?? entries[0];
        if (visible) {
            setSelectedId(visible.file.id);
            setActiveHunk(visible.section.hunkIndex);
            setActiveSectionId(visible.section.id);
            if (visible.section.move) setActiveMoveId(visible.section.move.id);
        }
        setScrollTop(
            to,
            mappedScrollTop(
                from.scrollTop,
                boxes(source),
                boxes(source === "old" ? "new" : "old"),
            ),
        );
        measure();
    }

    // A clicked change line becomes the active change, so `o` comments on it.
    function activateLine(target: CommentTarget) {
        const entry = allSections().find(
            ({ file: item, section }) =>
                (target.side === "old"
                    ? item.oldPath || item.path
                    : item.path) === target.path &&
                (target.side === "old" ? section.left : section.right).some(
                    (line) =>
                        (target.side === "old"
                            ? line.oldLine
                            : line.newLine) === target.line,
                ),
        );
        if (entry?.section.kind !== "change") return;
        setSelectedId(entry.file.id);
        setActiveHunk(entry.section.hunkIndex);
        setActiveSectionId(entry.section.id);
    }

    function goToSection(id: string, navigate = true, fileId = file()?.id) {
        const entry = allSections().find(
            ({ file: item, section }) =>
                item.id === fileId && section.id === id,
        );
        if (!entry) return;
        const section = entry.section;
        // Explicit navigation moves the reviewer on: a line clicked or
        // commented earlier must not steal the next `o`.
        if (navigate) comments.select(undefined);
        setSelectedId(entry.file.id);
        setActiveHunk(section.hunkIndex);
        if (section.kind === "change") setActiveSectionId(section.id);
        if (section.move) setActiveMoveId(section.move.id);
        const key = sectionKey(entry.file.id, id);
        const left = leftSections.get(key);
        const right = rightSections.get(key);
        const unified = unifiedSections.get(key);
        if (leftScroller && left)
            setScrollTop(
                leftScroller,
                Math.max(
                    0,
                    elementTop(left, leftScroller) -
                        8 -
                        stickyInset(leftScroller),
                ),
            );
        if (rightScroller && right)
            setScrollTop(
                rightScroller,
                Math.max(
                    0,
                    elementTop(right, rightScroller) -
                        8 -
                        stickyInset(rightScroller),
                ),
            );
        if (unifiedScroller && unified)
            setScrollTop(
                unifiedScroller,
                Math.max(
                    0,
                    elementTop(unified, unifiedScroller) -
                        8 -
                        stickyInset(unifiedScroller),
                ),
            );
        measure();
        const reviewLine = [...section.left, ...section.right].find(
            (line) => line.reviewLine !== undefined,
        )?.reviewLine;
        if (navigate && reviewLine !== undefined)
            props.onNavigateReviewLine?.(reviewLine);
    }

    function switchLayout(next: "split" | "unified") {
        setLayout(next);
        props.onLayoutChange?.(next);
        // Keep the reviewer's place: re-scroll the new layout to the active change.
        queueMicrotask(() => goToSection(activeSectionId(), false, file()?.id));
    }

    function goToFile(id: string) {
        if (!visibleFiles().some((item) => item.id === id)) return;
        setSelectedId(id);
        const scrollToHeading = (scroller?: HTMLElement) => {
            const group = Array.from(
                scroller?.querySelectorAll<HTMLElement>(".flow-file-group") ??
                    [],
            ).find((element) => element.dataset.fileId === id);
            if (scroller && group)
                setScrollTop(scroller, elementTop(group, scroller));
        };
        scrollToHeading(leftScroller);
        scrollToHeading(rightScroller);
        scrollToHeading(unifiedScroller);
        measure();
        const pane =
            cursor
                .row()
                ?.closest<HTMLElement>(".flow-scroll, .flow-unified-scroll") ??
            (layout() === "unified" ? unifiedScroller : rightScroller);
        const first = Array.from(
            pane?.querySelectorAll<HTMLElement>(".flow-file-group") ?? [],
        )
            .find((element) => element.dataset.fileId === id)
            ?.querySelector<HTMLElement>(".flow-code-line");
        if (first) cursor.place(first, false);
        else cursor.clear();
    }

    function stepFile(direction: number) {
        const files = visibleFiles();
        if (!files.length) return;
        const current = files.findIndex((item) => item.id === file()?.id);
        goToFile(
            files[(current + direction + files.length) % files.length]?.id ??
                "",
        );
    }

    function stepChange(direction: number) {
        const entries = changes();
        if (!entries.length) return;
        const current = activeChange();
        // The active change is the one nearest the cursor. Stepping towards
        // it from the lines around it lands on that change, not past it.
        const row = cursor.visible();
        const offset =
            row !== undefined && current >= 0
                ? rowEntry(row) -
                  allSections().findIndex(
                      ({ file: item, section }) =>
                          item.id === entries[current].fileId &&
                          section.id === entries[current].sectionId,
                  )
                : 0;
        const next =
            offset * direction < 0
                ? entries[current]
                : entries[
                      ((current < 0 ? (direction > 0 ? -1 : 0) : current) +
                          direction +
                          entries.length) %
                          entries.length
                  ];
        if (!next) return;
        setSelectedId(next.fileId);
        setActiveHunk(next.hunkIndex);
        setActiveSectionId(next.sectionId);
        comments.select(undefined);
        // The target is known now; only the scroll waits for the render.
        const target = changeRow(next.fileId, next.sectionId);
        if (target) cursor.place(target, false);
        queueMicrotask(() => {
            goToSection(next.sectionId, true, next.fileId);
            const rendered = changeRow(next.fileId, next.sectionId);
            if (rendered && rendered !== cursor.row())
                cursor.place(rendered, false);
        });
    }

    function changeReconstruction(next: Reconstruction) {
        if (next === reconstruction()) return;
        const anchorSide = reconstruction() === "old" ? "new" : "old";
        const move =
            props.review.moves?.find((item) => item.id === activeMoveId()) ??
            props.review.moves?.find(
                (item) =>
                    item[anchorSide].path ===
                    (anchorSide === "old"
                        ? file()?.oldPath || file()?.path
                        : file()?.path),
            );
        setReconstruction(next);
        if (!move) return;
        const anchor = next === "old" ? move.new : move.old;
        const target = visibleFiles().find(
            (item) =>
                (next === "old" ? item.path : item.oldPath || item.path) ===
                anchor.path,
        );
        if (target) setSelectedId(target.id);
        queueMicrotask(() => {
            const section = sections().find(
                (item) => item.move?.id === move.id,
            );
            if (section) goToSection(section.id, false);
        });
    }

    function updateUnifiedActive() {
        if (!unifiedScroller || consumeExpectedScroll(unifiedScroller)) return;
        const threshold =
            unifiedScroller.scrollTop + 8 + stickyInset(unifiedScroller);
        const visible = [...allSections()]
            .reverse()
            .filter(({ section }) => section.kind === "change")
            .find(({ file: item, section }) => {
                const element = unifiedSections.get(
                    sectionKey(item.id, section.id),
                );
                return (
                    element &&
                    elementTop(element, unifiedScroller!) <= threshold
                );
            });
        if (visible) {
            setSelectedId(visible.file.id);
            setActiveSectionId(visible.section.id);
            setActiveHunk(visible.section.hunkIndex);
            if (visible.section.move) setActiveMoveId(visible.section.move.id);
        }
    }

    let expansionAnchor: Array<{
        scroller: HTMLElement;
        file: string;
        section: string;
        sourceSelector?: string;
        top: number;
    }> = [];
    function expandContext(
        item: FlowDiffFile,
        section: FlowSection,
        up: boolean,
        all = false,
    ) {
        const context = item.hunks[section.hunkIndex]?.context;
        if (
            !context ||
            !(up ? context.canExpandUp : context.canExpandDown) ||
            !props.onExpandContext
        )
            return;
        expansionAnchor = [];
        for (const [scroller, elements] of [
            [leftScroller, leftSections],
            [rightScroller, rightSections],
            [unifiedScroller, unifiedSections],
        ] as const) {
            if (!scroller) continue;
            // Anchor the original code, not newly revealed lines or a disappearing gap.
            const original = fileSections(item).find(
                (s) =>
                    s.hunkIndex === section.hunkIndex &&
                    s.kind !== "gap" &&
                    !s.expanded,
            );
            const element =
                original && elements.get(sectionKey(item.id, original.id));
            const source =
                element?.querySelector<HTMLElement>(
                    ".flow-code-line.removed, .flow-code-line.added",
                ) ?? element?.querySelector<HTMLElement>(".flow-code-line");
            if (element && original)
                expansionAnchor.push({
                    scroller,
                    file: item.id,
                    section: original.id,
                    sourceSelector: source?.dataset.sourceLine
                        ? `[data-source-line="${source.dataset.sourceLine}"][data-source-side="${source.dataset.sourceSide}"]`
                        : undefined,
                    top: (source ?? element).getBoundingClientRect().top,
                });
        }
        props.onExpandContext(context.id, up, all);
    }
    createEffect(() => {
        props.review;
        if (!expansionAnchor.length) return;
        requestAnimationFrame(() => {
            for (const anchor of expansionAnchor) {
                const elements =
                    anchor.scroller === leftScroller
                        ? leftSections
                        : anchor.scroller === rightScroller
                          ? rightSections
                          : unifiedSections;
                const element = elements.get(
                    sectionKey(anchor.file, anchor.section),
                );
                const source = anchor.sourceSelector
                    ? element?.querySelector<HTMLElement>(anchor.sourceSelector)
                    : undefined;
                if (element)
                    setScrollTop(
                        anchor.scroller,
                        anchor.scroller.scrollTop +
                            (source ?? element).getBoundingClientRect().top -
                            anchor.top,
                    );
            }
            expansionAnchor = [];
        });
    });
    const contextControls = (item: FlowDiffFile, section: FlowSection) => {
        const boundary = (up: boolean) => {
            const sameHunk = (
                layout() === "unified"
                    ? combineUnifiedSections(fileSections(item))
                    : fileSections(item)
            ).filter(
                (s) => s.hunkIndex === section.hunkIndex && s.kind !== "gap",
            );
            return (up ? sameHunk[0] : sameHunk.at(-1))?.id === section.id;
        };
        return (
            <For each={[true, false]}>
                {(up) => (
                    <Show
                        when={
                            props.onExpandContext &&
                            boundary(up) &&
                            (up
                                ? item.hunks[section.hunkIndex]?.context
                                      ?.canExpandUp
                                : item.hunks[section.hunkIndex]?.context
                                      ?.canExpandDown)
                        }
                    >
                        <button
                            type="button"
                            class={`flow-expand-context ${up ? "up" : "down"}`}
                            // Mouse affordance: the keyboard has K / J.
                            tabIndex={-1}
                            aria-label={`Show more context ${up ? "above" : "below"}`}
                            title={`Show 20 more lines ${up ? "above (K)" : "below (J)"}`}
                            onClick={(event) => {
                                event.stopPropagation();
                                expandContext(item, section, up);
                            }}
                        >
                            {up ? "↑" : "↓"}
                        </button>
                    </Show>
                )}
            </For>
        );
    };

    /** The unchanged-lines label opens the gap: whole when small, on request when large. */
    const gapView = (item: FlowDiffFile, section: FlowSection) => {
        const canExpand = () =>
            Boolean(
                props.onExpandContext &&
                section.gapLines !== undefined &&
                item.hunks[section.hunkIndex]?.context?.canExpandUp,
            );
        const small = () => (section.gapLines ?? 0) <= GAP_EXPAND_ALL_MAX;
        const expandAll = (event: MouseEvent) => {
            event.stopPropagation();
            expandContext(item, section, true, true);
        };
        return (
            <div class="flow-gap">
                <span>···</span>
                <Show
                    when={canExpand() && small()}
                    fallback={
                        <>
                            {section.label}
                            <Show when={canExpand()}>
                                <button
                                    type="button"
                                    class="flow-gap-expand"
                                    tabIndex={-1}
                                    aria-label={`Expand all ${section.label}`}
                                    onClick={expandAll}
                                >
                                    Expand all
                                </button>
                            </Show>
                        </>
                    }
                >
                    <button
                        type="button"
                        class="flow-gap-expand"
                        tabIndex={-1}
                        aria-label={`Expand ${section.label}`}
                        title="Show these lines"
                        onClick={expandAll}
                    >
                        {section.label}
                    </button>
                </Show>
            </div>
        );
    };

    const sectionView = (
        section: FlowSection,
        side: Side,
        item: FlowDiffFile,
    ) => {
        const lines = side === "old" ? section.left : section.right;
        const pairing = () => sectionPairing(section.left, section.right);
        return (
            <div
                class={`flow-section ${section.kind}${section.move && side !== reconstruction() ? " flow-move-anchor" : ""}`}
                data-section={section.id}
                data-file-id={item.id}
                data-active={
                    item.id === file()?.id && section.id === activeSectionId()
                }
                ref={(element) =>
                    (side === "old" ? leftSections : rightSections).set(
                        sectionKey(item.id, section.id),
                        element,
                    )
                }
            >
                {contextControls(item, section)}
                <Show when={section.kind === "gap"}>
                    {gapView(item, section)}
                </Show>
                <For each={lines}>
                    {(line, index) => (
                        <FileLine
                            comments={comments}
                            file={item}
                            line={line}
                            counterpart={
                                section.move && side !== reconstruction()
                                    ? pairedMoveLine(section.move, line, side)
                                    : section.kind === "change"
                                      ? pairing()[
                                            side === "old" ? "left" : "right"
                                        ][index()]
                                      : undefined
                            }
                            side={side}
                            syntax={props.syntax}
                            onNavigateReviewLine={props.onNavigateReviewLine}
                            onOpenSource={props.onOpenSource}
                        />
                    )}
                </For>
                <Show
                    when={
                        section.move &&
                        side === reconstruction() &&
                        props.review.custom
                    }
                >
                    <MoveOverlay
                        comments={comments}
                        hideEqual={hideEqual()}
                        move={section.move!}
                        reconstruction={reconstruction()}
                        file={item}
                        syntax={props.syntax}
                        onOpenSource={props.onOpenSource}
                    />
                </Show>
                <Show
                    when={
                        section.kind === "change" &&
                        lines.length === 0 &&
                        !(section.move && side === reconstruction())
                    }
                >
                    <div
                        class="flow-absence"
                        aria-label={`No ${side === "old" ? "removed" : "added"} lines in this section`}
                    >
                        <span>∅</span>
                    </div>
                </Show>
            </div>
        );
    };

    const unifiedLine = (
        line: FlowDiffLine,
        side: Side,
        item: FlowDiffFile,
        counterpart?: FlowDiffLine,
    ) => (
        <FileLine
            comments={comments}
            file={item}
            line={line}
            side={side}
            counterpart={line.kind === "context" ? undefined : counterpart}
            syntax={props.syntax}
            onNavigateReviewLine={props.onNavigateReviewLine}
            onOpenSource={props.onOpenSource}
        />
    );

    const fileHeading = (item: FlowDiffFile) => (
        <div class="flow-file-heading" data-file-id={item.id}>
            <div>
                <span class={`flow-status ${item.status}`}>{item.status}</span>
                <strong>
                    {item.label ? `${item.label} · ${item.path}` : item.path}
                </strong>
                <Show when={item.oldPath && item.oldPath !== item.path}>
                    <span class="flow-renamed">from {item.oldPath}</span>
                </Show>
            </div>
            <Show when={props.review.managed && props.onAction}>
                <label
                    class="flow-review-check"
                    title="Mark reviewed and hide (x)"
                >
                    <input
                        type="checkbox"
                        checked={item.checked ?? false}
                        aria-label={`Reviewed ${item.label || item.path}`}
                        onChange={() => checkItem(item)}
                    />
                    Reviewed
                </label>
            </Show>
            <span
                class="flow-file-stats"
                title="Original patch additions and deletions"
            >
                <b>+{item.additions}</b>
                <i>−{item.deletions}</i>
            </span>
        </div>
    );

    const fileMetadata = (item: FlowDiffFile) => (
        <Show when={item.metadata?.length}>
            <div class="flow-file-metadata" aria-label="File metadata">
                <For each={item.metadata}>{(line) => <code>{line}</code>}</For>
            </div>
        </Show>
    );

    const fileNote = (item: FlowDiffFile) => (
        <Show
            when={effectiveView() === "guided" && showNotes() && item.message}
        >
            <div class="flow-agent-note" aria-label="Agent note">
                <strong>Agent note</strong>
                <span>{item.message}</span>
            </div>
        </Show>
    );

    /** One group per visible file: pinned heading, note, metadata, body. */
    const fileGroups = (body: (item: FlowDiffFile) => JSX.Element) => (
        <For each={visibleFiles()}>
            {(item) => (
                <div class="flow-file-group" data-file-id={item.id}>
                    {fileHeading(item)}
                    {fileNote(item)}
                    {fileMetadata(item)}
                    <Show
                        when={!item.binary}
                        fallback={
                            <div class="flow-empty compact">
                                Binary file — no text diff to display.
                            </div>
                        }
                    >
                        <Show
                            when={item.hunks.length}
                            fallback={
                                <div class="flow-empty compact">
                                    No text changes in this
                                    {effectiveView() === "guided"
                                        ? " section."
                                        : " file."}
                                </div>
                            }
                        >
                            {body(item)}
                        </Show>
                    </Show>
                </div>
            )}
        </For>
    );

    onMount(() => {
        if (typeof ResizeObserver !== "undefined")
            resizeObserver = new ResizeObserver(() => measure());
        queueMicrotask(measure);
    });
    onCleanup(() => resizeObserver?.disconnect());
    createEffect(() => {
        layout();
        allSections();
        queueMicrotask(() => {
            resizeObserver?.disconnect();
            if (bridge) resizeObserver?.observe(bridge);
            if (leftScroller) resizeObserver?.observe(leftScroller);
            if (rightScroller) resizeObserver?.observe(rightScroller);
            measure();
        });
    });

    const search = createDiffSearch({
        panel: () => panel,
        order: () =>
            new Map(
                allSections().map(({ file: item, section }, index) => [
                    sectionKey(item.id, section.id),
                    index,
                ]),
            ),
        sectionKey,
        split: () => layout() === "split",
        track: reconstruction,
    });

    const openCurrentChange = () => {
        const row = cursor.visible();
        if (row && isCommentRow(row)) {
            const saved = cursorComment();
            if (saved) comments.begin(saved, saved.before, saved);
            return;
        }
        const target = row && rowTarget(row);
        if (target) {
            props.onOpenSource?.(target.path, target.line, target.side);
            return;
        }
        const currentFile = file();
        const activeSection = sections().find(
            (section) => section.id === activeSectionId(),
        );
        const lines = [
            ...(activeSection?.right ?? []),
            ...(activeSection?.left ?? []),
        ];
        const line =
            lines?.find((item) => item.kind === "added") ??
            lines?.find((item) => item.kind === "removed") ??
            lines?.[0];
        if (!currentFile || !line) return;
        const side = line.kind === "removed" ? "old" : "new";
        const number = side === "old" ? line.oldLine : line.newLine;
        if (number !== undefined)
            props.onOpenSource?.(
                side === "old"
                    ? currentFile.oldPath || currentFile.path
                    : currentFile.path,
                number,
                side,
            );
    };

    /** Where `o`/`O` comments: the cursor line while it is in view, otherwise
     * the active change's first added line (as openCurrentChange). */
    const defaultCommentTarget = (): CommentTarget | undefined => {
        const cursorRow = cursor.visible();
        const atCursor =
            cursorRow && !isCommentRow(cursorRow) && rowTarget(cursorRow);
        if (atCursor) return atCursor;
        const currentFile = file();
        const section = sections().find(
            (item) => item.id === activeSectionId(),
        );
        if (currentFile && section) {
            const pathFor = (side: Side) =>
                side === "old"
                    ? currentFile.oldPath || currentFile.path
                    : currentFile.path;
            const chosen = comments.selected();
            if (
                chosen &&
                chosen.path === pathFor(chosen.side) &&
                (chosen.side === "old" ? section.left : section.right).some(
                    (line) =>
                        (chosen.side === "old"
                            ? line.oldLine
                            : line.newLine) === chosen.line,
                )
            )
                return chosen;
            const line =
                section.right.find((item) => item.kind === "added") ??
                section.left.find((item) => item.kind === "removed") ??
                section.right[0] ??
                section.left[0];
            if (line) {
                const side: Side = line.kind === "removed" ? "old" : "new";
                const number = side === "old" ? line.oldLine : line.newLine;
                if (number !== undefined)
                    return { path: pathFor(side), line: number, side };
            }
        }
        if (!section && comments.selected()) return comments.selected();
        const row =
            panel?.querySelector<HTMLElement>(
                "[data-active=true] [data-source-line]",
            ) || panel?.querySelector<HTMLElement>("[data-source-line]");
        return row
            ? {
                  path: row.dataset.sourcePath!,
                  line: Number(row.dataset.sourceLine),
                  side: row.dataset.sourceSide as Side,
              }
            : undefined;
    };

    const [navigationMessage, setNavigationMessage] = createSignal("");
    const gotoDefinition = () => {
        const selection = window.getSelection();
        const node = selection?.focusNode;
        const element = node instanceof Element ? node : node?.parentElement;
        const code = element?.closest<HTMLElement>(".flow-line-text");
        const row = code?.closest<HTMLElement>(".flow-code-line");
        if (
            !node ||
            !code ||
            !row ||
            !panel?.contains(row) ||
            !props.onDefinition
        ) {
            setNavigationMessage(
                "Click a symbol in the diff, then press gd to go to its definition.",
            );
            return;
        }
        const range = document.createRange();
        range.selectNodeContents(code);
        range.setEnd(node, selection!.focusOffset);
        const column = range.toString().length;
        const path = row.dataset.sourcePath;
        const line = Number(row.dataset.sourceLine);
        const side = row.dataset.sourceSide as Side;
        if (path && line > 0 && (side === "old" || side === "new")) {
            setNavigationMessage("");
            props.onDefinition(path, line, side, column);
        }
    };

    /** The file and section of the cursor row, while it is in view. */
    const cursorEntry = () => {
        const row = cursor.visible();
        return row ? allSections()[rowEntry(row)] : undefined;
    };
    /** The comment the cursor is on, if it is on one. */
    const cursorComment = () => {
        const row = cursor.visible();
        if (!row || !isCommentRow(row)) return undefined;
        const id = Number(row.dataset.commentId);
        return props.review.comments?.find((comment) => comment.id === id);
    };
    const keydown = createDiffKeymap({
        cursor,
        search,
        help: {
            isOpen: helpOpen,
            toggle: () => setHelpOpen((open) => !open),
            close: () => setHelpOpen(false),
        },
        stepChange,
        stepFile,
        scrollView(event, pixels) {
            const scroller =
                event.target instanceof Element
                    ? event.target.closest<HTMLElement>(
                          ".flow-scroll, .flow-unified-scroll",
                      )
                    : null;
            const target =
                scroller ??
                (layout() === "unified" ? unifiedScroller : rightScroller);
            target?.scrollBy?.({ top: pixels });
        },
        scrollSideways(pixels) {
            const scroller =
                cursor
                    .row()
                    ?.closest<HTMLElement>(
                        ".flow-scroll, .flow-unified-scroll",
                    ) ??
                (layout() === "unified" ? unifiedScroller : rightScroller);
            if (scroller) scroller.scrollLeft += pixels;
        },
        focusPane(side) {
            if (layout() === "split")
                cursor.jumpTo(side === "old" ? leftScroller : rightScroller);
        },
        get comment() {
            return props.onComment
                ? (before: boolean) => {
                      const saved = cursorComment();
                      if (saved) {
                          comments.begin(saved, saved.before, saved);
                          return;
                      }
                      const target = defaultCommentTarget();
                      if (target) comments.begin(target, before);
                  }
                : undefined;
        },
        deleteComment() {
            const saved = cursorComment();
            if (!saved || !props.onAction) return false;
            props.onAction(`remove_comment:${saved.id}`);
            return true;
        },
        openSource: openCurrentChange,
        gotoDefinition,
        expandContext(up) {
            const entry = cursorEntry();
            const item = entry?.file ?? file();
            const section =
                entry?.section ??
                sections().find((s) => s.id === activeSectionId()) ??
                sections().find((s) => s.kind === "change");
            if (item && section) expandContext(item, section, up);
        },
        get check() {
            const item = cursorEntry()?.file ?? file();
            return props.onAction && item ? () => checkItem(item) : undefined;
        },
        get showChecked() {
            return props.onAction
                ? () => props.onAction!("show_checked")
                : undefined;
        },
        toggleEqual: () => setHideEqual((value) => !value),
        get toggleNotes() {
            return hasNotes()
                ? () => setShowNotes((visible) => !visible)
                : undefined;
        },
        toggleLayout: () =>
            switchLayout(layout() === "split" ? "unified" : "split"),
        get overlay() {
            const mode = props.review.overlay?.mode;
            return mode && props.onAction
                ? (saved: boolean) =>
                      props.onAction!(
                          mode === "saved"
                              ? "return_to_live_diff"
                              : saved || mode === "stale"
                                ? "open_saved_overlay"
                                : "toggle_overlay",
                      )
                : undefined;
        },
        get close() {
            return props.onAction ? () => props.onAction!("q") : undefined;
        },
        get refresh() {
            return props.onAction ? () => props.onAction!("r") : undefined;
        },
        get coreKey() {
            return props.onCoreKey;
        },
    });
    /** A clicked row becomes the cursor row. */
    const placeCursorAt: JSX.EventHandler<HTMLElement, MouseEvent> = (
        event,
    ) => {
        const row =
            event.target instanceof Element
                ? event.target.closest<HTMLElement>(
                      ".flow-code-line, .flow-user-comment",
                  )
                : null;
        if (row) cursor.place(row, false);
    };
    createEffect(() => {
        layout();
        allSections();
        props.review.comments;
        queueMicrotask(() => cursor.refresh());
    });

    return (
        <section
            ref={panel}
            class="flow-diff"
            aria-label="Diff review"
            tabindex={0}
            data-gui-native-control
            onKeyDown={keydown}
            onClick={placeCursorAt}
        >
            <Show when={navigationMessage()}>
                <div role="status" class="flow-navigation-message">
                    {navigationMessage()}
                </div>
            </Show>
            <Show when={unplacedComments().length}>
                <details class="flow-unplaced-comments">
                    <summary>
                        {unplacedComments().length} comments on source that
                        changed or is hidden
                    </summary>
                    <For each={unplacedComments()}>
                        {(comment) => (
                            <article>
                                <strong>
                                    {comment.path}:{comment.line} ·{" "}
                                    {comment.side} side
                                </strong>
                                <code>{comment.excerpt}</code>
                                <p>{comment.text}</p>
                                <button
                                    type="button"
                                    onClick={() =>
                                        props.onAction?.(
                                            `remove_comment:${comment.id}`,
                                        )
                                    }
                                >
                                    Delete comment
                                </button>
                            </article>
                        )}
                    </For>
                </details>
            </Show>
            <header class="flow-toolbar">
                <div class="flow-toolbar-title" title={props.review.title}>
                    <strong>Review</strong>
                    <span>{props.review.title}</span>
                </div>
                <div class="flow-toolbar-actions">
                    <Show when={props.onComment}>
                        <span class="flow-comment-hint">o / O comment</span>
                    </Show>
                    <Show when={props.review.comments?.length}>
                        <button
                            type="button"
                            class="flow-clear-comments"
                            disabled={comments.saving()}
                            onClick={() => {
                                comments.cancel();
                                props.onAction?.("clear_comments");
                            }}
                        >
                            Clear comments ({props.review.comments!.length})
                        </button>
                    </Show>
                    <Show
                        when={
                            props.review.custom &&
                            props.review.guidedFiles?.length
                        }
                    >
                        <div
                            class="flow-view-switch"
                            role="group"
                            aria-label="Review view"
                        >
                            <button
                                type="button"
                                aria-pressed={effectiveView() === "files"}
                                onClick={() => setView("files")}
                            >
                                Files
                            </button>
                            <button
                                type="button"
                                aria-pressed={effectiveView() === "guided"}
                                title="Read agent-arranged sections and notes"
                                onClick={() => setView("guided")}
                            >
                                Guided
                            </button>
                        </div>
                    </Show>
                    <Show when={hasNotes()}>
                        <button
                            type="button"
                            class="flow-equal-toggle"
                            aria-pressed={showNotes()}
                            title="Show agent notes (a)"
                            onClick={() => setShowNotes((visible) => !visible)}
                        >
                            Notes
                        </button>
                    </Show>
                    <span class="flow-file-count">
                        {visibleFiles().length}{" "}
                        {effectiveView() === "guided"
                            ? visibleFiles().length === 1
                                ? "section"
                                : "sections"
                            : visibleFiles().length === 1
                              ? "file"
                              : "files"}
                    </span>
                    <button
                        type="button"
                        class="flow-navigation-hint"
                        aria-expanded={helpOpen()}
                        title="Show every review key (?)"
                        onClick={() => {
                            setHelpOpen((open) => !open);
                            panel?.focus();
                        }}
                    >
                        j k move · ←→ changes · ? keys
                    </button>
                    <div class="flow-hunk-nav" aria-label="Change navigation">
                        <button
                            type="button"
                            aria-label="Previous change"
                            title="Previous change (← or Shift+N)"
                            disabled={!changes().length}
                            onClick={() => stepChange(-1)}
                        >
                            ←
                        </button>
                        <span>
                            {changes().length ? activeChange() + 1 : 0} /{" "}
                            {changes().length}
                        </span>
                        <button
                            type="button"
                            aria-label="Next change"
                            title="Next change (→ or F7)"
                            disabled={!changes().length}
                            onClick={() => stepChange(1)}
                        >
                            →
                        </button>
                    </div>
                    <button
                        type="button"
                        class="flow-equal-toggle"
                        aria-pressed={hideEqual()}
                        title="Hide equal paired changes, ignoring spaces and tabs (w)"
                        onClick={() => setHideEqual((value) => !value)}
                    >
                        Hide equal changes
                    </button>
                    <div
                        class="flow-layout-switch"
                        role="group"
                        aria-label="Diff layout"
                    >
                        <button
                            type="button"
                            aria-pressed={layout() === "split"}
                            onClick={() => switchLayout("split")}
                        >
                            Side by side
                        </button>
                        <button
                            type="button"
                            aria-pressed={layout() === "unified"}
                            onClick={() => switchLayout("unified")}
                        >
                            Unified
                        </button>
                    </div>
                    <button
                        type="button"
                        class="flow-equal-toggle"
                        disabled={exporting() || !props.review.files.length}
                        title="Download this view and layout as one dark PNG image."
                        onClick={() => void exportImages()}
                    >
                        {exporting() ? "Exporting…" : "Export image"}
                    </button>
                    <Show when={props.review.managed && props.onAction}>
                        <button
                            type="button"
                            class="flow-equal-toggle"
                            aria-pressed={props.review.showChecked ?? false}
                            onClick={() => props.onAction?.("show_checked")}
                            title="Show or hide reviewed items (X)"
                        >
                            {props.review.showChecked
                                ? "Hide reviewed"
                                : "Show reviewed"}{" "}
                            ({checkedCount()})
                        </button>
                    </Show>
                    <Show when={props.onAction}>
                        <div class="flow-action-buttons">
                            <button
                                type="button"
                                title={
                                    props.review.custom &&
                                    props.review.overlay?.mode !== "active"
                                        ? "Redraw saved review (R)"
                                        : "Refresh review (R)"
                                }
                                onClick={() => props.onAction?.("r")}
                            >
                                {props.review.custom &&
                                props.review.overlay?.mode !== "active"
                                    ? "Redraw"
                                    : "Refresh"}
                            </button>
                            <button
                                type="button"
                                title="Close review (Q)"
                                onClick={() => props.onAction?.("q")}
                            >
                                Close
                            </button>
                        </div>
                    </Show>
                </div>
            </header>
            <Show when={helpOpen()}>
                <DiffKeyReference
                    comments={Boolean(props.onComment)}
                    actions={Boolean(props.onAction)}
                    notes={hasNotes()}
                    overlay={Boolean(props.review.overlay && props.onAction)}
                    split={layout() === "split"}
                    editor={Boolean(props.onCoreKey)}
                    onClose={() => {
                        setHelpOpen(false);
                        panel?.focus();
                    }}
                />
            </Show>
            <search.Bar />
            <Show when={exportMessage()}>
                <div
                    class="flow-export-status"
                    role={exportFailed() ? "alert" : "status"}
                >
                    {exportMessage()}
                </div>
            </Show>
            <Show when={props.review.overlay && props.onAction}>
                <div class="flow-overlay-status" role="status">
                    <span>
                        {props.review.overlay?.mode === "stale"
                            ? "Saved restructuring cannot be verified against this comparison."
                            : props.review.overlay?.mode === "saved"
                              ? "Viewing saved restructuring."
                              : props.review.overlay?.mode === "active"
                                ? "Restructuring overlay applied."
                                : "Saved restructuring available."}
                    </span>
                    <Show when={props.review.overlay?.title}>
                        <code title={props.review.overlay?.title}>
                            {props.review.overlay?.title}
                        </code>
                    </Show>
                    <button
                        type="button"
                        onClick={() =>
                            props.onAction?.(
                                props.review.overlay?.mode === "stale"
                                    ? "open_saved_overlay"
                                    : props.review.overlay?.mode === "saved"
                                      ? "return_to_live_diff"
                                      : "toggle_overlay",
                            )
                        }
                    >
                        {props.review.overlay?.mode === "stale"
                            ? "View saved review"
                            : props.review.overlay?.mode === "saved"
                              ? "Return to live diff"
                              : props.review.overlay?.mode === "active"
                                ? "Remove overlay"
                                : "Apply overlay"}
                    </button>
                </div>
            </Show>
            <Show
                when={
                    props.review.custom &&
                    effectiveView() === "files" &&
                    props.review.moves?.length
                }
            >
                <div class="flow-move-explanation">
                    <strong>Possible moved code</strong>
                    <span>
                        Similar lines were matched between before and after
                        locations. They may also have been edited.{" "}
                        {traceMoves()
                            ? reconstruction() === "old"
                                ? "Before context appears beside the added lines."
                                : "After context appears beside the removed lines."
                            : "Show moved-code matches to compare their locations."}
                    </span>
                    <div class="flow-move-controls">
                        <div
                            class="flow-view-switch"
                            role="group"
                            aria-label="Moved code view"
                        >
                            <button
                                type="button"
                                aria-pressed={!traceMoves()}
                                onClick={() => setTraceMoves(false)}
                            >
                                File changes
                            </button>
                            <button
                                type="button"
                                aria-pressed={traceMoves()}
                                onClick={() => setTraceMoves(true)}
                            >
                                Show moved-code matches
                            </button>
                        </div>
                        <Show when={traceMoves()}>
                            <div
                                class="flow-reconstruction-switch"
                                role="group"
                                aria-label="Moved code context"
                            >
                                <button
                                    type="button"
                                    aria-pressed={reconstruction() === "old"}
                                    onClick={() => changeReconstruction("old")}
                                >
                                    Before context
                                </button>
                                <button
                                    type="button"
                                    aria-pressed={reconstruction() === "new"}
                                    onClick={() => changeReconstruction("new")}
                                >
                                    After context
                                </button>
                            </div>
                        </Show>
                    </div>
                </div>
            </Show>
            <Show
                when={visibleFiles().length}
                fallback={
                    <div class="flow-empty">
                        {checkedCount() && !props.review.showChecked
                            ? "All visible changes reviewed. Show reviewed to bring them back."
                            : hideEqual() && sourceFiles().length
                              ? "No unequal changes"
                              : "No changed files in this comparison."}
                    </div>
                }
            >
                <Show
                    when={layout() === "split"}
                    fallback={
                        <div
                            class="flow-unified-scroll"
                            ref={unifiedScroller}
                            onScroll={updateUnifiedActive}
                            role="region"
                            aria-label="Unified changes"
                            tabindex={0}
                        >
                            {fileGroups((item) => (
                                <For
                                    each={combineUnifiedSections(
                                        fileSections(item),
                                    )}
                                >
                                    {(section) => (
                                        <div
                                            class={`flow-unified-section ${section.kind}`}
                                            data-file-id={item.id}
                                            data-section={section.id}
                                            data-active={
                                                item.id === file()?.id &&
                                                section.id === activeSectionId()
                                            }
                                            ref={(element) =>
                                                unifiedSections.set(
                                                    sectionKey(
                                                        item.id,
                                                        section.id,
                                                    ),
                                                    element,
                                                )
                                            }
                                        >
                                            {contextControls(item, section)}
                                            <Show when={section.kind === "gap"}>
                                                {gapView(item, section)}
                                            </Show>
                                            <Show
                                                when={section.kind === "change"}
                                            >
                                                <div class="flow-unified-heading">
                                                    Change{" "}
                                                    {changes().findIndex(
                                                        (change) =>
                                                            change.fileId ===
                                                                item.id &&
                                                            change.sectionId ===
                                                                section.id,
                                                    ) + 1}
                                                </div>
                                            </Show>
                                            <For
                                                each={unifiedLeftLines(
                                                    item,
                                                    section,
                                                )}
                                            >
                                                {(line, index) =>
                                                    unifiedLine(
                                                        line,
                                                        "old",
                                                        item,
                                                        section.move &&
                                                            reconstruction() ===
                                                                "new"
                                                            ? pairedMoveLine(
                                                                  section.move,
                                                                  line,
                                                                  "old",
                                                              )
                                                            : sectionPairing(
                                                                  section.left,
                                                                  section.right,
                                                              ).left[index()],
                                                    )
                                                }
                                            </For>
                                            <For each={section.right}>
                                                {(line, index) =>
                                                    unifiedLine(
                                                        line,
                                                        "new",
                                                        item,
                                                        section.move &&
                                                            reconstruction() ===
                                                                "old"
                                                            ? pairedMoveLine(
                                                                  section.move,
                                                                  line,
                                                                  "new",
                                                              )
                                                            : sectionPairing(
                                                                  section.left,
                                                                  section.right,
                                                              ).right[index()],
                                                    )
                                                }
                                            </For>
                                            <Show
                                                when={
                                                    section.move &&
                                                    effectiveView() === "files"
                                                }
                                            >
                                                <MoveOverlay
                                                    comments={comments}
                                                    hideEqual={hideEqual()}
                                                    move={section.move!}
                                                    reconstruction={reconstruction()}
                                                    file={item}
                                                    syntax={props.syntax}
                                                    onOpenSource={
                                                        props.onOpenSource
                                                    }
                                                />
                                            </Show>
                                        </div>
                                    )}
                                </For>
                            ))}
                        </div>
                    }
                >
                    <div class="flow-columns">
                        <div class="flow-side-heading">
                            <span>Before</span>
                        </div>
                        <div class="flow-bridge-heading" aria-hidden="true">
                            ↝
                        </div>
                        <div class="flow-side-heading">
                            <span>After</span>
                        </div>
                        <div
                            class="flow-scroll old"
                            ref={leftScroller}
                            onScroll={() => syncScroll("old")}
                            role="region"
                            aria-label="Before changes"
                            tabindex={0}
                        >
                            {fileGroups((item) => (
                                <For each={fileSections(item)}>
                                    {(section) =>
                                        sectionView(section, "old", item)
                                    }
                                </For>
                            ))}
                        </div>
                        <div
                            class="flow-bridge"
                            ref={bridge}
                            aria-hidden="true"
                        >
                            <svg
                                width="42"
                                height="100%"
                                preserveAspectRatio="none"
                            >
                                <For each={ribbons()}>
                                    {(ribbon) => (
                                        <path
                                            class={`flow-ribbon ${ribbon.kind}`}
                                            d={ribbon.path}
                                            onClick={() => {
                                                const [fileId, sectionId] =
                                                    ribbon.id.split("\0");
                                                goToSection(
                                                    sectionId,
                                                    true,
                                                    fileId,
                                                );
                                            }}
                                        />
                                    )}
                                </For>
                            </svg>
                        </div>
                        <div
                            class="flow-scroll new"
                            ref={rightScroller}
                            onScroll={() => syncScroll("new")}
                            role="region"
                            aria-label="After changes"
                            tabindex={0}
                        >
                            {fileGroups((item) => (
                                <For each={fileSections(item)}>
                                    {(section) =>
                                        sectionView(section, "new", item)
                                    }
                                </For>
                            ))}
                        </div>
                    </div>
                </Show>
            </Show>
        </section>
    );
}
