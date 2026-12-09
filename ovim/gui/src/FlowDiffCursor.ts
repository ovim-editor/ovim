/**
 * The keyboard cursor of the diff review: one highlighted row that `j` / `k`
 * and friends move, and that `o`, `Enter`, `x`, `K` / `J` act on.
 *
 * The cursor is a DOM row rather than model state because what it can stop on
 * is whatever the current view renders: one pane of the split layout, the
 * unified column, with or without hidden equal changes and expanded context.
 * Its identity is remembered so it survives the rows being rendered again.
 */

/** Rows the cursor stops on: source lines and saved comments. */
const STOP = ".flow-code-line, .flow-user-comment";
const CURSOR_CLASS = "flow-cursor-row";
const SCROLLER = ".flow-scroll, .flow-unified-scroll";
const FALLBACK_ROW_HEIGHT = 22;
/** Rows kept between the cursor and the edge of the view, like `scrolloff`. */
const SCROLL_MARGIN_ROWS = 5;
/** Rows a page moves when the view has no measurable height. */
const FALLBACK_PAGE_ROWS = 20;

type Identity = {
    pane: string;
    file?: string;
    section?: string;
    side?: string;
    line?: string;
    comment?: string;
};

export type CursorPlacement = "top" | "center" | "bottom";

export type DiffCursorOptions = {
    panel: () => HTMLElement | undefined;
    /** Where the cursor appears when it has no row yet. */
    scroller: () => HTMLElement | undefined;
    /** Room the pinned file heading takes at the top of a scroller. */
    inset: (scroller: HTMLElement) => number;
    /** Scrolls a pane; the review keeps the other pane aligned. */
    scrollTo: (scroller: HTMLElement, top: number) => void;
    onMove?: (row: HTMLElement) => void;
};

const paneOf = (row: Element) =>
    row.closest(".flow-scroll.old")
        ? "old"
        : row.closest(".flow-scroll.new")
          ? "new"
          : "unified";

/** The moved-code card scrolls on its own; the cursor stays in the review. */
const isStop = (row: Element) => !row.closest(".flow-move-overlay");

export const isCommentRow = (row: Element) =>
    row.classList.contains("flow-user-comment");

