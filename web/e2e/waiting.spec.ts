import { expect, test, type Page, type Route } from "@playwright/test";

import { emptyApiBody } from "./fixtures/devices";
import { openNavigation } from "./fixtures/ui";

const adminOperator = {
  operator_id: "01912345-6789-7abc-8def-0123456789ab",
  role: "admin",
  username: "operator",
};
const viewerOperator = { ...adminOperator, role: "viewer" };
const initial = {
  revision: 3,
  contest_name: "Regional Contest",
  announcement_zh: "请保持安静",
  announcement_en: "Please stay quiet",
  photo_rotation_enabled: false,
};
const longZh = "请所有选手注意比赛即将开始，".repeat(40);
const longEn =
  "All contestants please note that the contest will begin shortly. ".repeat(7);
const savedNote =
  "Connected workstations on the Waiting screen update automatically; offline ones show it after they reconnect.";

function fulfillJson(route: Route, status: number, body: unknown) {
  return route.fulfill({
    status,
    contentType: "application/json",
    body: JSON.stringify(body),
  });
}

type Waiting = typeof initial;
type Counts = { photo_count: number; team_count: number };

async function mockWaiting(
  page: Page,
  options: {
    role?: "admin" | "viewer";
    loadFails?: boolean;
    putStatus?: number;
    counts?: Counts;
  } = {},
) {
  const state = {
    current: { ...initial } as Waiting,
    counts: options.counts ?? { photo_count: 2, team_count: 3 },
    puts: [] as Waiting[],
    gets: 0,
  };
  await page.route("**/api/v2/**", async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === "/api/v2/session")
      return fulfillJson(
        route,
        200,
        options.role === "viewer" ? viewerOperator : adminOperator,
      );
    if (path === "/api/v2/workstation-waiting") {
      if (request.method() === "PUT") {
        const body = request.postDataJSON() as Waiting;
        state.puts.push(body);
        if (options.putStatus === 409)
          return fulfillJson(route, 409, {
            title: "Conflict",
            status: 409,
            code: "RESOURCE_CONFLICT",
          });
        state.current = {
          ...body,
          revision: body.revision + 1,
        };
        return fulfillJson(route, 200, { ...state.current, ...state.counts });
      }
      state.gets += 1;
      if (options.loadFails)
        return fulfillJson(route, 500, {
          title: "Internal Server Error",
          status: 500,
          code: "INTERNAL_ERROR",
        });
      return fulfillJson(route, 200, { ...state.current, ...state.counts });
    }
    return fulfillJson(route, 200, emptyApiBody(path));
  });
  return state;
}

async function open(page: Page) {
  await page.goto("/waiting");
  await expect(
    page.getByRole("heading", { name: "Waiting screen", exact: true }),
  ).toBeVisible();
}

const nameField = (page: Page) => page.getByLabel("Contest name");
const zhField = (page: Page) => page.getByLabel("Announcement (中文)");
const enField = (page: Page) => page.getByLabel("Announcement (English)");
const rotationSwitch = (page: Page) =>
  page.getByRole("switch", { name: "Enable team photo rotation" });
const saveButton = (page: Page) =>
  page.getByRole("button", { name: "Save and publish", exact: true });

test("admin edits and saves with the revision that was read", async ({
  page,
}) => {
  const state = await mockWaiting(page);
  await open(page);
  await expect(nameField(page)).toHaveValue("Regional Contest");
  await expect(saveButton(page)).toBeDisabled();

  await zhField(page).fill("  比赛十分钟后开始  ");
  await enField(page).fill("The contest starts in ten minutes");
  await expect(saveButton(page)).toBeEnabled();
  await saveButton(page).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Chinese announcement is replaced.");
  await expect(dialog).toContainText("English announcement is replaced.");
  await expect(dialog).toContainText("Offline workstations show it after");
  expect(state.puts).toHaveLength(0);
  await dialog.getByRole("button", { name: "Save and publish" }).click();
  await expect(page.getByRole("alertdialog")).toHaveCount(0);

  await expect(page.getByText("Revision 4")).toBeVisible();
  await expect(
    page.getByRole("status").filter({ hasText: "Saved" }),
  ).toContainText(savedNote);
  expect(state.puts).toEqual([
    {
      revision: 3,
      contest_name: "Regional Contest",
      announcement_zh: "比赛十分钟后开始",
      announcement_en: "The contest starts in ten minutes",
      photo_rotation_enabled: false,
    },
  ]);
  await expect(saveButton(page)).toBeDisabled();
});

