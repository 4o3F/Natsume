import { expect, test, type Page } from "@playwright/test";

import type {
  DeviceSummary_Serialize as DeviceSummary,
  JournalHealth_Serialize as JournalHealth,
  WorkstationLayout,
} from "../src/api/generated/types";
import {
  bindingContext,
  emptyApiBody,
  fulfillJson,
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

const hall: WorkstationLayout = {
  areas: [
    { name: "Hall", rows: 2, columns: 3 },
    { name: "Lab", rows: 2, columns: 3 },
  ],
  positions: Array.from({ length: 12 }, (_, i) => ({
    seat_id: `seat-${i + 1}`,
    area: i < 6 ? "Hall" : "Lab",
    row: Math.floor((i % 6) / 3) + 1,
    column: (i % 3) + 1,
  })),
  device_groups: [],
};

/**
 * A-01..A-12 offline within 30 s (one burst), A-13 flapping online, A-14
 * healthy; B-01 and B-02 have no device. 16 seats in total.
 */
function build() {
  const fleet = targetFleet(14);
  const summaries = fleet.map((device) => summaryFor(device));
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
  const seats = [
    ...fleet.map((_, i) => ({
      seat_id: `seat-${i + 1}`,
      seat_code: `A-${String(i + 1).padStart(2, "0")}`,
    })),
    { seat_id: "seat-b1", seat_code: "B-01" },
    { seat_id: "seat-b2", seat_code: "B-02" },
  ];
  const bindings = fleet.map((device, i) => ({
    binding_id: `binding-${i + 1}`,
    seat_id: `seat-${i + 1}`,
    device_id: device.device_id,
  }));
  return { fleet, summaries, seats, bindings };
}

type State = ReturnType<typeof build> & {
  fail: boolean;
  summariesFail: boolean;
  layout: WorkstationLayout | "fail";
  requests: string[];
};

async function mock(page: Page, role: "admin" | "viewer", state: State) {
  await page.context().route("**/api/v2/**", (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    state.requests.push(`${request.method()} ${path}`);
    if (path === "/api/v2/session")
      return fulfillJson(route, 200, { ...operator, role });
    const unavailable = { code: "unavailable", title: "Down", status: 503 };
    if (state.fail && path !== "/api/v2/session")
      return fulfillJson(route, 503, unavailable);
    switch (path) {
      case "/api/v2/seats":
        return fulfillJson(route, 200, state.seats);
      case "/api/v2/bindings":
        return fulfillJson(route, 200, state.bindings);
      case "/api/v2/devices":
        return fulfillJson(route, 200, state.fleet);
      case "/api/v2/journal/device-summaries":
        return state.summariesFail
          ? fulfillJson(route, 503, unavailable)
          : fulfillJson(route, 200, {
              window_ms: 86_400_000,
              devices: state.summaries,
              journal,
            });
      case "/api/v2/workstation-layout":
        return state.layout === "fail"
          ? fulfillJson(route, 500, {
              code: "error",
              title: "Failed",
              status: 500,
            })
          : fulfillJson(route, 200, state.layout);
      default:
        return fulfillJson(route, 200, emptyApiBody(path));
    }
  });
}

function setup(patch: Partial<State> = {}): State {
  return {
    ...build(),
    fail: false,
    summariesFail: false,
    layout: hall,
    requests: [],
    ...patch,
  };
}

/** Numbers of a tile group: first line after the label. */
async function tileValue(page: Page, name: string | RegExp) {
  const text = await page
    .getByRole("group", { name, exact: typeof name === "string" })
    .innerText();
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)[1];
}

const healthLabels = [
  "Need a device",
  "Device unavailable",
  "Awaiting report",
  "In progress",
  "Problem",
  "Target met",
];
const contestLabels = ["Ready", "Not ready", "No current report"];

