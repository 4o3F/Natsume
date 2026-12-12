import {
  expect,
  test,
  type BrowserContext,
  type Locator,
  type Page,
} from "@playwright/test";

import {
  confirmAll,
  fulfillJson,
  mockTargets,
  operator,
  targetFleet,
} from "./fixtures/devices";

import type {
  BatchAction,
  BatchDetailResponse_Serialize as BatchDetail,
  BatchSummary_Serialize as BatchSummary,
} from "../src/api/generated/types";

type Fleet = ReturnType<typeof targetFleet>;

const receipt = (page: Page) =>
  page.getByRole("region", { name: "Target submission", exact: true });
const tile = (scope: Locator, name: string) =>
  scope.getByRole("button", { name: new RegExp(`^${name}\\b`) });
const history = (page: Page) =>
  page.locator("details").filter({ hasText: "Recent operations" });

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

/** Mutable batch served for every detail request, built per operation id. */
type Served = {
  build: (operationId: string) => { status: number; body: unknown };
  requests: string[];
};

async function serveBatches(
  context: BrowserContext,
  list: BatchSummary[] = [],
): Promise<Served> {
  const served: Served = {
    build: () => ({ status: 404, body: notFound }),
    requests: [],
  };
  await context.route("**/api/v2/target-submissions**", (route) => {
    const request = route.request();
    if (request.method() !== "GET") return route.fallback();
    const path = new URL(request.url()).pathname;
    served.requests.push(path);
    if (path === "/api/v2/target-submissions")
      return fulfillJson(route, 200, list);
    const id = decodeURIComponent(path.split("/").at(-1)!);
    const { status, body } = served.build(id);
    return fulfillJson(route, status, body);
  });
  return served;
}

const notFound = {
  code: "batch_not_found",
  status: 404,
  title: "Batch not found",
};

function detailOf(
  fleet: Fleet,
  action: BatchAction,
  options: {
    rejected?: string[];
    versions?: Record<string, [string, string | null]>;
    expires?: number | null;
  } = {},
): (operationId: string) => { status: number; body: BatchDetail } {
  return (operationId) => {
    const rejected = new Set(options.rejected ?? []);
    const results = fleet.map((device) =>
      rejected.has(device.device_id)
        ? {
            device_id: device.device_id,
            status: "rejected" as const,
            code: "epoch_exhausted" as const,
            message: "Target epoch is exhausted",
          }
        : { device_id: device.device_id, status: "submitted" as const },
    );
    return {
      status: 200,
      body: {
        summary: {
          operation_id: operationId,
          action,
          submitted_at_unix_ms: 1_700_000_050_000,
          expires_at_unix_ms: options.expires ?? null,
        },
        receipt: { operation_id: operationId, results },
        versions: fleet
          .filter((device) => !rejected.has(device.device_id))
          .map((device) => {
            const [submitted, current] = options.versions?.[
              device.device_id
            ] ?? ["1", "1"];
            return {
              device_id: device.device_id,
              submitted_version: submitted,
              current_version: current,
            };
          }),
      },
    };
  };
}

function resetting(device: Fleet[number]) {
  device.convergence.home.actual = {
    state: "resetting",
    completed_reset_epoch: 0,
  };
}

function completed(device: Fleet[number], epoch = 1) {
  device.convergence.home.actual = {
    state: "steady",
    completed_reset_epoch: epoch,
  };
}

/**
 * The server marks Home converged once the completed epoch reaches the
 * target; the shared mock leaves it drifted after a submission. Apply that
 * here and refresh the page's device lists.
 */
async function settle(page: Page | null, fleet: Fleet) {
  for (const device of fleet) {
    const { home } = device.convergence;
    if (home.actual?.state !== "steady") continue;
    home.target_reset_epoch = home.actual.completed_reset_epoch;
    home.status = "converged";
  }
  if (page) await page.getByRole("timer").getByRole("button").click();
}

