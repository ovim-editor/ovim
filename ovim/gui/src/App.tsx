import {
    For,
    Index,
    Show,
    createEffect,
    createMemo,
    createSignal,
    on,
    onCleanup,
    onMount,
    untrack,
} from "solid-js";
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import DOMPurify from "dompurify";
import { marked } from "marked";
import { walkthroughPath } from "./walkthroughTitle";
import { mockSnapshot } from "./mock";
import { version } from "../package.json";
import MarkdownDocument from "./MarkdownDocument";
import ChatModelPicker from "./ChatModelPicker";
import PickerPreview from "./PickerPreview";
import ChatComposer, { type ChatInputUpdate } from "./ChatComposer";
import BrowserPanel, { browserTabTitle } from "./BrowserPanel";
import { createBrowserNavigation } from "./browserNavigation";
import { createBrowserWorkbench } from "./browserWorkbench";
import { browserShortcutAction, type BrowserKeyEvent } from "./browserKeys";
import FileExplorer from "./FileExplorer";
import { EXPLORER_DEFAULT_WIDTH } from "./explorerLayout";
import { CONTEXT_DEFAULT_WIDTH } from "./contextDockLayout";
import ContextDock, { type ContextPanelDefinition } from "./ContextDock";
import TerminalPanel from "./TerminalPanel";
import FlowDiff from "./FlowDiff";
import SurfaceCommandLine from "./SurfaceCommandLine";
import WorkbenchTabStrip from "./WorkbenchTabStrip";
import { BROWSER_COMMAND_NAMES } from "./browserCommands";
import { chordKey, guiKeyInput } from "./guiInput";
import {
    createMouseChannel,
    pointerCell,
    trackSelectionDrag,
    type PointerRow,
} from "./editorPointer";
import { Icon, IconButton, type IconTone } from "./Icon";
import { createSerialQueue } from "./serialQueue";
import { themeVariables } from "./theme";
import { splitAtUtf8Offset } from "./textEncoding";
import { isGuiNativeControl, trapDialogFocus } from "./focus";
import { anchoredOverlayPosition } from "./overlayPosition";
import { retainProjection, shouldAcceptRevision } from "./stateProjection";
import {
    readWorkbenchLayout,
    workspaceLayoutIdentity,
    writeWorkbenchLayout,
} from "./layoutPersistence";
import {
    activeSourceSelection,
    adjacentWorkbenchTab,
    createWorkbenchTabOrder,
    reconcileWorkbenchTabs,
    type WorkbenchSelection,
    type WorkbenchTabReference,
} from "./workbench";
import type {
    GuiAiChat,
    GuiChatInputState,
    GuiCodeExplanation,
    GuiKeyInput,
    GuiLayoutNode,
    GuiPane,
    GuiSnapshot,
} from "./types";

export { default as ChatComposer } from "./ChatComposer";
export { guiKeyInput } from "./guiInput";
export {
    reconcileWorkbenchTabs,
    requestedBrowserPresentation,
} from "./workbench";

const LINE_HEIGHT = 22;
const FALLBACK_CELL_WIDTH = 8.15;
const MAX_IMAGE_BYTES = 20 * 1024 * 1024;

interface VectorPreview {
    dataUrl: string;
    width: number;
    height: number;
    fileName: string;
}

const openExternalLink = (url: string) => {
    if (!/^(https?:\/\/|mailto:)/i.test(url)) return;
    if (isTauri()) {
        void invoke("gui_open_external", { url }).catch(() => {});
        return;
    }
    window.open(url, "_blank", "noopener,noreferrer");
};

/** A completion label with the characters the user typed emphasised. */
export const MatchedLabel = (props: { label: string; matched: number[] }) => {
    const parts = createMemo(() => {
        const matched = new Set(props.matched);
        const chars = Array.from(props.label);
        const out: Array<{ text: string; match: boolean }> = [];
        chars.forEach((char, index) => {
            const match = matched.has(index);
            const last = out[out.length - 1];
            if (last && last.match === match) last.text += char;
            else out.push({ text: char, match });
        });
        return out;
    });
    return (
        <For each={parts()}>
            {(part) =>
                part.match ? (
                    <mark class="completion-match">{part.text}</mark>
                ) : (
                    <>{part.text}</>
                )
            }
        </For>
    );
};

export const Markdown = (props: {
    text: string;
    onOpenLink?: (url: string) => void;
}) => {
    const html = createMemo(() =>
        DOMPurify.sanitize(
            marked.parse(props.text, {
                async: false,
                breaks: true,
                gfm: true,
            }) as string,
            {
                USE_PROFILES: { html: true },
                // Model output must not restyle the app or fetch remote
                // resources (an <img> can exfiltrate via its URL).
                FORBID_TAGS: ["style", "form", "button", "iframe", "img"],
                FORBID_ATTR: ["style", "id", "name"],
            },
        ),
    );

    return (
        <div
            class="markdown"
            innerHTML={html()}
            onClick={(event) => {
                const link = (event.target as Element).closest("a[href]");
                if (!link || !event.currentTarget.contains(link)) return;
                event.preventDefault();
                const url = link.getAttribute("href") ?? "";
                (props.onOpenLink ?? openExternalLink)(url);
            }}
        />
    );
};

export const QueuedChatMessage = (props: {
    item: GuiAiChat["queuedInputs"][number];
    onAction?: (id: number, action: "select" | "recall" | "remove") => void;
}) => {
    const label = () =>
        props.item.kind === "steer"
            ? ["Queued steer", "next tool boundary"]
            : props.item.kind === "command"
              ? ["Queued command", "after this round"]
              : ["Queued message", "next round"];
    return (
        <article
            class="chat-message user queued"
            classList={{ selected: props.item.selected }}
            aria-current={props.item.selected ? "true" : undefined}
            onClick={() => props.onAction?.(props.item.id, "select")}
        >
            <header>
                <b>{label()[0]}</b>
                <small>{label()[1]}</small>
            </header>
            <Show when={props.item.content}>
                <Markdown text={props.item.content} />
            </Show>
            <Show when={props.item.imageCount || props.item.hasCodeAttachment}>
                <footer class="queued-attachments">
                    <Show when={props.item.imageCount}>
                        <span>
                            {props.item.imageCount}{" "}
                            {props.item.imageCount === 1 ? "image" : "images"}
                        </span>
                    </Show>
                    <Show when={props.item.hasCodeAttachment}>
                        <span>code attached</span>
                    </Show>
                </footer>
            </Show>
            <footer class="queued-actions">
                <button
                    type="button"
                    onClick={(event) => {
                        event.stopPropagation();
                        props.onAction?.(props.item.id, "recall");
                    }}
                >
                    Edit
                </button>
                <button
                    type="button"
                    onClick={(event) => {
                        event.stopPropagation();
                        props.onAction?.(props.item.id, "remove");
                    }}
                >
                    Remove
                </button>
            </footer>
        </article>
    );
};

export const ChatActivityGroup = (props: {
    item: Extract<ChatTranscriptItem, { kind: "activity" }>;
    onSelect?: (index: number) => void;
    onReplay?: (toolCallId: string) => void;
}) => {
    const [expanded, setExpanded] = createSignal(false);
    return (
        <details
            class="chat-activity"
            classList={{
                live: props.item.live,
                selected: props.item.entries.some((entry) => entry.selected),
            }}
            data-selected={
                props.item.entries.some((entry) => entry.selected) || undefined
            }
            aria-current={
                props.item.entries.some((entry) => entry.selected)
                    ? "true"
                    : undefined
            }
            onToggle={(event) => setExpanded(event.currentTarget.open)}
        >
            <summary>
                <Icon name="chevron-right" size={16} />
                <span
                    classList={{ "thinking-spinner": props.item.live }}
                    aria-label={props.item.live ? "Working" : undefined}
                />
                <span>
                    <small>{props.item.live ? "Working" : "Activity"}</small>
                    <b>
                        {activitySummary(
                            props.item.entries,
                            props.item.live ? props.item.status : undefined,
                        )}
                    </b>
                </span>
                <Show when={props.item.entries.length > 0}>
                    <em>
                        {props.item.entries.length}{" "}
                        {props.item.entries.length === 1 ? "step" : "steps"}
                    </em>
                </Show>
            </summary>
            <Show when={expanded() && props.item.entries.length > 0}>
                <div class="chat-activity-history">
                    <For each={props.item.entries}>
                        {(entry) => (
                            <section
                                class={`chat-activity-entry ${entry.role}`}
                                onClick={() => props.onSelect?.(entry.index)}
                            >
                                <header>
                                    <b>
                                        {entry.role === "tool"
                                            ? entry.toolSummary ||
                                              entry.toolName ||
                                              "Tool result"
                                            : entry.role}
                                    </b>
                                    <small>
                                        {entry.live ? "live" : entry.model}
                                    </small>
                                </header>
                                <ToolReplayButton
                                    message={entry}
                                    onReplay={props.onReplay}
                                />
                                <Show when={entry.content}>
                                    <Show
                                        when={entry.role === "tool"}
                                        fallback={
                                            <Markdown text={entry.content} />
                                        }
                                    >
                                        <pre class="tool-result-output">
                                            {entry.content}
                                        </pre>
                                    </Show>
                                </Show>
                                <ToolCallList tools={entry.tools} />
                            </section>
                        )}
                    </For>
                </div>
            </Show>
        </details>
    );
};

const WALKTHROUGH_SCROLL_KEYS = new Set([
    "ArrowUp",
    "ArrowDown",
    "j",
    "k",
    "PageUp",
    "PageDown",
]);

/**
 * Scroll long teaching text or a long reply inside the card. Core's own scroll
 * is bounded by a TUI-only render cache, so in the GUI these keys would do
 * nothing. Returns whether the key was consumed.
 */
export const scrollWalkthroughWithKey = (
    card: ParentNode,
    event: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey">,
) => {
    if (
        !WALKTHROUGH_SCROLL_KEYS.has(event.key) ||
        event.ctrlKey ||
        event.metaKey ||
        event.altKey
    )
        return false;
    const scrollable = [".walkthrough-answer", ".walkthrough-teaching"]
        .map((selector) => card.querySelector<HTMLElement>(selector))
        .find(
            (element) => element && element.scrollHeight > element.clientHeight,
        );
    if (scrollable) {
        const page = Math.max(LINE_HEIGHT, scrollable.clientHeight * 0.9);
        scrollable.scrollTop +=
            event.key === "ArrowUp" || event.key === "k"
                ? -LINE_HEIGHT
                : event.key === "ArrowDown" || event.key === "j"
                  ? LINE_HEIGHT
                  : event.key === "PageUp"
                    ? -page
                    : page;
    }
    return true;
};

const WalkthroughDiscussion = (props: {
    discussion: GuiCodeExplanation["discussion"];
}) => (
    <Show
        when={
            props.discussion.state !== "navigating" ||
            props.discussion.latestQuestion
        }
    >
        <section
            class={`walkthrough-discussion ${props.discussion.state}`}
            aria-live={
                props.discussion.state === "answering" ? "polite" : "off"
            }
        >
            <Show
                when={
                    props.discussion.state === "composing"
                        ? props.discussion
                        : undefined
                }
            >
                {(active) => {
                    const parts = createMemo(() =>
                        splitAtUtf8Offset(active().input, active().cursor),
                    );
                    return (
                        <>
                            <small>Ask about this page</small>
                            <pre class="walkthrough-question">
                                <span>{parts()[0]}</span>
                                <i class="chat-caret" aria-hidden="true" />
                                <span>{parts()[1]}</span>
                                <Show when={!active().input}>
                                    <span class="placeholder">
                                        Type your question…
                                    </span>
                                </Show>
                            </pre>
                        </>
                    );
                }}
            </Show>
            <Show
                when={
                    props.discussion.state === "answering"
                        ? props.discussion
                        : undefined
                }
            >
                {(active) => {
                    let answer!: HTMLDivElement;
                    let following = true;
                    // Follow the stream unless the reader scrolled up.
                    createEffect(() => {
                        active().answer;
                        if (following)
                            queueMicrotask(() => {
                                answer.scrollTop = answer.scrollHeight;
                            });
                    });
                    return (
                        <>
                            <small>Answering “{active().question}”</small>
                            <div
                                ref={answer}
                                class="walkthrough-answer"
                                onScroll={() => {
                                    following =
                                        answer.scrollHeight -
                                            answer.scrollTop -
                                            answer.clientHeight <
                                        24;
                                }}
                            >
                                <span
                                    class="walkthrough-spinner"
                                    aria-label="Answering"
                                />
                                <Markdown
                                    text={active().answer || "Thinking…"}
                                />
                            </div>
                        </>
                    );
                }}
            </Show>
            <Show
                when={
                    props.discussion.state === "navigating" &&
                    props.discussion.latestQuestion
                        ? props.discussion
                        : undefined
                }
            >
                {(active) => {
                    return (
                        <>
                            <small>
                                {active().latestFailed
                                    ? "Answer failed"
                                    : `Question ${active().questionCount}${
                                          active().exchangeTotal > 0
                                              ? ` of ${active().exchangeTotal}`
                                              : ""
                                      }`}
                                : {active().latestQuestion}
                            </small>
                            <div class="walkthrough-answer">
                                <Markdown text={active().latestAnswer || ""} />
                            </div>
                        </>
                    );
                }}
            </Show>
        </section>
    </Show>
);

export const CodeWalkthrough = (props: {
    walkthrough: GuiCodeExplanation;
    onKey: (key: string) => void;
    restoreFocus?: () => void;
    onPosition?: (current: number, rows: number) => void;
}) => {
    let dialog!: HTMLElement;
    let heading!: HTMLElement;
    const [titleBudget, setTitleBudget] = createSignal(80);
    let measure = () => {};
    onMount(() => {
        let lastGeometry = "";
        measure = () => {
            setTitleBudget(Math.max(8, Math.floor(heading.clientWidth / 8)));
            if (page().kind === "concept") return;
            const viewport = dialog
                .closest(".editor-body")
                ?.querySelector<HTMLElement>(
                    ".editor-pane.focused .code-viewport",
                );
            if (!viewport) return;
            const code = viewport.getBoundingClientRect();
            const rows = Math.max(
                1,
                Math.floor(
                    (Math.min(
                        code.bottom,
                        dialog.getBoundingClientRect().top - 12,
                    ) -
                        code.top) /
                        LINE_HEIGHT,
                ),
            );
            const geometry = `${props.walkthrough.current}:${rows}:${code.width}`;
            if (geometry === lastGeometry) return;
            lastGeometry = geometry;
            props.onPosition?.(props.walkthrough.current, rows);
        };
        const observer = new ResizeObserver(measure);
        observer.observe(dialog);
        observer.observe(dialog.parentElement!);
        measure();
        onCleanup(() => observer.disconnect());
    });
    createEffect(() => {
        props.walkthrough.current;
        props.walkthrough.page;
        queueMicrotask(() => measure());
    });
    const dispatch = (key: string) => {
        props.onKey(key);
        queueMicrotask(() => dialog?.focus({ preventScroll: true }));
    };
    onMount(() => queueMicrotask(() => dialog?.focus({ preventScroll: true })));
    onCleanup(() => queueMicrotask(() => props.restoreFocus?.()));
    const page = () => props.walkthrough.page;
    const title = (shorten = false) => {
        const active = page();
        if (active.kind === "concept") return active.title;
        if (active.kind === "diff") {
            const paths = [active.oldPath, active.newPath]
                .filter(Boolean)
                .join(" → ");
            const title = paths ? `${active.title} · ${paths}` : active.title;
            return shorten ? active.title : title;
        }
        const range = `:${active.startLine}${active.endLine !== active.startLine ? `–${active.endLine}` : ""}`;
        return `${shorten ? walkthroughPath(active.path, titleBudget() - range.length) : active.path}${range}`;
    };
    const teaching = () => {
        const active = page();
        return active.kind === "concept" ? active.body : active.comment;
    };
    const composing = () => props.walkthrough.discussion.state === "composing";
    const answering = () => props.walkthrough.answerInProgress;
    const threadVisible = () => {
        const discussion = props.walkthrough.discussion;
        return (
            discussion.state === "answering" ||
            (discussion.state === "navigating" &&
                Boolean(discussion.latestQuestion))
        );
    };
    // Only a navigating thread has a visible exchange to step away from;
    // while answering, the streaming exchange is always the latest one.
    const hasEarlierQuestion = () => {
        const discussion = props.walkthrough.discussion;
        return (
            discussion.state === "navigating" && discussion.questionCount > 1
        );
    };
    const hasLaterQuestion = () => {
        const discussion = props.walkthrough.discussion;
        return (
            discussion.state === "navigating" &&
            discussion.questionCount < discussion.exchangeTotal
        );
    };
    return (
        <div
            class={`walkthrough-layer ${page().kind}`}
            aria-label="Code walkthrough"
        >
            <section
                ref={dialog!}
                class="walkthrough-card"
                role="dialog"
                aria-modal="true"
                aria-labelledby="walkthrough-title"
                data-gui-core-dialog
                tabIndex={-1}
                onKeyDown={(event) =>
                    void trapDialogFocus(event, event.currentTarget)
                }
            >
                <header>
                    <div>
                        <small>
                            {page().kind === "concept"
                                ? "Concept"
                                : page().kind === "diff"
                                  ? "Diff walkthrough"
                                  : "Code walkthrough"}{" "}
                            · {props.walkthrough.current} of{" "}
                            {props.walkthrough.total}
                        </small>
                        <b
                            ref={heading!}
                            id="walkthrough-title"
                            title={title()}
                            aria-label={title()}
                        >
                            {title(true)}
                        </b>
                    </div>
                    <button
                        type="button"
                        aria-label={
                            composing()
                                ? "Cancel question"
                                : threadVisible()
                                  ? "Back to step"
                                  : "Dismiss walkthrough"
                        }
                        onClick={() => dispatch("Escape")}
                    >
                        Esc
                    </button>
                </header>
                <div class="walkthrough-teaching">
                    <Markdown text={teaching()} />
                </div>
                <WalkthroughDiscussion
                    discussion={props.walkthrough.discussion}
                />
                <footer>
                    <div class="walkthrough-pages">
                        <button
                            type="button"
                            disabled={
                                props.walkthrough.current === 1 || composing()
                            }
                            onClick={() => dispatch("ArrowLeft")}
                        >
                            Previous
                        </button>
                        <button
                            type="button"
                            disabled={
                                props.walkthrough.current ===
                                    props.walkthrough.total || composing()
                            }
                            onClick={() => dispatch("ArrowRight")}
                        >
                            Next
                            <Icon name="chevron-right" size={16} />
                        </button>
                    </div>
                    <div class="walkthrough-actions">
                        <Show
                            when={
                                !composing() &&
                                props.walkthrough.discussion.questionCount > 0
                            }
                        >
                            <Show
                                when={threadVisible()}
                                fallback={
                                    <button
                                        type="button"
                                        onClick={() => dispatch("t")}
                                        title="t"
                                    >
                                        Show thread
                                    </button>
                                }
                            >
                                <button
                                    type="button"
                                    disabled={!hasEarlierQuestion()}
                                    onClick={() => dispatch("[")}
                                    title="["
                                >
                                    Earlier question
                                </button>
                                <button
                                    type="button"
                                    disabled={!hasLaterQuestion()}
                                    onClick={() => dispatch("]")}
                                    title="]"
                                >
                                    Later question
                                </button>
                            </Show>
                        </Show>
                        <button
                            type="button"
                            disabled={answering()}
                            onClick={() =>
                                dispatch(composing() ? "Escape" : " ")
                            }
                        >
                            {composing() ? "Cancel question" : "Ask a question"}
                        </button>
                        <button
                            type="button"
                            class="primary"
                            disabled={
                                answering() ||
                                (props.walkthrough.discussion.state ===
                                    "composing" &&
                                    !props.walkthrough.discussion.input.trim())
                            }
                            onClick={() => dispatch("Enter")}
                        >
                            {composing()
                                ? "Send question"
                                : props.walkthrough.current ===
                                    props.walkthrough.total
                                  ? "Finish"
                                  : "Continue"}
                        </button>
                    </div>
                </footer>
            </section>
        </div>
    );
};

/** Mirrors ovim-core `test_panel::format_duration`. */
export const formatElapsed = (ms: number) => {
    const seconds = Math.max(0, ms) / 1000;
    if (seconds < 60) return `${seconds.toFixed(1)}s`;
    const whole = Math.floor(seconds);
    return `${Math.floor(whole / 60)}m ${String(whole % 60).padStart(2, "0")}s`;
};

export const imageExtension = (mimeType: string) =>
    (
        ({
            "image/png": "png",
            "image/jpeg": "jpg",
            "image/gif": "gif",
            "image/webp": "webp",
        }) as Record<string, string>
    )[mimeType];

export const chatSelectionText = (
    selection: Selection | null = window.getSelection(),
) => {
    if (!selection || selection.isCollapsed || !selection.rangeCount) return "";
    const elementFor = (node: Node | null) =>
        node instanceof Element ? node : node?.parentElement;
    const anchorChat = elementFor(selection.anchorNode)?.closest(
        ".chat-messages",
    );
    const focusChat = elementFor(selection.focusNode)?.closest(
        ".chat-messages",
    );
    return anchorChat && anchorChat === focusChat ? selection.toString() : "";
};

export const isNearChatBottom = (
    element: Pick<HTMLElement, "scrollHeight" | "scrollTop" | "clientHeight">,
) => element.scrollHeight - element.scrollTop - element.clientHeight <= 48;

