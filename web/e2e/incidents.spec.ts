import { expect, test, type Page, type Route } from "@playwright/test";

import { emptyApiBody } from "./fixtures/devices";

const adminOperator = {
  operator_id: "01912345-6789-7abc-8def-0123456789ab",
  role: "admin",
  username: "operator",
};
const viewerOperator = { ...adminOperator, role: "viewer" };
const shotDir = process.env.INCIDENT_SHOTS;

type Status = "investigating" | "identified" | "monitoring" | "resolved";
interface Update {
  revision: number;
  status: Status;
  message: string;
  created_at_unix_ms: number;
}
interface Incident {
  incident_id: string;
  title: string;
  updates: Update[];
  delivered_count: number;
}

const now = Date.now();
function incident(
  id: string,
  title: string,
  delivered: number,
  ...updates: [Status, string, number][]
): Incident {
  return {
    incident_id: id,
    title,
    delivered_count: delivered,
    updates: updates.map(([status, message, minutesAgo], index) => ({
      revision: updates.length - index,
      status,
      message,
      created_at_unix_ms: now - minutesAgo * 60_000,
    })),
  };
}

function fulfillJson(route: Route, status: number, body: unknown) {
  return route.fulfill({
    status,
    contentType: "application/json",
    body: JSON.stringify(body),
  });
}
const apiError = (code: string, status: number) => ({
  title: code,
  status,
  code,
});

interface Posts {
  creates: Record<string, unknown>[];
  updates: { id: string; body: Record<string, unknown> }[];
}

async function mockIncidents(
  page: Page,
  options: {
    role?: "admin" | "viewer";
    incidents?: Incident[];
    revision?: number;
    enabled?: number;
    failWith?: { code: string; status: number } | "network";
  } = {},
) {
  const state = {
    revision: options.revision ?? 7,
    enabled: options.enabled ?? 40,
    incidents: options.incidents ?? [],
    failWith: options.failWith,
    posts: { creates: [], updates: [] } as Posts,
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
    if (path === "/api/v2/incidents" && request.method() === "GET") {
      state.gets += 1;
      return fulfillJson(route, 200, {
        revision: state.revision,
        enabled_count: state.enabled,
        incidents: state.incidents,
      });
    }
    if (path.startsWith("/api/v2/incidents") && request.method() === "POST") {
      const body = request.postDataJSON() as Record<string, unknown>;
      if (path === "/api/v2/incidents") state.posts.creates.push(body);
      else
        state.posts.updates.push({
          id: path.split("/")[4],
          body,
        });
      if (state.failWith === "network") return route.abort("failed");
      if (state.failWith)
        return fulfillJson(
          route,
          state.failWith.status,
          apiError(state.failWith.code, state.failWith.status),
        );
      state.revision += 1;
      return route.fulfill({ status: 204 });
    }
    return fulfillJson(route, 200, emptyApiBody(path));
  });
  return state;
}

async function open(page: Page) {
  await page.goto("/incidents");
  await expect(
    page.getByRole("heading", { name: "Incidents", exact: true }),
  ).toBeVisible();
}

const newButton = (page: Page) =>
  page.getByRole("button", { name: "New incident", exact: true });
const reviewButton = (page: Page) =>
  page.getByRole("button", { name: "Review and publish" });
const sample = [
  incident(
    "a1",
    "Judging delay",
    37,
    ["monitoring", "A fix is applied; monitoring.", 2],
    ["investigating", "Submissions are queued.", 25],
  ),
  incident("a2", "Printing unavailable", 12, [
    "investigating",
    "Printers are being checked.",
    8,
  ]),
  incident(
    "r1",
    "Scoreboard delay",
    0,
    ["resolved", "Scoreboard is live again.", 60],
    ["identified", "Cache issue found.", 90],
    ["investigating", "Scoreboard is stale.", 120],
  ),
];

async function shot(page: Page, name: string) {
  if (shotDir) await page.screenshot({ path: `${shotDir}/${name}.png` });
}

test("admin sees groups, timelines, durations and delivered counts", async ({
  page,
}) => {
  await mockIncidents(page, { incidents: sample });
  await open(page);
  const active = page.getByRole("region", { name: "Active incidents" });
  const resolved = page.getByRole("region", { name: "Resolved incidents" });
  await expect(
    active.getByRole("listitem", { name: "Judging delay" }),
  ).toContainText("Delivered to 37 / 40 enabled workstations");
  await expect(
    active.getByRole("listitem", { name: "Judging delay" }),
  ).toContainText("Open for 25m");
  await expect(active.getByText("Submissions are queued.")).toBeVisible();
  const done = resolved.getByRole("listitem", { name: "Scoreboard delay" });
  await expect(done).toContainText("Lasted 1h 0m");
  await expect(done).toContainText("Scoreboard is stale.");
  await expect(done.getByTestId("delivered")).toHaveCount(0);
  await expect(page.getByText("The count drops when")).toBeVisible();
  await shot(page, "incidents-admin-1280x720");
});

