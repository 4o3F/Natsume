import { readFile } from "node:fs/promises";

import { expect, test, type Page } from "@playwright/test";

import type {
  JournalHealth_Serialize as JournalHealth,
  WorkstationReport_Serialize as WorkstationReport,
} from "../src/api/generated/types";
import {
  device,
  emptyApiBody,
  fulfillJson,
  operator,
} from "./fixtures/devices";

const offset = 480;
// 23:00 on the 28th to 10:00 on the 29th in UTC+08:00, i.e. across midnight.
const from = Date.UTC(2026, 9, 28, 15, 0, 0);
const to = Date.UTC(2026, 9, 29, 2, 0, 0);
const url = `/events?view=report&range=custom&from=${from}&to=${to}`;
const health: JournalHealth = {
  status: "ready",
  paused: false,
  dropped_total: 0,
  dropped_since: null,
  oldest_retained_id: 1,
  oldest_retained_at: Date.UTC(2026, 9, 1),
  server_utc_offset_minutes: offset,
};

function report(over: Partial<WorkstationReport> = {}): WorkstationReport {
  return {
    from,
    to,
    observed_from: Date.UTC(2026, 9, 28, 16, 30, 0),
    observed_to: Date.UTC(2026, 9, 29, 1, 0, 0),
    journal: health,
    missing: [],
    devices: [
      {
        device_id: device.device_id,
        observed: true,
        disconnections: 4,
        home_reset_started: 2,
        home_reset_confirmed: 1,
        home_reset_failed: 1,
      },
    ],
    replacements: [],
    replacements_without_timestamp: 0,
    batches: [],
    ...over,
  };
}

async function mockReport(
  page: Page,
  options: {
    role?: "admin" | "viewer";
    reply?: (params: URLSearchParams) => WorkstationReport | number;
  } = {},
) {
  const requests: URLSearchParams[] = [];
  await page.route("**/api/v2/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/v2/session")
      return fulfillJson(route, 200, {
        ...operator,
        role: options.role ?? "admin",
      });
    if (path === "/api/v2/workstation-report") {
      const params = new URL(route.request().url()).searchParams;
      requests.push(params);
      const reply = options.reply?.(params) ?? report();
      if (typeof reply === "number")
        return fulfillJson(route, reply, {
          title: reply === 503 ? "Journal unavailable" : "Bad request",
          status: reply,
          code:
            reply === 503
              ? "journal_unavailable"
              : "workstation_report_query_invalid",
        });
      return fulfillJson(route, 200, reply);
    }
    if (path === "/api/v2/journal/events")
      return fulfillJson(route, 200, {
        events: [
          {
            state: "unreadable",
            id: 1,
            kind: "disconnected",
          },
        ],
        has_more: false,
        next_before: null,
        operators: [],
        journal: health,
      });
    if (path === "/api/v2/devices") return fulfillJson(route, 200, [device]);
    if (path === "/api/v2/seats")
      return fulfillJson(route, 200, [
        { seat_id: "seat-1", seat_code: "A-01" },
      ]);
    if (path === "/api/v2/bindings")
      return fulfillJson(route, 200, [
        {
          binding_id: "bind-1",
          seat_id: "seat-1",
          device_id: device.device_id,
        },
      ]);
    return fulfillJson(route, 200, emptyApiBody(path));
  });
  return requests;
}