test("500 devices split into rejected, confirmed, in progress and offline without losing any", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(500);
  for (const [index, device] of fleet.entries()) {
    if (index < 2) continue; // rejected
    if (index < 495) completed(device);
    else if (index < 498) resetting(device);
    else goOffline(device);
  }
  const api = await mockTargets(context, fleet);
  const served = await serveBatches(context);
  api.rejections.set(fleet[0].device_id, "Target epoch is exhausted");
  api.rejections.set(fleet[1].device_id, "Target epoch is exhausted");
  served.build = detailOf(fleet, "reset_home", {
    rejected: [fleet[0].device_id, fleet[1].device_id],
  });
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  await settle(page, fleet);
  const progress = receipt(page).getByRole("region", {
    name: "Observed progress",
    exact: true,
  });
  await expect(tile(progress, "Confirmed")).toContainText("493");
  await expect(tile(progress, "Rejected")).toContainText("2");
  await expect(tile(progress, "In progress")).toContainText("3");
  await expect(tile(progress, "Offline")).toContainText("2");
  await expect(tile(progress, "Overridden")).toContainText("0");
  await expect(tile(progress, "Unknown")).toContainText("0");
  await expect(receipt(page)).toContainText("498 submitted, 2 rejected");

  await tile(progress, "Offline").click();
  await expect(tile(progress, "Offline")).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  const rows = progress.getByRole("row");
  await expect(rows).toHaveCount(3); // header + 2
  await expect(rows.nth(1)).toContainText("A-499");
  await expect(rows.nth(2)).toContainText("A-500");
  await expect(rows.nth(1)).toContainText("Offline · target kept");

  await tile(progress, "Rejected").click();
  await expect(progress.getByRole("row")).toHaveCount(3);
  await expect(progress.getByRole("row").nth(1)).toContainText(
    "Target epoch is exhausted",
  );
  await expect(tile(progress, "Offline")).toHaveAttribute(
    "aria-pressed",
    "false",
  );
  await tile(progress, "Rejected").click();
  await expect(progress.getByRole("table")).toHaveCount(0);
});

test("a device added after submission is not counted", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(3);
  for (const device of fleet) completed(device);
  await mockTargets(context, fleet);
  const served = await serveBatches(context);
  served.build = detailOf([...fleet], "reset_home");
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  await settle(page, fleet);
  const progress = receipt(page).getByRole("region", {
    name: "Observed progress",
    exact: true,
  });
  await expect(tile(progress, "Confirmed")).toContainText("3");
  const late = structuredClone(fleet[0]);
  late.device_id = "01923456-789a-7bcd-8ef0-00000000ffff";
  late.machine_hardware_id = "machine-late";
  fleet.push(late);
  await page.getByRole("timer").getByRole("button").click();
  await expect(
    page
      .getByRole("table", { name: "Device targets", exact: true })
      .locator("tbody tr"),
  ).toHaveCount(4);
  await expect(tile(progress, "Confirmed")).toContainText("of 3");
  await expect(tile(progress, "Unknown")).toContainText("0");
});

test("overridden appears only where versions differ, even when a later epoch completed", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(4);
  resetting(fleet[0]);
  resetting(fleet[1]);
  completed(fleet[2]);
  completed(fleet[3], 5); // later reset passed the submitted epoch
  await mockTargets(context, fleet);
  const served = await serveBatches(context);
  served.build = detailOf(fleet, "reset_home", {
    versions: {
      [fleet[0].device_id]: ["1", "1"],
      [fleet[1].device_id]: ["1", "2"],
      [fleet[2].device_id]: ["1", "1"],
      [fleet[3].device_id]: ["1", "5"],
    },
  });
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  await settle(page, fleet);
  const progress = receipt(page).getByRole("region", {
    name: "Observed progress",
    exact: true,
  });
  await expect(tile(progress, "In progress")).toContainText("1");
  await expect(tile(progress, "Overridden")).toContainText("2");
  await expect(tile(progress, "Confirmed")).toContainText("1");
  await tile(progress, "Overridden").click();
  await expect(progress.getByRole("row").nth(1)).toContainText("A-02");
  await expect(progress.getByRole("row").nth(2)).toContainText("A-04");
  await expect(progress.getByRole("row").nth(2)).toContainText(
    "Overridden by a later operation",
  );
  await tile(progress, "Confirmed").click();
  await expect(progress.getByRole("row")).toHaveCount(2);
  await expect(progress.getByRole("row").nth(1)).toContainText("A-03");
  await expect(progress.getByRole("row").nth(1)).toContainText(
    "Reset #1 confirmed",
  );
});

