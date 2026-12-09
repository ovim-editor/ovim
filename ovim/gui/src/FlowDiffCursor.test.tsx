// @vitest-environment jsdom
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import FlowDiff from "./FlowDiff";
import type { FlowDiffReview } from "./FlowDiffModel";

const file = (name: string): FlowDiffReview["files"][number] => ({
    id: name,
    path: name,
    status: "modified",
    additions: 2,
    deletions: 2,
    binary: false,
    metadata: [],
    hunks: [
        {
            header: "@@ -1,3 +1,3 @@",
            oldStart: 1,
            oldCount: 3,
            newStart: 1,
            newCount: 3,
            lines: [
                { kind: "context", text: "head", oldLine: 1, newLine: 1 },
                { kind: "removed", text: "first old", oldLine: 2 },
                { kind: "added", text: "first new", newLine: 2 },
                { kind: "context", text: "between", oldLine: 3, newLine: 3 },
            ],
        },
        {
            header: "@@ -30,2 +30,2 @@",
            oldStart: 30,
            oldCount: 2,
            newStart: 30,
            newCount: 2,
            lines: [
                { kind: "removed", text: "second old", oldLine: 30 },
                { kind: "added", text: "second new", newLine: 30 },
                { kind: "context", text: "tail", oldLine: 31, newLine: 31 },
            ],
        },
    ],
});

const review: FlowDiffReview = {
    title: "review",
    layout: "split",
    managed: true,
    custom: false,
    files: [file("src/a.ts"), file("src/b.ts")],
};

type Ui = ReturnType<typeof render>;
const panelOf = (ui: Ui) => ui.getByRole("region", { name: "Diff review" });
const press = (ui: Ui, ...keys: Array<string | KeyboardEventInit>) => {
    for (const key of keys)
        fireEvent.keyDown(panelOf(ui), typeof key === "string" ? { key } : key);
};
const cursorRows = (ui: Ui) =>
    Array.from(ui.container.querySelectorAll<HTMLElement>(".flow-cursor-row"));
/** `pane path:line text` of the cursor row. */
const cursorAt = (ui: Ui) => {
    const rows = cursorRows(ui);
    expect(rows.length).toBeLessThanOrEqual(1);
    const row = rows[0];
    if (!row) return undefined;
    const pane = row.closest(".flow-scroll.old")
        ? "before"
        : row.closest(".flow-scroll.new")
          ? "after"
          : "unified";
    return row.classList.contains("flow-user-comment")
        ? `${pane} comment ${row.dataset.commentId}`
        : `${pane} ${row.dataset.sourcePath}:${row.dataset.sourceLine} ${row.querySelector(".flow-line-text")?.textContent}`;
};
const editorLabel = (ui: Ui) =>
    ui.container.querySelector(".flow-comment-editor label")?.textContent;