test("viewer is read-only", async ({ page }) => {
  await mockIncidents(page, { role: "viewer", incidents: sample });
  await open(page);
  await expect(page.getByText("Read-only.")).toBeVisible();
  await expect(newButton(page)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Post update" })).toHaveCount(
    0,
  );
  await expect(page.getByRole("button", { name: "Resolve" })).toHaveCount(0);
  await expect(page.getByText("Judging delay")).toBeVisible();
  await shot(page, "incidents-viewer-1280x720");
});

test("empty state", async ({ page }) => {
  await mockIncidents(page);
  await open(page);
  await expect(page.getByText("No active incidents.")).toBeVisible();
  await expect(page.getByText("No resolved incidents.")).toBeVisible();
});

test("creates an incident after a venue-wide confirmation", async ({
  page,
}) => {
  const state = await mockIncidents(page);
  await open(page);
  await newButton(page).click();
  await expect(page.getByLabel("Investigating")).toBeChecked();
  await expect(page.getByRole("radio", { name: "Resolved" })).toHaveCount(0);
  await expect(reviewButton(page)).toBeDisabled();
  await page.getByLabel("Title").fill("  Network issue  ");
  await page.getByLabel("Message").fill(" We are looking into it. ");
  await shot(page, "incidents-create-form-1280x720");
  await reviewButton(page).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Publish to the whole venue?");
  await expect(dialog).toContainText("every enabled workstation in the venue");
  expect(state.posts.creates).toHaveLength(0);
  await shot(page, "incidents-confirm-1280x720");
  await dialog.getByRole("button", { name: "Publish" }).click();
  await expect(
    page.getByText("Incident published to the venue."),
  ).toBeVisible();
  expect(state.posts.creates).toEqual([
    {
      revision: 7,
      title: "Network issue",
      status: "investigating",
      message: "We are looking into it.",
    },
  ]);
});

test("validates UTF-8 length and rejects controls and line separators", async ({
  page,
}) => {
  await mockIncidents(page);
  await open(page);
  await newButton(page).click();
  const title = page.getByLabel("Title");
  await title.fill("é".repeat(49));
  await expect(page.getByText("98 / 96 bytes")).toBeVisible();
  await expect(
    page.getByText("Title is over the 96 byte limit."),
  ).toBeVisible();
  await title.fill("é".repeat(48));
  await expect(page.getByText("96 / 96 bytes")).toBeVisible();
  const message = page.getByLabel("Message");
  await message.fill("long ".repeat(110));
  await expect(
    page.getByText("Message is over the 512 byte limit."),
  ).toBeVisible();
  await expect(reviewButton(page)).toBeDisabled();
  await message.fill("x".repeat(512));
  await expect(reviewButton(page)).toBeEnabled();
  for (const invalid of ["a\u2028b", "a\u2029b", "a\u0007b"]) {
    await message.fill("Valid message");
    await expect(reviewButton(page)).toBeEnabled();
    await message.fill(invalid);
    await expect(
      page.getByText("Message contains control or line separator characters."),
    ).toBeVisible();
    await expect(reviewButton(page)).toBeDisabled();
  }
  await shot(page, "incidents-validation-1280x720");
});