test("power off for an offline device is never confirmed", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(2);
  await mockTargets(context, fleet);
  const served = await serveBatches(context);
  served.build = detailOf(fleet, "power_off", {
    expires: Date.now() + 3_600_000,
  });
  await page.goto("/targets");
  await page
    .getByRole("region", { name: "All device actions", exact: true })
    .getByRole("button", { name: "Power off online devices (2)" })
    .click();
  const dialog = page.getByRole("alertdialog");
  await dialog
    .getByRole("textbox", { name: "Power-off confirmation", exact: true })
    .fill("POWER OFF 2");
  await dialog.getByRole("button", { name: "Power off 2 devices" }).click();
  const progress = receipt(page).getByRole("region", {
    name: "Observed progress",
    exact: true,
  });
  await expect(tile(progress, "In progress")).toContainText("2");
  await expect(tile(progress, "Confirmed")).toContainText("0");
  goOffline(fleet[1]);
  await page.getByRole("timer").getByRole("button").click();
  await expect(tile(progress, "Offline")).toContainText("1");
  await expect(tile(progress, "Confirmed")).toContainText("0");
  await tile(progress, "Offline").click();
  await expect(progress.getByRole("row").nth(1)).toContainText(
    "Offline · shutdown not proven",
  );
  await tile(progress, "In progress").click();
  await expect(progress.getByRole("row").nth(1)).toContainText(
    "Shutdown requested, still online",
  );
});

test("an older receipt without a stored batch cannot be verified", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(3);
  const api = await mockTargets(context, fleet);
  api.rejections.set(fleet[2].device_id, "Target epoch is exhausted");
  await serveBatches(context); // default 404 is replaced below
  await context.unroute("**/api/v2/target-submissions**");
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  const progress = receipt(page).getByRole("region", {
    name: "Observed progress",
    exact: true,
  });
  await expect(progress).toContainText(
    "Progress cannot be verified. Progress cannot be verified for operations submitted before history was recorded.",
  );
  await expect(tile(progress, "Unknown")).toContainText("2");
  await expect(tile(progress, "Rejected")).toContainText("1");
  await expect(tile(progress, "Confirmed")).toContainText("0");
  await expect(receipt(page)).toContainText("2 submitted, 1 rejected");
});

test("a failed detail request keeps the receipt split and does not guess", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(3);
  await mockTargets(context, fleet);
  const served = await serveBatches(context);
  served.build = () => ({
    status: 500,
    body: {
      code: "batch_history_unavailable",
      status: 500,
      title: "Batch history unavailable",
    },
  });
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  await expect(receipt(page)).toContainText(
    "Progress unavailable: Batch history unavailable",
  );
  await expect(receipt(page)).toContainText("3 submitted, 0 rejected");
  await expect(
    receipt(page).getByRole("button", { name: /^Confirmed/ }),
  ).toHaveCount(0);
});

test("recent operations open a detail that survives reload", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(3);
  for (const device of fleet) completed(device);
  await settle(null, fleet);
  const api = await mockTargets(context, fleet);
  const opId = "01912345-6789-7abc-8def-0123456789ee";
  const list: BatchSummary[] = [
    {
      operation_id: opId,
      action: "reset_home",
      submitted_at_unix_ms: 1_700_000_050_000,
      expires_at_unix_ms: null,
    },
    {
      operation_id: "01912345-6789-7abc-8def-0123456789ef",
      action: "power_off",
      submitted_at_unix_ms: 1_700_000_000_000,
      expires_at_unix_ms: 1_700_000_060_000,
    },
  ];
  const served = await serveBatches(context, list);
  served.build = detailOf(fleet, "reset_home");
  await page.goto("/targets");
  expect(served.requests).toEqual([]); // collapsed: nothing requested
  await history(page).getByText("Recent operations").first().click();
  const table = page.getByRole("table", {
    name: "Recent operations",
    exact: true,
  });
  await expect(table.getByRole("row")).toHaveCount(3);
  await table.getByRole("row").nth(1).click();
  await expect(page).toHaveURL(new RegExp(`operation=${opId}`));
  const detail = page.getByRole("region", {
    name: "Operation detail",
    exact: true,
  });
  await expect(tile(detail, "Confirmed")).toContainText("3");
  await expect(detail.getByRole("button", { name: /retry/i })).toHaveCount(0);
  expect(api.writes).toHaveLength(0);

  await page.reload();
  await expect(detail).toBeVisible();
  await expect(tile(detail, "Confirmed")).toContainText("3");
  await detail.getByRole("button", { name: "Close", exact: true }).click();
  await expect(page).not.toHaveURL(/operation=/);
});