for (const role of ["admin", "viewer"] as const) {
  test(`${role} sees monitor numbers equal to the Seats overview`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    const state = setup();
    await mock(page, role, state);
    await page.goto("/monitor");
    await expect(page.getByRole("heading", { name: "Monitor" })).toBeVisible();
    await expect(
      page.getByRole("group", { name: "Target met", exact: true }),
    ).toContainText("of 16 seats");
    const wall: Record<string, string> = {};
    for (const label of healthLabels)
      wall[label] = await tileValue(page, label);
    for (const label of contestLabels)
      wall[`Desktop: ${label}`] = await tileValue(page, `Desktop: ${label}`);
    // 12 offline + 1 flapping online (all components converged) + 1 healthy
    expect(wall["Device unavailable"]).toBe("12");
    expect(wall["Need a device"]).toBe("2");
    expect(wall["Target met"]).toBe("2");

    await page.goto("/seats");
    const health = page.getByRole("region", { name: "Seat health" });
    const contest = page.getByRole("region", { name: "Contest desktop" });
    const seatsValue = async (
      region: ReturnType<Page["getByRole"]>,
      label: string,
    ) => {
      const text = await region
        .getByRole("button", { name: new RegExp(`^${label}\\b`) })
        .innerText();
      return text
        .split("\n")
        .map((line) => line.trim())
        .filter(Boolean)[1];
    };
    await expect(
      health.getByRole("button", { name: /^Target met\b/ }),
    ).toContainText("of 16 seats");
    await expect(
      health.getByRole("button", { name: /^Target met\b/ }),
    ).not.toContainText("—");
    for (const label of healthLabels)
      expect(await seatsValue(health, label), label).toBe(wall[label]);
    for (const label of contestLabels)
      expect(await seatsValue(contest, label), label).toBe(
        wall[`Desktop: ${label}`],
      );
  });

  test(`${role}: issues match the Devices issue view for a burst and a flapping device`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    const state = setup();
    await mock(page, role, state);
    await page.goto("/monitor");
    const issues = page.getByRole("region", { name: "Current issues" });
    const burst = issues.locator("li", { hasText: "12 devices offline" });
    await expect(burst).toBeVisible();
    const burstText = (await burst.getByText(/12 devices offline/).innerText())
      .replace(/\s+/g, " ")
      .trim();
    expect(burstText).toMatch(
      /^12 devices offline · disconnected between 2023-11-14 22:13:20 UTC\+00:00 and 2023-11-14 22:13:47 UTC\+00:00$/,
    );
    await expect(burst).toContainText("A-01, A-02");
    const flapping = issues.locator("li", { hasText: "A-13" });
    await expect(flapping).toContainText("Disconnected 4 times in 24h");
    await expect(flapping).toContainText("machine-13");
    expect(await tileValue(page, "Devices with issues")).toBe("13");
    expect(await tileValue(page, "Offline")).toBe("12");
    expect(await tileValue(page, "Repeated disconnects")).toBe("1");

    await page.goto("/devices");
    await page.getByRole("radio", { name: /^Current issues/ }).click();
    const table = page.getByRole("table", {
      name: "Current issues",
      exact: true,
    });
    await expect(table).toContainText(burstText);
    await expect(table).toContainText("Disconnected 4 times in 24h");
  });
}

test("history failure marks the issue list incomplete", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await mock(page, "viewer", setup({ summariesFail: true }));
  await page.goto("/monitor");
  await expect(page.getByText(/History incomplete: /)).toBeVisible();
  await expect(
    page.getByRole("region", { name: "Current issues" }),
  ).toContainText("Offline · disconnect time unknown");
  expect(await tileValue(page, "Repeated disconnects")).toBe("—");
  await expect(page.getByText(/Data out of date since/)).toHaveCount(0);
});

test("network failure shows an out-of-date banner, keeps data, and recovers", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.clock.install({ time: T0 });
  const state = setup();
  await mock(page, "admin", state);
  await page.goto("/monitor");
  await expect(page.getByText("Updated ")).toBeVisible();
  await expect(
    page.getByRole("group", { name: "Device unavailable", exact: true }),
  ).toContainText("12");
  await expect(page.getByText(/Data out of date/)).toHaveCount(0);

  state.fail = true;
  await page.clock.runFor(11_000);
  const banner = page.getByRole("alert").filter({
    hasText: "Data out of date since",
  });
  await expect(banner).toContainText(
    /Data out of date since \d{4}-\d\d-\d\d \d\d:\d\d:\d\d/,
  );
  await expect(banner).toContainText("Refresh failed for");
  // Last data is kept and the headline stays at the last success.
  expect(await tileValue(page, "Device unavailable")).toBe("12");
  await expect(page.getByText("Updated ")).toBeVisible();

  // Network returns with changed data; polling continues without a reload.
  state.fail = false;
  goOnline(state.fleet[0]);
  await page.clock.runFor(11_000);
  await expect(page.getByText(/Data out of date/)).toHaveCount(0);
  expect(await tileValue(page, "Device unavailable")).toBe("11");
  expect(state.requests.every((r) => r.startsWith("GET "))).toBe(true);
});

function goOnline(device: Fleet[number]) {
  const online = targetFleet(1)[0];
  device.convergence = online.convergence;
}

test("an unreachable server shows data unavailable, never zeros", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const state = setup({ fail: true });
  await mock(page, "admin", state);
  await page.goto("/monitor");
  await expect(page.getByText("Data unavailable")).toBeVisible();
  expect(await tileValue(page, "Target met")).toBe("—");
});

