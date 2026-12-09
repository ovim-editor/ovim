import { expect, test, type Locator, type Page } from "@playwright/test";
import type { GuiDiffDocument, GuiDiffLine } from "../src/types";

const context = (count: number, start: number): GuiDiffLine[] =>
    Array.from({ length: count }, (_, index) => ({
        kind: "context",
        text: `    keep_${start + index}();`,
        oldLine: start + index,
        newLine: start + index,
    }));

const file = (index: number): GuiDiffDocument["files"][number] => ({
    id: `file-${index}`,
    path: `src/file-${index}.ts`,
    status: "modified",
    additions: 1,
    deletions: 1,
    binary: false,
    metadata: [],
    hunks: [
        {
            header: "@@",
            oldStart: 1,
            oldCount: 81,
            newStart: 1,
            newCount: 81,
            lines: [
                ...context(20, 1),
                { kind: "removed", oldLine: 21, text: `old fragment ${index}` },
                { kind: "added", newLine: 21, text: `new fragment ${index}` },
                ...context(60, 22),
            ],
        },
    ],
});

const review: GuiDiffDocument = {
    title: "Diff · keyboard",
    layout: "split",
    managed: true,
    custom: false,
    files: [file(0), file(1), file(2)],
};

async function setup(page: Page, document: GuiDiffDocument) {
    await page.route("**/src/mock.ts", async (route) => {
        const response = await route.fetch();
        await route.fulfill({
            response,
            body: `${await response.text()}
                delete mockSnapshot.aiChat;
                delete mockSnapshot.fileTree;
                mockSnapshot.fileName = ${JSON.stringify(document.title)};
                mockSnapshot.filePath = undefined;
                mockSnapshot.readOnly = true;
                mockSnapshot.mode = 'NORMAL';
                mockSnapshot.panes = [{...mockSnapshot.panes[0], diffReview: ${JSON.stringify(document)}}];`,
        });
    });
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
        window.diffCommands = [];
        let listener;
        export const invoke = async (command, args) => {
            window.diffCommands.push({command, args});
            if (command === 'gui_subscribe') { listener = args.onEvent; listener.onmessage(mockSnapshot); }
        };`,
            }),
    );
    await page.goto("/");
    await expect(page.locator(".flow-diff")).toBeVisible();
    await page.locator(".flow-diff").focus();
}

const scrollTop = (scroller: Locator) =>
    scroller.evaluate((element) => element.scrollTop);

/** Where the cursor row sits inside its scroller, below the pinned heading. */
const cursorPlace = (page: Page) =>
    page.locator(".flow-cursor-row").evaluate((row) => {
        const scroller = row.closest<HTMLElement>(
            ".flow-scroll, .flow-unified-scroll",
        )!;
        const heading =
            scroller.querySelector<HTMLElement>(".flow-file-heading")!;
        const box = row.getBoundingClientRect();
        const view = scroller.getBoundingClientRect();
        return {
            top: box.top - view.top,
            bottom: view.bottom - box.bottom,
            inset: heading.offsetHeight,
            text: row.querySelector(".flow-line-text")?.textContent ?? "",
            pane: scroller.classList.contains("old")
                ? "old"
                : scroller.classList.contains("new")
                  ? "new"
                  : "unified",
        };
    });

for (const layout of ["split", "unified"] as const)
    test(`the keyboard cursor moves through a long diff and stays in view (${layout})`, async ({
        page,
    }) => {
        await setup(page, { ...review, layout });
        const scroller = page.locator(
            layout === "split" ? ".flow-scroll.new" : ".flow-unified-scroll",
        );
        const cursor = page.locator(".flow-cursor-row");
        await expect(cursor).toHaveCount(0);

        // The cursor starts at the top of what is in view.
        await page.keyboard.press("j");
        await expect(cursor).toHaveCount(1);
        expect((await cursorPlace(page)).text).toBe("    keep_2();");
        expect(await scrollTop(scroller)).toBe(0);

        // Walking down scrolls the view once the cursor nears the bottom, and
        // the cursor never slides under the pinned heading or off the end.
        for (let step = 0; step < 45; step++) await page.keyboard.press("j");
        await expect.poll(() => scrollTop(scroller)).toBeGreaterThan(0);
        let place = await cursorPlace(page);
        expect(place.top).toBeGreaterThanOrEqual(place.inset);
        expect(place.bottom).toBeGreaterThanOrEqual(0);
        await expect(cursor).toBeInViewport();
        if (layout === "split")
            await expect
                .poll(() => scrollTop(page.locator(".flow-scroll.old")))
                .toBeGreaterThan(0);

        // A count moves that many lines.
        const before = (await cursorPlace(page)).text;
        await page.keyboard.type("5k");
        const after = (await cursorPlace(page)).text;
        expect(Number(/\d+/.exec(before)![0]) - 5).toBe(
            Number(/\d+/.exec(after)![0]),
        );

        // Half pages keep the cursor at the same height on screen.
        const top = (await cursorPlace(page)).top;
        const scrolled = await scrollTop(scroller);
        await page.keyboard.press("Control+d");
        await expect.poll(() => scrollTop(scroller)).toBeGreaterThan(scrolled);
        expect(Math.abs((await cursorPlace(page)).top - top)).toBeLessThan(2);
        await page.keyboard.press("Control+u");
        await expect.poll(() => scrollTop(scroller)).toBe(scrolled);

        // zt puts the cursor line right under the pinned heading.
        await page.keyboard.type("zt");
        place = await cursorPlace(page);
        expect(Math.abs(place.top - place.inset)).toBeLessThan(2);

        // The ends of the review.
        await page.keyboard.press("G");
        await expect(cursor).toBeInViewport();
        expect((await cursorPlace(page)).text).toBe("    keep_81();");
        await page.keyboard.type("gg");
        await expect.poll(() => scrollTop(scroller)).toBe(0);
        expect((await cursorPlace(page)).text).toBe("    keep_1();");

        // After scrolling away with the wheel the next key brings the cursor
        // back to what is on screen instead of jumping to where it was.
        await scroller.evaluate((element) => {
            element.scrollTop = 2400;
        });
        await expect(cursor).not.toBeInViewport();
        await page.keyboard.press("j");
        await expect(cursor).toBeInViewport();
        place = await cursorPlace(page);
        expect(place.top).toBeGreaterThanOrEqual(place.inset);

        // ]c lands the cursor on the changed line.
        await page.keyboard.type("]c");
        await expect
            .poll(async () => (await cursorPlace(page)).text)
            .toMatch(/^new fragment \d$/);
        await expect(cursor).toBeInViewport();

        await page.screenshot({
            path: test.info().outputPath(`diff-cursor-${layout}.png`),
        });
    });

test("h and l move the cursor between the Before and After panes", async ({
    page,
}) => {
    await setup(page, review);
    await page.keyboard.type("10j");
    expect((await cursorPlace(page)).pane).toBe("new");
    const level = (await cursorPlace(page)).top;
    await page.keyboard.press("h");
    let place = await cursorPlace(page);
    expect(place.pane).toBe("old");
    expect(Math.abs(place.top - level)).toBeLessThan(2);
    await page.keyboard.press("l");
    place = await cursorPlace(page);
    expect(place.pane).toBe("new");
    expect(Math.abs(place.top - level)).toBeLessThan(2);
});

test("o comments on the cursor line and returns the keyboard to the review", async ({
    page,
}) => {
    await setup(page, review);
    await page.keyboard.type("3jo");
    const editor = page.getByRole("textbox", { name: "Diff comment" });
    await expect(editor).toBeFocused();
    await expect(page.locator(".flow-comment-editor label")).toContainText(
        "src/file-0.ts:4",
    );
    await editor.fill("why keep this?");
    await page.keyboard.press("Control+c");
    await expect(editor).toHaveCount(0);
    await expect(page.locator(".flow-diff")).toBeFocused();
    expect(
        await page.evaluate(() =>
            (
                window as unknown as {
                    diffCommands: Array<{ command: string }>;
                }
            ).diffCommands.some(
                (entry) => entry.command === "gui_diff_comment",
            ),
        ),
    ).toBe(false);
    // The cursor is where it was.
    await page.keyboard.press("j");
    expect((await cursorPlace(page)).text).toBe("    keep_5();");
});

test("? shows the key reference over the review", async ({ page }) => {
    await setup(page, review);
    await page.keyboard.press("?");
    const reference = page.getByRole("dialog", { name: "Diff review keys" });
    await expect(reference).toBeVisible();
    await expect(reference).toContainText("Next / previous file");
    const box = (await reference.boundingBox())!;
    const panel = (await page.locator(".flow-diff").boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(panel.x);
    expect(box.x + box.width).toBeLessThanOrEqual(panel.x + panel.width + 1);
    expect(box.y + box.height).toBeLessThanOrEqual(panel.y + panel.height + 1);
    await page.screenshot({
        path: test.info().outputPath("diff-key-reference.png"),
    });
    await page.keyboard.press("Escape");
    await expect(reference).toHaveCount(0);
    await expect(page.locator(".flow-diff")).toBeFocused();
});

test("a page move never skips a line across comments and file headings", async ({
    page,
}) => {
    await setup(page, {
        ...review,
        layout: "unified",
        comments: [30, 34, 60].map((line, index) => ({
            id: index + 1,
            path: "src/file-0.ts",
            line,
            side: "new" as const,
            before: false,
            excerpt: `    keep_${line}();`,
            text: "A saved comment\nthat takes\nseveral lines\nof the page.",
        })),
    });
    const scroller = page.locator(".flow-unified-scroll");
    /** Index of the cursor row and of the first and last row fully shown. */
    const view = () =>
        scroller.evaluate((element) => {
            const rows = Array.from(
                element.querySelectorAll<HTMLElement>(
                    ".flow-code-line, .flow-user-comment",
                ),
            );
            const box = element.getBoundingClientRect();
            const heading = Array.from(
                element.querySelectorAll<HTMLElement>(".flow-file-heading"),
            )
                .filter(
                    (item) => item.getBoundingClientRect().top <= box.top + 1,
                )
                .pop();
            const top = box.top + (heading?.offsetHeight ?? 0);
            const shown = rows.flatMap((row, index) => {
                const rect = row.getBoundingClientRect();
                return rect.top >= top - 1 && rect.bottom <= box.bottom + 1
                    ? [index]
                    : [];
            });
            return {
                rows: rows.length,
                first: shown[0],
                last: shown[shown.length - 1],
                cursor: rows.findIndex((row) =>
                    row.classList.contains("flow-cursor-row"),
                ),
            };
        });

    await page.keyboard.press("j");
    let previous = await view();
    expect(previous.rows).toBe(3 * 82 + 3);
    let pages = 0;
    while (previous.cursor < previous.rows - 1) {
        expect(++pages).toBeLessThan(40);
        await page.keyboard.press("PageDown");
        const next = await view();
        expect(next.cursor).toBeGreaterThan(previous.cursor);
        expect(next.first).toBeLessThanOrEqual(previous.last + 1);
        expect(next.cursor).toBeGreaterThanOrEqual(next.first);
        expect(next.cursor).toBeLessThanOrEqual(next.last);
        previous = next;
    }
    // And back up the same way.
    while (previous.cursor > 0) {
        expect(++pages).toBeLessThan(80);
        await page.keyboard.press("PageUp");
        const next = await view();
        expect(next.cursor).toBeLessThan(previous.cursor);
        expect(next.last).toBeGreaterThanOrEqual(previous.first - 1);
        previous = next;
    }
});

test("gg and G show the cursor when files without text sit at the ends", async ({
    page,
}) => {
    const binary = (index: number): GuiDiffDocument["files"][number] => ({
        id: `image-${index}`,
        path: `assets/image-${index}.png`,
        status: "modified",
        additions: 0,
        deletions: 0,
        binary: true,
        metadata: [],
        hunks: [],
    });
    const images = Array.from({ length: 8 }, (_, index) => binary(index));
    await setup(page, {
        ...review,
        files: [
            ...images,
            file(0),
            ...images.map((item) => ({
                ...item,
                id: `late-${item.id}`,
                path: `late/${item.path}`,
            })),
        ],
    });
    const cursor = page.locator(".flow-cursor-row");
    await page.keyboard.type("gg");
    await expect(cursor).toBeInViewport();
    expect((await cursorPlace(page)).text).toBe("    keep_1();");
    await page.keyboard.press("G");
    await expect(cursor).toBeInViewport();
    expect((await cursorPlace(page)).text).toBe("    keep_81();");
});