test("an unknown operation says it was not found or not yours", async ({
  page,
  context,
}) => {
  await mockTargets(context, targetFleet(2));
  await serveBatches(context);
  await page.goto("/targets?operation=01912345-6789-7abc-8def-0123456789aa");
  await expect(
    page.getByRole("region", { name: "Operation detail", exact: true }),
  ).toContainText("Operation not found or not yours");
});

test("an empty history says so", async ({ page, context }) => {
  await mockTargets(context, targetFleet(2));
  await serveBatches(context, []);
  await page.goto("/targets");
  await history(page).getByText("Recent operations").first().click();
  await expect(page.getByText("No recorded operations yet.")).toBeVisible();
});

test("viewers have no history and never request batch endpoints", async ({
  page,
  context,
}) => {
  await mockTargets(context, targetFleet(2));
  const served = await serveBatches(context, []);
  await context.route("**/api/v2/session", (route) =>
    fulfillJson(route, 200, { ...operator, role: "viewer" }),
  );
  await page.goto("/targets?operation=01912345-6789-7abc-8def-0123456789aa");
  await expect(page.locator("tbody tr")).toHaveCount(2);
  await expect(page.getByText("Recent operations")).toHaveCount(0);
  await page.waitForTimeout(300);
  expect(served.requests).toEqual([]);
});

test("retry still resends only the rejected devices", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(3);
  for (const device of fleet) completed(device);
  const api = await mockTargets(context, fleet);
  const served = await serveBatches(context);
  api.rejections.set(fleet[1].device_id, "Target epoch is exhausted");
  served.build = detailOf(fleet, "reset_home", {
    rejected: [fleet[1].device_id],
  });
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  await settle(page, fleet);
  await expect(receipt(page)).toContainText("2 submitted, 1 rejected");
  await expect(
    tile(
      receipt(page).getByRole("region", { name: "Observed progress" }),
      "Confirmed",
    ),
  ).toContainText("2");
  api.rejections.clear();
  await receipt(page)
    .getByRole("button", { name: "Retry failed devices", exact: true })
    .click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Retry failed devices", exact: true })
    .click();
  await expect(receipt(page)).toContainText("1 submitted, 0 rejected");
  expect(api.writes).toHaveLength(2);
  expect(api.writes[1]).toMatchObject({
    scope: { kind: "devices", device_ids: [fleet[1].device_id] },
  });
  expect(api.writes[1].operation_id).not.toBe(api.writes[0].operation_id);
});

test("a failed detail refresh keeps the receipt split but shows accepted devices unknown", async ({
  page,
  context,
}) => {
  const fleet = targetFleet(3);
  for (const device of fleet) completed(device);
  const api = await mockTargets(context, fleet);
  const served = await serveBatches(context);
  api.rejections.set(fleet[2].device_id, "Target epoch is exhausted");
  served.build = detailOf(fleet, "reset_home", {
    rejected: [fleet[2].device_id],
  });
  await page.goto("/targets");
  await confirmAll(page, "Reset home");
  await settle(page, fleet);
  const progress = receipt(page).getByRole("region", {
    name: "Observed progress",
    exact: true,
  });
  await expect(tile(progress, "Confirmed")).toContainText("2");

  served.build = () => ({
    status: 500,
    body: {
      code: "batch_history_unavailable",
      status: 500,
      title: "Batch history unavailable",
    },
  });
  await page.evaluate(() =>
    window.dispatchEvent(new Event("visibilitychange")),
  );
  await expect(receipt(page)).toContainText("Progress refresh failed");
  await expect(tile(progress, "Unknown")).toContainText("2");
  await expect(tile(progress, "Confirmed")).toContainText("0");
  await expect(tile(progress, "In progress")).toContainText("0");
  await expect(tile(progress, "Rejected")).toContainText("1");
  await expect(receipt(page)).toContainText("2 submitted, 1 rejected");
  await tile(progress, "Unknown").click();
  await expect(progress.getByRole("row").nth(1)).toContainText(
    "Observation out of date",
  );
  await tile(progress, "Rejected").click();
  await expect(progress.getByRole("row").nth(1)).toContainText(
    "Target epoch is exhausted",
  );
});