test("whitespace-only changes do not enable saving", async ({ page }) => {
  await mockWaiting(page);
  await open(page);
  await nameField(page).fill("  Regional Contest  ");
  await expect(saveButton(page)).toBeDisabled();
});

test("withdraw clears both announcements and keeps the contest name", async ({
  page,
}) => {
  const state = await mockWaiting(page);
  await open(page);
  await page
    .getByRole("button", { name: "Withdraw announcement", exact: true })
    .click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("keeps the contest name");
  await dialog.getByRole("button", { name: "Withdraw announcement" }).click();
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await expect(page.getByText("Revision 4")).toBeVisible();
  expect(state.puts).toEqual([
    {
      revision: 3,
      contest_name: "Regional Contest",
      announcement_zh: "",
      announcement_en: "",
      photo_rotation_enabled: false,
    },
  ]);
  await expect(zhField(page)).toHaveValue("");
  await expect(nameField(page)).toHaveValue("Regional Contest");
  await expect(
    page.getByRole("button", { name: "Withdraw announcement", exact: true }),
  ).toBeDisabled();
  await expect(
    page
      .getByRole("group", { name: "Waiting screen frame 16:9" })
      .getByTestId("preview-name"),
  ).toHaveText("Regional Contest");
  await nameField(page).fill("");
  await expect(
    page.getByText("No announcement — Waiting shows only the seat"),
  ).toBeVisible();
});

test("long text wraps in both frames and the seat label stays visible", async ({
  page,
}) => {
  await mockWaiting(page);
  await open(page);
  await zhField(page).fill(longZh.slice(0, 500));
  await enField(page).fill(longEn.slice(0, 450));
  await expect(page.getByText("500 / 500")).toBeVisible();
  await expect(page.getByText("450 / 500")).toBeVisible();

  const frame16 = page.getByRole("group", {
    name: "Waiting screen frame 16:9",
  });
  await expect(frame16).toBeVisible();
  await expect(frame16.getByTestId("preview-seat")).toBeVisible();
  await expect(frame16.getByTestId("preview-announcement")).toContainText(
    "请所有选手注意",
  );
  const box16 = await frame16.boundingBox();
  expect(box16!.width / box16!.height).toBeCloseTo(16 / 9, 1);
  const seat = await frame16.getByTestId("preview-seat").boundingBox();
  expect(seat!.y).toBeGreaterThanOrEqual(box16!.y);
  expect(seat!.y + seat!.height).toBeLessThanOrEqual(box16!.y + box16!.height);

  await page.getByRole("radio", { name: "4:3 frame" }).click();
  const frame43 = page.getByRole("group", { name: "Waiting screen frame 4:3" });
  await expect(frame43).toBeVisible();
  await expect(frame43.getByTestId("preview-seat")).toBeVisible();
  const box43 = await frame43.boundingBox();
  expect(box43!.width / box43!.height).toBeCloseTo(4 / 3, 1);
  await expect(
    page.getByText("Approximate preview; the workstation renders natively."),
  ).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth,
  );
  expect(overflow).toBeLessThanOrEqual(0);
});

