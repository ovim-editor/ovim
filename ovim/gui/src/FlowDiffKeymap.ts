/**
 * Keyboard handling of the diff review.
 *
 * The review owns its keys (it is a native control, so the editor's key
 * forwarding skips it) and follows the terminal review where the two overlap:
 * a line cursor moved with Vim motions, `]c` / `[c`, `o` / `O`, `Enter`.
 */
import { chordKey } from "./guiInput";
import type { GuiKeyInput } from "./types";
import type { CursorPlacement, DiffCursor } from "./FlowDiffCursor";

export type DiffKeyActions = {
    cursor: DiffCursor;
    search: {
        isOpen(): boolean;
        hasQuery(): boolean;
        open(): void;
        close(): void;
        step(direction: number): void;
    };
    help: { isOpen(): boolean; toggle(): void; close(): void };
    stepChange(direction: number): void;
    stepFile(direction: number): void;
    /** Scrolls the view without moving the cursor. */
    scrollView(event: KeyboardEvent, pixels: number): void;
    scrollSideways(pixels: number): void;
    /** Moves the cursor to the Before (`old`) or After (`new`) pane. */
    focusPane(side: "old" | "new"): void;
    /** `o` / `O`; undefined when the review takes no comments. */
    comment?: (before: boolean) => void;
    /** `D`: deletes the comment under the cursor. */
    deleteComment(): boolean;
    openSource(): void;
    gotoDefinition(): void;
    expandContext(up: boolean): void;
    /** `x`; undefined when the review has no progress checks. */
    check?: () => void;
    showChecked?: () => void;
    toggleEqual(): void;
    /** `a`; undefined when no section carries an agent note. */
    toggleNotes?: () => void;
    toggleLayout(): void;
    /** `Alt-o` toggles the saved restructuring, `Alt-O` opens its snapshot. */
    overlay?: (saved: boolean) => void;
    close?: () => void;
    refresh?: () => void;
    /** Hands a key to the editor: `:`, the leader, window and tab commands. */
    coreKey?: (keys: GuiKeyInput[]) => void;
};

const LINE_HEIGHT = 22;
const ARROW_SCROLL = 48;
const SIDEWAYS_SCROLL = 80;
const MAX_COUNT = 9999;

const coreKey = (
    key: string,
    modifiers: Partial<GuiKeyInput> = {},
): GuiKeyInput => ({
    key,
    shift: false,
    control: false,
    alt: false,
    meta: false,
    ...modifiers,
});

/** Keydowns that are not a key of their own. */
const MODIFIER_KEYS = new Set([
    "Shift",
    "Control",
    "Alt",
    "AltGraph",
    "Meta",
    "CapsLock",
    "Dead",
    "Process",
    "Unidentified",
]);

const PLACEMENTS: Record<string, CursorPlacement> = {
    t: "top",
    z: "center",
    b: "bottom",
    H: "top",
    M: "center",
    L: "bottom",
};