test.describe("contradictory device queries", () => {
  /** Serves a different device list to the two target-page queries. */
  async function serveSplit(
    page: Page,
    context: BrowserContext,
    newer: "all" | "enabled",
  ) {
    const fleet = targetFleet(1);
    completed(fleet[0]);
    await settle(null, fleet);
    const confirmedCopy = structuredClone(fleet[0]);
    const behind = structuredClone(fleet[0]);
    behind.convergence.home.actual = {
      state: "resetting",
      completed_reset_epoch: 0,
    };
    behind.convergence.home.status = "reconciling";
    const stamp = (copy: typeof behind, at: number) => {
      copy.convergence.received_at_unix_ms = at;
      return copy;
    };
    const enabledNewer = newer === "enabled";
    const enabledList = [
      enabledNewer ? stamp(confirmedCopy, 9_000) : stamp(confirmedCopy, 1_000),
    ];
    const allList = [
      enabledNewer ? stamp(behind, 1_000) : stamp(behind, 9_000),
    ];
    await mockTargets(context, fleet);
    await context.route("**/api/v2/devices**", (route) => {
      const url = new URL(route.request().url());
      if (url.pathname !== "/api/v2/devices") return route.fallback();
      return fulfillJson(
        route,
        200,
        url.searchParams.get("state") === "enabled" ? enabledList : allList,
      );
    });
    const served = await serveBatches(context);
    served.build = detailOf(fleet, "reset_home");
    await page.goto("/targets");
    await confirmAll(page, "Reset home");
  }
  const progressOf = (page: Page) =>
    receipt(page).getByRole("region", {
      name: "Observed progress",
      exact: true,
    });

  test("the newer observation wins when the enabled query is newer", async ({
    page,
    context,
  }) => {
    await serveSplit(page, context, "enabled");
    await expect(tile(progressOf(page), "Confirmed")).toContainText("1");
    await expect(tile(progressOf(page), "In progress")).toContainText("0");
  });

  test("the newer observation wins when the full query is newer", async ({
    page,
    context,
  }) => {
    await serveSplit(page, context, "all");
    await expect(tile(progressOf(page), "In progress")).toContainText("1");
    await expect(tile(progressOf(page), "Confirmed")).toContainText("0");
  });
});

for (const width of [1280, 390]) {
  test(`progress and history fit a ${width}px viewport`, async ({
    page,
    context,
  }) => {
    await page.setViewportSize({ width, height: 800 });
    const fleet = targetFleet(4);
    resetting(fleet[0]);
    goOffline(fleet[1]);
    for (const device of fleet.slice(2)) completed(device);
    await mockTargets(context, fleet);
    const served = await serveBatches(context, [
      {
        operation_id: "01912345-6789-7abc-8def-0123456789ee",
        action: "reset_home",
        submitted_at_unix_ms: 1_700_000_050_000,
        expires_at_unix_ms: null,
      },
    ]);
    served.build = detailOf(fleet, "reset_home");
    await page.goto("/targets");
    await confirmAll(page, "Reset home");
    await settle(page, fleet);
    const progress = receipt(page).getByRole("region", {
      name: "Observed progress",
      exact: true,
    });
    await tile(progress, "Offline").click();
    await expect(progress.getByRole("row")).toHaveCount(2);
    await history(page).getByText("Recent operations").first().click();
    await page
      .getByRole("table", { name: "Recent operations", exact: true })
      .getByRole("row")
      .nth(1)
      .click();
    await expect(
      page.getByRole("region", { name: "Operation detail", exact: true }),
    ).toBeVisible();
    const overflow = await page.evaluate(
      () =>
        document.documentElement.scrollWidth -
        document.documentElement.clientWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
  });
}