test("long text is paged and the end of every part is reachable", async ({
  page,
}) => {
  await mockWaiting(page);
  await open(page);
  const name =
    `${"第十七届三峡大学程序设计竞赛 The 17th Programming Contest ".repeat(4)}`
      .slice(0, 119)
      .concat("#NAME-END");
  const zh = longZh.slice(0, 492).concat("【END-ZH】");
  const en = longEn.repeat(2).slice(0, 492).concat("[END-EN]");
  expect([...name].length).toBe(128);
  expect([...zh].length).toBe(500);
  expect([...en].length).toBe(500);
  await nameField(page).fill(name);
  await zhField(page).fill(zh);
  await enField(page).fill(en);

  const frame = page.getByRole("group", { name: "Waiting screen frame 16:9" });
  const band = frame.getByTestId("preview-announcement");
  const status = page.getByTestId("preview-pages").getByRole("status");
  await expect(status).toContainText(/Page 1 of [3-9]\./);
  await expect(status).toContainText("each page for 9 s");
  await expect(frame.getByTestId("preview-seat")).toBeVisible();
  await expect(frame.getByTestId("preview-indicator")).toContainText("1/");

  // Every visible text box stays inside the band.
  const bandBox = (await band.boundingBox())!;
  const seen: string[] = [];
  const next = page.getByRole("button", { name: "Next page" });
  for (let guard = 0; guard < 12; guard += 1) {
    for (const id of ["preview-name", "preview-zh", "preview-en"]) {
      const part = frame.getByTestId(id);
      if (await part.isVisible()) {
        seen.push((await part.textContent()) ?? "");
        const box = (await part.boundingBox())!;
        expect(box.y + box.height).toBeLessThanOrEqual(
          bandBox.y + bandBox.height + 1,
        );
      }
    }
    if (await next.isDisabled()) break;
    await next.click();
  }
  // Full text of each part is reachable across the pages and ends with its marker.
  expect(seen.some((text) => text.endsWith("#NAME-END"))).toBe(true);
  expect(seen.some((text) => text.endsWith("【END-ZH】"))).toBe(true);
  expect(seen.some((text) => text.endsWith("[END-EN]"))).toBe(true);
  // On the last page the English end marker is inside the band.
  const last = frame.getByTestId("preview-en");
  await expect(last).toBeVisible();
  await expect(last).toContainText("[END-EN]");
  await expect(next).toBeDisabled();
  await page.getByRole("button", { name: "Previous page" }).click();
  await expect(status).toContainText(/Page \d+ of/);

  // The 4:3 frame has the same page model.
  await page.getByRole("radio", { name: "4:3 frame" }).click();
  await expect(
    page
      .getByRole("group", { name: "Waiting screen frame 4:3" })
      .getByTestId("preview-seat"),
  ).toBeVisible();
  await expect(status).toContainText(/Page \d of [3-9]\./);
});

test("short text fits one page without an indicator", async ({ page }) => {
  await mockWaiting(page);
  await open(page);
  const frame = page.getByRole("group", { name: "Waiting screen frame 16:9" });
  await expect(frame.getByTestId("preview-name")).toHaveText(
    "Regional Contest",
  );
  await expect(frame.getByTestId("preview-zh")).toContainText("请保持安静");
  await expect(frame.getByTestId("preview-indicator")).toHaveCount(0);
  await expect(page.getByText("The text fits on one page")).toBeVisible();
});

test("scalar counting and over-limit input block saving", async ({ page }) => {
  const state = await mockWaiting(page);
  await open(page);
  await enField(page).fill("🎉".repeat(500));
  await expect(page.getByText("500 / 500")).toBeVisible();
  await expect(saveButton(page)).toBeEnabled();

  await enField(page).fill("🎉".repeat(501));
  await expect(page.getByText("501 / 500")).toBeVisible();
  await expect(page.getByText("Over the limit by 1.")).toBeVisible();
  await expect(enField(page)).toHaveAttribute("aria-invalid", "true");
  await expect(saveButton(page)).toBeDisabled();

  await nameField(page).fill("x".repeat(129));
  await expect(page.getByText("129 / 128")).toBeVisible();
  expect(state.puts).toHaveLength(0);
});