export function createDiffKeymap(actions: DiffKeyActions) {
    /** First key of a two-key command: `g`, `z`, `[` or `]`. */
    let prefix = "";
    let digits = "";

    const reset = () => {
        prefix = "";
        digits = "";
    };
    const takeCount = () => {
        const count = Math.min(MAX_COUNT, Number(digits) || 1);
        digits = "";
        return count;
    };
    const repeat = (count: number, step: () => void) => {
        for (let index = 0; index < count; index++) step();
    };

    return (event: KeyboardEvent) => {
        const target = event.target;
        if (
            target instanceof HTMLInputElement ||
            target instanceof HTMLTextAreaElement ||
            event.isComposing
        )
            return;
        // Shift and friends arrive as their own keydown before the key they
        // modify; they must not use up a count or a pending `g`.
        if (MODIFIER_KEYS.has(event.key)) return;
        const handled = () => event.preventDefault();
        const chord = chordKey(event).toLowerCase();
        if (
            event.key === "/" ||
            ((event.metaKey || event.ctrlKey) && chord === "f")
        ) {
            handled();
            reset();
            actions.search.open();
            return;
        }
        if (event.key === "Escape") {
            reset();
            if (actions.help.isOpen()) {
                handled();
                actions.help.close();
            } else if (actions.search.isOpen()) {
                handled();
                actions.search.close();
            }
            return;
        }
        if (
            (event.key === "n" || event.key === "N") &&
            actions.search.isOpen() &&
            actions.search.hasQuery()
        ) {
            handled();
            reset();
            actions.search.step(event.key === "N" ? -1 : 1);
            return;
        }
        if (target instanceof HTMLSelectElement) {
            reset();
            return;
        }
        // Native controls (including the unplaced-comments <summary>) own
        // Enter/Space: activating them must not be swallowed by review keys.
        if (
            (event.key === "Enter" || event.key === " ") &&
            target instanceof Element &&
            target.closest("summary, button, a[href], [role='button']")
        ) {
            reset();
            return;
        }
        // The key list is read, not typed through: only its own keys act.
        if (actions.help.isOpen()) {
            reset();
            if (event.key === "?" || event.key === "q") {
                handled();
                actions.help.close();
            }
            return;
        }

        if (event.ctrlKey && !event.metaKey && !event.altKey) {
            const count = takeCount();
            reset();
            if (chord === "d" || chord === "u") {
                handled();
                repeat(count, () =>
                    actions.cursor.page(chord === "d" ? 0.5 : -0.5),
                );
            } else if (chord === "e" || chord === "y") {
                handled();
                actions.scrollView(
                    event,
                    (chord === "e" ? LINE_HEIGHT : -LINE_HEIGHT) * count,
                );
            } else if (chord === "w" && actions.coreKey) {
                // Window commands belong to the editor: Ctrl-W h, Ctrl-W c...
                handled();
                actions.coreKey([coreKey("w", { control: true })]);
            }
            return;
        }
        if (
            event.altKey &&
            !event.ctrlKey &&
            !event.metaKey &&
            (event.code === "KeyO" || event.key.toLowerCase() === "o") &&
            actions.overlay
        ) {
            // Option-O types another letter on macOS, so the physical key
            // counts too.
            handled();
            reset();
            actions.overlay(event.shiftKey);
            return;
        }
        const key = event.key;
        // Layouts that type brackets with Option or AltGr report a modifier.
        const bracket = key === "[" || key === "]";
        if (event.metaKey || ((event.ctrlKey || event.altKey) && !bracket))
            return;

        if (!prefix && /^[0-9]$/.test(key) && (digits || key !== "0")) {
            handled();
            digits += key;
            return;
        }

        if (prefix) {
            const first = prefix;
            const count = takeCount();
            prefix = "";
            if (first === "g") {
                if (key === "g") {
                    handled();
                    actions.cursor.edge(true);
                } else if (key === "d") {
                    handled();
                    actions.gotoDefinition();
                } else if (key === "f") {
                    handled();
                    actions.openSource();
                } else if ((key === "t" || key === "T") && actions.coreKey) {
                    handled();
                    actions.coreKey([
                        coreKey("g"),
                        coreKey(key, { shift: key === "T" }),
                    ]);
                }
                return;
            }
            if (first === "z") {
                if (key === "t" || key === "z" || key === "b") {
                    handled();
                    actions.cursor.align(PLACEMENTS[key]);
                } else if (key === "h" || key === "l") {
                    handled();
                    actions.scrollSideways(
                        (key === "l" ? SIDEWAYS_SCROLL : -SIDEWAYS_SCROLL) *
                            count,
                    );
                }
                return;
            }
            // `[` or `]`
            if (key === "c" || key === "f") {
                handled();
                const direction = first === "]" ? 1 : -1;
                repeat(count, () =>
                    key === "c"
                        ? actions.stepChange(direction)
                        : actions.stepFile(direction),
                );
            }
            return;
        }
        if (key === "g" || key === "z" || key === "[" || key === "]") {
            prefix = key;
            return;
        }
        const count = takeCount();
        switch (key) {
            case "j":
            case "k": {
                handled();
                const step = key === "j" ? 1 : -1;
                // The moved-code card scrolls on its own.
                const card =
                    target instanceof Element
                        ? target.closest<HTMLElement>(".flow-move-scroll")
                        : null;
                if (card) card.scrollTop += step * LINE_HEIGHT * count;
                else actions.cursor.moveBy(step * count);
                return;
            }
            case "ArrowDown":
            case "ArrowUp":
                handled();
                actions.scrollView(
                    event,
                    (key === "ArrowDown" ? ARROW_SCROLL : -ARROW_SCROLL) *
                        count,
                );
                return;
            case "ArrowRight":
            case "ArrowLeft":
                handled();
                repeat(count, () =>
                    actions.stepChange(key === "ArrowRight" ? 1 : -1),
                );
                return;
            case "PageDown":
            case "PageUp":
                handled();
                repeat(count, () =>
                    actions.cursor.page(key === "PageDown" ? 1 : -1),
                );
                return;
            case "Home":
            case "End":
            case "G":
                handled();
                actions.cursor.edge(key === "Home");
                return;
            case "H":
            case "M":
            case "L":
                handled();
                actions.cursor.toViewport(PLACEMENTS[key]);
                return;
            case "h":
            case "l":
                handled();
                actions.focusPane(key === "h" ? "old" : "new");
                return;
            case "o":
            case "O":
                if (!actions.comment) return;
                handled();
                actions.comment(key === "O");
                return;
            case "D":
                if (actions.deleteComment()) handled();
                return;
            case "Enter":
                handled();
                actions.openSource();
                return;
            case "F7":
            case "n":
            case "N":
                handled();
                repeat(count, () => actions.stepChange(key === "N" ? -1 : 1));
                return;
            case "K":
            case "J":
                handled();
                actions.expandContext(key === "K");
                return;
            case "x":
                if (!actions.check) return;
                handled();
                actions.check();
                return;
            case "X":
                if (!actions.showChecked) return;
                handled();
                actions.showChecked();
                return;
            case "w":
                handled();
                actions.toggleEqual();
                return;
            case "a":
                if (!actions.toggleNotes) return;
                handled();
                actions.toggleNotes();
                return;
            case "s":
                handled();
                actions.toggleLayout();
                return;
            case "?":
                handled();
                actions.help.toggle();
                return;
            case "q":
                if (!actions.close) return;
                handled();
                actions.close();
                return;
            case "r":
                if (!actions.refresh) return;
                handled();
                actions.refresh();
                return;
            case ":":
            case " ":
                if (!actions.coreKey) return;
                handled();
                actions.coreKey([coreKey(key)]);
                return;
        }
    };
}