export const ChatSetupCard = (props: {
    setup: NonNullable<GuiAiChat["setup"]>;
    onKey?: (key: string) => void;
}) => {
    const maskedParts = createMemo(() => {
        const value = props.setup.maskedInput ?? "";
        const cursor = Math.max(
            0,
            Math.min(props.setup.inputCursor ?? 0, value.length),
        );
        return [value.slice(0, cursor), value.slice(cursor)] as const;
    });
    return (
        <section class="chat-setup-card" aria-label={props.setup.title}>
            <header>
                <b>{props.setup.title}</b>
                <span>
                    {props.setup.kind === "exaKey"
                        ? "optional"
                        : props.setup.kind === "providerChoice"
                          ? "first run"
                          : "required"}
                </span>
            </header>
            <p>{props.setup.detail}</p>
            <Show when={props.setup.maskedInput != null}>
                <pre aria-label="Exa API key input">
                    <span>{maskedParts()[0]}</span>
                    <i class="chat-caret" aria-hidden="true" />
                    <span>
                        {maskedParts()[1] ||
                            (!props.setup.maskedInput ? "Paste API key…" : "")}
                    </span>
                </pre>
            </Show>
            <Show when={props.setup.error}>
                <small role="alert">{props.setup.error}</small>
            </Show>
            <Show when={props.setup.actions.some((action) => action.detail)}>
                <div class="chat-setup-choices" role="group">
                    <For
                        each={props.setup.actions.filter(
                            (action) => action.detail,
                        )}
                    >
                        {(action) => (
                            <button
                                type="button"
                                onClick={() => props.onKey?.(action.key)}
                            >
                                <b>{action.label}</b>
                                <small>{action.detail}</small>
                            </button>
                        )}
                    </For>
                </div>
            </Show>
            <footer>
                <For
                    each={props.setup.actions.filter(
                        (action) => !action.detail,
                    )}
                >
                    {(action) => (
                        <button
                            type="button"
                            onClick={() => props.onKey?.(action.key)}
                        >
                            {action.label}
                        </button>
                    )}
                </For>
            </footer>
        </section>
    );
};

type GuiChatMessage = GuiAiChat["messages"][number];

type ChatActivityEntry = GuiChatMessage & { live?: boolean };
export type ChatTranscriptItem =
    | { kind: "message"; id: string; message: GuiChatMessage }
    | {
          kind: "activity";
          id: string;
          entries: ChatActivityEntry[];
          live: boolean;
          status?: string;
      };

const isActivityMessage = (message: GuiChatMessage) =>
    message.role === "thinking" ||
    (message.role === "tool" && !message.replayToolCallId) ||
    (message.role === "assistant" &&
        message.tools.length > 0 &&
        !message.content.trim());

export const chatTranscriptItems = (
    messages: GuiChatMessage[],
    streamingThinking?: string,
    thinkingLive = false,
    workLive = thinkingLive,
    liveStatus?: string,
    hasStreamingContent = false,
): ChatTranscriptItem[] => {
    const items: ChatTranscriptItem[] = [];
    let active: Extract<ChatTranscriptItem, { kind: "activity" }> | undefined;
    for (const message of messages) {
        if (!isActivityMessage(message)) {
            items.push({ kind: "message", id: message.id, message });
            const toolBearingCommentary =
                message.role === "assistant" && message.tools.length > 0;
            if (!toolBearingCommentary) active = undefined;
            continue;
        }
        if (active) {
            active.entries.push(message);
        } else {
            active = {
                kind: "activity",
                id: `activity:${message.id}`,
                entries: [message],
                live: false,
            };
            items.push(active);
        }
    }
    const trimmedStatus = liveStatus?.trim() || undefined;
    if (thinkingLive) {
        const liveThinking: ChatActivityEntry = {
            id: "streaming-thinking",
            index: messages.length,
            selected: false,
            role: "thinking",
            content: streamingThinking || "Thinking…",
            tools: [],
            live: true,
        };
        if (active) {
            active.entries.push(liveThinking);
            active.live = true;
            active.status = streamingThinking?.trim()
                ? undefined
                : trimmedStatus;
        } else {
            active = {
                kind: "activity",
                id: "activity:streaming-thinking",
                entries: [liveThinking],
                live: true,
                status: streamingThinking?.trim() ? undefined : trimmedStatus,
            };
            items.push(active);
        }
    } else if (workLive && active) {
        active.live = true;
        active.status = trimmedStatus;
    } else if (workLive && !hasStreamingContent) {
        items.push({
            kind: "activity",
            id: "activity:working",
            entries: [],
            live: true,
            status: trimmedStatus || "Working…",
        });
    }
    return items;
};

const sameStrings = (left: string[], right: string[]) =>
    left.length === right.length &&
    left.every((value, index) => value === right[index]);

const sameChatMessage = (left: GuiChatMessage, right: GuiChatMessage) =>
    left.id === right.id &&
    left.index === right.index &&
    left.selected === right.selected &&
    left.role === right.role &&
    left.content === right.content &&
    left.model === right.model &&
    left.toolName === right.toolName &&
    left.toolSummary === right.toolSummary &&
    left.replayToolCallId === right.replayToolCallId &&
    left.replayLabel === right.replayLabel &&
    sameStrings(left.tools, right.tools) &&
    sameStrings(left.images ?? [], right.images ?? []) &&
    (left as ChatActivityEntry).live === (right as ChatActivityEntry).live;

export const retainTranscriptItems = (
    previous: ChatTranscriptItem[],
    next: ChatTranscriptItem[],
) => {
    const priorById = new Map(previous.map((item) => [item.id, item]));
    return next.map((item) => {
        const prior = priorById.get(item.id);
        if (!prior || prior.kind !== item.kind) return item;
        if (
            item.kind === "message" &&
            prior.kind === "message" &&
            sameChatMessage(prior.message, item.message)
        )
            return prior;
        if (
            item.kind === "activity" &&
            prior.kind === "activity" &&
            prior.live === item.live &&
            prior.status === item.status &&
            prior.entries.length === item.entries.length &&
            prior.entries.every((entry, index) =>
                sameChatMessage(entry, item.entries[index]),
            )
        )
            return prior;
        return item;
    });
};

const lastActivityEntry = (
    entries: ChatActivityEntry[],
    predicate: (entry: ChatActivityEntry) => boolean,
) => {
    for (let index = entries.length - 1; index >= 0; index -= 1) {
        if (predicate(entries[index])) return entries[index];
    }
    return undefined;
};

