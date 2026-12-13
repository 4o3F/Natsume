import { expect, test, type Page } from "@playwright/test";

import type {
  DeviceSummary_Serialize as DeviceSummary,
  JournalHealth_Serialize as JournalHealth,
} from "../src/api/generated/types";
import {
  filterDeviceRows,
  fulfillJson,
  selectDeviceStates,
  operator,
  targetFleet,
} from "./fixtures/devices";

type Fleet = ReturnType<typeof targetFleet>;

const T0 = 1_700_000_000_000;
const journal: JournalHealth = {
  status: "ready",
  paused: false,
  dropped_total: 0,
  dropped_since: null,
  oldest_retained_id: 1,
  oldest_retained_at: T0 - 90 * 86_400_000,
  server_utc_offset_minutes: 0,
};

function goOffline(device: Fleet[number]) {
  const { convergence } = device;
  convergence.connection_state = "offline";
  convergence.received_at_unix_ms = null;
  for (const part of [
    convergence.gateway,
    convergence.binding,
    convergence.runtime_config,
    convergence.session_control,
    convergence.home,
  ]) {
    part.actual = null;
    part.status = "awaiting_actual";
  }
}

function summaryFor(
  device: Fleet[number],
  patch: Partial<DeviceSummary> = {},
): DeviceSummary {
  return {
    device_id: device.device_id,
    last_connected_at: T0 - 600_000,
    last_disconnected_at: null,
    last_disconnect_reason: null,
    disconnects: 0,
    ...patch,
  };
}

/** Twelve offline within 30 s (A-01..A-12), a flapping online A-13, healthy A-14. */
function issueFleet() {
  const fleet = targetFleet(14);
  const summaries: DeviceSummary[] = fleet.map((device) => summaryFor(device));
  for (let i = 0; i < 12; i++) {
    goOffline(fleet[i]);
    summaries[i] = summaryFor(fleet[i], {
      last_disconnected_at: T0 + i * 2_500,
      last_disconnect_reason: "ping_silence",
      disconnects: 1,
    });
  }
  summaries[12] = summaryFor(fleet[12], {
    last_disconnected_at: T0 - 300_000,
    last_connected_at: T0 - 200_000,
    last_disconnect_reason: "transport_error",
    disconnects: 4,
  });
  return { fleet, summaries };
}

async function mockApi(
  page: Page,
  data: { fleet: Fleet; summaries: DeviceSummary[] },
  {
    role = "admin",
    summariesFail = false,
    journalPatch = {},
  }: {
    role?: string;
    summariesFail?: boolean;
    journalPatch?: Partial<JournalHealth>;
  } = {},
) {
  await page.context().route("**/api/v2/**", (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === "/api/v2/session")
      return fulfillJson(route, 200, { ...operator, role });
    if (path === "/api/v2/devices" && request.method() === "GET")
      return fulfillJson(
        route,
        200,
        filterDeviceRows(data.fleet, request.url()),
      );
    if (path === "/api/v2/journal/device-summaries")
      return summariesFail
        ? fulfillJson(route, 503, {
            code: "unavailable",
            title: "Unavailable",
            status: 503,
          })
        : fulfillJson(route, 200, {
            window_ms: 86_400_000,
            devices: data.summaries,
            journal: { ...journal, ...journalPatch },
          });
    return fulfillJson(route, 404, {});
  });
}

const issuesToggle = (page: Page) =>
  page.getByRole("radio", { name: /^Current issues/ });
const issuesTable = (page: Page) =>
  page.getByRole("table", { name: "Current issues", exact: true });

async function openIssues(page: Page) {
  await page.goto("/devices");
  await issuesToggle(page).click();
  await expect(issuesTable(page)).toBeVisible();
}

test("twelve devices offline together form one expandable burst", async ({
  page,
}) => {
  await mockApi(page, issueFleet());
  await openIssues(page);
  await expect(issuesToggle(page)).toHaveText("Current issues (13)");
  await expect(
    page.getByText("Recovered devices leave this list"),
  ).toBeVisible();
  await expect(page.getByText("Grouped by disconnect time only")).toBeVisible();
  // One burst row plus the flapping device; no per-device offline rows yet.
  await expect(issuesTable(page).locator("tbody tr")).toHaveCount(2);
  await expect(
    issuesTable(page).getByText(
      /12 devices offline · disconnected between 2023-11-14 22:13:20/,
    ),
  ).toBeVisible();
  const toggle = issuesTable(page).getByRole("button", {
    name: "12 devices",
  });
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await expect(
    page.getByText(
      "Disconnected close together. This does not identify a cause.",
    ),
  ).toBeVisible();
  const members = page.getByRole("table", { name: "Devices in this group" });
  await expect(members.locator("tbody tr")).toHaveCount(12);
  for (let i = 1; i <= 12; i++)
    await expect(
      members.getByRole("button", {
        name: `Open A-${String(i).padStart(2, "0")}`,
      }),
    ).toBeVisible();
  await expect(members.locator("tbody tr").first()).toContainText(
    "Heartbeat lost",
  );
  await expect(members.locator("tbody tr").first()).toContainText(
    "2023-11-14 22:13:20",
  );
  await expect(members.locator("tbody tr").nth(11)).toContainText(
    "2023-11-14 22:13:47",
  );
  await expect(page.getByText(/cause of|caused by/i)).toHaveCount(0);

  await toggle.focus();
  await page.keyboard.press("Enter");
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
});