describe("diff review cursor", () => {
    it("starts at the first line in view and moves by line, with counts", () => {
        const ui = render(() => <FlowDiff review={review} />);
        expect(cursorAt(ui)).toBeUndefined();
        press(ui, "j");
        expect(cursorAt(ui)).toBe("after src/a.ts:2 first new");
        press(ui, "k");
        expect(cursorAt(ui)).toBe("after src/a.ts:1 head");
        press(ui, "4", "j");
        expect(cursorAt(ui)).toBe("after src/a.ts:31 tail");
        // The next file continues the same column.
        press(ui, "j");
        expect(cursorAt(ui)).toBe("after src/b.ts:1 head");
        press(ui, "2", "k");
        expect(cursorAt(ui)).toBe("after src/a.ts:30 second new");
        ui.unmount();
    });

    it("jumps to the ends, pages, and stops at the first and last line", () => {
        const ui = render(() => <FlowDiff review={review} />);
        press(ui, "G");
        expect(cursorAt(ui)).toBe("after src/b.ts:31 tail");
        press(ui, "j");
        expect(cursorAt(ui)).toBe("after src/b.ts:31 tail");
        press(ui, "g", "g");
        expect(cursorAt(ui)).toBe("after src/a.ts:1 head");
        press(ui, "k");
        expect(cursorAt(ui)).toBe("after src/a.ts:1 head");
        press(ui, { key: "d", ctrlKey: true });
        expect(cursorAt(ui)).toBe("after src/b.ts:31 tail");
        press(ui, { key: "u", ctrlKey: true });
        expect(cursorAt(ui)).toBe("after src/a.ts:1 head");
        press(ui, "End");
        expect(cursorAt(ui)).toBe("after src/b.ts:31 tail");
        press(ui, "Home");
        expect(cursorAt(ui)).toBe("after src/a.ts:1 head");
        ui.unmount();
    });

    it("h and l move between the Before and After panes", () => {
        const ui = render(() => <FlowDiff review={review} />);
        press(ui, "j");
        expect(cursorAt(ui)).toMatch(/^after /);
        press(ui, "h");
        expect(cursorAt(ui)).toMatch(/^before /);
        press(ui, "j");
        expect(cursorAt(ui)).toMatch(/^before /);
        press(ui, "l");
        expect(cursorAt(ui)).toMatch(/^after /);
        ui.unmount();
    });

    it("o comments on the cursor line, including unchanged lines", () => {
        const ui = render(() => (
            <FlowDiff review={review} onComment={vi.fn()} />
        ));
        press(ui, "2", "j", "o");
        expect(editorLabel(ui)).toBe("Comment below src/a.ts:3");
        ui.unmount();
    });

    it("Enter and gf open the cursor line", () => {
        const open = vi.fn();
        const ui = render(() => (
            <FlowDiff review={review} onOpenSource={open} />
        ));
        press(ui, "2", "j", "Enter");
        expect(open).toHaveBeenLastCalledWith("src/a.ts", 3, "new");
        press(ui, "h", "g", "f");
        expect(open).toHaveBeenLastCalledWith(
            "src/a.ts",
            expect.any(Number),
            "old",
        );
        ui.unmount();
    });

    it("change and file navigation carry the cursor along", async () => {
        const ui = render(() => <FlowDiff review={review} />);
        press(ui, "]", "c");
        expect(cursorAt(ui)).toBe("after src/a.ts:30 second new");
        await Promise.resolve();
        expect(cursorAt(ui)).toBe("after src/a.ts:30 second new");
        // Below a change, the previous change is that change.
        press(ui, "j");
        expect(cursorAt(ui)).toBe("after src/a.ts:31 tail");
        press(ui, "[", "c");
        expect(cursorAt(ui)).toBe("after src/a.ts:30 second new");
        await Promise.resolve();
        press(ui, "[", "c");
        expect(cursorAt(ui)).toBe("after src/a.ts:2 first new");
        await Promise.resolve();
        press(ui, "2", "]", "c");
        await Promise.resolve();
        expect(cursorAt(ui)).toBe("after src/b.ts:2 first new");
        press(ui, "[", "f");
        expect(cursorAt(ui)).toBe("after src/a.ts:1 head");
        ui.unmount();
    });

    it("]c after gg or ]f is the first change below the cursor", async () => {
        const ui = render(() => <FlowDiff review={review} />);
        press(ui, "g", "g", "]", "c");
        expect(cursorAt(ui)).toBe("after src/a.ts:2 first new");
        await Promise.resolve();
        press(ui, "]", "f");
        expect(cursorAt(ui)).toBe("after src/b.ts:1 head");
        await Promise.resolve();
        press(ui, "]", "c");
        expect(cursorAt(ui)).toBe("after src/b.ts:2 first new");
        ui.unmount();
    });

    it("a modifier pressed on its own does not use up a count", () => {
        const ui = render(() => <FlowDiff review={review} />);
        press(ui, "3", "AltGraph", "Shift", "j");
        expect(cursorAt(ui)).toBe("after src/a.ts:30 second new");
        ui.unmount();
    });

    it("moves to the commented line when its comment is deleted", async () => {
        const comment = {
            id: 7,
            path: "src/a.ts",
            line: 3,
            side: "new" as const,
            before: false,
            excerpt: "between",
            text: "why?",
        };
        const [current, setCurrent] = createSignal<FlowDiffReview>({
            ...review,
            comments: [comment],
        });
        const ui = render(() => (
            <FlowDiff review={current()} onComment={vi.fn()} />
        ));
        press(ui, "3", "j");
        expect(cursorAt(ui)).toBe("after comment 7");
        setCurrent({ ...review, comments: [] });
        await waitFor(() =>
            expect(cursorAt(ui)).toBe("after src/a.ts:3 between"),
        );
        ui.unmount();
    });

    it("the cursor's file is the one x checks", () => {
        const action = vi.fn();
        const ui = render(() => <FlowDiff review={review} onAction={action} />);
        press(ui, "G", "x");
        expect(action).toHaveBeenCalledWith("check:file:src/b.ts");
        ui.unmount();
    });

    it("stops on a saved comment, where o edits and D deletes it", () => {
        const action = vi.fn();
        const ui = render(() => (
            <FlowDiff
                review={{
                    ...review,
                    comments: [
                        {
                            id: 7,
                            path: "src/a.ts",
                            line: 1,
                            side: "new",
                            before: false,
                            excerpt: "head",
                            text: "why?",
                        },
                    ],
                }}
                onComment={vi.fn()}
                onAction={action}
            />
        ));
        press(ui, "j");
        expect(cursorAt(ui)).toBe("after comment 7");
        press(ui, "D");
        expect(action).toHaveBeenCalledWith("remove_comment:7");
        press(ui, "o");
        expect(
            ui.container.querySelector<HTMLTextAreaElement>(
                ".flow-comment-editor textarea",
            )?.value,
        ).toBe("why?");
        ui.unmount();
    });

    it("survives the review being rendered again", async () => {
        const [current, setCurrent] = createSignal(review);
        const ui = render(() => <FlowDiff review={current()} />);
        press(ui, "j");
        expect(cursorAt(ui)).toBe("after src/a.ts:2 first new");
        setCurrent(structuredClone(review));
        await waitFor(() =>
            expect(cursorAt(ui)).toBe("after src/a.ts:2 first new"),
        );
        press(ui, "s");
        await waitFor(() =>
            expect(cursorAt(ui)).toBe("unified src/a.ts:2 first new"),
        );
        ui.unmount();
    });

    it("a cursor scrolled out of view does not take o: the change in view does", () => {
        const ui = render(() => (
            <FlowDiff review={review} onComment={vi.fn()} />
        ));
        press(ui, "G");
        const row = cursorRows(ui)[0];
        // The reviewer wheel-scrolled: the cursor row is far below the view.
        row.getBoundingClientRect = () =>
            ({ top: 900, bottom: 922, height: 22 }) as DOMRect;
        press(ui, "O");
        expect(editorLabel(ui)).toBe("Comment above src/b.ts:30");
        ui.unmount();
    });
});

