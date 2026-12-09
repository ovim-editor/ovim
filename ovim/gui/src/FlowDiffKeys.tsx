import { For, Show } from "solid-js";

type KeyGroup = {
    title: string;
    keys: Array<{ keys: string; action: string; when?: boolean }>;
};

/** The review's key reference, opened with `?`. */
export function DiffKeyReference(props: {
    /** The review takes comments. */
    comments: boolean;
    /** The review can be checked off, refreshed and closed. */
    actions: boolean;
    /** Sections carry agent notes. */
    notes: boolean;
    /** A saved restructuring can be applied or opened. */
    overlay: boolean;
    /** The side-by-side layout is showing. */
    split: boolean;
    /** The review can hand keys to the editor. */
    editor: boolean;
    onClose: () => void;
}) {
    const groups = (): KeyGroup[] => [
        {
            title: "Move",
            keys: [
                { keys: "j / k", action: "Line down / up (5j moves five)" },
                { keys: "Ctrl-d / Ctrl-u", action: "Half a page down / up" },
                { keys: "PageDown / PageUp", action: "A page down / up" },
                { keys: "gg / G", action: "First / last line" },
                { keys: "H / M / L", action: "Top / middle / bottom of view" },
                {
                    keys: "h / l",
                    action: "Before / After pane",
                    when: props.split,
                },
                {
                    keys: "zt / zz / zb",
                    action: "Line to top / centre / bottom",
                },
                { keys: "↑ / ↓", action: "Scroll the view" },
                { keys: "zh / zl", action: "Scroll sideways" },
            ],
        },
        {
            title: "Changes",
            keys: [
                {
                    keys: "]c / [c",
                    action: "Next / previous change (also n / N, → / ←)",
                },
                { keys: "]f / [f", action: "Next / previous file" },
                { keys: "K / J", action: "More context above / below" },
                { keys: "w", action: "Hide equal changes" },
                { keys: "s", action: "Side by side / unified" },
                { keys: "a", action: "Agent notes", when: props.notes },
                {
                    keys: "Alt-o / Alt-O",
                    action: "Toggle / open the saved restructuring",
                    when: props.overlay,
                },
                { keys: "/", action: "Search; Enter or n / N step matches" },
            ],
        },
        {
            title: "Act on the line",
            keys: [
                { keys: "Enter, gf", action: "Open the line in its file" },
                { keys: "gd", action: "Definition of the clicked symbol" },
                {
                    keys: "o / O",
                    action: "Comment below / above; on a comment, edit it",
                    when: props.comments,
                },
                {
                    keys: "D",
                    action: "Delete the comment under the cursor",
                    when: props.comments && props.actions,
                },
                {
                    keys: "x / X",
                    action: "Mark the file reviewed / show reviewed",
                    when: props.actions,
                },
            ],
        },
        {
            title: "Review",
            keys: [
                {
                    keys: "r / q",
                    action: "Refresh / close",
                    when: props.actions,
                },
                {
                    keys: ": / Space",
                    action: "Command line / leader keys",
                    when: props.editor,
                },
                {
                    keys: "Ctrl-W, gt / gT",
                    action: "Window and tab commands",
                    when: props.editor,
                },
                { keys: "? / Esc", action: "Close this list" },
            ],
        },
    ];
    return (
        <aside class="flow-keys" role="dialog" aria-label="Diff review keys">
            <header>
                <strong>Keys</strong>
                <button
                    type="button"
                    aria-label="Close key reference"
                    onClick={() => props.onClose()}
                >
                    ×
                </button>
            </header>
            <div class="flow-keys-groups">
                <For each={groups()}>
                    {(group) => (
                        <section>
                            <h3>{group.title}</h3>
                            <dl>
                                <For each={group.keys}>
                                    {(entry) => (
                                        <Show when={entry.when !== false}>
                                            <div>
                                                <dt>
                                                    <kbd>{entry.keys}</kbd>
                                                </dt>
                                                <dd>{entry.action}</dd>
                                            </div>
                                        </Show>
                                    )}
                                </For>
                            </dl>
                        </section>
                    )}
                </For>
            </div>
        </aside>
    );
}