test("the wall is read-only and shows no credentials", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const state = setup();
  await mock(page, "admin", state);
  await page.goto("/monitor");
  await expect(page.getByText("Updated ")).toBeVisible();
  await expect(
    page.getByRole("region", { name: "Current issues" }),
  ).toContainText("A-13");
  const buttons = page.locator("main").getByRole("button");
  await expect(buttons).toHaveCount(1);
  await expect(buttons).toHaveText("Full screen");
  await expect(page.locator("main").getByRole("link")).toHaveCount(0);
  await expect(
    page.locator("main input, main select, main textarea"),
  ).toHaveCount(0);
  const html = await page.locator("main").innerHTML();
  for (const secret of [
    bindingContext.domjudge_username,
    bindingContext.binding_id,
    bindingContext.account_id,
  ])
    expect(html.toLowerCase()).not.toContain(secret.toLowerCase());
  expect(state.requests.every((r) => r.startsWith("GET "))).toBe(true);
});

test("full screen can be left with Esc and with the visible control", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await mock(page, "viewer", setup());
  await page.goto("/monitor");
  await expect(page.getByText("Updated ")).toBeVisible();
  const enter = page.getByRole("button", { name: "Full screen" });
  await enter.focus();
  await page.keyboard.press("Enter");
  const exit = page.getByRole("button", { name: "Exit full screen" });
  await expect(exit).toBeVisible();
  // Chrome-less: the sidebar and header are covered by the wall.
  const covered = await page.evaluate(() => {
    const crumb = document.querySelector('[aria-label="Breadcrumb"]')!;
    const box = crumb.getBoundingClientRect();
    const top = document.elementFromPoint(box.x + 4, box.y + box.height / 2);
    return !crumb.contains(top);
  });
  expect(covered).toBe(true);
  await page.keyboard.press("Escape");
  await expect(enter).toBeVisible();
  await enter.click();
  await expect(exit).toBeVisible();
  await exit.focus();
  await page.keyboard.press("Enter");
  await expect(enter).toBeVisible();
  await expect
    .poll(() => page.evaluate(() => document.fullscreenElement === null))
    .toBe(true);
});

test("without a layout the area overview is a prefix list, never areas", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const emptyLayout = { areas: [], positions: [], device_groups: [] };
  await mock(page, "viewer", setup({ layout: emptyLayout }));
  await page.goto("/monitor");
  const panel = page.getByRole("region", { name: "Area overview" });
  await expect(panel.getByRole("heading")).toHaveText("Seat code prefixes");
  await expect(panel).toContainText("not by location");
  await expect(panel.getByRole("listitem", { name: "Prefix A" })).toContainText(
    "14 seats",
  );
  await expect(panel.getByRole("listitem", { name: "Prefix B" })).toContainText(
    "2 seats",
  );
  await expect(panel).not.toContainText("Hall");
});

test("a failed layout falls back to prefixes and a layout shows areas", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const state = setup({ layout: "fail" });
  await mock(page, "viewer", state);
  await page.goto("/monitor");
  const panel = page.getByRole("region", { name: "Area overview" });
  await expect(panel.getByRole("heading")).toHaveText("Seat code prefixes");
  state.layout = hall;
  await page.reload();
  await expect(panel.getByRole("heading")).toHaveText("Areas");
  await expect(
    panel.getByRole("listitem", { name: "Area Hall" }),
  ).toContainText("6 seats");
  await expect(panel.getByRole("listitem", { name: "Area Lab" })).toContainText(
    "6 seats",
  );
  await expect(
    panel.getByRole("listitem", { name: "Area Not placed" }),
  ).toContainText("4 seats");
});

for (const [width, height] of [
  [1920, 1080],
  [1280, 720],
] as const) {
  test(`the wall fits ${width}x${height} without page scrolling`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height });
    await mock(page, "viewer", setup());
    await page.goto("/monitor");
    await expect(page.getByText("Updated ")).toBeVisible();
    await expect(
      page.getByRole("region", { name: "Current issues" }),
    ).toContainText("A-13");
    const overflow = await page.evaluate(() => ({
      y: document.documentElement.scrollHeight - window.innerHeight,
      x: document.documentElement.scrollWidth - window.innerWidth,
    }));
    expect(overflow.y).toBeLessThanOrEqual(1);
    expect(overflow.x).toBeLessThanOrEqual(0);
  });
}

test("390 px stays usable", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mock(page, "viewer", setup());
  await page.goto("/monitor");
  await expect(page.getByText("Updated ")).toBeVisible();
  await expect(page.getByRole("button", { name: "Full screen" })).toBeVisible();
  expect(await tileValue(page, "Target met")).toBe("2");
  const overflowX = await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth,
  );
  expect(overflowX).toBeLessThanOrEqual(0);
});