describe("diff review key reference", () => {
    it("? opens it; Esc, q and ? close it without closing the review", () => {
        const action = vi.fn();
        const ui = render(() => <FlowDiff review={review} onAction={action} />);
        const reference = () =>
            ui.queryByRole("dialog", { name: "Diff review keys" });
        expect(reference()).toBeNull();
        press(ui, "?");
        expect(reference()?.textContent).toContain("Next / previous change");
        press(ui, "q");
        expect(reference()).toBeNull();
        expect(action).not.toHaveBeenCalled();
        press(ui, "?", "Escape");
        expect(reference()).toBeNull();
        press(ui, "?", "?");
        expect(reference()).toBeNull();
        fireEvent.click(ui.getByRole("button", { name: /keys/ }));
        expect(reference()).not.toBeNull();
        ui.unmount();
    });

    it("no other key acts on the review while it is open", () => {
        const action = vi.fn();
        const ui = render(() => <FlowDiff review={review} onAction={action} />);
        press(ui, "?", "j", "x", "3");
        expect(cursorAt(ui)).toBeUndefined();
        expect(action).not.toHaveBeenCalled();
        // The count typed behind it is gone too.
        press(ui, "?", "j");
        expect(cursorAt(ui)).toBe("after src/a.ts:2 first new");
        ui.unmount();
    });

    it("lists the pane keys only in the side-by-side layout", async () => {
        const ui = render(() => <FlowDiff review={review} />);
        const text = () =>
            ui.getByRole("dialog", { name: "Diff review keys" }).textContent!;
        press(ui, "?");
        expect(text()).toContain("Before / After pane");
        press(ui, "?", "s");
        await waitFor(() =>
            expect(
                ui.container.querySelector(".flow-unified-scroll"),
            ).not.toBeNull(),
        );
        press(ui, "?");
        expect(text()).not.toContain("Before / After pane");
        ui.unmount();
    });

    it("lists only what this review can do", () => {
        const ui = render(() => <FlowDiff review={review} />);
        press(ui, "?");
        const text = ui.getByRole("dialog", {
            name: "Diff review keys",
        }).textContent!;
        expect(text).not.toContain("Comment below");
        expect(text).not.toContain("Mark the file reviewed");
        ui.unmount();
    });
});

describe("diff comment editor", () => {
    it("Ctrl-C cancels a draft without saving it", () => {
        const save = vi.fn();
        const ui = render(() => <FlowDiff review={review} onComment={save} />);
        press(ui, "j", "o");
        const editor = ui.container.querySelector<HTMLTextAreaElement>(
            ".flow-comment-editor textarea",
        )!;
        fireEvent.input(editor, { target: { value: "never mind" } });
        editor.setSelectionRange(3, 3);
        fireEvent.keyDown(editor, { key: "c", ctrlKey: true });
        expect(ui.container.querySelector(".flow-comment-editor")).toBeNull();
        expect(save).not.toHaveBeenCalled();
        ui.unmount();
    });

    it("Ctrl-Shift-C is the terminal's copy, not cancel", () => {
        const ui = render(() => (
            <FlowDiff review={review} onComment={vi.fn()} />
        ));
        press(ui, "j", "o");
        const editor = ui.container.querySelector<HTMLTextAreaElement>(
            ".flow-comment-editor textarea",
        )!;
        fireEvent.input(editor, { target: { value: "keep me" } });
        editor.setSelectionRange(3, 3);
        fireEvent.keyDown(editor, { key: "C", ctrlKey: true, shiftKey: true });
        expect(
            ui.container.querySelector(".flow-comment-editor"),
        ).not.toBeNull();
        ui.unmount();
    });
});