export function createDiffCursor(options: DiffCursorOptions) {
    let current: HTMLElement | undefined;
    let identity: Identity | undefined;

    const scrollerOf = (row: Element | undefined) =>
        row?.closest<HTMLElement>(SCROLLER) ?? options.scroller();

    const rows = (scroller: HTMLElement | undefined) => {
        if (!scroller) return [];
        const all = Array.from(scroller.querySelectorAll<HTMLElement>(STOP));
        return scroller.querySelector(".flow-move-overlay")
            ? all.filter(isStop)
            : all;
    };

    /** Top of a row measured from the top edge of its scroller's view. */
    const viewTop = (row: HTMLElement, scroller: HTMLElement) =>
        row.getBoundingClientRect().top - scroller.getBoundingClientRect().top;

    const heightOf = (row: HTMLElement) =>
        row.offsetHeight || FALLBACK_ROW_HEIGHT;

    /** Height of one source line. A saved comment is one row but much
     * taller, so distances are counted in lines, not in cursor rows. */
    const lineHeight = (scroller: HTMLElement) =>
        scroller.querySelector<HTMLElement>(".flow-code-line")?.offsetHeight ||
        FALLBACK_ROW_HEIGHT;

    const inView = (row: HTMLElement, scroller: HTMLElement) => {
        const top = viewTop(row, scroller);
        return (
            top >= options.inset(scroller) - 1 &&
            top + row.offsetHeight <= scroller.clientHeight + 1
        );
    };

    /** Rows are in document order, so their tops only grow. */
    const firstIndexWhere = (
        list: HTMLElement[],
        test: (row: HTMLElement) => boolean,
    ) => {
        let low = 0;
        let high = list.length;
        while (low < high) {
            const middle = (low + high) >> 1;
            if (test(list[middle])) high = middle;
            else low = middle + 1;
        }
        return low;
    };

    const visibleRange = (list: HTMLElement[], scroller: HTMLElement) => {
        const inset = options.inset(scroller);
        const first = Math.min(
            list.length - 1,
            firstIndexWhere(list, (row) => viewTop(row, scroller) >= inset - 1),
        );
        const last = Math.max(
            first,
            firstIndexWhere(
                list,
                (row) =>
                    viewTop(row, scroller) + row.offsetHeight >
                    scroller.clientHeight + 1,
            ) - 1,
        );
        return { first, last };
    };

    const remember = (row: HTMLElement) => {
        const holder = row.closest<HTMLElement>("[data-section]");
        // A comment remembers the line it is attached to, so the cursor has
        // somewhere to go when the comment is deleted.
        const source = isCommentRow(row)
            ? row
                  .closest(".flow-commented-line")
                  ?.querySelector<HTMLElement>(
                      ":scope > .flow-comment-source > .flow-code-line",
                  )
            : row;
        identity = {
            pane: paneOf(row),
            file: holder?.dataset.fileId,
            section: holder?.dataset.section,
            side: source?.dataset.sourceSide,
            line: source?.dataset.sourceLine,
            comment: row.dataset.commentId,
        };
    };

    /** The remembered row after the review rendered its rows again. */
    const locate = () => {
        const panel = options.panel();
        const id = identity;
        if (!panel || !id) return undefined;
        const holderOf = (row: HTMLElement) =>
            row.closest<HTMLElement>("[data-section]");
        const best = (
            selector: string,
            matches: (row: HTMLElement) => boolean,
        ) =>
            Array.from(panel.querySelectorAll<HTMLElement>(selector))
                .filter((row) => isStop(row) && matches(row))
                .map((row) => ({
                    row,
                    score:
                        Number(holderOf(row)?.dataset.fileId === id.file) * 4 +
                        Number(holderOf(row)?.dataset.section === id.section) *
                            2 +
                        Number(paneOf(row) === id.pane),
                }))
                .sort((a, b) => b.score - a.score)[0]?.row;
        const comment =
            id.comment === undefined
                ? undefined
                : best(
                      ".flow-user-comment",
                      (row) => row.dataset.commentId === id.comment,
                  );
        if (comment || id.line === undefined) return comment;
        // A source line number only identifies a row within its file.
        return best(
            ".flow-code-line",
            (row) =>
                row.dataset.sourceLine === id.line &&
                row.dataset.sourceSide === id.side &&
                holderOf(row)?.dataset.fileId === id.file,
        );
    };

    const row = () => {
        if (current?.isConnected) return current;
        current = locate();
        current?.classList.add(CURSOR_CLASS);
        return current;
    };

    /** The cursor row, when the reviewer can see it. */
    const visible = () => {
        const element = row();
        const scroller = element && scrollerOf(element);
        return element && scroller && inView(element, scroller)
            ? element
            : undefined;
    };

    const reveal = (element: HTMLElement) => {
        const scroller = scrollerOf(element);
        if (!scroller) return;
        const inset = options.inset(scroller);
        const height = heightOf(element);
        const margin = Math.max(
            0,
            Math.min(
                SCROLL_MARGIN_ROWS * lineHeight(scroller),
                (scroller.clientHeight - inset - height) / 2,
            ),
        );
        const top = viewTop(element, scroller);
        const bottom = top + element.offsetHeight;
        let delta = 0;
        if (top < inset + margin) delta = top - (inset + margin);
        else if (bottom > scroller.clientHeight - margin)
            delta = bottom - (scroller.clientHeight - margin);
        if (Math.abs(delta) >= 1)
            options.scrollTo(scroller, scroller.scrollTop + delta);
    };

    const place = (element: HTMLElement, show = true) => {
        if (!isStop(element)) return;
        if (current !== element) current?.classList.remove(CURSOR_CLASS);
        current = element;
        element.classList.add(CURSOR_CLASS);
        remember(element);
        if (show) reveal(element);
        options.onMove?.(element);
    };

    /** The rows of the cursor's pane and where the cursor is among them.
     * Before its first move the cursor is the first row in view. A cursor
     * that scrolled out of view is pulled to the nearest visible row first,
     * the way Vim drags its cursor along with the window. */
    const position = () => {
        const element = row();
        const scroller = scrollerOf(element);
        const list = rows(scroller);
        if (!scroller || !list.length) return undefined;
        const range = visibleRange(list, scroller);
        const index = element ? list.indexOf(element) : -1;
        if (index < 0) return { scroller, list, index: range.first };
        if (inView(element!, scroller)) return { scroller, list, index };
        return {
            scroller,
            list,
            index: index < range.first ? range.first : range.last,
        };
    };

    const clamp = (list: HTMLElement[], index: number) =>
        Math.max(0, Math.min(list.length - 1, index));

    return {
        row,
        visible,
        place,
        clear() {
            current?.classList.remove(CURSOR_CLASS);
            current = undefined;
            identity = undefined;
        },
        /** Re-applies the cursor after the review rendered its rows again. */
        refresh() {
            row();
        },
        /** `j` / `k`. */
        moveBy(delta: number) {
            const at = position();
            if (!at) return false;
            place(at.list[clamp(at.list, at.index + delta)]);
            return true;
        },
        /** `Ctrl-d` / `Ctrl-u` (half) and `PageDown` / `PageUp` (whole): the
         * view moves with the cursor, which keeps its place on screen. */
        page(pages: number) {
            const at = position();
            if (!at) return false;
            const { scroller, list, index } = at;
            const from = list[index];
            const direction = Math.sign(pages);
            const whole = Math.abs(pages) >= 1;
            const room = scroller.clientHeight - options.inset(scroller);
            let target: number;
            if (room > 0) {
                // The distance is measured on screen, not in rows: headings
                // and comments between two rows take room too, and a page
                // never skips a line that was not shown.
                const line = lineHeight(scroller);
                const distance = Math.max(
                    line,
                    whole ? room - 2 * line : room * Math.abs(pages),
                );
                const level = viewTop(from, scroller) + direction * distance;
                target =
                    direction > 0
                        ? Math.max(
                              index + 1,
                              firstIndexWhere(
                                  list,
                                  (row) => viewTop(row, scroller) > level + 1,
                              ) - 1,
                          )
                        : Math.min(
                              index - 1,
                              firstIndexWhere(
                                  list,
                                  (row) => viewTop(row, scroller) >= level - 1,
                              ),
                          );
            } else {
                const step = whole
                    ? FALLBACK_PAGE_ROWS - 2
                    : Math.floor(FALLBACK_PAGE_ROWS * Math.abs(pages));
                target = index + direction * Math.max(1, step);
            }
            const to = list[clamp(list, target)];
            const shift = viewTop(to, scroller) - viewTop(from, scroller);
            if (Math.abs(shift) >= 1)
                options.scrollTo(scroller, scroller.scrollTop + shift);
            place(to);
            return true;
        },
        /** `gg` / `G`. */
        edge(first: boolean) {
            const scroller = scrollerOf(row());
            const list = rows(scroller);
            if (!scroller || !list.length) return false;
            options.scrollTo(scroller, first ? 0 : scroller.scrollHeight);
            // Files without text rows can sit between the row and the edge.
            place(list[first ? 0 : list.length - 1]);
            return true;
        },
        /** `H` / `M` / `L`: to the top, middle or bottom row in view. */
        toViewport(where: CursorPlacement) {
            const scroller = scrollerOf(row());
            const list = rows(scroller);
            if (!scroller || !list.length) return false;
            const { first, last } = visibleRange(list, scroller);
            const middle =
                (options.inset(scroller) + scroller.clientHeight) / 2;
            const centre = Math.min(
                last,
                Math.max(
                    first,
                    firstIndexWhere(
                        list,
                        (row) =>
                            viewTop(row, scroller) + row.offsetHeight > middle,
                    ),
                ),
            );
            place(
                list[
                    where === "top" ? first : where === "bottom" ? last : centre
                ],
                false,
            );
            return true;
        },
        /** `zt` / `zz` / `zb`: scroll so the cursor row sits there. */
        align(where: CursorPlacement) {
            const at = position();
            if (!at) return false;
            const { scroller, list, index } = at;
            const element = list[index];
            const inset = options.inset(scroller);
            const top = scroller.scrollTop + viewTop(element, scroller);
            const height = heightOf(element);
            options.scrollTo(
                scroller,
                Math.max(
                    0,
                    where === "top"
                        ? top - inset
                        : where === "bottom"
                          ? top - scroller.clientHeight + height
                          : top -
                            (scroller.clientHeight + inset) / 2 +
                            height / 2,
                ),
            );
            place(element, false);
            return true;
        },
        /** `h` / `l`: the row level with the cursor in another pane. */
        jumpTo(scroller: HTMLElement | undefined) {
            const element = row();
            const from = scrollerOf(element);
            const list = rows(scroller);
            if (!scroller || !list.length || scroller === from) return false;
            const level =
                element && from && inView(element, from)
                    ? viewTop(element, from)
                    : options.inset(scroller);
            const after = Math.min(
                list.length - 1,
                firstIndexWhere(
                    list,
                    (candidate) => viewTop(candidate, scroller) >= level - 1,
                ),
            );
            const before = Math.max(0, after - 1);
            const distance = (index: number) =>
                Math.abs(viewTop(list[index], scroller) - level);
            place(list[distance(before) < distance(after) ? before : after]);
            return true;
        },
    };
}

export type DiffCursor = ReturnType<typeof createDiffCursor>;