test("cross-day range shows the same server-zone dates on the page and in the CSV", async ({
  page,
}) => {
  const requests = await mockReport(page);
  await page.goto(url);
  await expect(
    page.getByText(
      "Requested 2026-10-28 23:00:00 UTC+08:00 to 2026-10-29 10:00:00 UTC+08:00; records cover 2026-10-29 00:30:00 UTC+08:00 to 2026-10-29 09:00:00 UTC+08:00",
    ),
  ).toBeVisible();
  expect(requests).toHaveLength(1);
  expect(requests[0].get("from")).toBe(String(from));
  expect(requests[0].get("to")).toBe(String(to));
  const table = page.getByRole("table", { name: "Device disconnections" });
  await expect(table).toContainText("A-01");
  await expect(table).toContainText("machine-01");
  await page.screenshot({ path: shot("w12-report.png"), fullPage: true });

  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.getByRole("button", { name: "Export CSV" }).click(),
  ]);
  expect(download.suggestedFilename()).toBe(
    "natsume-report-20261028-2300_20261029-1000.csv",
  );
  const csv = await readFile((await download.path())!, "utf8");
  expect(csv).toContain("time_zone,UTC+08:00");
  expect(csv).toContain("requested_from,2026-10-28 23:00:00");
  expect(csv).toContain("requested_to,2026-10-29 10:00:00");
  expect(csv).toContain("records_from,2026-10-29 00:30:00");
  expect(csv).toContain(`device,,A-01,${device.device_id},machine-01`);
  expect(csv).not.toMatch(/password|token|secret/i);
});

test("a range without records is not shown as zero failures", async ({
  page,
}) => {
  await mockReport(page, {
    reply: () =>
      report({
        observed_from: null,
        observed_to: null,
        missing: ["no_records", "devices_without_observations"],
        devices: [
          {
            device_id: device.device_id,
            observed: false,
            disconnections: 0,
            home_reset_started: 0,
            home_reset_confirmed: 0,
            home_reset_failed: 0,
          },
        ],
      }),
  });
  await page.goto(url);
  const missing = page.getByRole("region", { name: "Missing data" });
  await expect(missing).toContainText("no_records");
  await expect(missing).toContainText("devices_without_observations");
  await expect(page.getByText("no device records in this range")).toBeVisible();
  const summary = page.getByRole("region", { name: "Summary" });
  await expect(summary).toContainText("Devices without records");
  await expect(summary).toContainText("1 device without records is left out");
  await expect(
    page.getByRole("table", { name: "Device disconnections" }),
  ).toContainText("No records");
  await expect(
    page.getByRole("region", { name: "Home reset confirmation" }),
  ).toContainText("No records in this range");
  await page.screenshot({ path: shot("w12-no-records.png"), fullPage: true });
});

test("retention that does not cover the start is explained", async ({
  page,
}) => {
  await mockReport(page, {
    reply: () =>
      report({
        missing: ["retention_does_not_cover_start"],
        journal: { ...health, oldest_retained_at: Date.UTC(2026, 9, 28, 20) },
      }),
  });
  await page.goto(url);
  await expect(
    page.getByRole("region", { name: "Missing data" }),
  ).toContainText("no longer retains events from the start");
  await expect(
    page.getByText("History retained since 2026-10-29 04:00:00 UTC+08:00"),
  ).toBeVisible();
});

test("journal loss makes disconnections a lower bound", async ({ page }) => {
  await mockReport(page, {
    reply: () =>
      report({
        missing: ["journal_loss_or_unavailable", "unreadable_events"],
        journal: {
          ...health,
          dropped_total: 5,
          dropped_since: Date.UTC(2026, 9, 28, 17),
        },
      }),
  });
  await page.goto(url);
  await expect(
    page.getByRole("region", { name: "Missing data" }),
  ).toContainText("counts are lower bounds");
  await expect(page.getByText("Disconnections (at least)")).toBeVisible();
  await expect(page.getByText("5 events dropped")).toBeVisible();
  await page.screenshot({ path: shot("w12-missing.png"), fullPage: true });
});

test("devices without records show No records and stay out of the totals", async ({
  page,
}) => {
  await mockReport(page, {
    reply: () =>
      report({
        missing: ["devices_without_observations"],
        devices: [
          ...report().devices,
          {
            device_id: "01923456-0000-7000-8000-00000000aaaa",
            observed: false,
            disconnections: 0,
            home_reset_started: 0,
            home_reset_confirmed: 0,
            home_reset_failed: 0,
          },
        ],
      }),
  });
  await page.goto(url);
  const table = page.getByRole("table", { name: "Device disconnections" });
  await expect(table.getByText("No records")).toHaveCount(1);
  const summary = page.getByRole("region", { name: "Summary" });
  await expect(summary).toContainText("Devices with records1of 2");
  await expect(summary).toContainText("Devices without records1");
  await expect(summary).toContainText("Disconnections4");
});

