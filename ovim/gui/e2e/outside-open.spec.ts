import { expect, test } from "@playwright/test";

// Claude's open_file for a file outside the workspace waits on the chat's
// approval card. Core owns the wording and the decision; this checks the card
// shows the whole request and that each button sends the matching decision.
const summary = [
    "Claude Code: open_file",
    "Open a file outside the workspace:\n/home/me/notes/plan 🦦.md",
    "Workspace: /home/me/project",
    "The file opens in the editor, where Claude can read it through the editor tools.",
    "Approval applies to this invocation only.",
].join("\n\n");

for (const decision of [
    { button: "Allow once", action: "approve-tool" },
    { button: "Deny", action: "deny-tool" },
]) {
    test(`outside-workspace open_file: ${decision.button}`, async ({
        page,
    }, testInfo) => {
        await page.route(
            "**/node_modules/.vite/deps/@tauri-apps_api_event.js*",
            (route) =>
                route.fulfill({
                    contentType: "application/javascript",
                    body: "export const listen = async () => () => {};",
                }),
        );
        await page.route(
            "**/node_modules/.vite/deps/@tauri-apps_api_core.js*",
            (route) =>
                route.fulfill({
                    contentType: "application/javascript",
                    body: `
import { mockSnapshot } from '/src/mock.ts';
export const isTauri = () => true;
export class Channel {}
window.guiCommands = [];
let emit;
let revision = mockSnapshot.revision;
let chat = {
    ...mockSnapshot.aiChat,
    profile: 'claude_code', model: 'default', externalAgent: true,
    externalQuestion: false, activity: 'waitingToolApproval', waiting: true,
    approval: ${JSON.stringify(summary)}, approvalCanRemember: false,
    setup: undefined, codeExplanation: undefined,
    input: '', inputCursor: 0, pendingImages: [], queuedInputs: [],
};
const publish = () => emit?.({...mockSnapshot, revision: ++revision, aiChat: chat});
export const invoke = async (command, args) => {
    window.guiCommands.push({command, args});
    if (command === 'gui_subscribe') { emit = args.onEvent.onmessage; publish(); }
    if (command === 'gui_ai_policy') { chat = {...chat, approval: undefined}; publish(); }
};`,
                }),
        );
        await page.goto("/");
        const card = page.locator(".approval-card");
        await expect(card).toBeVisible();
        await expect(card).toContainText("/home/me/notes/plan 🦦.md");
        await expect(card).toContainText("Workspace: /home/me/project");
        await expect(
            card.getByRole("button", { name: "Allow and remember" }),
        ).toHaveCount(0);
        await page.screenshot({
            path: testInfo.outputPath("outside-open.png"),
        });
        await card.getByRole("button", { name: decision.button }).click();
        await expect(card).toHaveCount(0);
        const sent = await page.evaluate(() =>
            (
                window as unknown as {
                    guiCommands: {
                        command: string;
                        args: { action?: string };
                    }[];
                }
            ).guiCommands
                .filter((entry) => entry.command === "gui_ai_policy")
                .map((entry) => entry.args.action),
        );
        expect(sent).toEqual([decision.action]);
    });
}