const summarizeThinkingLine = (content: string) => {
    const summary =
        content
            .split("\n")
            .map((line) => line.trim())
            .filter(Boolean)
            .at(-1) || "Thinking…";
    return (
        summary
            .replace(/^#{1,6}\s+/, "")
            .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
            .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
            .replace(/[*_~`]+/g, "")
            .trim() || "Thinking…"
    );
};

const formatToolCallSummary = (tools: string[]) => {
    const joined = tools.join(", ");
    return tools.some((tool) => tool.includes(" "))
        ? joined
        : `Calling ${joined}`;
};

export const activitySummary = (
    entries: ChatActivityEntry[],
    liveStatus?: string,
) => {
    const liveThinking = lastActivityEntry(
        entries,
        (entry) =>
            Boolean(entry.live) &&
            entry.role === "thinking" &&
            Boolean(entry.content.trim()),
    );
    if (liveThinking) {
        return summarizeThinkingLine(liveThinking.content);
    }
    const trimmedStatus = liveStatus?.trim();
    if (
        trimmedStatus &&
        (trimmedStatus !== "Working…" || entries.length === 0)
    ) {
        return trimmedStatus;
    }
    const latest = entries.at(-1);
    if (latest?.role === "tool" && latest.toolSummary) {
        return latest.toolSummary;
    }
    if (
        latest?.role === "assistant" &&
        latest.tools.length > 0 &&
        !latest.content.trim()
    ) {
        return formatToolCallSummary(latest.tools);
    }
    const latestThinking = lastActivityEntry(
        entries,
        (entry) => entry.role === "thinking" && Boolean(entry.content.trim()),
    );
    if (latestThinking) {
        return summarizeThinkingLine(latestThinking.content);
    }
    const latestTool = lastActivityEntry(
        entries,
        (entry) => entry.role === "tool",
    );
    if (latestTool?.toolSummary) return latestTool.toolSummary;
    const latestToolCall = lastActivityEntry(
        entries,
        (entry) => entry.tools.length > 0,
    );
    if (latestToolCall) return formatToolCallSummary(latestToolCall.tools);
    return latestTool?.toolName
        ? `Completed ${latestTool.toolName}`
        : trimmedStatus || "Agent activity";
};

export const toolResultSummary = (content: string) => {
    const failed = /^\s*(error|failed|failure|denied|cancelled)\b/i.test(
        content.slice(0, 240),
    );
    return `${failed ? "Failed" : "Completed"} · ${content.length.toLocaleString()} characters`;
};

export const ToolCallList = (props: { tools: string[] }) => (
    <Show when={props.tools.length}>
        <details class="tool-call-list">
            <summary>
                <Icon name="chevron-right" size={16} />
                {props.tools.length} tool{" "}
                {props.tools.length === 1 ? "call" : "calls"}
            </summary>
            <div class="tool-chips">
                <For each={props.tools}>{(tool) => <span>{tool}</span>}</For>
            </div>
        </details>
    </Show>
);

const ToolReplayButton = (props: {
    message: GuiChatMessage;
    onReplay?: (toolCallId: string) => void;
}) => (
    <Show when={props.message.replayToolCallId}>
        {(id) => (
            <button
                type="button"
                onClick={(event) => {
                    event.stopPropagation();
                    props.onReplay?.(id());
                }}
            >
                {props.message.replayLabel}
            </button>
        )}
    </Show>
);

export const ChatMessageView = (props: {
    message: GuiChatMessage;
    onSelect?: (index: number) => void;
    onReplay?: (toolCallId: string) => void;
}) => {
    const [expanded, setExpanded] = createSignal(false);
    let disclosure: HTMLDetailsElement | undefined;
    let identity = "";
    createEffect(() => {
        const next = `${props.message.role}:${props.message.toolName ?? ""}:${props.message.content}`;
        if (identity && identity !== next) {
            setExpanded(false);
            if (disclosure) disclosure.open = false;
        }
        identity = next;
    });
    return (
        <article
            class={`chat-message ${props.message.role}`}
            classList={{ selected: props.message.selected }}
            data-selected={props.message.selected || undefined}
            aria-current={props.message.selected ? "true" : undefined}
            onClick={(event) => {
                if ((event.target as Element).closest("a, button, summary"))
                    return;
                props.onSelect?.(props.message.index);
            }}
        >
            <Show
                when={props.message.role === "tool"}
                fallback={
                    <>
                        <header>
                            <b>{props.message.role}</b>
                            <small>{props.message.model}</small>
                        </header>
                        <Show when={props.message.attachment}>
                            {(attachment) => (
                                <span class="chat-code-attachment">
                                    <Icon name="attach" size={16} />
                                    {attachment()}
                                </span>
                            )}
                        </Show>
                        <Markdown text={props.message.content} />
                        <ToolCallList tools={props.message.tools} />
                    </>
                }
            >
                <details
                    ref={disclosure}
                    class="tool-result"
                    onToggle={(event) => setExpanded(event.currentTarget.open)}
                >
                    <summary>
                        <Icon name="chevron-right" size={16} />
                        <span>
                            <b>
                                {props.message.toolSummary ||
                                    props.message.toolName ||
                                    "Tool result"}
                            </b>
                            <small>
                                {toolResultSummary(props.message.content)}
                            </small>
                        </span>
                        <em>Details</em>
                    </summary>
                    <Show when={expanded()}>
                        <pre class="tool-result-output">
                            {props.message.content}
                        </pre>
                    </Show>
                </details>
            </Show>
            <ToolReplayButton
                message={props.message}
                onReplay={props.onReplay}
            />
            <Show when={props.message.images?.length}>
                <footer
                    class="chat-message-attachments"
                    aria-label="Attached images"
                >
                    <For each={props.message.images}>
                        {(name) => (
                            <span title={name}>
                                <Icon name="attach" size={16} />
                                <span>{name}</span>
                            </span>
                        )}
                    </For>
                </footer>
            </Show>
        </article>
    );
};

export const ChatPanel = (props: {
    chat: GuiAiChat;
    revision?: number;
    focusInput: () => void;
    bindInput?: (input: HTMLTextAreaElement | undefined) => void;
    onInputUpdate?: (update: ChatInputUpdate) => Promise<GuiChatInputState>;
    onSetupKey?: (key: string) => void;
    onInputWidth?: (columns: number) => void;
    onRemoveDiffComments?: () => void;
    onRemoveImage?: (index: number) => void;
    onProfile?: (profile: string, model?: string) => unknown;
    onReasoningEffort?: (effort: string) => unknown;
    onPermissionMode?: (mode: string) => unknown;
    onApproval?: (decision: "allow" | "remember" | "deny") => void;
    onAgentApproval?: (requestId: string, allow: boolean) => void;
    onYolo?: () => void;
    onComprehension?: () => void;
    onMessage?: (index: number) => void;
    onReplay?: (toolCallId: string) => void;
    onAgent?: (agentId?: string) => void;
    hideComposer?: boolean;
    onQueuedAction?: (
        id: number,
        action: "select" | "recall" | "remove",
    ) => void;
}) => {
    const [following, setFollowing] = createSignal(true);
    let transcript!: HTMLDivElement;
    let messageCount = props.chat.messages.length;
    let selectedMessageId: string | undefined;
    const transcriptItems = createMemo<ChatTranscriptItem[]>(
        (previous = []) =>
            retainTranscriptItems(
                previous,
                chatTranscriptItems(
                    props.chat.messages,
                    props.chat.streamingThinking,
                    props.chat.thinkingLive,
                    props.chat.activity !== "idle",
                    props.chat.liveStatus,
                    Boolean(props.chat.streaming),
                ),
            ),
        [],
    );
    const transcriptEmpty = () =>
        transcriptItems().length === 0 &&
        !props.chat.streaming &&
        props.chat.queuedInputs.length === 0;

    createEffect(() => {
        const selected = props.chat.messages.find(
            (message) => message.selected,
        )?.id;
        if (selected === selectedMessageId) return;
        selectedMessageId = selected;
        if (!selected) return;
        setFollowing(false);
        queueMicrotask(() =>
            transcript
                .querySelector<HTMLElement>("[data-selected='true']")
                ?.scrollIntoView?.({ block: "nearest" }),
        );
    });

    const jumpToLatest = () => {
        transcript.scrollTop = transcript.scrollHeight;
        setFollowing(true);
    };

    createEffect(() => {
        const messages = props.chat.messages;
        const latest = messages.at(-1);
        const queued = props.chat.queuedInputs;
        const revision = [
            messages.length,
            latest?.content.length ?? 0,
            props.chat.streaming?.length ?? 0,
            props.chat.streamingThinking?.length ?? 0,
            props.chat.liveStatus ?? "",
            queued.length,
            queued.at(-1)?.content.length ?? 0,
            props.chat.approval?.length ?? 0,
            props.chat.agentApproval?.requestId ?? "",
        ];
        if (messages.length > messageCount && latest?.role === "user")
            setFollowing(true);
        messageCount = messages.length;
        void revision;
        queueMicrotask(() => {
            if (following()) jumpToLatest();
        });
    });

    return (
        <section
            class="side-panel ai-panel"
            aria-label="AI chat"
            aria-busy={props.chat.activity !== "idle"}
        >
            <header class="side-panel-header">
                <div>
                    <b>AI chat</b>
                    <ChatModelPicker
                        profile={props.chat.profile}
                        model={props.chat.model}
                        profiles={props.chat.profiles}
                        reasoningEffort={props.chat.reasoningEffort}
                        reasoningEffortSelection={
                            props.chat.reasoningEffortSelection
                        }
                        reasoningEfforts={props.chat.reasoningEfforts}
                        reasoningEffortDefault={
                            props.chat.reasoningEffortDefault
                        }
                        onProfile={props.onProfile}
                        onReasoningEffort={props.onReasoningEffort}
                        permissionMode={props.chat.permissionMode}
                        permissionModes={props.chat.permissionModes ?? []}
                        onPermissionMode={props.onPermissionMode}
                        turnActive={props.chat.activity !== "idle"}
                        focusInput={props.focusInput}
                    />
                </div>
                <Show when={!props.chat.externalAgent}>
                    <div class="chat-policy-controls">
                        <button
                            type="button"
                            classList={{ enabled: props.chat.yoloMode }}
                            aria-pressed={props.chat.yoloMode}
                            title={
                                props.chat.yoloMode
                                    ? "Disable approval bypass for this chat"
                                    : "Bypass Terra and interactive approvals for this chat"
                            }
                            onClick={() => {
                                props.onYolo?.();
                                queueMicrotask(props.focusInput);
                            }}
                        >
                            YOLO {props.chat.yoloMode ? "ON" : "OFF"}
                        </button>
                        <button
                            type="button"
                            classList={{
                                enabled:
                                    props.chat.comprehensionPolicy !== "off",
                            }}
                            aria-pressed={
                                props.chat.comprehensionPolicy !== "off"
                            }
                            title={
                                props.chat.comprehensionCheckpoint
                                    ? `Checkpoint: ${props.chat.comprehensionCheckpoint}`
                                    : "Require demonstrated comprehension at the configured boundary"
                            }
                            onClick={() => {
                                props.onComprehension?.();
                                queueMicrotask(props.focusInput);
                            }}
                        >
                            COMPREHENSION
                            {props.chat.comprehensionPolicy === "off"
                                ? " OFF"
                                : `: ${props.chat.comprehensionPolicy.toUpperCase()}`}
                        </button>
                    </div>
                </Show>
                <Show when={props.chat.shellAllowed}>
                    <span
                        class="chat-policy-warning"
                        role="status"
                        title="You allowed every shell command for this chat session. Run /clear to revoke it."
                    >
                        SHELL ALLOWED
                    </span>
                </Show>
                <Show when={props.chat.permissionMode === "bypassPermissions"}>
                    <span
                        class="chat-policy-warning"
                        role="status"
                        title="Claude is not asking for permission in this chat. Run /permissions auto to restore prompts."
                    >
                        BYPASS PERMISSIONS
                    </span>
                </Show>
            </header>
            <div class="chat-body">
                <Show when={props.chat.agents.length}>
                    <section class="chat-agents" aria-label="Agent navigation">
                        <button
                            type="button"
                            aria-current={
                                !props.chat.selectedAgentId ? "true" : undefined
                            }
                            classList={{
                                selected: !props.chat.selectedAgentId,
                                cursor:
                                    props.chat.focus === "treePanel" &&
                                    props.chat.agentCursor === 0,
                            }}
                            onClick={() => {
                                props.onAgent?.();
                                queueMicrotask(props.focusInput);
                            }}
                        >
                            <span>
                                <b>Primary conversation</b>
                                <small>{props.chat.profile}</small>
                            </span>
                            <em>root</em>
                        </button>
                        <For each={props.chat.agents}>
                            {(agent, index) => (
                                <button
                                    type="button"
                                    aria-current={
                                        props.chat.selectedAgentId === agent.id
                                            ? "true"
                                            : undefined
                                    }
                                    classList={{
                                        selected:
                                            props.chat.selectedAgentId ===
                                            agent.id,
                                        followed:
                                            props.chat.followedAgentId ===
                                            agent.id,
                                        cursor:
                                            props.chat.focus === "treePanel" &&
                                            props.chat.agentCursor ===
                                                index() + 1,
                                    }}
                                    style={{
                                        "padding-left": `${9 + agent.depth * 12}px`,
                                    }}
                                    onClick={() => {
                                        props.onAgent?.(agent.id);
                                        queueMicrotask(props.focusInput);
                                    }}
                                >
                                    <Show
                                        when={
                                            props.chat.followedAgentId ===
                                            agent.id
                                        }
                                    >
                                        <Icon name="status-success" size={16} />
                                    </Show>
                                    <span>
                                        <b>{agent.taskName}</b>
                                        <small>{agent.model}</small>
                                    </span>
                                    <em>
                                        {props.chat.followedAgentId === agent.id
                                            ? "following · "
                                            : ""}
                                        {agent.lifecycle.replaceAll("_", " ")}
                                    </em>
                                </button>
                            )}
                        </For>
                    </section>
                </Show>
                <div class="chat-transcript">
                    <div
                        class="chat-messages"
                        ref={transcript}
                        onScroll={() =>
                            setFollowing(isNearChatBottom(transcript))
                        }
                    >
                        <Show when={transcriptEmpty()}>
                            <div class="panel-empty chat-empty">
                                <Icon name="ai-spark" size={20} tone="accent" />
                                <b>Start a conversation</b>
                                <span>
                                    Ask about the current file, selection, or
                                    workspace.
                                </span>
                            </div>
                        </Show>
                        <Index each={transcriptItems()}>
                            {(item) => (
                                <Show
                                    when={
                                        item().kind === "activity"
                                            ? (item() as Extract<
                                                  ChatTranscriptItem,
                                                  { kind: "activity" }
                                              >)
                                            : undefined
                                    }
                                    fallback={
                                        <ChatMessageView
                                            message={
                                                (
                                                    item() as Extract<
                                                        ChatTranscriptItem,
                                                        { kind: "message" }
                                                    >
                                                ).message
                                            }
                                            onSelect={props.onMessage}
                                            onReplay={props.onReplay}
                                        />
                                    }
                                >
                                    {(activity) => (
                                        <ChatActivityGroup
                                            item={activity()}
                                            onSelect={props.onMessage}
                                            onReplay={props.onReplay}
                                        />
                                    )}
                                </Show>
                            )}
                        </Index>
                        <Show when={props.chat.streaming}>
                            {(content) => (
                                <article class="chat-message assistant streaming">
                                    <header>
                                        <b>assistant</b>
                                        <small>streaming</small>
                                    </header>
                                    <Markdown text={content()} />
                                </article>
                            )}
                        </Show>
                        <For each={props.chat.queuedInputs}>
                            {(item) => (
                                <QueuedChatMessage
                                    item={item}
                                    onAction={(id, action) => {
                                        props.onQueuedAction?.(id, action);
                                        queueMicrotask(props.focusInput);
                                    }}
                                />
                            )}
                        </For>
                    </div>
                    <Show when={!following()}>
                        <button
                            type="button"
                            class="chat-jump"
                            onClick={() => {
                                jumpToLatest();
                                props.focusInput();
                            }}
                        >
                            {props.chat.activity !== "idle"
                                ? "New activity"
                                : "New messages"}
                            <Icon name="chevron-down" size={16} />
                        </button>
                    </Show>
                </div>
                <Show when={props.chat.approval}>
                    {(approval) => (
                        <div
                            class="approval-card"
                            role="status"
                            aria-live="polite"
                        >
                            <b>Approval required</b>
                            <span>{approval()}</span>
                            <div class="approval-actions">
                                <button
                                    type="button"
                                    onClick={() => {
                                        props.onApproval?.("allow");
                                        queueMicrotask(props.focusInput);
                                    }}
                                >
                                    Allow once
                                </button>
                                <Show when={props.chat.approvalCanRemember}>
                                    <button
                                        type="button"
                                        title="Allow this and similar calls without asking again"
                                        onClick={() => {
                                            props.onApproval?.("remember");
                                            queueMicrotask(props.focusInput);
                                        }}
                                    >
                                        Allow and remember
                                    </button>
                                </Show>
                                <button
                                    type="button"
                                    onClick={() => {
                                        props.onApproval?.("deny");
                                        queueMicrotask(props.focusInput);
                                    }}
                                >
                                    Deny
                                </button>
                            </div>
                        </div>
                    )}
                </Show>
                <Show when={props.chat.agentApproval}>
                    {(approval) => (
                        <div
                            class="approval-card agent-approval-card"
                            role="status"
                            aria-live="polite"
                        >
                            <b>Agent approval · {approval().agentName}</b>
                            <span>{approval().summary}</span>
                            <div class="approval-actions">
                                <button
                                    type="button"
                                    onClick={() => {
                                        props.onAgentApproval?.(
                                            approval().requestId,
                                            true,
                                        );
                                        queueMicrotask(props.focusInput);
                                    }}
                                >
                                    Allow once
                                </button>
                                <button
                                    type="button"
                                    onClick={() => {
                                        props.onAgentApproval?.(
                                            approval().requestId,
                                            false,
                                        );
                                        queueMicrotask(props.focusInput);
                                    }}
                                >
                                    Deny
                                </button>
                            </div>
                        </div>
                    )}
                </Show>
                <Show when={props.chat.setup}>
                    {(setup) => (
                        <ChatSetupCard
                            setup={setup()}
                            onKey={props.onSetupKey}
                        />
                    )}
                </Show>
            </div>
            <Show when={!props.hideComposer}>
                <ChatComposer
                    chat={props.chat}
                    revision={props.revision}
                    bindInput={props.bindInput}
                    onUpdate={props.onInputUpdate}
                    onWidth={props.onInputWidth}
                    onRemoveDiffComments={props.onRemoveDiffComments}
                    onRemoveImage={props.onRemoveImage}
                />
            </Show>
        </section>
    );
};

function App() {
    const native = isTauri();
    const macos = /Mac|iPhone|iPad/.test(navigator.platform);
    const compactDockQuery = window.matchMedia?.("(max-width: 1439px)");
    const [view, setView] = createSignal<GuiSnapshot>(mockSnapshot);
    const [error, setError] = createSignal("");
    const [connected, setConnected] = createSignal(!native);
    const [composition, setComposition] = createSignal("");
    const [pendingExit, setPendingExit] = createSignal<
        "close" | "quit" | undefined
    >();
    const [workbenchSelection, setWorkbenchSelection] =
        createSignal<WorkbenchSelection>(
            activeSourceSelection(mockSnapshot.tabs),
        );
    const workbenchView = () => workbenchSelection().kind;
    const [vectorPreview, setVectorPreview] = createSignal<VectorPreview>();
    const [vectorPreviewError, setVectorPreviewError] = createSignal("");
    const [vectorPreviewLoading, setVectorPreviewLoading] = createSignal(false);
    const [vectorRefresh, setVectorRefresh] = createSignal(0);
    const [vectorFeedback, setVectorFeedback] = createSignal("");
    const [vectorFeedbackStatus, setVectorFeedbackStatus] = createSignal("");
    const [compactDocks, setCompactDocks] = createSignal(
        compactDockQuery?.matches ?? false,
    );
    const [activeDock, setActiveDock] = createSignal<"explorer" | "context">(
        mockSnapshot.aiChat ||
            mockSnapshot.testPanel ||
            mockSnapshot.debug ||
            mockSnapshot.runConsole
            ? "context"
            : "explorer",
    );
    const [activeContextPanel, setActiveContextPanel] = createSignal<
        "ai" | "tests" | "debug" | "run" | "terminal"
    >("ai");
    const [terminalLaunch, setTerminalLaunch] = createSignal<{
        command?: string;
    }>();
    const terminalDockOpen = () => Boolean(terminalLaunch());
    const [contextDockHidden, setContextDockHidden] = createSignal(false);
    const [showFrameworkFrames, setShowFrameworkFrames] = createSignal(false);
    // Native menu accelerators fire before the webview sees a key, so the
    // menu must know when the shell owns Ctrl chords (see gui/menu.rs).
    const [terminalFocused, setTerminalFocused] = createSignal(false);
    {
        const track = () =>
            setTerminalFocused(
                Boolean(document.activeElement?.closest(".terminal-panel")),
            );
        const settle = () => queueMicrotask(track);
        document.addEventListener("focusin", track);
        document.addEventListener("focusout", settle);
        onCleanup(() => {
            document.removeEventListener("focusin", track);
            document.removeEventListener("focusout", settle);
        });
    }
    let editorBody!: HTMLDivElement;
    let inputSink!: HTMLTextAreaElement;
    let chatInput: HTMLTextAreaElement | undefined;
    let lspDialog: HTMLElement | undefined;
    const [cellWidth, setCellWidth] = createSignal(FALLBACK_CELL_WIDTH);
    let composing = false;
    let ignoreNextInput = false;
    let wheelRemainder = 0;
    let lastDimensions = { columns: 0, rows: 0 };
    let latestSnapshotRevision: number | undefined;
    const walkthrough = createMemo(() => view().aiChat?.codeExplanation);
    const hasContextDock = createMemo(() =>
        Boolean(
            (!walkthrough() &&
                (view().aiChat ||
                    view().testPanel ||
                    view().debug ||
                    view().runConsole)) ||
            terminalDockOpen(),
        ),
    );
    let hadContextDock = hasContextDock();
    const contextAvailability = (snapshot: GuiSnapshot) => ({
        ai: !snapshot.aiChat?.codeExplanation && Boolean(snapshot.aiChat),
        tests: !snapshot.aiChat?.codeExplanation && Boolean(snapshot.testPanel),
        debug: !snapshot.aiChat?.codeExplanation && Boolean(snapshot.debug),
        run: !snapshot.aiChat?.codeExplanation && Boolean(snapshot.runConsole),
        terminal: terminalDockOpen(),
    });
    let previousContextAvailability = contextAvailability(view());
    let layoutWorkspace = "";
    let vectorFilePath: string | undefined;
    const activeStrokPath = createMemo(() => {
        const filePath = view().filePath;
        return filePath?.toLowerCase().endsWith(".strok")
            ? filePath
            : undefined;
    });
    const activeStrok = createMemo(() => Boolean(activeStrokPath()));
    const workbenchTabOrder = createWorkbenchTabOrder();
    const browserWorkbench = createBrowserWorkbench({
        native,
        sourceTabs: () => view().tabs,
        includeVector: activeStrok,
        selection: workbenchSelection,
        setSelection: setWorkbenchSelection,
        setError,
        onSessionCreated: (sessionId, placement) =>
            workbenchTabOrder.placeBrowser(sessionId, placement),
    });
    const browserState = browserWorkbench.state;
    const browserOpening = browserWorkbench.opening;
    const activeBrowserId = browserWorkbench.activeSessionId;
    const activeBrowser = browserWorkbench.activeSession;
    const workbenchTabs = createMemo<WorkbenchTabReference[]>(
        (previous = []) =>
            workbenchTabOrder.reconcile(
                previous,
                view().tabs,
                activeStrok(),
                browserState().sessions,
                workbenchSelection(),
            ),
        [],
    );
    const activeBufferRevision = createMemo(() => view().bufferRevision);

    createEffect(() => {
        if (!native) return;
        const surface =
            workbenchView() === "browser"
                ? "browser"
                : terminalFocused()
                  ? "terminal"
                  : "source";
        void invoke("gui_set_menu_surface", {
            surface,
            canRestoreBrowser: browserWorkbench.canRestore(),
        }).catch((reason) => setError(String(reason)));
    });

    createEffect(
        on(
            () => view().tabs,
            (tabs) => {
                const activeSource = activeSourceSelection(tabs);
                const selection = workbenchSelection();
                if (
                    selection.kind === "source" &&
                    selection.tabId !== activeSource.tabId
                ) {
                    setWorkbenchSelection(activeSource);
                } else if (
                    selection.kind === "vector" &&
                    selection.sourceTabId !== activeSource.tabId
                ) {
                    setWorkbenchSelection(activeSource);
                }
            },
        ),
    );

    createEffect(() => {
        const filePath = view().filePath;
        if (filePath !== vectorFilePath) {
            vectorFilePath = filePath;
            setVectorPreview(undefined);
            setVectorPreviewError("");
            setVectorPreviewLoading(false);
            setVectorFeedback("");
            setVectorFeedbackStatus("");
        }
        if (!filePath?.toLowerCase().endsWith(".strok")) {
            if (workbenchView() === "vector")
                setWorkbenchSelection(activeSourceSelection(view().tabs));
        }
    });

    createEffect(() => {
        if (!native || !activeStrok() || workbenchView() !== "vector") return;
        void activeStrokPath();
        void activeBufferRevision();
        void vectorRefresh();
        let cancelled = false;
        const timer = window.setTimeout(() => {
            setVectorPreviewLoading(true);
            setVectorPreviewError("");
            void invoke<VectorPreview>("gui_vector_preview")
                .then((preview) => {
                    if (!cancelled) setVectorPreview(preview);
                })
                .catch((reason) => {
                    if (!cancelled) setVectorPreviewError(String(reason));
                })
                .finally(() => {
                    if (!cancelled) setVectorPreviewLoading(false);
                });
        }, 180);
        onCleanup(() => {
            cancelled = true;
            window.clearTimeout(timer);
            setVectorPreviewLoading(false);
        });
    });

    const [explorerWidth, setExplorerWidth] = createSignal(
        EXPLORER_DEFAULT_WIDTH,
    );

    const [contextWidth, setContextWidth] = createSignal(CONTEXT_DEFAULT_WIDTH);
    const [contextDockWidth, setContextDockWidth] = createSignal(0);

    const layoutStorage = () => {
        try {
            return window.localStorage;
        } catch {
            return undefined;
        }
    };

    createEffect(() => {
        const workspace = workspaceLayoutIdentity(view());
        if (workspace === layoutWorkspace) return;
        layoutWorkspace = workspace;
        const preference = readWorkbenchLayout(layoutStorage(), workspace);
        setExplorerWidth(preference?.explorerWidth ?? EXPLORER_DEFAULT_WIDTH);
        setContextWidth(preference?.contextWidth ?? CONTEXT_DEFAULT_WIDTH);
        if (!preference) return;
        setActiveDock(preference.activeDock);
        setActiveContextPanel(preference.activeContextPanel);
        // Reopening the terminal makes the context dock appear, which would
        // override a saved Explorer focus and spawn a shell nobody asked for.
        if (
            preference.activeContextPanel === "terminal" &&
            preference.activeDock === "context"
        )
            setTerminalLaunch({});
    });

    createEffect(() => {
        const preference = {
            explorerWidth: explorerWidth(),
            contextWidth: contextWidth(),
            activeDock: activeDock(),
            activeContextPanel: activeContextPanel(),
        };
        if (!layoutWorkspace) return;
        writeWorkbenchLayout(layoutStorage(), layoutWorkspace, preference);
    });

    createEffect(() => {
        const hasContext = hasContextDock();
        const hasExplorer = Boolean(view().fileTree);
        if (hasContext && !hadContextDock) setActiveDock("context");
        else if (!hasContext && activeDock() === "context")
            setActiveDock("explorer");
        else if (
            hasContext &&
            !hasExplorer &&
            activeDock() === "explorer" &&
            !contextDockHidden()
        )
            setActiveDock("context");
        hadContextDock = hasContext;
    });

    createEffect(() => {
        // A walkthrough hides every panel but the terminal; each one becomes
        // available again, and so selectable, when the walkthrough ends.
        const next = contextAvailability(view());
        if (
            Object.keys(next).some((id) => {
                const panel = id as keyof typeof next;
                return next[panel] && !previousContextAvailability[panel];
            })
        ) {
            setContextDockHidden(false);
            setActiveDock("context");
        }
        if (next.ai && !previousContextAvailability.ai)
            setActiveContextPanel("ai");
        if (next.tests && !previousContextAvailability.tests)
            setActiveContextPanel("tests");
        if (next.debug && !previousContextAvailability.debug)
            setActiveContextPanel("debug");
        if (next.run && !previousContextAvailability.run)
            setActiveContextPanel("run");
        if (next.terminal && !previousContextAvailability.terminal)
            setActiveContextPanel("terminal");
        previousContextAvailability = next;
    });

    const dimensions = () => {
        const paneTree = editorBody?.querySelector<HTMLElement>(".pane-tree");
        const paneColumns = Math.floor(
            (paneTree?.clientWidth || editorBody?.clientWidth || 960) /
                cellWidth(),
        );
        // The shared core viewport contract consumes full terminal dimensions and
        // subtracts its own tree/status/tab chrome. Add those cells back after
        // measuring the DOM's already-narrowed editor surface.
        const coreChrome = view().fileTree ? 50 : 0;
        return {
            columns: Math.max(20, paneColumns + coreChrome),
            rows: Math.max(
                5,
                Math.floor((editorBody?.clientHeight || 600) / LINE_HEIGHT) +
                    2 +
                    (view().tabs.length > 1 ? 1 : 0),
            ),
        };
    };

    const syncDimensions = () => {
        const dock = editorBody?.querySelector<HTMLElement>(".side-dock");
        setContextDockWidth(
            dock && getComputedStyle(dock).position !== "absolute"
                ? dock.getBoundingClientRect().width
                : 0,
        );
        if (!native) return;
        const next = dimensions();
        if (
            next.columns === lastDimensions.columns &&
            next.rows === lastDimensions.rows
        )
            return;
        lastDimensions = next;
        void invoke("gui_snapshot", next).catch((reason) =>
            setError(String(reason)),
        );
    };

    createEffect(() => {
        void hasContextDock();
        queueMicrotask(syncDimensions);
    });

    const accept = (snapshot: GuiSnapshot) => {
        if (!shouldAcceptRevision(latestSnapshotRevision, snapshot.revision))
            return;
        latestSnapshotRevision = snapshot.revision;
        const treeRevealed =
            snapshot.fileTree &&
            snapshot.fileTree.revealGeneration !==
                view().fileTree?.revealGeneration &&
            snapshot.fileTree.revealGeneration > 0;
        const chatOpened = !view().aiChat && Boolean(snapshot.aiChat);
        const chatClosed = Boolean(view().aiChat) && !snapshot.aiChat;
        const coreDialogClosed =
            Boolean(
                view().picker || view().lspManager || view().searchReplace,
            ) &&
            !snapshot.picker &&
            !snapshot.lspManager &&
            !snapshot.searchReplace;
        // Decide dismissal before publishing the snapshot: ContextDock selects
        // a fallback as soon as its active tab disappears.
        const selected = activeContextPanel();
        if (
            contextAvailability(view())[selected] &&
            !contextAvailability(snapshot)[selected]
        ) {
            setContextDockHidden(true);
            setActiveDock("explorer");
        }
        setView((previous) => retainProjection(previous, snapshot));
        if (treeRevealed) setActiveDock("explorer");
        setConnected(true);
        setError("");
        requestAnimationFrame(syncDimensions);
        if (chatOpened) queueMicrotask(focusChatInput);
        if (chatClosed) queueMicrotask(focusEditorInput);
        if (coreDialogClosed) queueMicrotask(focusEditorInput);
        if (snapshot.shouldQuit && native) void windowAction("close-approved");
    };

    // Tauri runs each async command as its own task on a multi-threaded
    // runtime, so two calls in flight can reach the editor in either order.
    // One call at a time keeps keys, clicks and pastes in the order typed.
    const inOrder = createSerialQueue();

    const mutateStrict = async (
        command: string,
        args: Record<string, unknown>,
    ) => {
        if (!native) return;
        try {
            await inOrder(() => invoke(command, args));
        } catch (reason) {
            setError(String(reason));
            throw reason;
        }
    };

    const updateChatInput = async (
        update: ChatInputUpdate,
    ): Promise<GuiChatInputState> => {
        if (!native)
            return {
                input: update.input,
                cursor: update.cursor,
                revision: view().revision,
            };
        try {
            return await inOrder(() =>
                invoke<GuiChatInputState>("gui_update_chat_input", {
                    ...update,
                }),
            );
        } catch (reason) {
            setError(String(reason));
            throw reason;
        }
    };

    /** Resolves to whether core accepted the mutation. */
    const mutate = async (
        command: string,
        args: Record<string, unknown>,
    ): Promise<boolean> => {
        try {
            await mutateStrict(command, args);
            return true;
        } catch {
            // `mutateStrict` has already projected the failure into the GUI status.
            return false;
        }
    };

    const focusEditorInput = () => {
        const diff =
            view().mode === "NORMAL"
                ? editorBody?.querySelector<HTMLElement>(
                      ".editor-pane.focused .flow-diff",
                  )
                : undefined;
        (diff || inputSink)?.focus({ preventScroll: true });
    };
    createEffect(() => {
        const mode = view().mode;
        const pane = view().panes.find((item) => item.focused);
        if (mode !== "NORMAL" || !pane) return;
        queueMicrotask(() => {
            if (
                document.activeElement === inputSink ||
                document.activeElement === document.body
            )
                focusEditorInput();
        });
    });
    const focusChatInput = () => {
        if (chatInput?.isConnected) chatInput.focus({ preventScroll: true });
        else focusEditorInput();
    };
    const browserNavigation = createBrowserNavigation({
        workbench: browserWorkbench,
        tabs: workbenchTabs,
        selection: workbenchSelection,
        selectTab: selectWorkbenchTab,
        selectReference: selectWorkbenchReference,
        focusSource: focusEditorInput,
        setError,
    });
    const focusBrowser = browserWorkbench.focus;
    const openBrowserSession = browserWorkbench.open;
    const closeBrowserSession = browserNavigation.closeTab;
    const navigateBrowserSession = browserWorkbench.navigate;
    const runBrowserToolbar = browserWorkbench.toolbar;
    const setBrowserVimKeys = browserWorkbench.setVimKeys;
    const activateBrowserSession = browserWorkbench.activate;
    const browserCommandRequest = browserNavigation.commandRequest;
    const browserAddressFocusRequest = browserNavigation.addressFocusRequest;
    const openBrowserCommand = browserNavigation.openCommand;
    const dismissBrowserCommand = browserNavigation.dismissCommand;
    const executeBrowserCommand = browserNavigation.executeCommand;
    const performBrowserKey = browserNavigation.performKey;
    const focusPrimaryInput = () => {
        if (browserCommandRequest()) return;
        if (workbenchView() === "browser") {
            void focusBrowser().catch(() => {});
            return;
        }
        if (
            activeDock() === "context" &&
            activeContextPanel() === "ai" &&
            view().aiChat
        )
            focusChatInput();
        else focusEditorInput();
    };

    const sendKey = (input: GuiKeyInput) => mutate("gui_key", { input });
    const sendLiteral = async (keys: string) => {
        for (const key of keys) {
            await sendKey({
                key,
                shift: key.toUpperCase() === key && key.toLowerCase() !== key,
                control: false,
                alt: false,
                meta: false,
            });
        }
    };
    const windowAction = async (action: string) => {
        if (!native) return;
        try {
            await invoke<void>("gui_window_action", { action });
        } catch (reason) {
            setError(String(reason));
        }
    };

    const editorCommand = (command: string) =>
        mutateStrict("gui_editor_command", { command });

    const requestExit = (kind: "close" | "quit") => {
        if (kind === "quit" || view().hasUnsavedChanges) {
            setPendingExit(kind);
            return;
        }
        void editorCommand("qa");
    };

    const saveAndExit = async () => {
        try {
            await editorCommand("wa");
            setPendingExit();
            await editorCommand("qa");
        } catch {
            // Keep the confirmation open; the status line explains the save failure.
        }
    };

    const discardAndExit = () => {
        setPendingExit();
        void editorCommand("qa!");
    };

    /** Send Normal-mode keys from a GUI control. Leave Insert/Visual/pending
     *  states first so a button never types its shortcut into the buffer. */
    const sendNormalKeys = async (keys: string) => {
        focusEditorInput();
        await sendKey({
            key: "Escape",
            shift: false,
            control: false,
            alt: false,
            meta: false,
        });
        await sendLiteral(keys);
    };

    const selectAllEditorText = () => sendNormalKeys("ggVG");

    const performMenuAction = (action: string) => {
        const active = document.activeElement;
        if (action === "terminal.toggle") {
            toggleTerminal();
            return;
        }
        if (active?.closest(".terminal-panel") && action.startsWith("edit."))
            return;
        // A browser tab hides the source buffer: never undo or select there.
        if (
            workbenchView() === "browser" &&
            (action === "edit.undo" ||
                action === "edit.redo" ||
                action === "edit.select-all")
        )
            return;
        const nativeEditor =
            active instanceof HTMLTextAreaElement && active !== inputSink;
        switch (action) {
            case "file.save":
                void editorCommand("w");
                break;
            case "file.save-all":
                void editorCommand("wa");
                break;
            case "file.close":
                if (activeBrowserId())
                    performBrowserKey({
                        sessionId: activeBrowserId(),
                        intent: "close_tab",
                    });
                else requestExit("close");
                break;
            case "browser.new-tab":
                performBrowserKey({ intent: "new_tab" });
                break;
            case "browser.restore-tab":
                performBrowserKey({ intent: "restore_tab" });
                break;
            case "browser.focus-address":
                performBrowserKey({
                    sessionId: activeBrowserId(),
                    intent: "focus_address",
                });
                break;
            case "browser.back":
            case "browser.forward":
            case "browser.reload":
                performBrowserKey({
                    sessionId: activeBrowserId(),
                    intent: action.slice("browser.".length) as
                        "back" | "forward" | "reload",
                });
                break;
            case "browser.previous-tab":
            case "browser.next-tab":
                performBrowserKey({
                    sessionId: activeBrowserId(),
                    intent:
                        action === "browser.previous-tab"
                            ? "previous_tab"
                            : "next_tab",
                });
                break;
            case "app.quit":
                requestExit("quit");
                break;
            case "edit.undo":
                if (nativeEditor) document.execCommand("undo");
                else void editorCommand("undo");
                break;
            case "edit.redo":
                if (nativeEditor) document.execCommand("redo");
                else void editorCommand("redo");
                break;
            case "edit.select-all":
                if (active instanceof HTMLInputElement || nativeEditor)
                    active.select();
                else void selectAllEditorText();
                break;
            case "edit.find": {
                const diff =
                    workbenchView() === "source"
                        ? document.querySelector<HTMLElement>(
                              ".editor-pane.focused .flow-diff",
                          )
                        : undefined;
                if (diff) {
                    diff.dispatchEvent(new Event("ovim-diff-find"));
                    break;
                }
                if (activeBrowserId())
                    performBrowserKey({
                        sessionId: activeBrowserId(),
                        intent: "find",
                    });
                else {
                    focusEditorInput();
                    void sendKey({
                        key: "/",
                        shift: false,
                        control: false,
                        alt: false,
                        meta: false,
                    });
                }
                break;
            }
        }
    };

    const toggleExplorer = () => {
        if (
            compactDocks() &&
            view().fileTree &&
            hasContextDock() &&
            activeDock() === "context"
        ) {
            setActiveDock("explorer");
            queueMicrotask(focusEditorInput);
            return;
        }
        setActiveDock("explorer");
        void sendNormalKeys("-");
    };

    const activateAiChat = () => {
        setContextDockHidden(false);
        setActiveContextPanel("ai");
        if (compactDocks() && view().aiChat && activeDock() === "explorer") {
            setActiveDock("context");
            queueMicrotask(focusChatInput);
            return;
        }
        setActiveDock("context");
        focusChatInput();
        void mutate("gui_open_ai_chat", {});
    };

    const closeTerminal = () => {
        if (activeContextPanel() === "terminal") {
            setContextDockHidden(true);
            setActiveDock("explorer");
            queueMicrotask(focusEditorInput);
        }
        setTerminalLaunch(undefined);
    };

    const openTerminal = (command?: string) => {
        // An explicit command starts a fresh session; bare :term reveals the
        // existing shell without interrupting its work.
        if (command !== undefined || !terminalDockOpen()) {
            setTerminalLaunch({ command });
        }
        setActiveContextPanel("terminal");
        setContextDockHidden(false);
        setActiveDock("context");
    };

    const toggleTerminal = () => {
        if (
            terminalDockOpen() &&
            !contextDockHidden() &&
            activeDock() === "context" &&
            activeContextPanel() === "terminal"
        )
            closeTerminal();
        else openTerminal();
    };

    const runEditorShortcut = (keys: string) => sendNormalKeys(keys);

    const addVectorFeedbackToChat = async () => {
        const feedback = vectorFeedback().trim();
        if (!feedback) return;
        try {
            await mutateStrict("gui_vector_feedback", { feedback });
            setVectorFeedback("");
            setVectorFeedbackStatus(
                "Added to the AI chat draft — review and send when ready.",
            );
            setActiveContextPanel("ai");
            setActiveDock("context");
            queueMicrotask(focusChatInput);
        } catch {
            setVectorFeedbackStatus("");
        }
    };

    function selectWorkbenchReference(tab: WorkbenchTabReference) {
        switch (tab.kind) {
            case "source":
                setWorkbenchSelection({ kind: "source", tabId: tab.tabId });
                void mutate("gui_select_tab", { index: tab.index });
                queueMicrotask(focusEditorInput);
                break;
            case "vector":
                setWorkbenchSelection({
                    kind: "vector",
                    sourceTabId: tab.sourceTabId,
                });
                break;
            case "browser":
                activateBrowserSession(tab.sessionId);
                break;
        }
    }

    function selectWorkbenchTab(position: number) {
        const tab = workbenchTabs()[position];
        if (!tab) return false;
        selectWorkbenchReference(tab);
        return true;
    }

    /** Close one source tab with the editor's own commands. A clean tab goes
     *  through `:tabclose`; a modified one through `:bd`, which refuses with
     *  E37 so unsaved work is never discarded by a stray click. */
    const closeSourceTab = async (tab: GuiSnapshot["tabs"][number]) => {
        const tabs = view().tabs;
        if (tabs.length < 2) return;
        const active = tabs.find((candidate) => candidate.active);
        const restore = async () => {
            if (!active || active.id === tab.id) return;
            // Tabs after the closed one shift down by one.
            await mutateStrict("gui_select_tab", {
                index:
                    active.index > tab.index ? active.index - 1 : active.index,
            });
        };
        try {
            await mutateStrict("gui_select_tab", { index: tab.index });
            await editorCommand(tab.modified ? "bd" : "tabclose");
            await restore();
        } catch {
            // The status line carries the editor's refusal; return to where
            // the reviewer was.
            if (active)
                await mutateStrict("gui_select_tab", {
                    index: active.index,
                }).catch(() => {});
        }
    };

    const handleTabNavigation = (event: KeyboardEvent, position: number) => {
        const tabCount = workbenchTabs().length;
        if (tabCount < 2) return;
        let next = position;
        if (event.key === "ArrowRight") next = (position + 1) % tabCount;
        else if (event.key === "ArrowLeft")
            next = (position - 1 + tabCount) % tabCount;
        else if (event.key === "Home") next = 0;
        else if (event.key === "End") next = tabCount - 1;
        else return;
        event.preventDefault();
        selectWorkbenchTab(next);
        queueMicrotask(() =>
            document
                .querySelector<HTMLElement>(
                    `[data-workbench-tab-index="${next}"]`,
                )
                ?.focus({ preventScroll: true }),
        );
    };

    const themeVars = createMemo(() => ({
        ...themeVariables(view().theme),
        "--cell-width": `${cellWidth()}px`,
    }));

    const breadcrumbs = createMemo(() => {
        const path = view().filePath;
        if (!path) return [view().fileName];
        return path.split(/[\\/]/).filter(Boolean).slice(-4);
    });

    const handleKeyDown = (event: KeyboardEvent) => {
        if (
            event.isComposing ||
            event.key === "Process" ||
            event.key === "Dead"
        )
            return;
        if (
            event.ctrlKey &&
            event.key === "Tab" &&
            !event.altKey &&
            !event.metaKey
        ) {
            event.preventDefault();
            event.stopImmediatePropagation();
            selectWorkbenchTab(
                adjacentWorkbenchTab(
                    workbenchTabs(),
                    workbenchSelection(),
                    event.shiftKey,
                ),
            );
            queueMicrotask(focusPrimaryInput);
            return;
        }
        const target = event.target as Element | null;
        const primaryModifier = macos ? event.metaKey : event.ctrlKey;
        // Layout-independent key for chords (Ctrl+W on a Russian layout).
        const chordLower = chordKey(event).toLowerCase();
        if (
            primaryModifier &&
            !event.altKey &&
            event.shiftKey &&
            chordLower === "t"
        ) {
            event.preventDefault();
            toggleTerminal();
            return;
        }
        if (target?.closest?.(".terminal-panel")) return;
        if (primaryModifier && chordLower === "s") {
            event.preventDefault();
            performMenuAction(event.altKey ? "file.save-all" : "file.save");
            return;
        }
        // Meta is the Command key even when the webview withholds or spoofs
        // navigator.platform. Keep Ctrl+Q platform-specific so macOS Vim input
        // is not stolen from the editor.
        const quitModifier = event.metaKey || primaryModifier;
        if (quitModifier && chordLower === "q") {
            event.preventDefault();
            requestExit("quit");
            return;
        }
        const browserShortcut = primaryModifier
            ? browserShortcutAction(event, workbenchView() === "browser", macos)
            : undefined;
        if (browserShortcut) {
            event.preventDefault();
            performMenuAction(browserShortcut);
            return;
        }
        const nativeControl = isGuiNativeControl(target, inputSink);
        if (
            workbenchView() === "browser" &&
            event.key === ":" &&
            !nativeControl &&
            !event.metaKey &&
            !event.ctrlKey &&
            !event.altKey
        ) {
            event.preventDefault();
            openBrowserCommand();
            return;
        }
        if (
            primaryModifier &&
            chordLower === "f" &&
            target?.closest?.(".flow-diff")
        ) {
            event.preventDefault();
            performMenuAction("edit.find");
            return;
        }
        if (primaryModifier && !nativeControl) {
            const key = chordLower;
            // Off macOS, Ctrl-A (increment) and Ctrl-F (page down) are Vim's.
            if (key === "z" || (macos && (key === "a" || key === "f"))) {
                event.preventDefault();
                performMenuAction(
                    key === "z"
                        ? event.shiftKey
                            ? "edit.redo"
                            : "edit.undo"
                        : key === "a"
                          ? "edit.select-all"
                          : "edit.find",
                );
                return;
            }
        }
        if (event.key === "Tab" && target?.closest?.("[data-gui-core-dialog]"))
            return;
        if (
            event.key === "Escape" &&
            target?.closest(".side-dock") &&
            (activeContextPanel() === "tests" || activeContextPanel() === "run")
        ) {
            event.preventDefault();
            focusEditorInput();
            const key = guiKeyInput(event);
            if (key) void sendKey(key);
            return;
        }
        const walkthroughCard = walkthrough()
            ? document.querySelector(".walkthrough-card")
            : null;
        if (
            walkthroughCard &&
            walkthrough()?.discussion.state !== "composing" &&
            !target?.closest?.("input, textarea, select, [contenteditable]") &&
            scrollWalkthroughWithKey(walkthroughCard, event)
        ) {
            event.preventDefault();
            return;
        }
        const walkthroughButton =
            walkthrough() && target?.closest?.(".walkthrough-card")
                ? target.closest("button")
                : null;
        // Tab can leave focus on a footer button. Only the button's own
        // activation keys stay native; Esc, arrows and typed text still
        // belong to the walkthrough.
        const forwardFromWalkthroughButton =
            Boolean(walkthroughButton) &&
            event.key !== "Enter" &&
            event.key !== " ";
        if (nativeControl && !forwardFromWalkthroughButton) return;
        const clipboardModifier = macos
            ? event.metaKey
            : event.ctrlKey && event.shiftKey;
        if (clipboardModifier && ["c", "v", "x"].includes(chordLower)) return;
        const input = guiKeyInput(event);
        if (!input) return;
        event.preventDefault();
        void sendKey(input);
    };

    const handlePaste = (event: ClipboardEvent) => {
        const target = event.target as Element | null;
        const nativeTextOwner =
            target !== inputSink &&
            Boolean(
                target?.closest?.(
                    "input, textarea, [contenteditable='true'], .flow-diff",
                ),
            );
        const image =
            Array.from(event.clipboardData?.items ?? [])
                .find((item) => imageExtension(item.type))
                ?.getAsFile() ??
            Array.from(event.clipboardData?.files ?? []).find((file) =>
                imageExtension(file.type),
            );
        if (image) {
            if (nativeTextOwner && target !== chatInput) return;
            event.preventDefault();
            if (image.size > MAX_IMAGE_BYTES) {
                setError("Clipboard image exceeds the 20 MiB limit");
                return;
            }
            void image
                .arrayBuffer()
                .then((data) =>
                    invoke("gui_attach_image", new Uint8Array(data), {
                        headers: {
                            "x-ovim-image-extension": imageExtension(
                                image.type,
                            ),
                        },
                    }),
                )
                .catch((reason) => setError(String(reason)));
            return;
        }
        if (nativeTextOwner) return;
        const text = event.clipboardData?.getData("text/plain");
        if (!text) return;
        event.preventDefault();
        void mutate("gui_paste", { text });
    };

    const handleCopy = (event: ClipboardEvent) => {
        const chatText = chatSelectionText();
        if (chatText) {
            event.clipboardData?.setData("text/plain", chatText);
            event.preventDefault();
            return;
        }
        const target = event.target as Element | null;
        if (
            target !== inputSink &&
            target?.closest?.(
                "input, textarea, [contenteditable='true'], .flow-diff",
            )
        )
            return;
        const text = view().selectionText;
        if (!text) return;
        event.clipboardData?.setData("text/plain", text);
        event.preventDefault();
    };

    const handleCut = (event: ClipboardEvent) => {
        const chatText = chatSelectionText();
        if (chatText) {
            event.clipboardData?.setData("text/plain", chatText);
            event.preventDefault();
            return;
        }
        const target = event.target as Element | null;
        if (
            target !== inputSink &&
            target?.closest?.(
                "input, textarea, [contenteditable='true'], .flow-diff",
            )
        )
            return;
        const text = view().selectionText;
        if (!text) return;
        event.clipboardData?.setData("text/plain", text);
        event.preventDefault();
        void sendKey({
            key: "d",
            shift: false,
            control: false,
            alt: false,
            meta: false,
        });
    };

    const handleCompositionStart = () => {
        composing = true;
        setComposition("");
    };

    const handleCompositionUpdate = (event: CompositionEvent) =>
        setComposition(event.data);

    const handleCompositionEnd = (event: CompositionEvent) => {
        composing = false;
        setComposition("");
        ignoreNextInput = true;
        if (event.data) void mutate("gui_paste", { text: event.data });
        queueMicrotask(() => {
            inputSink.value = "";
        });
    };

    const handleTextInput = (event: InputEvent) => {
        if (composing) return;
        if (ignoreNextInput) {
            ignoreNextInput = false;
            return;
        }
        if (event.inputType.startsWith("insert") && event.data) {
            void mutate("gui_paste", { text: event.data });
        }
        inputSink.value = "";
    };

    const handleWheel = async (event: WheelEvent) => {
        const target = event.target as Element | null;
        // The modal blocks source clicks, but its uncovered code surface still
        // scrolls the focused pane. Card content keeps native DOM scrolling.
        if (target?.closest(".walkthrough-card, .walkthrough-layer.concept"))
            return;
        const pane =
            target?.closest<HTMLElement>(".editor-pane") ??
            (target?.closest(".walkthrough-layer.code, .walkthrough-layer.diff")
                ? editorBody.querySelector<HTMLElement>(".editor-pane.focused")
                : null);
        if (
            !pane ||
            (event.target as Element | null)?.closest(
                ".markdown-document, .flow-diff",
            )
        )
            return;
        event.preventDefault();
        const scale =
            event.deltaMode === WheelEvent.DOM_DELTA_LINE
                ? LINE_HEIGHT
                : event.deltaMode === WheelEvent.DOM_DELTA_PAGE
                  ? editorBody.clientHeight
                  : 1;
        const delta = event.deltaY * scale;
        // A reversal starts fresh instead of first paying off old travel.
        if (Math.sign(delta) !== Math.sign(wheelRemainder)) wheelRemainder = 0;
        wheelRemainder += delta;
        const count = Math.floor(Math.abs(wheelRemainder) / LINE_HEIGHT);
        if (count === 0) return;
        const direction = Math.sign(wheelRemainder);
        // Keep sub-line travel for smooth trackpads, but drop the excess of a
        // capped flick rather than carrying a backlog into later events.
        wheelRemainder =
            count > 8 ? 0 : wheelRemainder - direction * count * LINE_HEIGHT;
        const paneIndex = Number(pane.dataset.pane);
        if (!Number.isFinite(paneIndex)) return;
        // Scroll the viewport directly: sending ^E/^Y as keys would accept a
        // completion in Insert mode, edit prompts and land in macros.
        await mutate("gui_scroll", {
            pane: paneIndex,
            lines: direction * Math.min(8, count),
        });
    };

    const mouseChannel = createMouseChannel((message) =>
        mutateStrict("gui_mouse", { ...message }),
    );

    // Rendered rows of one pane, measured now: the DOM scrolls under a drag.
    const paneRows = (paneIndex: number): PointerRow[] => {
        const lines = view().panes.find(
            (candidate) => candidate.index === paneIndex,
        )?.lines;
        const viewport = editorBody?.querySelector<HTMLElement>(
            `.editor-pane[data-pane="${paneIndex}"] .code-viewport`,
        );
        if (!lines || !viewport) return [];
        return Array.from(viewport.children)
            .slice(0, lines.length)
            .map((row, index) => {
                const bounds = row.getBoundingClientRect();
                const content = row.querySelector(".line-content") ?? row;
                return {
                    number: lines[index].number,
                    displayStart: lines[index].displayStart,
                    top: bounds.top,
                    bottom: bounds.bottom,
                    // The content element itself is translated by the horizontal
                    // scroll offset, so its bounding box already starts at
                    // display column zero (plus `displayStart`).
                    contentLeft: content.getBoundingClientRect().left,
                };
            });
    };

    // Primary-button press on the text: places the cursor, and while the button
    // is held drags a selection (double-click selects words, triple-click lines,
    // shift extends). Ovim core owns the semantics; this reports cells.
    const selectText = (
        event: MouseEvent,
        pane: number,
        line: number,
        displayStart: number,
    ) => {
        // Right and middle clicks neither place the cursor nor select; the
        // pane's own handler still focuses the pane.
        if (event.button !== 0) return;
        event.stopPropagation();
        event.preventDefault();
        focusEditorInput();
        const target = event.currentTarget as HTMLElement;
        const start = {
            line: line - 1,
            displayColumn:
                displayStart +
                Math.max(
                    0,
                    Math.floor(
                        (event.clientX - target.getBoundingClientRect().left) /
                            cellWidth(),
                    ),
                ),
            clickCount: Math.max(1, event.detail),
            shift: event.shiftKey,
        };
        mouseChannel.send({ pane, kind: "down", ...start });
        trackSelectionDrag({
            pane,
            start,
            channel: mouseChannel,
            cellAt: (x, y) => pointerCell(paneRows(pane), x, y, cellWidth()),
        });
    };

    const pickerChars = (text: string, matched: number[]) => {
        const selected = new Set(matched);
        return Array.from(text).map((char, index) => ({
            char,
            matched: selected.has(index),
        }));
    };

    const lineIsInWalkthrough = (line: number, focused: boolean) => {
        const page = walkthrough()?.page;
        return Boolean(
            focused &&
            ((page?.kind === "code" &&
                line >= page.startLine &&
                line <= page.endLine) ||
                page?.kind === "diff"),
        );
    };

    const diagnosticIcon = (
        severity: string,
    ): {
        name: "status-error" | "status-warning" | "status-info";
        tone: IconTone;
    } => {
        if (severity === "error")
            return { name: "status-error", tone: "error" };
        if (severity === "warning")
            return { name: "status-warning", tone: "warning" };
        return { name: "status-info", tone: "information" };
    };

    /**
     * Where the rendered cursor cell actually is, relative to `.editor-body`.
     * Computing it from line/column numbers breaks as soon as lines wrap (one
     * GuiLine per visual row), panes are split, or a pane title is shown, so
     * overlays and the IME anchor measure the cursor element instead.
     */
    const [cursorAnchor, setCursorAnchor] = createSignal<
        { left: number; top: number; bottom: number } | undefined
    >();
    const measureCursorAnchor = () => {
        const body = editorBody;
        const cursor = body?.querySelector<HTMLElement>(
            ".editor-pane.focused .code-segment.cursor",
        );
        const rect = cursor?.getBoundingClientRect();
        // An unlaid-out (zero-size) element cannot anchor anything.
        if (!body || !rect || (rect.width === 0 && rect.height === 0)) {
            setCursorAnchor(undefined);
            return;
        }
        const origin = body.getBoundingClientRect();
        const next = {
            left: rect.left - origin.left - body.clientLeft + body.scrollLeft,
            top: rect.top - origin.top - body.clientTop + body.scrollTop,
            bottom: rect.bottom - origin.top - body.clientTop + body.scrollTop,
        };
        const previous = cursorAnchor();
        if (
            previous &&
            Math.abs(previous.left - next.left) < 0.01 &&
            Math.abs(previous.top - next.top) < 0.01 &&
            Math.abs(previous.bottom - next.bottom) < 0.01
        )
            return;
        setCursorAnchor(next);
    };
    // Re-measure after every snapshot (scroll, wrap, split and mode changes
    // all arrive as one) and whenever the cell width changes.
    createEffect(() => {
        view();
        cellWidth();
        untrack(measureCursorAnchor);
    });

    /** Measured anchor for something sitting on the cursor's own line. */
    const anchorOnCursorLine = (line: number, displayColumn: number) => {
        const anchor = cursorAnchor();
        if (!anchor || line !== view().cursor.line) return undefined;
        return {
            left:
                anchor.left +
                (displayColumn - view().cursor.displayColumn) * cellWidth(),
            top: anchor.top,
            bottom: anchor.bottom,
        };
    };

    /** Top-left of the cursor cell for the IME sink and composition preview. */
    const cursorCellStyle = () => {
        const anchor = cursorAnchor();
        if (anchor) return { top: `${anchor.top}px`, left: `${anchor.left}px` };
        return {
            top: `${Math.max(0, view().cursor.line - view().firstLine) * LINE_HEIGHT + 8}px`,
            left: `${Math.max(0, view().cursor.displayColumn - view().horizontalOffset) * cellWidth() + 66}px`,
        };
    };

    const inlineOverlayStyle = (
        line: number,
        displayColumn: number,
        width: number,
        height: number,
    ) => {
        const measured = anchorOnCursorLine(line, displayColumn);
        const position = anchoredOverlayPosition({
            anchorX:
                measured?.left ??
                Math.max(0, displayColumn - view().horizontalOffset) *
                    cellWidth() +
                    66,
            anchorY:
                measured?.bottom ??
                Math.max(0, line - view().firstLine + 1) * LINE_HEIGHT + 6,
            aboveY:
                measured?.top ??
                Math.max(0, line - view().firstLine) * LINE_HEIGHT + 6,
            containerWidth: editorBody?.clientWidth || 960,
            containerHeight: editorBody?.clientHeight || 600,
            preferredWidth: width,
            preferredHeight: height,
        });
        return {
            left: `${position.left}px`,
            top: `${position.top}px`,
            width: `${position.width}px`,
            "max-height": `${position.height}px`,
        };
    };

    /** Parameter hints sit ABOVE the cursor line (the completion menu opens below). */
    const signatureOverlayStyle = (
        line: number,
        displayColumn: number,
        rows: number,
    ) => {
        const height = rows * LINE_HEIGHT + 14;
        const measured = anchorOnCursorLine(line, displayColumn);
        const lineTop =
            measured?.top ??
            Math.max(0, line - view().firstLine) * LINE_HEIGHT + 6;
        const lineBottom = measured?.bottom ?? lineTop + LINE_HEIGHT;
        const top = lineTop >= height ? lineTop - height : lineBottom;
        const containerWidth = editorBody?.clientWidth || 960;
        const width = Math.min(560, containerWidth - 24);
        const anchorX =
            measured?.left ??
            Math.max(0, displayColumn - view().horizontalOffset) * cellWidth() +
                66;
        return {
            left: `${Math.max(8, Math.min(anchorX, containerWidth - width - 8))}px`,
            top: `${top}px`,
            "max-width": `${width}px`,
        };
    };

    /** The completion menu width; the documentation popup sits beside it. */
    const COMPLETION_WIDTH = 430;
    const COMPLETION_DOCS_WIDTH = 320;
    const completionDocsStyle = (line: number, displayColumn: number) => {
        const menu = inlineOverlayStyle(
            line,
            displayColumn,
            COMPLETION_WIDTH,
            Math.min(
                290,
                Math.max(34, (view().completion?.items.length ?? 1) * 34),
            ),
        );
        const containerWidth = editorBody?.clientWidth || 960;
        const menuLeft = parseFloat(menu.left);
        const menuWidth = parseFloat(menu.width);
        const rightLeft = menuLeft + menuWidth + 6;
        const fitsRight =
            rightLeft + COMPLETION_DOCS_WIDTH <= containerWidth - 8;
        const left = fitsRight
            ? rightLeft
            : Math.max(8, menuLeft - COMPLETION_DOCS_WIDTH - 6);
        return {
            left: `${left}px`,
            top: menu.top,
            width: `${COMPLETION_DOCS_WIDTH}px`,
            "max-height": "290px",
        };
    };

    const InlineSelectionComposer = (props: { pane: GuiPane }) => (
        <Show
            when={
                view().aiChat?.pendingCodeAttachment?.bufferId ===
                props.pane.bufferId
                    ? view().aiChat
                    : undefined
            }
        >
            {(chat) => {
                const attachment = () => chat().pendingCodeAttachment!;
                const visibleEnd = () =>
                    Math.max(
                        0,
                        attachment().endLine - props.pane.firstLine + 1,
                    );
                return (
                    <aside
                        class="inline-selection-composer"
                        aria-label={`Ask Ovim about ${attachment().label}`}
                        style={{
                            top: `min(calc(100% - 190px), ${visibleEnd() * LINE_HEIGHT + 12}px)`,
                        }}
                    >
                        <header>
                            <Icon name="attach" size={16} />
                            <span>{attachment().label}</span>
                        </header>
                        <ChatComposer
                            chat={chat()}
                            revision={view().revision}
                            bindInput={(input) => {
                                chatInput = input;
                            }}
                            onUpdate={updateChatInput}
                            onWidth={(columns) =>
                                void mutate("gui_set_chat_input_width", {
                                    columns,
                                })
                            }
                            onRemoveDiffComments={() =>
                                void mutate("gui_editor_command", {
                                    command: "DiffCommentsDetach",
                                })
                            }
                            onRemoveImage={(index) =>
                                void mutate("gui_remove_chat_image", { index })
                            }
                        />
                    </aside>
                );
            }}
        </Show>
    );

    const PaneView = (props: { pane: GuiPane }) => (
        <section
            class="editor-pane"
            data-pane={props.pane.index}
            classList={{
                focused: props.pane.focused,
                single: view().panes.length === 1,
                "insert-mode": view().mode === "INSERT",
            }}
            onMouseDown={(event) => {
                if ((event.target as Element)?.closest(".flow-diff")) {
                    if (!props.pane.focused)
                        void mutate("gui_focus_pane", {
                            index: props.pane.index,
                        });
                    return;
                }
                inputSink.focus({ preventScroll: true });
                if (!props.pane.focused)
                    void mutate("gui_focus_pane", { index: props.pane.index });
            }}
        >
            <Show when={view().panes.length > 1}>
                <header class="pane-title">
                    <span>
                        {props.pane.fileName}
                        {props.pane.modified ? " •" : ""}
                    </span>
                    <small>
                        {props.pane.cursor.line + 1}:
                        {props.pane.cursor.column + 1}
                    </small>
                </header>
            </Show>
            <Show
                when={props.pane.diffReview}
                fallback={
                    <Show
                        when={props.pane.markdown}
                        fallback={
                            <>
                                <div class="code-viewport">
                                    <For each={props.pane.lines}>
                                        {(line) => (
                                            <div
                                                class="code-line"
                                                classList={{
                                                    [`diff-${line.diff}`]:
                                                        Boolean(line.diff),
                                                    current:
                                                        line.current &&
                                                        props.pane.focused,
                                                    walkthrough:
                                                        lineIsInWalkthrough(
                                                            line.number,
                                                            props.pane.focused,
                                                        ),
                                                    executing: Boolean(
                                                        line.executing,
                                                    ),
                                                }}
                                            >
                                                <span
                                                    class={`change-mark ${line.git || ""}`}
                                                />
                                                <span
                                                    class={`diagnostic-mark ${line.diagnostic || ""}`}
                                                >
                                                    <Show
                                                        when={line.diagnostic}
                                                    >
                                                        {(severity) => {
                                                            const status =
                                                                diagnosticIcon(
                                                                    severity(),
                                                                );
                                                            return (
                                                                <Icon
                                                                    name={
                                                                        status.name
                                                                    }
                                                                    tone={
                                                                        status.tone
                                                                    }
                                                                    size={16}
                                                                />
                                                            );
                                                        }}
                                                    </Show>
                                                </span>
                                                <span
                                                    class={`line-number ${line.breakpoint ? `breakpoint-${line.breakpoint}` : ""}`}
                                                    classList={{
                                                        "execution-line":
                                                            Boolean(
                                                                line.executing,
                                                            ),
                                                    }}
                                                    title={
                                                        line.continuation
                                                            ? undefined
                                                            : "Click to toggle a breakpoint"
                                                    }
                                                    onMouseDown={(event) => {
                                                        if (
                                                            line.continuation ||
                                                            !props.pane.focused
                                                        )
                                                            return;
                                                        event.preventDefault();
                                                        void mutate(
                                                            "gui_toggle_breakpoint",
                                                            {
                                                                line: line.number,
                                                            },
                                                        );
                                                    }}
                                                >
                                                    <Show when={line.fold}>
                                                        {(fold) => (
                                                            <span
                                                                class={`fold-gutter fold-${fold()}`}
                                                                title={
                                                                    fold() ===
                                                                    "closed"
                                                                        ? "Unfold"
                                                                        : fold() ===
                                                                            "open"
                                                                          ? "Fold"
                                                                          : undefined
                                                                }
                                                                onMouseDown={(
                                                                    event,
                                                                ) => {
                                                                    // Only a fold header toggles; the
                                                                    // breakpoint click must not fire.
                                                                    event.stopPropagation();
                                                                    if (
                                                                        fold() ===
                                                                            "inside" ||
                                                                        !props
                                                                            .pane
                                                                            .focused
                                                                    )
                                                                        return;
                                                                    event.preventDefault();
                                                                    void mutate(
                                                                        "gui_toggle_fold",
                                                                        {
                                                                            line: line.number,
                                                                        },
                                                                    );
                                                                }}
                                                            >
                                                                {fold() ===
                                                                "closed"
                                                                    ? "▸"
                                                                    : fold() ===
                                                                        "open"
                                                                      ? "▾"
                                                                      : ""}
                                                            </span>
                                                        )}
                                                    </Show>
                                                    {line.continuation
                                                        ? ""
                                                        : line.number}
                                                </span>
                                                <span
                                                    class="line-content"
                                                    style={{
                                                        transform: `translateX(-${Math.max(0, props.pane.horizontalOffset - line.displayStart) * cellWidth()}px)`,
                                                    }}
                                                    onMouseDown={(event) =>
                                                        selectText(
                                                            event,
                                                            props.pane.index,
                                                            line.number,
                                                            line.displayStart,
                                                        )
                                                    }
                                                >
                                                    <For each={line.segments}>
                                                        {(segment) => (
                                                            <span
                                                                class="code-segment"
                                                                classList={{
                                                                    cursor:
                                                                        segment.cursor &&
                                                                        props
                                                                            .pane
                                                                            .focused,
                                                                    selected:
                                                                        segment.selected,
                                                                    "search-match":
                                                                        segment.searchMatch,
                                                                }}
                                                                style={{
                                                                    color: segment.token
                                                                        ? view()
                                                                              .theme
                                                                              .syntax[
                                                                              segment
                                                                                  .token
                                                                          ]
                                                                        : undefined,
                                                                    width: `${segment.cells * cellWidth()}px`,
                                                                }}
                                                            >
                                                                {segment.text}
                                                            </span>
                                                        )}
                                                    </For>
                                                    <Show
                                                        when={
                                                            (line.eolDecorations
                                                                ?.length ?? 0) >
                                                            0
                                                        }
                                                    >
                                                        <span
                                                            class="eol-decorations"
                                                            aria-hidden="true"
                                                        >
                                                            <For
                                                                each={
                                                                    line.eolDecorations
                                                                }
                                                            >
                                                                {(dec) => (
                                                                    <span
                                                                        class={`eol-decoration ${dec.kind}`}
                                                                        title={
                                                                            dec.text
                                                                        }
                                                                    >
                                                                        {
                                                                            dec.text
                                                                        }
                                                                    </span>
                                                                )}
                                                            </For>
                                                        </span>
                                                    </Show>
                                                    <span class="code-lenses">
                                                        <For
                                                            each={
                                                                line.codeLenses
                                                            }
                                                        >
                                                            {(lens) => (
                                                                <button
                                                                    class="code-lens"
                                                                    title={`${lens.title} (line ${line.number})`}
                                                                    onMouseDown={(
                                                                        event,
                                                                    ) =>
                                                                        event.stopPropagation()
                                                                    }
                                                                    onClick={(
                                                                        event,
                                                                    ) => {
                                                                        event.stopPropagation();
                                                                        void mutate(
                                                                            "gui_code_lens",
                                                                            {
                                                                                pane: props
                                                                                    .pane
                                                                                    .index,
                                                                                ...lens,
                                                                            },
                                                                        );
                                                                        focusEditorInput();
                                                                    }}
                                                                >
                                                                    {lens.title}
                                                                </button>
                                                            )}
                                                        </For>
                                                    </span>
                                                    <Show when={line.folded}>
                                                        {(count) => (
                                                            <span
                                                                class="fold-marker"
                                                                title="Closed fold (zo to open)"
                                                            >
                                                                ⋯ {count()}{" "}
                                                                lines
                                                            </span>
                                                        )}
                                                    </Show>
                                                </span>
                                            </div>
                                        )}
                                    </For>
                                </div>
                                <InlineSelectionComposer pane={props.pane} />
                                <div class="overview-ruler" aria-hidden="true">
                                    <For each={props.pane.lines}>
                                        {(line) => (
                                            <Show
                                                when={
                                                    (line.current &&
                                                        props.pane.focused) ||
                                                    line.diagnostic ||
                                                    line.git
                                                }
                                            >
                                                <span
                                                    classList={{
                                                        current:
                                                            line.current &&
                                                            props.pane.focused,
                                                        diagnostic: Boolean(
                                                            line.diagnostic,
                                                        ),
                                                        changed: Boolean(
                                                            line.git,
                                                        ),
                                                    }}
                                                    style={{
                                                        top: `${props.pane.totalLines <= 1 ? 0 : ((line.number - 1) / (props.pane.totalLines - 1)) * 100}%`,
                                                    }}
                                                />
                                            </Show>
                                        )}
                                    </For>
                                </div>
                            </>
                        }
                    >
                        {(document) => (
                            <MarkdownDocument
                                document={document()}
                                firstLine={props.pane.firstLine}
                                syntax={view().theme.syntax}
                                cursorLine={props.pane.cursor.line}
                                focused={props.pane.focused}
                                onSelect={(line) => {
                                    focusEditorInput();
                                    void mutate("gui_set_cursor", {
                                        pane: props.pane.index,
                                        line,
                                        displayColumn: 0,
                                    });
                                }}
                                onOpenLink={openExternalLink}
                            />
                        )}
                    </Show>
                }
            >
                {(review) => (
                    <FlowDiff
                        review={review()}
                        onComment={
                            review().managed
                                ? (comment) =>
                                      mutateStrict("gui_diff_comment", {
                                          pane: props.pane.index,
                                          bufferId: props.pane.bufferId,
                                          comment,
                                      })
                                : undefined
                        }
                        syntax={view().theme.syntax}
                        onExport={
                            native
                                ? async (file) =>
                                      invoke<boolean>(
                                          "gui_save_diff_export",
                                          new Uint8Array(
                                              await file.blob.arrayBuffer(),
                                          ),
                                          {
                                              headers: {
                                                  "x-ovim-export-filename":
                                                      file.filename,
                                              },
                                          },
                                      )
                                : undefined
                        }
                        onCoreKey={(key) => {
                            inputSink.focus({ preventScroll: true });
                            void sendKey({
                                key,
                                shift: false,
                                control: false,
                                alt: false,
                                meta: false,
                            });
                        }}
                        onNavigateReviewLine={(line) => {
                            void mutate("gui_set_cursor", {
                                pane: props.pane.index,
                                line,
                                displayColumn: 0,
                            });
                        }}
                        onDefinition={(path, line, side, definitionColumn) => {
                            void mutate("gui_open_diff_source", {
                                pane: props.pane.index,
                                bufferId: props.pane.bufferId,
                                path,
                                line,
                                side,
                                definitionColumn,
                            });
                        }}
                        onOpenSource={(path, line, side) => {
                            void mutate("gui_open_diff_source", {
                                pane: props.pane.index,
                                bufferId: props.pane.bufferId,
                                path,
                                line,
                                side,
                            });
                        }}
                        onLayoutChange={
                            review().managed
                                ? (layout) => {
                                      void mutate("gui_diff_action", {
                                          pane: props.pane.index,
                                          bufferId: props.pane.bufferId,
                                          action: layout,
                                      });
                                  }
                                : undefined
                        }
                        onExpandContext={
                            review().managed
                                ? (id, up, all) => {
                                      void mutate("gui_diff_action", {
                                          pane: props.pane.index,
                                          bufferId: props.pane.bufferId,
                                          action: `${up ? "expand_up" : "expand_down"}${all ? "_all" : ""}:${id}`,
                                      });
                                  }
                                : undefined
                        }
                        onAction={
                            review().managed
                                ? (key) => {
                                      void mutate("gui_diff_action", {
                                          pane: props.pane.index,
                                          bufferId: props.pane.bufferId,
                                          action:
                                              key === "q"
                                                  ? "close"
                                                  : key === "r"
                                                    ? "refresh"
                                                    : key,
                                      });
                                  }
                                : undefined
                        }
                    />
                )}
            </Show>
        </section>
    );

    const PaneTree = (props: { node: GuiLayoutNode }) => (
        <Show
            when={props.node.kind === "split" ? props.node : undefined}
            fallback={
                <PaneView
                    pane={
                        view().panes.find(
                            (pane) =>
                                pane.index ===
                                (props.node.kind === "pane"
                                    ? props.node.pane
                                    : 0),
                        ) || view().panes[0]
                    }
                />
            }
        >
            {(split) => (
                <div
                    class={`split-layout ${split().direction}`}
                    style={
                        split().direction === "vertical"
                            ? {
                                  "grid-template-columns": `${split().ratio}fr 1px ${1 - split().ratio}fr`,
                              }
                            : {
                                  "grid-template-rows": `${split().ratio}fr 1px ${1 - split().ratio}fr`,
                              }
                    }
                >
                    <PaneTree node={split().first} />
                    <div class="split-separator" />
                    <PaneTree node={split().second} />
                </div>
            )}
        </Show>
    );

    const AiPanel = () => (
        <Show when={view().aiChat}>
            {(chat) => (
                <ChatPanel
                    chat={chat()}
                    revision={view().revision}
                    hideComposer={Boolean(chat().pendingCodeAttachment)}
                    focusInput={focusChatInput}
                    bindInput={(input) => {
                        chatInput = input;
                    }}
                    onSetupKey={(key) =>
                        void sendKey({
                            key,
                            shift: false,
                            control: false,
                            alt: false,
                            meta: false,
                        }).finally(() => focusChatInput())
                    }
                    onInputUpdate={updateChatInput}
                    onInputWidth={(columns) =>
                        void mutate("gui_set_chat_input_width", { columns })
                    }
                    onRemoveDiffComments={() =>
                        void mutate("gui_editor_command", {
                            command: "DiffCommentsDetach",
                        })
                    }
                    onRemoveImage={(index) =>
                        void mutate("gui_remove_chat_image", { index })
                    }
                    onProfile={(profile, model) =>
                        mutate("gui_select_ai_profile", { profile, model })
                    }
                    onReasoningEffort={(effort) =>
                        mutate("gui_select_reasoning_effort", { effort })
                    }
                    onPermissionMode={(mode) =>
                        mutate("gui_select_permission_mode", { mode })
                    }
                    onApproval={(decision) =>
                        void mutate("gui_ai_policy", {
                            action: {
                                allow: "approve-tool",
                                remember: "approve-tool-remember",
                                deny: "deny-tool",
                            }[decision],
                        })
                    }
                    onAgentApproval={(requestId, allow) =>
                        void mutate("gui_ai_policy", {
                            action: allow ? "approve-agent" : "deny-agent",
                            target: requestId,
                        })
                    }
                    onYolo={() =>
                        void mutate("gui_ai_policy", { action: "toggle-yolo" })
                    }
                    onComprehension={() =>
                        void mutate("gui_ai_policy", {
                            action: "toggle-comprehension",
                        })
                    }
                    onMessage={(index) =>
                        void mutate("gui_select_chat_message", { index })
                    }
                    onReplay={(toolCallId) =>
                        void mutate("gui_replay_chat_tool", { toolCallId })
                    }
                    onAgent={(agentId) =>
                        void mutate("gui_select_chat_agent", { agentId })
                    }
                    onQueuedAction={(id, action) => {
                        void mutate("gui_manage_queued_chat_input", {
                            id,
                            action,
                        });
                        if (action === "recall") queueMicrotask(focusChatInput);
                    }}
                />
            )}
        </Show>
    );

    /** Keys listed in the test panel before the first run. */
    const testPanelKeys: Array<[keys: string, action: string]> = [
        ["Space T N", "Run the nearest test"],
        ["Space T F", "Run this file's tests"],
        ["Space T A", "Run the whole suite"],
        ["Space T L", "Rerun the last test"],
        ["Space T W", "Watch: run impacted tests on save"],
        ["Space T T", "Close this panel"],
    ];

    const TestPanel = () => (
        <Show when={view().testPanel}>
            {(panel) => (
                <section
                    class="side-panel test-panel"
                    aria-label="Test output"
                    aria-busy={panel().run?.status === "running"}
                >
                    <header class="side-panel-header">
                        <div>
                            <b>
                                {panel().run
                                    ? `${panel().run!.scope} tests`
                                    : "Tests"}
                            </b>
                            <small>
                                {panel().run?.directory ?? "No test runs yet"}
                            </small>
                        </div>
                        <Show when={panel().run}>
                            {(run) => (
                                <span class={`run-status ${run().status}`}>
                                    {/* Announce status changes only, not the
                                        ticking timer. */}
                                    <span role="status" aria-live="polite">
                                        {run().status}
                                    </span>{" "}
                                    · {formatElapsed(run().elapsedMs)}
                                </span>
                            )}
                        </Show>
                        <div class="panel-header-controls">
                            <button
                                type="button"
                                class="watch-toggle"
                                classList={{ enabled: panel().watch }}
                                aria-pressed={panel().watch}
                                title={
                                    panel().watch
                                        ? "Stop running impacted tests on save · Space T W"
                                        : "Run impacted tests on save · Space T W"
                                }
                                onClick={() => void runEditorShortcut(" tw")}
                            >
                                <span aria-hidden="true">
                                    {panel().watch ? "●" : "○"}
                                </span>
                                Watch
                            </button>
                            <IconButton
                                icon="close"
                                label="Close test panel"
                                shortcut="Space T T"
                                size={16}
                                onClick={() => void runEditorShortcut(" tt")}
                            />
                        </div>
                    </header>
                    <Show
                        when={panel().run}
                        fallback={
                            <dl class="test-panel-keys">
                                <For each={testPanelKeys}>
                                    {([keys, action]) => (
                                        <div>
                                            <dt>{keys}</dt>
                                            <dd>{action}</dd>
                                        </div>
                                    )}
                                </For>
                            </dl>
                        }
                    >
                        {(run) => (
                            <>
                                <div class="run-command">$ {run().command}</div>
                                <pre class="output-lines">
                                    <Show when={run().truncated}>
                                        <i>… {run().truncated} earlier lines</i>
                                    </Show>
                                    <For
                                        each={run().lines}
                                        fallback={
                                            <span class="output-empty">
                                                No test output yet
                                            </span>
                                        }
                                    >
                                        {(line) => <span>{line}</span>}
                                    </For>
                                </pre>
                                <footer class="panel-summary">
                                    <span>
                                        {run().summary || "Output updates live"}
                                    </span>
                                    <div>
                                        <button
                                            type="button"
                                            disabled={
                                                run().status === "running"
                                            }
                                            title="Rerun last test · Space T L"
                                            onClick={() =>
                                                void runEditorShortcut(" tl")
                                            }
                                        >
                                            Rerun
                                        </button>
                                        <button
                                            type="button"
                                            title="Open full output · Space T O"
                                            onClick={() =>
                                                void runEditorShortcut(" to")
                                            }
                                        >
                                            Full output
                                        </button>
                                    </div>
                                </footer>
                            </>
                        )}
                    </Show>
                </section>
            )}
        </Show>
    );

    const RunPanel = () => {
        // Follow live output unless the user scrolled up to read.
        let output: HTMLPreElement | undefined;
        let following = true;
        createEffect(() => {
            const run = view().runConsole;
            if (!run) return;
            void run.lines.length;
            void run.lines[run.lines.length - 1]?.text;
            queueMicrotask(() => {
                if (output && following) output.scrollTop = output.scrollHeight;
            });
        });
        return (
            <Show when={view().runConsole}>
                {(run) => (
                    <section
                        class="side-panel run-panel"
                        aria-label="Run console"
                        aria-busy={run().active}
                    >
                        <header class="side-panel-header">
                            <div>
                                <b>
                                    {run().mode === "debug" ? "Debug" : "Run"}:{" "}
                                    {run().title}
                                </b>
                                <small>
                                    {run().runCount > 1
                                        ? `run ${run().runIndex} of ${run().runCount}`
                                        : "run console"}
                                </small>
                            </div>
                            <span
                                class={`run-status ${run().status}`}
                                role="status"
                                aria-live="polite"
                            >
                                {run().statusText}
                            </span>
                        </header>
                        <div class="run-command">
                            $ {run().command || "(resolving…)"}
                        </div>
                        <pre
                            class="output-lines run-output"
                            role="log"
                            ref={output}
                            onScroll={(event) => {
                                const el = event.currentTarget;
                                following =
                                    el.scrollHeight -
                                        el.scrollTop -
                                        el.clientHeight <
                                    24;
                            }}
                        >
                            <Show when={run().truncated}>
                                <i>… {run().truncated} earlier lines</i>
                            </Show>
                            <For
                                each={run().lines}
                                fallback={
                                    <span class="output-empty">
                                        No output yet
                                    </span>
                                }
                            >
                                {(line, index) => (
                                    <span
                                        class={`run-line ${line.kind}`}
                                        classList={{ jumpable: line.jumpable }}
                                        title={
                                            line.jumpable
                                                ? "Open source location"
                                                : undefined
                                        }
                                        onClick={() => {
                                            if (!line.jumpable) return;
                                            void editorCommand(
                                                `RunJump ${run().firstIndex + index()}`,
                                            );
                                        }}
                                    >
                                        {line.text}
                                    </span>
                                )}
                            </For>
                        </pre>
                        <footer class="panel-summary">
                            <span>
                                {run().exitCode == null
                                    ? "Output updates live"
                                    : `exit code ${run().exitCode}`}
                            </span>
                            <div>
                                <Show when={run().runCount > 1}>
                                    <button
                                        type="button"
                                        title="Previous run"
                                        onClick={() =>
                                            void editorCommand("RunPrev")
                                        }
                                    >
                                        ◀
                                    </button>
                                    <button
                                        type="button"
                                        title="Next run"
                                        onClick={() =>
                                            void editorCommand("RunNext")
                                        }
                                    >
                                        ▶
                                    </button>
                                </Show>
                                <button
                                    type="button"
                                    disabled={!run().active}
                                    title="Stop · Space R S"
                                    onClick={() =>
                                        void editorCommand("RunStop")
                                    }
                                >
                                    Stop
                                </button>
                                <button
                                    type="button"
                                    title="Rerun · Space R L"
                                    onClick={() =>
                                        void editorCommand("RunLast")
                                    }
                                >
                                    Rerun
                                </button>
                                <button
                                    type="button"
                                    disabled={run().active}
                                    title="Clear finished runs · Space R X"
                                    onClick={() =>
                                        void editorCommand("RunClear")
                                    }
                                >
                                    Clear
                                </button>
                            </div>
                        </footer>
                    </section>
                )}
            </Show>
        );
    };

    const DebugPanel = () => (
        <Show when={view().debug}>
            {(debug) => (
                <section class="side-panel debug-panel" aria-label="Debugger">
                    <header class="side-panel-header">
                        <div>
                            <b>Debugger</b>
                            <small>
                                {debug().reason ||
                                    (debug().executionLine
                                        ? `stopped at line ${debug().executionLine}`
                                        : "session active")}
                            </small>
                        </div>
                        <span>{debug().running ? "running" : "paused"}</span>
                    </header>
                    <div
                        class="debug-controls"
                        role="toolbar"
                        aria-label="Debug controls"
                    >
                        <button
                            type="button"
                            disabled={debug().running}
                            title="Continue · F5"
                            onClick={() => {
                                void sendKey({
                                    key: "F5",
                                    shift: false,
                                    control: false,
                                    alt: false,
                                    meta: false,
                                });
                                queueMicrotask(focusEditorInput);
                            }}
                        >
                            Continue
                        </button>
                        <button
                            type="button"
                            disabled={debug().running}
                            title="Step over · F10"
                            onClick={() => {
                                void sendKey({
                                    key: "F10",
                                    shift: false,
                                    control: false,
                                    alt: false,
                                    meta: false,
                                });
                                queueMicrotask(focusEditorInput);
                            }}
                        >
                            Step over
                        </button>
                        <button
                            type="button"
                            disabled={debug().running}
                            title="Step into · F11"
                            onClick={() => {
                                void sendKey({
                                    key: "F11",
                                    shift: false,
                                    control: false,
                                    alt: false,
                                    meta: false,
                                });
                                queueMicrotask(focusEditorInput);
                            }}
                        >
                            Step in
                        </button>
                        <button
                            type="button"
                            disabled={debug().running}
                            title="Step out · Shift+F11"
                            onClick={() => {
                                void sendKey({
                                    key: "F11",
                                    shift: true,
                                    control: false,
                                    alt: false,
                                    meta: false,
                                });
                                queueMicrotask(focusEditorInput);
                            }}
                        >
                            Step out
                        </button>
                        <Show when={debug().running}>
                            <button
                                type="button"
                                title="Pause · :DebugPause"
                                onClick={() => {
                                    void mutate("gui_editor_command", {
                                        command: "DebugPause",
                                    });
                                    queueMicrotask(focusEditorInput);
                                }}
                            >
                                Pause
                            </button>
                        </Show>
                        <Show when={!debug().running}>
                            <button
                                type="button"
                                title="Run to cursor · :DebugRunToCursor"
                                onClick={() => {
                                    void mutate("gui_editor_command", {
                                        command: "DebugRunToCursor",
                                    });
                                    queueMicrotask(focusEditorInput);
                                }}
                            >
                                Run to cursor
                            </button>
                        </Show>
                        <Show when={debug().supportsStepBack}>
                            <button
                                type="button"
                                disabled={debug().running}
                                title="Step back (time-travel) · :DebugStepBack"
                                onClick={() => {
                                    void mutate("gui_editor_command", {
                                        command: "DebugStepBack",
                                    });
                                    queueMicrotask(focusEditorInput);
                                }}
                            >
                                Step back
                            </button>
                        </Show>
                        <Show when={debug().supportsRestartFrame}>
                            <button
                                type="button"
                                disabled={debug().running}
                                title="Drop Frame (Restart Frame) · :DebugRestartFrame"
                                onClick={() => {
                                    void mutate("gui_editor_command", {
                                        command: "DebugRestartFrame",
                                    });
                                    queueMicrotask(focusEditorInput);
                                }}
                            >
                                Drop frame
                            </button>
                        </Show>
                        <Show when={debug().supportsRedefineClasses}>
                            <button
                                type="button"
                                title="Hot Code Replace · :DebugReload"
                                onClick={() => {
                                    void mutate("gui_editor_command", {
                                        command: "DebugReload",
                                    });
                                    queueMicrotask(focusEditorInput);
                                }}
                            >
                                Hot reload
                            </button>
                        </Show>
                        <button
                            type="button"
                            class="danger"
                            title="Stop · Space D S"
                            onClick={() => void runEditorShortcut(" ds")}
                        >
                            <Icon name="stop" size={16} />
                            Stop
                        </button>
                    </div>
                    <Show when={(debug().deadlocks?.length ?? 0) > 0}>
                        <div class="debug-deadlock-banner" role="alert">
                            <For each={debug().deadlocks ?? []}>
                                {(dl) => (
                                    <div class="debug-deadlock-item">
                                        ! DEADLOCK: {dl}
                                    </div>
                                )}
                            </For>
                        </div>
                    </Show>
                    <Show
                        when={
                            debug().supportsStepInTargets &&
                            !debug().running &&
                            (debug().stepInTargets?.length ?? 0) > 0
                        }
                    >
                        <div
                            class="debug-step-targets"
                            aria-label="Smart Step Into targets"
                        >
                            <small>Step into:</small>
                            <For each={debug().stepInTargets ?? []}>
                                {(target) => (
                                    <button
                                        type="button"
                                        title={`Smart Step Into ${target.label} · :DebugStepInTarget ${target.id}`}
                                        onClick={() => {
                                            void mutate("gui_editor_command", {
                                                command: `DebugStepInTarget ${target.id}`,
                                            });
                                            queueMicrotask(focusEditorInput);
                                        }}
                                    >
                                        {target.label}
                                    </button>
                                )}
                            </For>
                        </div>
                    </Show>
                    <div
                        class="debug-stack"
                        role="listbox"
                        aria-label="Stack frames"
                    >
                        {(() => {
                            const frames = () => debug().stack;
                            const hasUserFrames = () =>
                                frames().some((f) => !f.subtle);
                            const frameworkCount = () =>
                                frames().filter((f) => f.subtle).length;
                            const collapseFramework = () =>
                                hasUserFrames() &&
                                frameworkCount() > 0 &&
                                !showFrameworkFrames();
                            const visibleFrames = () =>
                                collapseFramework()
                                    ? frames().filter(
                                          (f) => !f.subtle || f.selected,
                                      )
                                    : frames();
                            const hiddenCount = () =>
                                frames().length - visibleFrames().length;
                            return (
                                <>
                                    <For
                                        each={visibleFrames()}
                                        fallback={
                                            <p class="panel-empty compact">
                                                No stack frames available
                                            </p>
                                        }
                                    >
                                        {(frame) => (
                                            <button
                                                type="button"
                                                role="option"
                                                aria-selected={frame.selected}
                                                classList={{
                                                    selected: frame.selected,
                                                    subtle: Boolean(
                                                        frame.subtle,
                                                    ),
                                                }}
                                                onClick={() => {
                                                    void mutate(
                                                        "gui_select_debug_frame",
                                                        {
                                                            index: frame.index,
                                                        },
                                                    );
                                                    queueMicrotask(
                                                        focusEditorInput,
                                                    );
                                                }}
                                            >
                                                <b>{frame.name}</b>
                                                <small>
                                                    {frame.file}:{frame.line}
                                                </small>
                                            </button>
                                        )}
                                    </For>
                                    <Show
                                        when={
                                            hasUserFrames() &&
                                            frameworkCount() > 0
                                        }
                                    >
                                        <button
                                            type="button"
                                            class="framework-toggle"
                                            onClick={() => {
                                                setShowFrameworkFrames(
                                                    (prev) => !prev,
                                                );
                                                queueMicrotask(
                                                    focusEditorInput,
                                                );
                                            }}
                                        >
                                            {showFrameworkFrames()
                                                ? `▾ Hide ${frameworkCount()} library/framework ${frameworkCount() === 1 ? "frame" : "frames"}`
                                                : `▸ ${hiddenCount()} library/framework ${hiddenCount() === 1 ? "frame" : "frames"}`}
                                        </button>
                                    </Show>
                                </>
                            );
                        })()}
                    </div>
                    <div
                        class="debug-rows"
                        role="tree"
                        aria-label="Variables, watches and breakpoints"
                    >
                        <For each={debug().rows}>
                            {(row) => (
                                <Show
                                    when={
                                        row.kind !== "header" &&
                                        row.kind !== "note"
                                    }
                                    fallback={
                                        <div
                                            class={`debug-row ${row.kind}`}
                                            style={{
                                                "padding-left": `${row.depth * 12 + 6}px`,
                                            }}
                                        >
                                            {row.label}
                                        </div>
                                    }
                                >
                                    <div
                                        class={`debug-row ${row.kind}`}
                                        classList={{
                                            disabled: row.enabled === false,
                                            selected: Boolean(row.selected),
                                        }}
                                        role="treeitem"
                                        aria-selected={
                                            row.kind === "thread"
                                                ? Boolean(row.selected)
                                                : undefined
                                        }
                                        title={
                                            row.kind === "thread" &&
                                            !row.selected
                                                ? "Show this thread's stack"
                                                : undefined
                                        }
                                        aria-expanded={
                                            row.expandable
                                                ? row.expanded
                                                : undefined
                                        }
                                        style={{
                                            "padding-left": `${row.depth * 12 + 6}px`,
                                        }}
                                        onClick={() => {
                                            void mutate("gui_debug_panel_row", {
                                                index: row.index,
                                                action: "activate",
                                            });
                                        }}
                                    >
                                        <span class="debug-row-marker">
                                            {row.kind === "breakpoint"
                                                ? row.enabled === false
                                                    ? "○"
                                                    : row.conditional
                                                      ? "◆"
                                                      : "●"
                                                : row.kind === "exception"
                                                  ? row.enabled
                                                      ? "☑"
                                                      : "☐"
                                                  : row.kind === "thread"
                                                    ? row.selected
                                                        ? "▶"
                                                        : ""
                                                    : row.kind === "watchpoint"
                                                      ? "◈"
                                                      : row.expandable
                                                        ? row.expanded
                                                            ? "▾"
                                                            : "▸"
                                                        : ""}
                                        </span>
                                        <b>{row.label}</b>
                                        <Show when={row.value}>
                                            <span class="debug-row-value">
                                                {row.value}
                                            </span>
                                        </Show>
                                        <Show when={row.typeName}>
                                            <small>{row.typeName}</small>
                                        </Show>
                                        <Show
                                            when={
                                                row.kind === "breakpoint" ||
                                                row.kind === "watch" ||
                                                row.kind === "watchpoint"
                                            }
                                        >
                                            <span class="debug-row-actions">
                                                <Show
                                                    when={
                                                        row.kind ===
                                                        "breakpoint"
                                                    }
                                                >
                                                    <button
                                                        type="button"
                                                        title="Enable or disable"
                                                        onClick={(event) => {
                                                            event.stopPropagation();
                                                            void mutate(
                                                                "gui_debug_panel_row",
                                                                {
                                                                    index: row.index,
                                                                    action: "toggle",
                                                                },
                                                            );
                                                        }}
                                                    >
                                                        {row.enabled === false
                                                            ? "Enable"
                                                            : "Disable"}
                                                    </button>
                                                </Show>
                                                <button
                                                    type="button"
                                                    title="Remove"
                                                    onClick={(event) => {
                                                        event.stopPropagation();
                                                        void mutate(
                                                            "gui_debug_panel_row",
                                                            {
                                                                index: row.index,
                                                                action: "delete",
                                                            },
                                                        );
                                                    }}
                                                >
                                                    Remove
                                                </button>
                                            </span>
                                        </Show>
                                    </div>
                                </Show>
                            )}
                        </For>
                    </div>
                    <pre class="output-lines">
                        <For
                            each={debug().output}
                            fallback={
                                <span class="output-empty">
                                    No debugger output yet
                                </span>
                            }
                        >
                            {(line) => <span>{line}</span>}
                        </For>
                    </pre>
                </section>
            )}
        </Show>
    );

    const TerminalSurface = () => (
        <Show when={terminalLaunch()} keyed>
            {(launch) => (
                <TerminalPanel
                    native={native}
                    command={launch.command}
                    onClose={closeTerminal}
                    theme={view().theme}
                    active={
                        activeDock() === "context" &&
                        activeContextPanel() === "terminal" &&
                        !contextDockHidden() &&
                        !walkthrough()
                    }
                />
            )}
        </Show>
    );

    const contextPanels = createMemo<ContextPanelDefinition[]>(
        (previous = []) => {
            const panels: ContextPanelDefinition[] = [];
            const chat = view().aiChat;
            const tests = view().testPanel;
            const debug = view().debug;
            if (terminalDockOpen()) {
                panels.push({
                    id: "terminal",
                    label: "Terminal",
                    state: "shell",
                    icon: "terminal",
                    component: TerminalSurface,
                    keepMounted: true,
                });
            }
            if (chat && !walkthrough()) {
                panels.push({
                    id: "ai",
                    label: "AI chat",
                    state: chat.activity.replaceAll("_", " "),
                    icon: "ai-spark",
                    component: AiPanel,
                });
            }
            if (tests && !walkthrough()) {
                panels.push({
                    id: "tests",
                    label: "Tests",
                    state: tests.run?.status ?? "no runs",
                    icon: "test",
                    component: TestPanel,
                });
            }
            if (debug && !walkthrough()) {
                panels.push({
                    id: "debug",
                    label: "Debug",
                    state: debug.running ? "running" : "paused",
                    icon: "debug",
                    component: DebugPanel,
                });
            }
            const runConsole = view().runConsole;
            if (runConsole && !walkthrough()) {
                panels.push({
                    id: "run",
                    label: "Run",
                    state: runConsole.status,
                    icon: "debug",
                    component: RunPanel,
                });
            }
            return retainProjection(previous, panels);
        },
        [],
    );

    const SideDock = () => (
        <ContextDock
            width={contextWidth()}
            onWidthChange={setContextWidth}
            panels={contextPanels()}
            activePanel={activeContextPanel()}
            onActivePanel={setActiveContextPanel}
        />
    );

    const ProblemPanel = () => (
        <Show when={view().problems}>
            {(problems) => (
                <section
                    class="problem-panel"
                    aria-label={problems().title || "Problems"}
                >
                    <header>
                        <b>{problems().title || problems().kind}</b>
                        <span>
                            {problems().total}{" "}
                            {problems().total === 1 ? "item" : "items"}
                        </span>
                    </header>
                    <div role="listbox" aria-label="Problem entries">
                        <For
                            each={problems().items}
                            fallback={
                                <p class="panel-empty compact">
                                    No problems in this list
                                </p>
                            }
                        >
                            {(item) => (
                                <button
                                    type="button"
                                    role="option"
                                    aria-selected={
                                        item.index === problems().selected
                                    }
                                    classList={{
                                        selected:
                                            item.index === problems().selected,
                                    }}
                                    onClick={() => {
                                        void mutate("gui_select_problem", {
                                            kind: problems().kind,
                                            index: item.index,
                                            activate: false,
                                        });
                                        queueMicrotask(focusEditorInput);
                                    }}
                                    onDblClick={() => {
                                        void mutate("gui_select_problem", {
                                            kind: problems().kind,
                                            index: item.index,
                                            activate: true,
                                        });
                                        queueMicrotask(focusEditorInput);
                                    }}
                                    onKeyDown={(event) => {
                                        if (event.key !== "Enter") return;
                                        event.preventDefault();
                                        void mutate("gui_select_problem", {
                                            kind: problems().kind,
                                            index: item.index,
                                            activate: true,
                                        });
                                        queueMicrotask(focusEditorInput);
                                    }}
                                >
                                    {(() => {
                                        const status = diagnosticIcon(
                                            item.severity,
                                        );
                                        return (
                                            <Icon
                                                name={status.name}
                                                tone={status.tone}
                                                size={16}
                                            />
                                        );
                                    })()}
                                    <strong>{item.message}</strong>
                                    <small>
                                        {item.file}
                                        {item.line > 0 ? `:${item.line}` : ""}
                                        {item.line > 0 && item.column > 0
                                            ? `:${item.column}`
                                            : ""}
                                    </small>
                                </button>
                            )}
                        </For>
                    </div>
                </section>
            )}
        </Show>
    );

    const SearchReplaceOverlay = () => (
        <Show when={!view().aiChat ? view().searchReplace : undefined}>
            {(panel) => {
                const act = (index: number, action: string) => {
                    void mutate("gui_search_replace_row", { index, action });
                };
                const field = (
                    name: "find" | "replace" | "files",
                    label: string,
                    value: string,
                ) => (
                    <button
                        type="button"
                        class="sr-field"
                        classList={{ focused: panel().focus === name }}
                        aria-label={`${label} field`}
                        onClick={() => act(panel().selected, `field-${name}`)}
                    >
                        <span>{label}</span>
                        <code>{value || " "}</code>
                    </button>
                );
                const toggle = (
                    action: string,
                    label: string,
                    title: string,
                    on: boolean,
                ) => (
                    <button
                        type="button"
                        class="sr-toggle"
                        aria-pressed={on}
                        title={title}
                        onClick={() => act(panel().selected, action)}
                    >
                        {label}
                    </button>
                );
                return (
                    <div class="overlay-shade sr-overlay">
                        <section
                            ref={(element) =>
                                queueMicrotask(() =>
                                    element.focus({ preventScroll: true }),
                                )
                            }
                            class="sr-panel"
                            role="dialog"
                            aria-labelledby="sr-title"
                            data-gui-core-dialog
                            tabIndex={-1}
                            onKeyDown={(event) =>
                                void trapDialogFocus(event, event.currentTarget)
                            }
                        >
                            <header>
                                <b id="sr-title">Replace in files</b>
                                <span class="sr-summary">
                                    {panel().error
                                        ? panel().error
                                        : panel().searching
                                          ? "Searching..."
                                          : panel().searched
                                            ? `${panel().checkedMatches} of ${panel().totalMatches} checked in ${panel().fileCount} files${panel().truncated ? " (truncated)" : ""}`
                                            : ""}
                                </span>
                                <kbd>esc</kbd>
                            </header>
                            <div class="sr-inputs">
                                <div class="sr-row">
                                    {field("find", "Find", panel().find)}
                                    {toggle(
                                        "case",
                                        "Aa",
                                        "Match case (Alt-C)",
                                        panel().caseSensitive,
                                    )}
                                    {toggle(
                                        "word",
                                        "W",
                                        "Whole word (Alt-W)",
                                        panel().wholeWord,
                                    )}
                                    {toggle(
                                        "regex",
                                        ".*",
                                        "Regular expression (Alt-R)",
                                        panel().regex,
                                    )}
                                </div>
                                {field("replace", "Replace", panel().replace)}
                                {field("files", "Files", panel().files)}
                            </div>
                            <div
                                class="sr-results"
                                role="listbox"
                                aria-label="Matches"
                            >
                                <For
                                    each={panel().rows}
                                    fallback={
                                        <p class="panel-empty compact">
                                            {panel().find
                                                ? "No matches"
                                                : "Type something to find"}
                                        </p>
                                    }
                                >
                                    {(row) => (
                                        <div
                                            class="sr-item"
                                            classList={{
                                                selected:
                                                    row.index ===
                                                    panel().selected,
                                                file: row.kind === "file",
                                                off: row.state === "unchecked",
                                            }}
                                            role="option"
                                            aria-selected={
                                                row.index === panel().selected
                                            }
                                            onClick={() =>
                                                act(row.index, "select")
                                            }
                                            onDblClick={() =>
                                                act(row.index, "open")
                                            }
                                        >
                                            <input
                                                type="checkbox"
                                                ref={(element) =>
                                                    createEffect(() => {
                                                        element.indeterminate =
                                                            row.state ===
                                                            "partial";
                                                    })
                                                }
                                                checked={
                                                    row.state === "checked"
                                                }
                                                aria-label={
                                                    row.kind === "file"
                                                        ? `Include ${row.path}`
                                                        : `Include ${row.path}:${row.line}`
                                                }
                                                onClick={(event) => {
                                                    event.stopPropagation();
                                                    act(row.index, "toggle");
                                                }}
                                            />
                                            <Show
                                                when={row.kind === "match"}
                                                fallback={
                                                    <>
                                                        <strong>
                                                            {row.path}
                                                        </strong>
                                                        <small>
                                                            {row.count}
                                                        </small>
                                                    </>
                                                }
                                            >
                                                <small class="sr-line">
                                                    {row.line}
                                                </small>
                                                <code>
                                                    <span>{row.before}</span>
                                                    <del>{row.matched}</del>
                                                    <ins>{row.replacement}</ins>
                                                    <span>{row.after}</span>
                                                </code>
                                            </Show>
                                        </div>
                                    )}
                                </For>
                            </div>
                            <footer>
                                <button
                                    type="button"
                                    class="sr-apply"
                                    disabled={panel().checkedMatches === 0}
                                    onClick={() =>
                                        act(panel().selected, "apply")
                                    }
                                >
                                    Replace {panel().checkedMatches}
                                </button>
                                <button
                                    type="button"
                                    onClick={() =>
                                        act(panel().selected, "toggle-all")
                                    }
                                >
                                    Toggle all
                                </button>
                                <span>
                                    <kbd>Tab</kbd> field <kbd>Ctrl-T</kbd>{" "}
                                    toggle <kbd>Alt-Enter</kbd> replace
                                </span>
                            </footer>
                        </section>
                    </div>
                );
            }}
        </Show>
    );

    const LspOverlay = () => (
        <Show when={!view().aiChat ? view().lspManager : undefined}>
            {(manager) => {
                const selected = () =>
                    manager().items.find(
                        (item) => item.index === manager().selected,
                    );
                const refocus = () =>
                    queueMicrotask(() =>
                        lspDialog?.focus({ preventScroll: true }),
                    );
                return (
                    <div class="overlay-shade lsp-overlay">
                        <section
                            ref={(element) => {
                                lspDialog = element;
                                queueMicrotask(() =>
                                    element.focus({ preventScroll: true }),
                                );
                            }}
                            class="lsp-panel"
                            role="dialog"
                            aria-labelledby="lsp-manager-title"
                            data-gui-core-dialog
                            tabIndex={-1}
                            onKeyDown={(event) =>
                                void trapDialogFocus(event, event.currentTarget)
                            }
                        >
                            <header>
                                <div>
                                    <b id="lsp-manager-title">
                                        Language servers
                                    </b>
                                    <small>
                                        Install, inspect, and manage language
                                        intelligence
                                    </small>
                                </div>
                                <div class="lsp-header-actions">
                                    <button
                                        type="button"
                                        aria-pressed={manager().showDetail}
                                        onClick={() => {
                                            void sendKey({
                                                key: "K",
                                                shift: true,
                                                control: false,
                                                alt: false,
                                                meta: false,
                                            });
                                            refocus();
                                        }}
                                    >
                                        Details
                                    </button>
                                    <kbd>esc</kbd>
                                </div>
                            </header>
                            <div class="lsp-filter">
                                <Icon name="search" size={16} />
                                {manager().filter || "Filter languages"}
                            </div>
                            <div
                                class="lsp-content"
                                classList={{
                                    "has-detail": manager().showDetail,
                                }}
                            >
                                <div
                                    class="lsp-list"
                                    role="listbox"
                                    aria-label="Language servers"
                                >
                                    <For
                                        each={manager().items}
                                        fallback={
                                            <p class="lsp-empty">
                                                No matching language servers
                                            </p>
                                        }
                                    >
                                        {(item) => (
                                            <button
                                                type="button"
                                                role="option"
                                                aria-selected={
                                                    item.index ===
                                                    manager().selected
                                                }
                                                classList={{
                                                    selected:
                                                        item.index ===
                                                        manager().selected,
                                                }}
                                                onClick={() => {
                                                    void mutate(
                                                        "gui_select_lsp",
                                                        {
                                                            index: item.index,
                                                            activate: false,
                                                        },
                                                    );
                                                    refocus();
                                                }}
                                                onDblClick={() => {
                                                    void mutate(
                                                        "gui_select_lsp",
                                                        {
                                                            index: item.index,
                                                            activate: true,
                                                        },
                                                    );
                                                    refocus();
                                                }}
                                                onKeyDown={(event) => {
                                                    if (event.key !== "Enter")
                                                        return;
                                                    event.preventDefault();
                                                    void mutate(
                                                        "gui_select_lsp",
                                                        {
                                                            index: item.index,
                                                            activate: true,
                                                        },
                                                    );
                                                    refocus();
                                                }}
                                            >
                                                <span
                                                    class={`server-dot ${item.section.toLowerCase().replaceAll(" ", "-")}`}
                                                />
                                                <strong>{item.language}</strong>
                                                <small>
                                                    {item.command ||
                                                        "syntax highlighting"}
                                                </small>
                                                <em>
                                                    {item.installing ||
                                                        item.state ||
                                                        item.section}
                                                </em>
                                            </button>
                                        )}
                                    </For>
                                </div>
                                <Show when={manager().showDetail && selected()}>
                                    {(item) => (
                                        <aside
                                            class="lsp-detail"
                                            aria-label={`${item().language} details`}
                                        >
                                            <header>
                                                <small>{item().section}</small>
                                                <b>{item().language}</b>
                                                <span>
                                                    {item().installing ||
                                                        item().state ||
                                                        "Not running"}
                                                </span>
                                            </header>
                                            <dl>
                                                <Show when={item().command}>
                                                    <div>
                                                        <dt>Command</dt>
                                                        <dd>
                                                            {item().command}
                                                        </dd>
                                                    </div>
                                                </Show>
                                                <Show
                                                    when={
                                                        item().extensions.length
                                                    }
                                                >
                                                    <div>
                                                        <dt>Extensions</dt>
                                                        <dd>
                                                            {item().extensions.join(
                                                                ", ",
                                                            )}
                                                        </dd>
                                                    </div>
                                                </Show>
                                                <Show
                                                    when={
                                                        item().rootMarkers
                                                            .length
                                                    }
                                                >
                                                    <div>
                                                        <dt>Project markers</dt>
                                                        <dd>
                                                            {item().rootMarkers.join(
                                                                ", ",
                                                            )}
                                                        </dd>
                                                    </div>
                                                </Show>
                                                <Show
                                                    when={
                                                        item().capabilities
                                                            .length
                                                    }
                                                >
                                                    <div>
                                                        <dt>Capabilities</dt>
                                                        <dd>
                                                            {item().capabilities.join(
                                                                ", ",
                                                            )}
                                                        </dd>
                                                    </div>
                                                </Show>
                                                <Show when={item().installHint}>
                                                    <div>
                                                        <dt>Install</dt>
                                                        <dd>
                                                            {item().installHint}
                                                        </dd>
                                                    </div>
                                                </Show>
                                            </dl>
                                        </aside>
                                    )}
                                </Show>
                            </div>
                        </section>
                    </div>
                );
            }}
        </Show>
    );

    onMount(() => {
        const measureCellWidth = () => {
            const viewport =
                editorBody.querySelector<HTMLElement>(".code-viewport");
            if (!viewport) return;
            // Measure DOM text in the same font/shaping context as the code.
            // WebKit's DOM advances can differ from canvas at fractional sizes.
            const probe = document.createElement("span");
            probe.style.cssText =
                "position:absolute;visibility:hidden;pointer-events:none;white-space:pre";
            // Reconsider the configured font after every font-load event.
            // Some WebKit/fontconfig combinations substitute a proportional
            // font for an unavailable named family before reaching monospace.
            viewport.style.removeProperty("font-family");
            viewport.append(probe);
            const advance = (character: string) => {
                probe.textContent = character.repeat(100);
                return probe.getBoundingClientRect().width / 100;
            };
            let width = advance("M");
            if (Math.abs(width - advance("i")) > 0.01) {
                viewport.style.fontFamily = "monospace";
                width = advance("M");
            }
            probe.remove();
            setCellWidth(width || FALLBACK_CELL_WIDTH);
            syncDimensions();
        };
        measureCellWidth();
        // A font loaded after mount must update text, hit-testing and overlays together.
        let disposed = false;
        void document.fonts?.ready.then(() => {
            if (!disposed) measureCellWidth();
        });
        document.fonts?.addEventListener("loadingdone", measureCellWidth);
        window.addEventListener("keydown", handleKeyDown, { capture: true });
        window.addEventListener("paste", handlePaste);
        window.addEventListener("copy", handleCopy);
        window.addEventListener("cut", handleCut);
        const restoreInputFocus = () => {
            // Switching from the child webview to its toolbar focuses the main
            // webview before WebKit assigns focus to the clicked control. Wait
            // for that transition so we do not immediately steal focus back.
            queueMicrotask(() => {
                if (
                    !pendingExit() &&
                    !isGuiNativeControl(document.activeElement, inputSink)
                )
                    focusPrimaryInput();
            });
        };
        window.addEventListener("focus", restoreInputFocus);
        const updateCompactDocks = (event: MediaQueryListEvent) =>
            setCompactDocks(event.matches);
        compactDockQuery?.addEventListener("change", updateCompactDocks);
        editorBody.addEventListener("wheel", handleWheel, { passive: false });
        const observer = new ResizeObserver(() => {
            syncDimensions();
            measureCursorAnchor();
        });
        observer.observe(editorBody);
        // Docks opening or closing reflow the panes without resizing the body.
        const paneTree = editorBody.querySelector(".pane-tree");
        if (paneTree) observer.observe(paneTree);
        let unlistenMenu: (() => void) | undefined;
        let unlistenClose: (() => void) | undefined;
        let unlistenBrowserKey: (() => void) | undefined;
        if (native) {
            void listen<string>("ovim://menu-action", (event) =>
                performMenuAction(event.payload),
            ).then((unlisten) => {
                unlistenMenu = unlisten;
            });
            void listen<string>("ovim://close-requested", (event) =>
                requestExit(event.payload === "quit" ? "quit" : "close"),
            ).then((unlisten) => {
                unlistenClose = unlisten;
            });
            void listen<BrowserKeyEvent>("ovim://browser-key", (event) =>
                performBrowserKey(event.payload),
            ).then((unlisten) => {
                unlistenBrowserKey = unlisten;
            });
            void browserWorkbench
                .subscribe()
                .catch((reason) => setError(String(reason)));
            const snapshots = new Channel<GuiSnapshot>();
            snapshots.onmessage = accept;
            lastDimensions = dimensions();
            const terminals = new Channel<{ command: string | null }>();
            terminals.onmessage = (request) =>
                openTerminal(request.command ?? undefined);
            void invoke("gui_subscribe", {
                ...lastDimensions,
                onEvent: snapshots,
                onTerminalRequest: terminals,
            }).catch((reason) => setError(String(reason)));
        }
        restoreInputFocus();
        onCleanup(() => {
            disposed = true;
            document.fonts?.removeEventListener(
                "loadingdone",
                measureCellWidth,
            );
            window.removeEventListener("keydown", handleKeyDown, {
                capture: true,
            });
            window.removeEventListener("paste", handlePaste);
            window.removeEventListener("copy", handleCopy);
            window.removeEventListener("cut", handleCut);
            window.removeEventListener("focus", restoreInputFocus);
            compactDockQuery?.removeEventListener("change", updateCompactDocks);
            editorBody.removeEventListener("wheel", handleWheel);
            observer.disconnect();
            unlistenMenu?.();
            unlistenClose?.();
            unlistenBrowserKey?.();
        });
    });

    return (
        <main
            class="app"
            classList={{ "walkthrough-open": Boolean(walkthrough()) }}
            style={themeVars()}
        >
            <header
                class="titlebar"
                data-tauri-drag-region
                onDblClick={(event) => {
                    if ((event.target as Element).closest(".window-actions"))
                        return;
                    void windowAction("toggle-maximize");
                }}
            >
                <div class="brand" data-tauri-drag-region>
                    <span class="brand-mark">O</span>
                    <span>ovim</span>
                </div>
                <div class="window-title" data-tauri-drag-region>
                    <span title={view().filePath || view().fileName}>
                        {view().fileName}
                        {view().modified ? " •" : ""}
                    </span>
                    <span class="title-project">— {view().projectName}</span>
                </div>
                <div class="window-actions">
                    <IconButton
                        icon="minimize"
                        label="Minimize"
                        onClick={() => void windowAction("minimize")}
                    />
                    <IconButton
                        icon="maximize"
                        label="Maximize or restore"
                        onClick={() => void windowAction("toggle-maximize")}
                    />
                    <IconButton
                        class="window-close"
                        icon="close"
                        label="Close"
                        onClick={() => void windowAction("close")}
                    />
                </div>
            </header>

            <section
                class="workbench"
                classList={{
                    "active-explorer-dock": activeDock() === "explorer",
                    "active-context-dock": activeDock() === "context",
                    "context-collapsed": contextDockHidden(),
                }}
            >
                <nav class="activity-bar" aria-label="Primary navigation">
                    <div class="activity-main">
                        <IconButton
                            icon="explorer"
                            label="Explorer"
                            shortcut="-"
                            selected={
                                Boolean(view().fileTree) &&
                                activeDock() === "explorer"
                            }
                            onClick={toggleExplorer}
                        />
                        <IconButton
                            icon="search"
                            label="Search project"
                            shortcut="Space S G"
                            onClick={() => runEditorShortcut(" sg")}
                        />
                        <IconButton
                            icon="terminal"
                            label="Terminal"
                            shortcut={macos ? "Cmd+Shift+T" : "Ctrl+Shift+T"}
                            selected={
                                terminalDockOpen() &&
                                activeDock() === "context" &&
                                activeContextPanel() === "terminal"
                            }
                            onClick={toggleTerminal}
                        />
                        <IconButton
                            icon="ai-spark"
                            label="AI chat"
                            shortcut="Space Space"
                            selected={
                                Boolean(view().aiChat) &&
                                activeDock() === "context"
                            }
                            onClick={activateAiChat}
                        />
                    </div>
                    <IconButton
                        icon="settings"
                        label="Settings"
                        shortcut=":set"
                        onClick={() => runEditorShortcut(":set")}
                    />
                </nav>

                <Show when={view().fileTree}>
                    {(tree) => (
                        <FileExplorer
                            tree={tree()}
                            width={explorerWidth()}
                            reservedWidth={contextDockWidth()}
                            onWidthChange={setExplorerWidth}
                            active={activeDock() === "explorer"}
                            onSelect={(index, activate) => {
                                void mutate("gui_select_file_tree", {
                                    index,
                                    activate,
                                });
                                queueMicrotask(focusEditorInput);
                            }}
                        />
                    )}
                </Show>

                <section class="editor-stack">
                    <WorkbenchTabStrip
                        native={native}
                        sourceTabs={view().tabs}
                        tabs={workbenchTabs()}
                        selection={workbenchSelection()}
                        browserState={browserState()}
                        browserOpening={browserOpening()}
                        canRestoreBrowser={browserWorkbench.canRestore()}
                        onSelect={selectWorkbenchTab}
                        onSourceFocus={() => queueMicrotask(focusEditorInput)}
                        onCloseSource={(tab) => void closeSourceTab(tab)}
                        onCloseBrowser={(sessionId) =>
                            void closeBrowserSession(sessionId).catch(
                                (reason) => setError(String(reason)),
                            )
                        }
                        onNewBrowser={() => void openBrowserSession()}
                        onRestoreBrowser={() =>
                            performBrowserKey({ intent: "restore_tab" })
                        }
                        onNavigate={handleTabNavigation}
                    />

                    <div class="breadcrumbs">
                        <Show
                            when={workbenchView() === "browser"}
                            fallback={
                                <>
                                    <For each={breadcrumbs()}>
                                        {(part, index) => (
                                            <>
                                                <span>{part}</span>
                                                <Show
                                                    when={
                                                        index() <
                                                        breadcrumbs().length - 1
                                                    }
                                                >
                                                    <Icon
                                                        name="chevron-right"
                                                        size={16}
                                                        tone="muted"
                                                    />
                                                </Show>
                                            </>
                                        )}
                                    </For>
                                    <For each={view().symbolBreadcrumbs}>
                                        {(symbol) => (
                                            <>
                                                <Icon
                                                    name="chevron-right"
                                                    size={16}
                                                    tone="muted"
                                                />
                                                <span
                                                    class="symbol-crumb"
                                                    data-kind={symbol.kind}
                                                >
                                                    {symbol.name}
                                                </span>
                                            </>
                                        )}
                                    </For>
                                    <Show when={view().readOnly}>
                                        <span class="readonly">read only</span>
                                    </Show>
                                </>
                            }
                        >
                            <span>Ovim</span>
                            <Icon name="chevron-right" size={16} tone="muted" />
                            <span>
                                {activeBrowser()
                                    ? browserTabTitle(activeBrowser()!)
                                    : "Browser"}
                            </span>
                        </Show>
                    </div>

                    <div
                        id="editor-surface"
                        class="editor-body"
                        classList={{
                            "vector-view-active":
                                activeStrok() && workbenchView() === "vector",
                            "browser-view-active":
                                workbenchView() === "browser",
                        }}
                        ref={editorBody!}
                    >
                        <Show
                            when={activeStrok() && workbenchView() === "vector"}
                        >
                            <section
                                class="vector-workbench"
                                aria-label="Strøk vector preview"
                            >
                                <header class="vector-toolbar">
                                    <div>
                                        <strong>{view().fileName}</strong>
                                        <span>in-memory Strøk preview</span>
                                    </div>
                                    <button
                                        type="button"
                                        data-gui-native-control
                                        disabled={vectorPreviewLoading()}
                                        onClick={() =>
                                            setVectorRefresh(
                                                (revision) => revision + 1,
                                            )
                                        }
                                    >
                                        {vectorPreviewLoading()
                                            ? "Rendering…"
                                            : "Refresh"}
                                    </button>
                                </header>
                                <div class="vector-canvas">
                                    <Show
                                        when={vectorPreview()}
                                        fallback={
                                            <p class="vector-state">
                                                {vectorPreviewLoading()
                                                    ? "Rendering with Strøk…"
                                                    : vectorPreviewError() ||
                                                      "Open the Vector tab to render this document."}
                                            </p>
                                        }
                                    >
                                        {(preview) => (
                                            <img
                                                src={preview().dataUrl}
                                                width={preview().width}
                                                height={preview().height}
                                                alt={`Rendered preview of ${preview().fileName}`}
                                            />
                                        )}
                                    </Show>
                                    <Show
                                        when={
                                            vectorPreviewError() &&
                                            vectorPreview()
                                        }
                                    >
                                        <p class="vector-error" role="alert">
                                            {vectorPreviewError()}
                                        </p>
                                    </Show>
                                </div>
                                <form
                                    class="vector-feedback"
                                    onSubmit={(event) => {
                                        event.preventDefault();
                                        void addVectorFeedbackToChat();
                                    }}
                                >
                                    <label for="vector-feedback-input">
                                        Review with the agent
                                    </label>
                                    <textarea
                                        id="vector-feedback-input"
                                        data-gui-native-control
                                        maxLength={8 * 1024}
                                        value={vectorFeedback()}
                                        placeholder="What should change in this vector?"
                                        onInput={(event) => {
                                            setVectorFeedback(
                                                event.currentTarget.value,
                                            );
                                            setVectorFeedbackStatus("");
                                        }}
                                    />
                                    <button
                                        type="submit"
                                        data-gui-native-control
                                        disabled={!vectorFeedback().trim()}
                                    >
                                        Add to agent chat
                                    </button>
                                    <Show when={vectorFeedbackStatus()}>
                                        <small role="status">
                                            {vectorFeedbackStatus()}
                                        </small>
                                    </Show>
                                </form>
                            </section>
                        </Show>
                        <BrowserPanel
                            native={native}
                            active={workbenchView() === "browser"}
                            session={activeBrowser()}
                            addressFocusRequest={browserAddressFocusRequest()}
                            obscured={Boolean(
                                pendingExit() ||
                                browserCommandRequest() ||
                                view().picker ||
                                view().lspManager ||
                                view().searchReplace,
                            )}
                            onNavigate={navigateBrowserSession}
                            onToolbar={runBrowserToolbar}
                            onClose={closeBrowserSession}
                            onVimKeysChange={setBrowserVimKeys}
                        />
                        <SurfaceCommandLine
                            active={Boolean(browserCommandRequest())}
                            requestSerial={browserCommandRequest()?.serial ?? 0}
                            surface="browser"
                            completions={BROWSER_COMMAND_NAMES}
                            onExecute={executeBrowserCommand}
                            onDismiss={dismissBrowserCommand}
                        />
                        <textarea
                            ref={inputSink!}
                            class="input-sink"
                            style={cursorCellStyle()}
                            aria-label="Ovim editor input"
                            aria-multiline="true"
                            autocomplete="off"
                            autocapitalize="off"
                            spellcheck={false}
                            onCompositionStart={handleCompositionStart}
                            onCompositionUpdate={handleCompositionUpdate}
                            onCompositionEnd={handleCompositionEnd}
                            onInput={handleTextInput}
                        />
                        <Show when={composition()}>
                            {(text) => (
                                <span
                                    class="ime-preview"
                                    style={cursorCellStyle()}
                                >
                                    {text()}
                                </span>
                            )}
                        </Show>
                        <div
                            class="editor-content"
                            classList={{
                                "has-problems":
                                    Boolean(view().problems) &&
                                    !view().dashboard,
                            }}
                        >
                            <div class="primary-content">
                                <div class="pane-tree">
                                    <Show
                                        when={!view().dashboard}
                                        fallback={
                                            <Dashboard
                                                send={runEditorShortcut}
                                                version={version}
                                            />
                                        }
                                    >
                                        <PaneTree node={view().layout} />
                                    </Show>
                                </div>
                                <SideDock />
                            </div>
                            <Show when={!view().dashboard}>
                                <ProblemPanel />
                            </Show>
                        </div>

                        <Show when={walkthrough()}>
                            {(active) => (
                                <CodeWalkthrough
                                    walkthrough={active()}
                                    restoreFocus={focusPrimaryInput}
                                    onPosition={(current, rows) =>
                                        void mutate(
                                            "gui_position_walkthrough",
                                            { current, rows },
                                        )
                                    }
                                    onKey={(key) =>
                                        void sendKey({
                                            key,
                                            shift: false,
                                            control: false,
                                            alt: false,
                                            meta: false,
                                        })
                                    }
                                />
                            )}
                        </Show>

                        <Show
                            when={
                                !view().aiChat ? view().completion : undefined
                            }
                        >
                            {(menu) => (
                                <div
                                    class="completion-popover"
                                    role="listbox"
                                    aria-label="Code completions"
                                    style={inlineOverlayStyle(
                                        view().cursor.line,
                                        view().cursor.displayColumn,
                                        COMPLETION_WIDTH,
                                        Math.min(
                                            290,
                                            Math.max(
                                                34,
                                                menu().items.length * 34,
                                            ),
                                        ),
                                    )}
                                >
                                    <For
                                        each={menu().items}
                                        fallback={
                                            <p class="panel-empty compact">
                                                No completions available
                                            </p>
                                        }
                                    >
                                        {(item) => (
                                            <button
                                                type="button"
                                                role="option"
                                                aria-selected={
                                                    item.index ===
                                                    menu().selected
                                                }
                                                class="completion-item"
                                                classList={{
                                                    selected:
                                                        item.index ===
                                                        menu().selected,
                                                    deprecated:
                                                        !!item.deprecated,
                                                }}
                                                onPointerEnter={() =>
                                                    void mutate(
                                                        "gui_select_completion",
                                                        {
                                                            index: item.index,
                                                            activate: false,
                                                        },
                                                    )
                                                }
                                                onClick={() => {
                                                    void mutate(
                                                        "gui_select_completion",
                                                        {
                                                            index: item.index,
                                                            activate: true,
                                                        },
                                                    );
                                                    queueMicrotask(
                                                        focusEditorInput,
                                                    );
                                                }}
                                            >
                                                <span
                                                    class={`completion-kind kind-${item.kindClass ?? "other"}`}
                                                    title={item.kind}
                                                    aria-hidden="true"
                                                >
                                                    {item.kindGlyph ?? "·"}
                                                </span>
                                                <span class="completion-label">
                                                    <MatchedLabel
                                                        label={item.label}
                                                        matched={
                                                            item.matched ?? []
                                                        }
                                                    />
                                                    <Show when={item.detail}>
                                                        <em class="completion-detail">
                                                            {item.detail}
                                                        </em>
                                                    </Show>
                                                </span>
                                                <small class="completion-description">
                                                    {item.description}
                                                </small>
                                            </button>
                                        )}
                                    </For>
                                    <Show
                                        when={
                                            (menu().total ?? 0) >
                                            menu().items.length
                                        }
                                    >
                                        <div class="completion-count">
                                            {menu().selected + 1} /{" "}
                                            {menu().total}
                                        </div>
                                    </Show>
                                </div>
                            )}
                        </Show>

                        <Show
                            when={
                                !view().aiChat
                                    ? view().completion?.documentation
                                    : undefined
                            }
                        >
                            {(documentation) => (
                                <aside
                                    class="completion-docs"
                                    aria-label="Completion documentation"
                                    style={completionDocsStyle(
                                        view().cursor.line,
                                        view().cursor.displayColumn,
                                    )}
                                >
                                    <Markdown text={documentation()} />
                                </aside>
                            )}
                        </Show>

                        <Show
                            when={
                                !view().aiChat
                                    ? view().signatureHelp
                                    : undefined
                            }
                        >
                            {(signature) => (
                                <section
                                    class="signature-popover"
                                    role="tooltip"
                                    aria-label="Parameter hints"
                                    style={signatureOverlayStyle(
                                        signature().line,
                                        signature().displayColumn,
                                        signature().documentation ? 2 : 1,
                                    )}
                                >
                                    <div class="signature-label">
                                        <span>{signature().before}</span>
                                        <strong class="signature-active">
                                            {signature().active}
                                        </strong>
                                        <span>{signature().after}</span>
                                        <Show
                                            when={
                                                signature().signatureCount > 1
                                            }
                                        >
                                            <em class="signature-count">
                                                {signature().signatureIndex + 1}
                                                /{signature().signatureCount}
                                            </em>
                                        </Show>
                                    </div>
                                    <Show when={signature().documentation}>
                                        {(doc) => (
                                            <div class="signature-doc">
                                                {doc().split("\n")[0]}
                                            </div>
                                        )}
                                    </Show>
                                </section>
                            )}
                        </Show>

                        <Show when={!view().aiChat ? view().hover : undefined}>
                            {(hover) => (
                                <section
                                    class="hover-popover"
                                    aria-label="Documentation"
                                    style={inlineOverlayStyle(
                                        hover().line ?? view().cursor.line,
                                        hover().displayColumn ??
                                            view().cursor.displayColumn,
                                        520,
                                        340,
                                    )}
                                >
                                    <div class="popover-label">
                                        Documentation
                                    </div>
                                    <Markdown text={hover().content} />
                                </section>
                            )}
                        </Show>

                        <Show when={!view().aiChat ? view().picker : undefined}>
                            {(picker) => (
                                <div class="overlay-shade">
                                    <section
                                        ref={(element) =>
                                            queueMicrotask(() =>
                                                element.focus({
                                                    preventScroll: true,
                                                }),
                                            )
                                        }
                                        class="picker"
                                        classList={{
                                            "with-preview":
                                                picker().showsPreview,
                                        }}
                                        role="dialog"
                                        aria-labelledby="picker-title"
                                        data-gui-core-dialog
                                        tabIndex={-1}
                                        onKeyDown={(event) =>
                                            void trapDialogFocus(
                                                event,
                                                event.currentTarget,
                                            )
                                        }
                                    >
                                        <header>
                                            <Icon name="search" />
                                            <span id="picker-title">
                                                {picker().query ||
                                                    picker().title}
                                            </span>
                                            <kbd>esc</kbd>
                                        </header>
                                        <Show when={picker().fileFilter}>
                                            <div class="picker-filter">
                                                in{" "}
                                                <strong>
                                                    {picker().fileFilter}
                                                </strong>
                                            </div>
                                        </Show>
                                        <div
                                            class="picker-results"
                                            role="listbox"
                                            aria-label="Command results"
                                        >
                                            <For
                                                each={picker().items}
                                                fallback={
                                                    <p class="panel-empty compact">
                                                        No matching results
                                                    </p>
                                                }
                                            >
                                                {(item) => (
                                                    <button
                                                        type="button"
                                                        role="option"
                                                        aria-selected={
                                                            item.index ===
                                                            picker().selected
                                                        }
                                                        classList={{
                                                            selected:
                                                                item.index ===
                                                                picker()
                                                                    .selected,
                                                        }}
                                                        onClick={() =>
                                                            void mutate(
                                                                "gui_select_picker",
                                                                {
                                                                    index: item.index,
                                                                },
                                                            ).finally(
                                                                focusEditorInput,
                                                            )
                                                        }
                                                    >
                                                        <span class="picker-icon">
                                                            <Icon
                                                                name="file"
                                                                size={16}
                                                            />
                                                        </span>
                                                        <span class="picker-copy">
                                                            <strong>
                                                                <For
                                                                    each={pickerChars(
                                                                        item.display,
                                                                        item.matched,
                                                                    )}
                                                                >
                                                                    {(part) => (
                                                                        <span
                                                                            classList={{
                                                                                matched:
                                                                                    part.matched,
                                                                            }}
                                                                        >
                                                                            {
                                                                                part.char
                                                                            }
                                                                        </span>
                                                                    )}
                                                                </For>
                                                            </strong>
                                                            <small>
                                                                {item.detail ||
                                                                    item.location}
                                                            </small>
                                                        </span>
                                                    </button>
                                                )}
                                            </For>
                                        </div>
                                        <Show when={picker().showsPreview}>
                                            <PickerPreview
                                                preview={picker().preview}
                                                hasSelection={
                                                    picker().total > 0
                                                }
                                                syntax={view().theme.syntax}
                                            />
                                        </Show>
                                        <footer>
                                            <span>
                                                {picker().total}{" "}
                                                {picker().total === 1
                                                    ? "result"
                                                    : "results"}
                                            </span>
                                            <span>
                                                <kbd>↑↓</kbd> navigate{" "}
                                                <kbd>↵</kbd> open
                                            </span>
                                        </footer>
                                    </section>
                                </div>
                            )}
                        </Show>
                        <LspOverlay />
                        <SearchReplaceOverlay />
                    </div>

                    <div class="message-line">
                        <Show
                            when={
                                workbenchView() === "source"
                                    ? view().prompt
                                    : undefined
                            }
                            fallback={
                                <span
                                    class="message"
                                    role={error() ? "alert" : "status"}
                                    aria-live={error() ? "assertive" : "polite"}
                                    aria-atomic="true"
                                >
                                    {error() ||
                                        view().statusMessage ||
                                        view().lspStatus}
                                </span>
                            }
                        >
                            {(prompt) => {
                                // `cursor` is a UTF-8 byte offset from core.
                                const parts = createMemo(() =>
                                    splitAtUtf8Offset(
                                        prompt().text,
                                        prompt().cursor,
                                    ),
                                );
                                return (
                                    <div class="prompt">
                                        <b>{prompt().prefix}</b>
                                        <span>{parts()[0]}</span>
                                        <i />
                                        <span>{parts()[1]}</span>
                                    </div>
                                );
                            }}
                        </Show>
                        <Show when={!connected()}>
                            <span
                                class="connecting"
                                role="status"
                                aria-live="polite"
                            >
                                connecting…
                            </span>
                        </Show>
                    </div>

                    <footer class="statusbar">
                        <div class="mode-chip">
                            {browserCommandRequest()
                                ? "COMMAND · BROWSER"
                                : workbenchView() === "browser"
                                  ? "BROWSER"
                                  : workbenchView() === "vector"
                                    ? "VECTOR"
                                    : view().mode}
                        </div>
                        <Show when={view().recording}>
                            {(register) => (
                                <div
                                    class="recording-chip"
                                    role="status"
                                    title={`Recording macro into register ${register()} (press q to stop)`}
                                >
                                    recording @{register()}
                                </div>
                            )}
                        </Show>
                        <div class="status-left">
                            <Show when={view().gitBranch}>
                                <span>
                                    <Icon name="source-control" />
                                    {view().gitBranch}
                                </span>
                            </Show>
                            <span
                                class="git-counts"
                                role="img"
                                aria-label={`${view().gitChanges.added} added, ${view().gitChanges.modified} modified, ${view().gitChanges.removed} removed`}
                            >
                                <b>+{view().gitChanges.added}</b>
                                <i>~{view().gitChanges.modified}</i>
                                <em>−{view().gitChanges.removed}</em>
                            </span>
                            <span
                                classList={{
                                    has: view().diagnostics.errors > 0,
                                }}
                                class="problems"
                                role="img"
                                aria-label={`${view().diagnostics.errors} errors, ${view().diagnostics.warnings} warnings`}
                            >
                                <Icon name="status-error" tone="error" />
                                {view().diagnostics.errors}
                                <Icon name="status-warning" tone="warning" />
                                {view().diagnostics.warnings}
                            </span>
                        </div>
                        <div class="status-right">
                            <span
                                class="status-language"
                                title={"Language: " + view().language}
                            >
                                {view().language}
                            </span>
                            <span
                                class="status-encoding"
                                title={"Encoding: " + view().encoding}
                            >
                                {view().encoding}
                            </span>
                            <span
                                class="status-line-ending"
                                title={"Line ending: " + view().lineEnding}
                            >
                                {view().lineEnding}
                            </span>
                            <span
                                class="status-indentation"
                                title={
                                    (view().expandTab ? "Spaces" : "Tabs") +
                                    ", width " +
                                    view().tabWidth
                                }
                            >
                                {view().expandTab ? "Spaces" : "Tabs"}:{" "}
                                {view().tabWidth}
                            </span>
                            <Show when={view().wrap}>
                                <span class="status-wrap" title="Line wrap on">
                                    Wrap
                                </span>
                            </Show>
                            <span
                                class="status-cursor"
                                title={
                                    "Line " +
                                    (view().cursor.line + 1) +
                                    " of " +
                                    view().totalLines +
                                    ", column " +
                                    (view().cursor.column + 1)
                                }
                            >
                                {view().cursor.line + 1}:
                                {view().cursor.column + 1}
                            </span>
                        </div>
                    </footer>
                </section>
            </section>
            <Show when={pendingExit()}>
                {(kind) => (
                    <div class="exit-confirmation-layer">
                        <section
                            class="exit-confirmation"
                            role="dialog"
                            aria-modal="true"
                            aria-labelledby="exit-confirmation-title"
                            data-gui-core-dialog
                            tabIndex={-1}
                            ref={(dialog) =>
                                queueMicrotask(() =>
                                    dialog.focus({ preventScroll: true }),
                                )
                            }
                            onKeyDown={(event) => {
                                if (event.key === "Escape") {
                                    event.preventDefault();
                                    setPendingExit();
                                    queueMicrotask(focusPrimaryInput);
                                    return;
                                }
                                void trapDialogFocus(
                                    event,
                                    event.currentTarget,
                                );
                            }}
                        >
                            <small>
                                {kind() === "quit"
                                    ? "Quit Ovim"
                                    : "Close window"}
                            </small>
                            <h2 id="exit-confirmation-title">
                                {view().hasUnsavedChanges
                                    ? "Save changes before leaving?"
                                    : "Quit Ovim?"}
                            </h2>
                            <p>
                                {view().hasUnsavedChanges
                                    ? "Unsaved changes exist in one or more buffers."
                                    : "The current editing session will end."}
                            </p>
                            <footer>
                                <button
                                    type="button"
                                    onClick={() => {
                                        setPendingExit();
                                        queueMicrotask(focusPrimaryInput);
                                    }}
                                >
                                    Cancel
                                </button>
                                <Show when={view().hasUnsavedChanges}>
                                    <button
                                        type="button"
                                        onClick={() => void saveAndExit()}
                                    >
                                        Save All and{" "}
                                        {kind() === "quit" ? "Quit" : "Close"}
                                    </button>
                                </Show>
                                <button
                                    type="button"
                                    class="danger"
                                    onClick={discardAndExit}
                                >
                                    {view().hasUnsavedChanges
                                        ? `${kind() === "quit" ? "Quit" : "Close"} Without Saving`
                                        : "Quit"}
                                </button>
                            </footer>
                        </section>
                    </div>
                )}
            </Show>
            <div class="minimum-window-notice" role="status">
                <Icon name="maximize" size={20} />
                <b>More room required</b>
                <span>Expand the window to at least 720 × 560.</span>
            </div>
        </main>
    );
}

function Dashboard(props: {
    send: (keys: string) => Promise<void>;
    version: string;
}) {
    const shortcuts = [
        [" sf", "Find a file"],
        [" sg", "Search the project"],
        ["  ", "Open AI chat"],
        [" tn", "Run nearest test"],
        [" ca", "Code actions"],
        ["gd", "Jump to definition"],
        ["K", "Hover docs"],
    ];
    return (
        <section class="dashboard">
            <div class="dashboard-logo">
                <span>O</span>
                <div>
                    <strong>ovim</strong>
                    <small>oxidized, now native</small>
                </div>
            </div>
            <div class="dashboard-rule" />
            <div class="dashboard-shortcuts">
                <For each={shortcuts}>
                    {([keys, label]) => (
                        <button
                            type="button"
                            onClick={() => void props.send(keys)}
                        >
                            <kbd>{keys.replaceAll(" ", "␠")}</kbd>
                            <span>{label}</span>
                        </button>
                    )}
                </For>
            </div>
            <p>
                Vim semantics · tree-sitter · LSP · AI <b>v{props.version}</b>
            </p>
        </section>
    );
}

export default App;