test("posts a progress update and resolves directly", async ({ page }) => {
  const state = await mockIncidents(page, { incidents: sample });
  await open(page);
  const card = page.getByRole("listitem", { name: "Printing unavailable" });
  await card.getByRole("button", { name: "Post update" }).click();
  await expect(card.getByLabel("Investigating")).toBeChecked();
  await card.getByLabel("Message").fill("Cause identified.");
  await card.getByLabel("Identified").check();
  await card.getByRole("button", { name: "Review and post" }).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Post update" })
    .click();
  await expect(page.getByText("Update posted to the venue.")).toBeVisible();
  expect(state.posts.updates).toEqual([
    {
      id: "a2",
      body: { revision: 7, status: "identified", message: "Cause identified." },
    },
  ]);

  const other = page.getByRole("listitem", { name: "Judging delay" });
  await other.getByRole("button", { name: "Resolve" }).click();
  await expect(other.getByLabel("Resolved")).toBeChecked();
  await expect(other.getByText("Resolved is final")).toBeVisible();
  await other.getByLabel("Message").fill("All clear.");
  await other.getByRole("button", { name: "Review and post" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Resolve and notify the whole venue?");
  await dialog.getByRole("button", { name: "Resolve", exact: true }).click();
  await expect(page.getByText("Incident resolved.")).toBeVisible();
  expect(state.posts.updates[1]).toEqual({
    id: "a1",
    body: { revision: 8, status: "resolved", message: "All clear." },
  });
});

test("limit reached disables creation but allows update and resolve", async ({
  page,
}) => {
  const four = ["a", "b", "c", "d"].map((id) =>
    incident(id, `Incident ${id}`, 5, ["investigating", "Looking.", 3]),
  );
  await mockIncidents(page, { incidents: four });
  await open(page);
  await expect(newButton(page)).toBeDisabled();
  await expect(page.getByText("Active incident limit reached")).toBeVisible();
  await expect(page.getByText("4 / 4")).toBeVisible();
  await expect(page.getByRole("button", { name: "Post update" })).toHaveCount(
    4,
  );
  await expect(
    page.getByRole("button", { name: "Resolve" }).first(),
  ).toBeEnabled();
  await shot(page, "incidents-limit-1280x720");
});

test("revision conflict keeps the draft and requires reconfirmation", async ({
  page,
}) => {
  const state = await mockIncidents(page, {
    incidents: sample,
    failWith: { code: "incident_revision_changed", status: 409 },
  });
  await open(page);
  await newButton(page).click();
  await page.getByLabel("Title").fill("Power flicker");
  await page.getByLabel("Message").fill("Power is being checked.");
  await reviewButton(page).click();
  state.revision = 9; // another admin published meanwhile
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Publish" })
    .click();
  await expect(
    page.getByText(/Incidents changed while you were editing/),
  ).toBeVisible();
  await expect(page.getByLabel("Title")).toHaveValue("Power flicker");
  await expect(page.getByText("Based on incident revision 7.")).toBeVisible();
  await expect(reviewButton(page)).toBeDisabled();
  await shot(page, "incidents-conflict-1280x720");

  state.failWith = undefined;
  await page.getByRole("button", { name: "Reconfirm with latest" }).click();
  await expect(page.getByText("Based on incident revision 9.")).toBeVisible();
  await expect(page.getByLabel("Message")).toHaveValue(
    "Power is being checked.",
  );
  await reviewButton(page).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Publish" })
    .click();
  await expect(
    page.getByText("Incident published to the venue."),
  ).toBeVisible();
  expect(state.posts.creates.map((c) => c.revision)).toEqual([7, 9]);
});

test("background refresh keeps the draft and its revision", async ({
  page,
}) => {
  const state = await mockIncidents(page, { incidents: sample });
  await open(page);
  await newButton(page).click();
  await page.getByLabel("Title").fill("Draft title");
  state.revision = 8;
  state.incidents = [
    ...sample,
    incident("n", "New one", 1, ["investigating", "Hi.", 0]),
  ];
  await expect(page.getByRole("listitem", { name: "New one" })).toBeVisible({
    timeout: 12_000,
  });
  await expect(page.getByLabel("Title")).toHaveValue("Draft title");
  await expect(page.getByText("Based on incident revision 7.")).toBeVisible();
  await expect(
    page.getByText("Incidents changed", { exact: true }),
  ).toBeVisible();
});

test("delivered count changes with refresh", async ({ page }) => {
  const state = await mockIncidents(page, { incidents: sample });
  await open(page);
  const card = page.getByRole("listitem", { name: "Judging delay" });
  await expect(card).toContainText("37 / 40");
  state.incidents = state.incidents.map((i) =>
    i.incident_id === "a1" ? { ...i, delivered_count: 31 } : i,
  );
  await expect(card).toContainText("31 / 40", { timeout: 12_000 });
});

test("long text wraps without breaking the layout", async ({ page }) => {
  const long = "word".repeat(120);
  await mockIncidents(page, {
    incidents: [
      incident("l", `T${"x".repeat(95)}`, 1, ["investigating", long, 1]),
    ],
  });
  await open(page);
  await expect(page.getByText(long)).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth > window.innerWidth,
  );
  expect(overflow).toBe(false);
});

for (const [name, code, status, text] of [
  ["limit", "incident_limit_reached", 409, "Already 4 incidents are active"],
  ["resolved", "incident_resolved", 409, "already resolved"],
  ["invalid", "invalid_incident", 400, "rejected the content"],
  ["not found", "incident_not_found", 404, "no longer exists"],
] as const) {
  test(`maps ${name} error and keeps the draft`, async ({ page }) => {
    const state = await mockIncidents(page, {
      incidents: sample,
      failWith: { code, status },
    });
    await open(page);
    const card = page.getByRole("listitem", { name: "Printing unavailable" });
    await card.getByRole("button", { name: "Post update" }).click();
    await card.getByLabel("Message").fill("Still working.");
    await card.getByRole("button", { name: "Review and post" }).click();
    await page
      .getByRole("alertdialog")
      .getByRole("button", { name: "Post update" })
      .click();
    await expect(
      page.getByRole("alert").filter({ hasText: text }),
    ).toBeVisible();
    await expect(card.getByLabel("Message")).toHaveValue("Still working.");
    expect(state.posts.updates).toHaveLength(1);
  });
}

test("network error is reported without retrying", async ({ page }) => {
  const state = await mockIncidents(page, {
    incidents: sample,
    failWith: "network",
  });
  await open(page);
  await newButton(page).click();
  await page.getByLabel("Title").fill("Network blip");
  await page.getByLabel("Message").fill("Checking.");
  await reviewButton(page).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Publish" })
    .click();
  await expect(page.getByText(/outcome is unknown/)).toBeVisible();
  await expect(page.getByLabel("Title")).toHaveValue("Network blip");
  await page.waitForTimeout(1_000);
  expect(state.posts.creates).toHaveLength(1);
});

test("narrow viewport fits", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await mockIncidents(page, { incidents: sample });
  await open(page);
  await shot(page, "incidents-admin-1024x768");
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth > window.innerWidth,
  );
  expect(overflow).toBe(false);
});