test("line breaks are not accepted in announcements", async ({ page }) => {
  await mockWaiting(page);
  await open(page);
  await zhField(page).fill("");
  await zhField(page).pressSequentially("第一行");
  await zhField(page).press("Enter");
  await zhField(page).pressSequentially("第二行");
  await expect(zhField(page)).toHaveValue("第一行第二行");
  await zhField(page).fill("粘贴\n内容");
  await expect(zhField(page)).toHaveValue("粘贴 内容");
});

test("a 409 keeps the draft and offers the latest values", async ({ page }) => {
  const state = await mockWaiting(page, { putStatus: 409 });
  await open(page);
  await enField(page).fill("My unsaved edit");
  await saveButton(page).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Save and publish" })
    .click();
  await expect(page.getByRole("alertdialog")).toHaveCount(0);

  const alert = page.getByText("Changed by another administrator");
  await expect(alert).toBeVisible();
  await expect(enField(page)).toHaveValue("My unsaved edit");
  await expect(saveButton(page)).toBeDisabled();
  expect(state.puts).toHaveLength(1);
  await expect(
    page
      .getByRole("group", { name: "Latest saved values" })
      .or(page.getByLabel("Latest saved values")),
  ).toContainText("Please stay quiet");

  state.current = { ...initial, revision: 4, announcement_en: "Other admin" };
  await page.getByRole("button", { name: "Load latest" }).click();
  await expect(enField(page)).toHaveValue("Other admin");
  await expect(alert).toBeHidden();
  expect(state.puts).toHaveLength(1);
});

test("a background revision change does not overwrite the draft", async ({
  page,
}) => {
  await page.clock.install();
  const state = await mockWaiting(page);
  await open(page);
  await enField(page).fill("Draft in progress");
  state.current = { ...initial, revision: 4, announcement_en: "Other admin" };
  await page.clock.fastForward(11_000);
  await expect(
    page.getByText("Changed by another administrator"),
  ).toBeVisible();
  await expect(enField(page)).toHaveValue("Draft in progress");
  await expect(saveButton(page)).toBeDisabled();
  await page.getByRole("button", { name: "Load latest" }).click();
  await expect(enField(page)).toHaveValue("Other admin");
  expect(state.puts).toHaveLength(0);
});

test("a background change without a draft refreshes the form", async ({
  page,
}) => {
  await page.clock.install();
  const state = await mockWaiting(page);
  await open(page);
  state.current = { ...initial, revision: 4, announcement_en: "Other admin" };
  await page.clock.fastForward(11_000);
  await expect(enField(page)).toHaveValue("Other admin");
  await expect(page.getByText("Changed by another administrator")).toBeHidden();
});

test("viewers see read-only values, the preview and no mutation controls", async ({
  page,
}) => {
  const state = await mockWaiting(page, { role: "viewer" });
  await open(page);
  await expect(page.getByText("Regional Contest").first()).toBeVisible();
  await expect(page.getByText("Please stay quiet").first()).toBeVisible();
  await expect(page.getByRole("textbox")).toHaveCount(0);
  await expect(saveButton(page)).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Withdraw announcement" }),
  ).toHaveCount(0);
  await expect(page.getByText("Read-only.")).toBeVisible();
  await expect(
    page.getByRole("group", { name: "Waiting screen frame 16:9" }),
  ).toBeVisible();
  expect(state.puts).toHaveLength(0);
});

test("a failed load shows an error and no form", async ({ page }) => {
  await mockWaiting(page, { loadFails: true });
  await open(page);
  await expect(page.getByRole("alert")).toContainText("Internal Server Error");
  await expect(page.getByLabel("Contest name")).toHaveCount(0);
  await expect(saveButton(page)).toHaveCount(0);
});

test("a failed refresh keeps the values and marks them stale", async ({
  page,
}) => {
  await page.clock.install();
  await mockWaiting(page);
  await open(page);
  await page.route("**/api/v2/workstation-waiting", (route) =>
    fulfillJson(route, 500, {
      title: "Internal Server Error",
      status: 500,
      code: "INTERNAL_ERROR",
    }),
  );
  await page.clock.fastForward(11_000);
  await expect(page.getByText("Refresh failed")).toBeVisible();
  await expect(nameField(page)).toHaveValue("Regional Contest");
});