test("a repeatedly disconnecting device is one row with its count", async ({
  page,
}) => {
  await mockApi(page, issueFleet());
  await openIssues(page);
  const rows = issuesTable(page).locator("tbody tr");
  const flapping = rows.filter({ hasText: "A-13" });
  await expect(flapping).toHaveCount(1);
  await expect(flapping).toContainText("Disconnected 4 times in 24h");
  await expect(flapping).toContainText("Transport error");
  await flapping.click();
  const sheet = page.getByRole("dialog");
  await expect(sheet).toContainText("machine-13");
  await expect(
    sheet.getByRole("tab", { name: "Timeline", exact: true }),
  ).toHaveAttribute("aria-selected", "true");
});

test("a recovered device leaves the list but stays in Devices", async ({
  page,
}) => {
  const data = issueFleet();
  await mockApi(page, data);
  await page.clock.install();
  await page.goto("/devices");
  await issuesToggle(page).click();
  await expect(issuesTable(page).getByText("A-13")).toBeVisible();
  data.summaries[12] = summaryFor(data.fleet[12], { disconnects: 2 });
  await page.clock.runFor(10_000);
  await expect(issuesTable(page).getByText("A-13")).toHaveCount(0);
  await expect(issuesToggle(page)).toHaveText("Current issues (12)");
  await page.getByRole("radio", { name: "Devices", exact: true }).click();
  await expect(page.getByText("machine-13", { exact: true })).toBeVisible();
});

test("failed summaries report incomplete records and unknown times", async ({
  page,
}) => {
  await mockApi(page, issueFleet(), { summariesFail: true });
  await openIssues(page);
  await expect(
    page.getByText("Connection history is unavailable"),
  ).toBeVisible();
  await expect(page.getByText(/records are incomplete/i)).toBeVisible();
  const rows = issuesTable(page).locator("tbody tr");
  await expect(rows).toHaveCount(12);
  await expect(rows.first()).toContainText("Offline · disconnect time unknown");
  await expect(
    issuesTable(page).getByRole("button", { name: /devices$/ }),
  ).toHaveCount(0);
});

test("dropped journal events show the journal notice", async ({ page }) => {
  await mockApi(page, issueFleet(), {
    journalPatch: { dropped_total: 3, dropped_since: T0 },
  });
  await openIssues(page);
  await expect(
    page.getByRole("status").filter({ hasText: "history may be incomplete" }),
  ).toBeVisible();
});

test("empty state when every enabled device is healthy", async ({ page }) => {
  const fleet = targetFleet(3);
  await mockApi(page, { fleet, summaries: fleet.map((d) => summaryFor(d)) });
  await page.goto("/devices");
  await issuesToggle(page).click();
  await expect(
    page.getByText("No current issues among enabled devices."),
  ).toBeVisible();
});

test("viewers get the read-only view without mutation controls", async ({
  page,
}) => {
  await mockApi(page, issueFleet(), { role: "viewer" });
  await openIssues(page);
  await expect(issuesTable(page).locator("tbody tr")).toHaveCount(2);
  await expect(page.getByRole("checkbox")).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Actions for / })).toHaveCount(
    0,
  );
  await expect(
    page.getByRole("button", { name: /Assign|Repair|Acknowledge/ }),
  ).toHaveCount(0);
});

test("events links target the device and the burst window", async ({
  page,
}) => {
  const data = issueFleet();
  await mockApi(page, data);
  await openIssues(page);
  await expect(
    issuesTable(page).getByRole("link", { name: "Events for A-13" }),
  ).toHaveAttribute("href", `/events?device_id=${data.fleet[12].device_id}`);
  const from = T0 - 60_000;
  const to = T0 + 11 * 2_500 + 60_000;
  await expect(
    issuesTable(page).getByRole("link", { name: "Events in this window" }),
  ).toHaveAttribute(
    "href",
    `/events?range=custom&from=${from}&to=${to}&kind=disconnected`,
  );
});

for (const [width, height] of [
  [1280, 720],
  [390, 844],
] as const)
  test(`issue columns fit a ${width}px viewport`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await mockApi(page, issueFleet());
    await openIssues(page);
    await issuesTable(page).getByRole("button", { name: "12 devices" }).click();
    const flapping = issuesTable(page)
      .locator("tbody tr")
      .filter({ hasText: "A-13" });
    for (const name of ["Issues", "History"]) {
      const header = issuesTable(page)
        .getByRole("columnheader", { name })
        .first();
      await header.scrollIntoViewIfNeeded();
      await expect(header).toBeVisible();
    }
    if (width >= 1280) {
      // No horizontal scrolling or clipping of the Issues and History columns.
      const scroller = await issuesTable(page).evaluate((table) => {
        const wrapper = table.parentElement!;
        return wrapper.scrollWidth - wrapper.clientWidth;
      });
      expect(scroller).toBeLessThanOrEqual(1);
      const link = flapping.getByRole("link", { name: /^Events/ });
      await link.scrollIntoViewIfNeeded();
      const box = (await link.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(width);
    }
  });

test("issues still list enabled devices when Lifecycle excludes them", async ({
  page,
}) => {
  await mockApi(page, issueFleet());
  await page.goto("/devices");
  await selectDeviceStates(page, ["disabled"]);
  await issuesToggle(page).click();
  await expect(issuesTable(page).locator("tbody tr")).toHaveCount(2);
  await issuesTable(page)
    .locator("tbody tr")
    .filter({ hasText: "A-13" })
    .click();
  await expect(page.getByRole("dialog")).toContainText("machine-13");
});
