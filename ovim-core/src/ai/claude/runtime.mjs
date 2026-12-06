import { startEditorMcp } from "./editor-mcp.mjs";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { realpathSync } from "node:fs";

/** Translate SDK events, never execute tools or call Anthropic APIs here. */
export async function runTurn(request, query, emit, ask, signal) {
    // Claude can ask for permissions for parallel tools. Present one question
    // at a time while preserving all callbacks and their cancellation signals.
    let permissionTail = Promise.resolve();
    // Core resolves and validates the provider's mode before starting this
    // transport. Require that explicit selection instead of choosing a second
    // default here; Claude's SDK owns validation of its runtime options.
    if (typeof request.permissionMode !== "string" || !request.permissionMode.trim())
        throw new Error("Missing Claude permission mode");
    const permissionMode = request.permissionMode;
    const options = {
        cwd: request.cwd,
        pathToClaudeCodeExecutable: request.executable,
        systemPrompt: { type: "preset", preset: "claude_code", append:
            "You are assisting the user in Ovim. Editor snapshots are context at the time supplied, and unsaved buffer content can differ from disk. Use mcp__ovim__workspace_context to refresh the current file, cursor, selection, diagnostics and latest test results when needed. After the user runs tests, retrieve their status, failure messages, source locations and output through this tool before diagnosing the failure. Use mcp__ovim__open_file to show relevant existing code to the user; for a file outside the workspace it asks the user first. Use mcp__ovim__explain_with_codebase for a finished, focused interactive walkthrough; follow its page guidance and wait for completion or dismissal. These editor tools do not grant filesystem writes, and reach outside the current workspace only through open_file after the user approves. Continue to use Claude Code's normal tools and permission rules for implementation."
        },
        ...(request.editorMcp ? { mcpServers: { ovim: request.editorMcp } } : {}),
        // The SDK skips Claude Code's folder-trust dialog, so repository
        // settings (hooks, permission rules) load only when core reports that
        // Claude already trusts this editable workspace. Anything else, and
        // every query, gets user settings alone.
        settingSources:
            request.allowEdits && request.projectSettings === true
                ? ["user", "project", "local"]
                : ["user"],
        permissionMode,
        ...(permissionMode === "bypassPermissions"
            ? { allowDangerouslySkipPermissions: true }
            : {}),
        includePartialMessages: true,
        abortController: request.abortController,
        ...(request.model !== "default" ? { model: request.model } : {}),
        ...(request.effort ? { effort: request.effort } : {}),
        ...(request.resume ? { resume: request.resume } : {}),
        // Query mode is genuinely read-only, including configured MCP tools.
        ...(!request.allowEdits
            ? {
                  tools: ["Read", "Glob", "Grep"],
                  // Only our navigation/context server is available in a query.
                  // User-configured MCP servers may have write tools.
                  strictMcpConfig: true,
              }
            : {}),
        canUseTool: async (name, input, context) => {
            const predecessor = permissionTail;
            let release;
            permissionTail = new Promise((resolve) => {
                release = resolve;
            });
            await predecessor;
            try {
                if (context.signal.aborted)
                    return { behavior: "deny", message: "Cancelled" };
                const answer = await ask(
                    {
                        type: "permission",
                        name,
                        input,
                        reason:
                            context.title ||
                            context.decisionReason ||
                            "Claude Code requests permission",
                    },
                    context.signal,
                );
                if (!answer.allow)
                    return { behavior: "deny", message: "Denied by the user" };
                // Do not turn Ovim's 'allow chat' shortcut into persistent Claude
                // permission changes. Every response applies to this call only.
                return {
                    behavior: "allow",
                    updatedInput: answer.input || input,
                };
            } finally {
                release();
            }
        },
    };
    async function* prompt() {
        yield {
            type: "user",
            session_id: "",
            parent_tool_use_id: null,
            message: { role: "user", content: request.content },
        };
    }
    const session = query({ prompt: prompt(), options });
    let streamedText = false;
    let streamedThinking = false;
    let emittedTextSinceTool = false;
    let completed = false;
    const seenToolIds = new Set();
    const completedToolIds = new Set();
    const compactStatus = (text) => {
        const clean = String(text ?? "").replace(/\s+/g, " ").trim();
        return clean.length > 72 ? `${clean.slice(0, 71)}…` : clean;
    };
    const summarizeNestedTool = (name, input) => {
        const args = input && typeof input === "object" && !Array.isArray(input) ? input : {};
        if (name === "Bash") return compactStatus(args.description || args.command || "Bash");
        if (name === "Read" || name === "Edit" || name === "MultiEdit" || name === "Write") {
            const file = typeof args.file_path === "string" ? args.file_path.split(/[\\/]/).filter(Boolean).slice(-2).join("/") : "";
            return compactStatus(file ? `${name} ${file}` : name);
        }
        if (name === "Grep" || name === "Glob") {
            return compactStatus(args.pattern ? `${name} ${args.pattern}` : name);
        }
        return compactStatus(args.description || name);
    };
    try {
        for await (const message of session) {
            if (signal.aborted) throw new Error("Cancelled");
            // Subagents have their own message streams; never mix their text or
            // tool blocks into the root reply, but surface lightweight status so
            // long subagent runs stay visibly alive.
            if (message.parent_tool_use_id) {
                if (
                    message.type === "assistant" &&
                    Array.isArray(message.message?.content)
                ) {
                    for (const block of message.message.content) {
                        if (block.type === "tool_use" && block.name) {
                            emit({
                                type: "status",
                                text: `Subagent: ${summarizeNestedTool(block.name, block.input)}`,
                            });
                        }
                    }
                } else if (message.type === "tool_progress" && message.tool_name) {
                    const secs = Math.round(Number(message.elapsed_time_seconds) || 0);
                    emit({
                        type: "status",
                        text:
                            secs > 0
                                ? `Subagent: ${message.tool_name} (${secs}s)`
                                : `Subagent: ${message.tool_name}`,
                    });
                }
                continue;
            }
            if (message.type === "stream_event") {
                const event = message.event;
                if (
                    event?.type === "content_block_start" &&
                    event.content_block?.type === "tool_use" &&
                    event.content_block.name
                ) {
                    emit({
                        type: "status",
                        text: `Preparing ${event.content_block.name}…`,
                    });
                } else if (event?.type === "content_block_delta") {
                    if (event.delta?.type === "text_delta") {
                        streamedText = true;
                        if (event.delta.text) emittedTextSinceTool = true;
                        emit({ type: "text", text: event.delta.text });
                    } else if (event.delta?.type === "thinking_delta") {
                        streamedThinking = true;
                        emit({ type: "thinking", text: event.delta.thinking });
                    }
                }
            } else if (message.type === "tool_progress") {
                if (message.tool_name) {
                    const secs = Math.round(Number(message.elapsed_time_seconds) || 0);
                    emit({
                        type: "status",
                        text:
                            secs > 0
                                ? `Running ${message.tool_name} (${secs}s)…`
                                : `Running ${message.tool_name}…`,
                    });
                }
            } else if (message.type === "system") {
                if (message.subtype === "status" && message.status) {
                    const label =
                        message.status === "compacting"
                            ? "Compacting conversation…"
                            : compactStatus(message.status);
                    if (label) emit({ type: "status", text: label });
                } else if (
                    (message.subtype === "task_started" ||
                        message.subtype === "task_progress") &&
                    message.description
                ) {
                    const label = compactStatus(message.description);
                    if (label) emit({ type: "status", text: label });
                }
            } else if (message.type === "assistant") {
                if (message.error) {
                    const detail = message.message.content
                        .filter((block) => block.type === "text")
                        .map((block) => block.text)
                        .join("\n");
                    throw new Error(
                        `Claude Code: ${message.error}${detail ? ` — ${detail}` : ""}`,
                    );
                }
                for (const block of message.message.content) {
                    if (block.type === "text" && !streamedText) {
                        if (block.text) emittedTextSinceTool = true;
                        emit({ type: "text", text: block.text });
                    }
                    if (block.type === "thinking" && !streamedThinking)
                        emit({ type: "thinking", text: block.thinking });
                    if (block.type === "tool_use") {
                        if (!block.id || seenToolIds.has(block.id)) continue;
                        seenToolIds.add(block.id);
                        emittedTextSinceTool = false;
                        const input =
                            block.input &&
                            typeof block.input === "object" &&
                            !Array.isArray(block.input)
                                ? block.input
                                : {};
                        emit({ type: "message_end" });
                        emit({
                            type: "tool_start",
                            id: block.id,
                            name: block.name,
                            input,
                        });
                    }
                }
                emit({ type: "message_end" });
                streamedText = streamedThinking = false;
            } else if (
                message.type === "user" &&
                Array.isArray(message.message.content)
            ) {
                for (const block of message.message.content) {
                    if (block.type !== "tool_result") continue;
                    if (
                        !block.tool_use_id ||
                        !seenToolIds.has(block.tool_use_id) ||
                        completedToolIds.has(block.tool_use_id)
                    )
                        continue;
                    completedToolIds.add(block.tool_use_id);
                    const content =
                        typeof block.content === "string"
                            ? block.content
                            : JSON.stringify(block.content ?? "");
                    emit({
                        type: "tool_result",
                        id: block.tool_use_id,
                        content,
                        error: Boolean(block.is_error),
                    });
                }
            } else if (message.type === "result") {
                if (message.is_error || message.subtype !== "success") {
                    throw new Error(
                        message.errors?.join("\n") ||
                            message.result ||
                            `Claude Code: ${message.subtype}`,
                    );
                }
                if (!message.session_id)
                    throw new Error("Claude Code returned no session ID");
                if (
                    !emittedTextSinceTool &&
                    typeof message.result === "string" &&
                    message.result.trim().length > 0
                ) {
                    emit({ type: "text", text: message.result });
                    emit({ type: "message_end" });
                }
                emit({ type: "session", id: message.session_id });
                completed = true;
                break;
            }
        }
        if (!completed)
            throw new Error("Claude Code exited without completing the turn");
    } finally {
        session.close();
    }
}