for (const width of [390, 1280]) {
  test(`fits a ${width}px viewport`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await mockWaiting(page);
    await open(page);
    await zhField(page).fill(longZh.slice(0, 500));
    await enField(page).fill(longEn.slice(0, 500));
    await expect(saveButton(page)).toBeVisible();
    await expect(
      page.getByRole("group", { name: "Waiting screen frame 16:9" }),
    ).toBeVisible();
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
  });
}

test("the navigation links to the Waiting screen", async ({ page }) => {
  await mockWaiting(page);
  await page.goto("/seats");
  const navigation = await openNavigation(page);
  await navigation
    .getByRole("link", { name: "Waiting screen", exact: true })
    .click();
  await expect(page).toHaveURL(/\/waiting$/);
});

const rotationPut = {
  revision: 3,
  contest_name: "Regional Contest",
  announcement_zh: "请保持安静",
  announcement_en: "Please stay quiet",
  photo_rotation_enabled: true,
};

async function confirmSave(page: Page) {
  await saveButton(page).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Save and publish" })
    .click();
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
}

test("admin turns rotation on: the PUT carries the five fields and no counts", async ({
  page,
}) => {
  const state = await mockWaiting(page);
  await open(page);
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "false");
  await expect(saveButton(page)).toBeDisabled();
  await rotationSwitch(page).click();
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "true");
  await expect(saveButton(page)).toBeEnabled();
  await saveButton(page).click();
  await expect(page.getByRole("alertdialog")).toContainText(
    "Team photo rotation is turned on.",
  );
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Save and publish" })
    .click();
  await expect(page.getByText("Revision 4")).toBeVisible();
  expect(state.puts).toEqual([rotationPut]);
  expect(Object.keys(state.puts[0]).sort()).toEqual(
    [
      "announcement_en",
      "announcement_zh",
      "contest_name",
      "photo_rotation_enabled",
      "revision",
    ].sort(),
  );
  await page.reload();
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "true");
  await expect(saveButton(page)).toBeDisabled();
});

test("toggling only is an unsaved change that can be discarded", async ({
  page,
}) => {
  const state = await mockWaiting(page);
  await open(page);
  await rotationSwitch(page).click();
  await expect(
    page.getByRole("button", { name: "Discard edits" }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Discard edits" }).click();
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "false");
  await expect(page.getByRole("button", { name: "Discard edits" })).toHaveCount(
    0,
  );
  // Toggling back by hand also clears the change.
  await rotationSwitch(page).click();
  await rotationSwitch(page).click();
  await expect(saveButton(page)).toBeDisabled();
  expect(state.puts).toHaveLength(0);
});

test("toggling keeps the announcement text and vice versa", async ({
  page,
}) => {
  await mockWaiting(page);
  await open(page);
  await rotationSwitch(page).click();
  await expect(zhField(page)).toHaveValue("请保持安静");
  await enField(page).fill("Edited too");
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "true");
});

test("a 409 keeps the toggle choice and shows the conflict", async ({
  page,
}) => {
  const state = await mockWaiting(page, { putStatus: 409 });
  await open(page);
  await rotationSwitch(page).click();
  await confirmSave(page);
  await expect(
    page.getByText("Changed by another administrator"),
  ).toBeVisible();
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "true");
  await expect(saveButton(page)).toBeDisabled();
  expect(state.puts).toHaveLength(1);
  expect(state.puts[0].photo_rotation_enabled).toBe(true);
});

test("withdraw keeps the rotation switch on", async ({ page }) => {
  const state = await mockWaiting(page);
  state.current = { ...initial, photo_rotation_enabled: true };
  await open(page);
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "true");
  await page
    .getByRole("button", { name: "Withdraw announcement", exact: true })
    .click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Withdraw announcement" })
    .click();
  await expect(page.getByText("Revision 4")).toBeVisible();
  expect(state.puts).toEqual([
    {
      revision: 3,
      contest_name: "Regional Contest",
      announcement_zh: "",
      announcement_en: "",
      photo_rotation_enabled: true,
    },
  ]);
  await expect(rotationSwitch(page)).toHaveAttribute("aria-checked", "true");
});

