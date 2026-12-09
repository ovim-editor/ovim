import { Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";

/**
 * Search across the rows the review currently shows. Matches are marked on
 * the rendered rows, so the search follows the layout, view and filters.
 */
export function createDiffSearch(options: {
    panel: () => HTMLElement | undefined;
    /** Rank of every section in document order, by section key. */
    order: () => Map<string, number>;
    sectionKey: (fileId: string, sectionId: string) => string;
    split: () => boolean;
    /** Reads whatever else changes the rendered rows. */
    track: () => void;
}) {
    let input: HTMLInputElement | undefined;
    const [isOpen, setOpen] = createSignal(false);
    const [text, setText] = createSignal("");
    const [count, setCount] = createSignal(0);
    const [index, setIndex] = createSignal(-1);
    let matches: HTMLElement[] = [];
    const open = () => {
        setOpen(true);
        queueMicrotask(() => {
            input?.focus();
            input?.select();
        });
    };
    const close = () => {
        setOpen(false);
        options.panel()?.focus();
    };
    const select = (next: number) => {
        matches.forEach((line) => line.classList.remove("flow-search-current"));
        if (!matches.length) {
            setIndex(-1);
            return;
        }
        const wrapped = (next + matches.length) % matches.length;
        setIndex(wrapped);
        const line = matches[wrapped];
        line.classList.add("flow-search-current");
        line.scrollIntoView?.({ block: "center", inline: "nearest" });
    };
    const step = (direction: number) => select(index() + direction);
    onMount(() => {
        const panel = options.panel();
        panel?.addEventListener("ovim-diff-find", open);
        onCleanup(() => panel?.removeEventListener("ovim-diff-find", open));
    });

    createEffect(() => {
        // A closed search bar has no query: drop highlights and match stepping.
        const query = isOpen() ? text().toLocaleLowerCase() : "";
        const order = options.order();
        const split = options.split();
        options.track();
        queueMicrotask(() => {
            const everyLine = [
                ...(options
                    .panel()
                    ?.querySelectorAll<HTMLElement>(".flow-code-line") ?? []),
            ];
            for (const line of everyLine)
                line.classList.remove(
                    "flow-search-match",
                    "flow-search-current",
                );
            let lines = everyLine;
            if (split) {
                // Context lines render in both panes: search the After pane plus
                // the Before pane's removed lines so each source line matches
                // once, in document order (removed before added per section).
                const rank = (line: HTMLElement) => {
                    const section = line.closest<HTMLElement>("[data-section]");
                    return (
                        order.get(
                            options.sectionKey(
                                section?.dataset.fileId ?? "",
                                section?.dataset.section ?? "",
                            ),
                        ) ?? 0
                    );
                };
                const inOld = (line: HTMLElement) =>
                    line.closest(".flow-scroll.old") !== null &&
                    line.closest(".flow-move-overlay") === null;
                lines = lines
                    .filter(
                        (line) =>
                            !inOld(line) || line.classList.contains("removed"),
                    )
                    .map((line, position) => ({ line, position }))
                    .sort(
                        (a, b) =>
                            rank(a.line) - rank(b.line) ||
                            Number(!inOld(a.line)) - Number(!inOld(b.line)) ||
                            a.position - b.position,
                    )
                    .map(({ line }) => line);
            }
            matches = query
                ? lines.filter((line) =>
                      line
                          .querySelector(".flow-line-text")
                          ?.textContent?.toLocaleLowerCase()
                          .includes(query),
                  )
                : [];
            for (const line of matches) line.classList.add("flow-search-match");
            setCount(matches.length);
            select(0);
        });
    });

    const Bar = () => (
        <Show when={isOpen()}>
            <div class="flow-search" role="search" aria-label="Search diff">
                <input
                    ref={input}
                    type="search"
                    aria-label="Find in diff"
                    placeholder="Find in diff"
                    value={text()}
                    onInput={(event) => setText(event.currentTarget.value)}
                    onKeyDown={(event) => {
                        event.stopPropagation();
                        if (event.key === "Enter") {
                            event.preventDefault();
                            step(event.shiftKey ? -1 : 1);
                        }
                        if (event.key === "Escape") {
                            event.preventDefault();
                            close();
                        }
                    }}
                />
                <span role="status">
                    {text()
                        ? `${index() + 1} / ${count()} matching lines`
                        : "Type to search"}
                </span>
                <button
                    type="button"
                    aria-label="Previous search match"
                    disabled={!count()}
                    onClick={() => step(-1)}
                >
                    ↑
                </button>
                <button
                    type="button"
                    aria-label="Next search match"
                    disabled={!count()}
                    onClick={() => step(1)}
                >
                    ↓
                </button>
                <button type="button" aria-label="Close search" onClick={close}>
                    ×
                </button>
            </div>
        </Show>
    );

    return {
        isOpen,
        hasQuery: () => Boolean(text()),
        open,
        close,
        step,
        Bar,
    };
}