async function main() {
    const lines = createInterface({
        input: process.stdin,
        crlfDelay: Infinity,
    });
    const controller = new AbortController();
    const pending = new Map();
    let editorMcp;
    let nextId = 0;
    let started = false;
    const emit = (event) => process.stdout.write(JSON.stringify(event) + "\n");
    const ask = (event, signal) =>
        new Promise((resolve) => {
            if (signal.aborted) return resolve({ allow: false });
            const id = String(++nextId);
            const abort = () => {
                emit({ type: "permission_cancelled" });
                resolve({ allow: false });
            };
            signal.addEventListener("abort", abort, { once: true });
            pending.set(id, (answer) => {
                signal.removeEventListener("abort", abort);
                resolve(answer);
            });
            emit({ ...event, id });
        });
    lines.on("close", () => controller.abort());
    process.on("SIGTERM", () => controller.abort());
    lines.on("line", async (line) => {
        try {
            const input = JSON.parse(line);
            if (started) {
                if (
                    typeof input.id !== "string" ||
                    (typeof input.allow !== "boolean" && !Object.hasOwn(input, "result"))
                )
                    throw new Error("Invalid permission response");
                const respond = pending.get(input.id);
                if (!respond) throw new Error("Unknown permission response");
                pending.delete(input.id);
                respond(input);
                return;
            }
            started = true;
            const { query } = await import("./sdk.mjs");
            editorMcp = await startEditorMcp((request, signal) => new Promise((resolve, reject) => {
                const id = String(++nextId);
                const abort = () => {
                    emit({type: "editor_cancelled", id});
                    reject(new Error("Editor request cancelled"));
                };
                signal.addEventListener("abort", abort, { once: true });
                pending.set(id, (answer) => {
                    signal.removeEventListener("abort", abort);
                    resolve(answer.result);
                });
                emit({type: "editor_request", id, request});
            }));
            await runTurn(
                { ...input, abortController: controller, editorMcp: editorMcp.config },
                query,
                emit,
                ask,
                controller.signal,
            );
            await editorMcp.close();
            emit({ type: "done" });
            lines.close();
            process.stdin.destroy();
        } catch (error) {
            controller.abort();
            if (editorMcp) await editorMcp.close();
            emit({
                type: "error",
                message: error instanceof Error ? error.message : String(error),
            });
            lines.close();
            process.stdin.destroy();
            process.exitCode = 1;
        }
    });
}

// Node resolves the module path, but argv retains aliases such as macOS's
// /var → /private/var. Compare filesystem identities before deciding to run.
if (process.argv[1] && realpathSync(fileURLToPath(import.meta.url)) === realpathSync(process.argv[1]))
    await main();