test("coverage shows counts and percentage, and survives zero teams", async ({
  page,
}) => {
  await mockWaiting(page);
  await open(page);
  await expect(page.getByTestId("photo-coverage")).toHaveText(
    "2 / 3 teams have photos (67%)",
  );
  await expect(
    page.getByText("two pages").or(page.getByText("15 s each")),
  ).toBeVisible();
  await expect(page.getByText("school logo").first()).toBeVisible();
});

test("zero teams shows no division", async ({ page }) => {
  await mockWaiting(page, { counts: { photo_count: 0, team_count: 0 } });
  await open(page);
  await expect(page.getByTestId("photo-coverage")).toHaveText(
    "No teams in roster",
  );
  await expect(page.locator("body")).not.toContainText(/NaN|Infinity/);
});

test("the preview shows the photo state only when rotation is on", async ({
  page,
}) => {
  await mockWaiting(page);
  await open(page);
  await expect(page.getByTestId("preview-rotation")).toHaveCount(0);
  await expect(page.getByTestId("preview-seat")).toBeVisible();
  await rotationSwitch(page).click();
  const rotation = page.getByTestId("preview-rotation");
  await expect(rotation).toBeVisible();
  await expect(rotation).toContainText("15 s");
  await expect(page.getByTestId("preview-photo")).toHaveCount(0);
  await rotation.getByRole("radio", { name: "Page 2: team photo" }).click();
  await expect(page.getByTestId("preview-photo")).toContainText(
    "Team photo or school logo (placeholder)",
  );
  await expect(page.getByTestId("preview-seat")).toHaveCount(0);
  // The announcement band stays in both states.
  await expect(page.getByTestId("preview-announcement")).toBeVisible();
  await rotation.getByRole("radio", { name: "Page 1: identity" }).click();
  await expect(page.getByTestId("preview-seat")).toBeVisible();
});

test("viewers see the rotation state read-only and cannot write", async ({
  page,
}) => {
  const state = await mockWaiting(page, { role: "viewer" });
  state.current = { ...initial, photo_rotation_enabled: true };
  await open(page);
  await expect(page.getByTestId("rotation-state")).toHaveText("Enabled");
  await expect(page.getByTestId("photo-coverage")).toHaveText(
    "2 / 3 teams have photos (67%)",
  );
  await expect(page.getByRole("switch")).toHaveCount(0);
  await expect(saveButton(page)).toHaveCount(0);
  await expect(page.getByTestId("preview-rotation")).toBeVisible();
  expect(state.puts).toHaveLength(0);
});

test("there is no photo browsing or download entry", async ({ page }) => {
  await mockWaiting(page);
  await open(page);
  await rotationSwitch(page).click();
  await expect(page.locator("main a[href]")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: /download|browse|view photos/i }),
  ).toHaveCount(0);
  await expect(page.locator("main img")).toHaveCount(0);
});

for (const [width, height] of [
  [1920, 1080],
  [1024, 768],
  [390, 900],
] as const) {
  test(`rotation with long names and announcements fits ${width}x${height}`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height });
    await mockWaiting(page);
    await open(page);
    await nameField(page).fill(
      "第十七届三峡大学程序设计竞赛 The 17th Three Gorges University Programming Contest",
    );
    await zhField(page).fill(longZh.slice(0, 500));
    await enField(page).fill(longEn.slice(0, 500));
    await rotationSwitch(page).click();
    await page
      .getByTestId("preview-rotation")
      .getByRole("radio", { name: "Page 2: team photo" })
      .click();
    await expect(page.getByTestId("preview-photo")).toBeVisible();
    await expect(rotationSwitch(page)).toBeVisible();
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
  });
}