test("replacements in range and older ones without time are both stated", async ({
  page,
}) => {
  await mockReport(page, {
    reply: () =>
      report({
        missing: ["replacements_without_timestamp"],
        replacements_without_timestamp: 2,
        replacements: [
          {
            original_device_id: device.device_id,
            replacement_device_id: "01923456-0000-7000-8000-00000000bbbb",
            replaced_at_unix_ms: Date.UTC(2026, 9, 28, 16, 45, 0),
          },
        ],
      }),
  });
  await page.goto(url);
  const table = page.getByRole("table", { name: "Replacements" });
  await expect(table).toContainText("2026-10-29 00:45:00");
  await expect(table).toContainText("machine-01");
  await expect(page.getByRole("region", { name: "Summary" })).toContainText(
    "2 older replacements have no time",
  );
});

test("batches list submission only and never a duration", async ({ page }) => {
  await mockReport(page, {
    reply: () =>
      report({
        missing: ["batch_completion_timestamps_unavailable"],
        batches: [
          {
            operation_id: "op-123",
            action: "reset_home",
            submitted_at_unix_ms: Date.UTC(2026, 9, 28, 17),
            completed_at_unix_ms: null,
          },
        ],
      }),
  });
  await page.goto(url);
  const table = page.getByRole("table", { name: "Batch operations" });
  await expect(table).toContainText("op-123");
  await expect(table).toContainText("Reset Home directory");
  await expect(table).toContainText("Not recorded");
  await expect(page.getByRole("region", { name: "Summary" })).toContainText(
    "Completion times are not recorded",
  );
});

test("viewers have no Report view and never request it", async ({ page }) => {
  const requests = await mockReport(page, { role: "viewer" });
  await page.goto(url);
  await expect(page.getByRole("table", { name: "Events" })).toBeVisible();
  await expect(page.getByRole("group", { name: "Events view" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Export CSV" })).toHaveCount(0);
  expect(requests).toHaveLength(0);
});

test("a rejected range and an unavailable journal each get a clear state", async ({
  page,
}) => {
  let status = 400;
  await mockReport(page, { reply: () => status });
  await page.goto(url);
  await expect(page.getByText("The requested range is invalid")).toBeVisible();
  await expect(page.getByRole("button", { name: "Export CSV" })).toBeDisabled();
  status = 503;
  await page.reload();
  await expect(page.getByText("Journal unavailable; no report")).toBeVisible();
  await expect(page.getByText("0 failures")).toHaveCount(0);
});

test("range survives reload and can be switched from the Events view", async ({
  page,
}) => {
  const requests = await mockReport(page);
  await page.goto("/events");
  await page.getByRole("radio", { name: "Report" }).click();
  await expect(page).toHaveURL(/view=report/);
  await page.getByRole("radio", { name: "Custom" }).click();
  await expect(page).toHaveURL(/range=custom/);
  const search = new URL(page.url()).searchParams;
  const kept = [search.get("from"), search.get("to")];
  await page.reload();
  await expect(page.getByRole("radio", { name: "Custom" })).toBeChecked();
  const last = requests.at(-1)!;
  expect([last.get("from"), last.get("to")]).toEqual(kept);
  await page.getByRole("radio", { name: "Events" }).click();
  await expect(page.getByRole("table", { name: "Events" })).toBeVisible();
});

test.describe("narrow viewport", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test("report fits without horizontal page scroll", async ({ page }) => {
    await mockReport(page, {
      reply: () => report({ missing: ["devices_without_observations"] }),
    });
    await page.goto(url);
    await expect(
      page.getByRole("table", { name: "Device disconnections" }),
    ).toBeVisible();
    const overflow = await page.evaluate(
      () =>
        document.documentElement.scrollWidth -
        document.documentElement.clientWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
    await page.screenshot({ path: shot("w12-390.png"), fullPage: true });
  });
});

function shot(name: string) {
  return test.info().outputPath(name);
}
