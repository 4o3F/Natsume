import { expect, test, type Locator, type Page } from "@playwright/test";

import {
  fulfillJson,
  mockTargets,
  operator,
  targetFleet,
} from "./fixtures/devices";

type Fleet = ReturnType<typeof targetFleet>;

const fleetActions = (page: Page) =>
  page.getByRole("region", { name: "All device actions", exact: true });

/** Value shown next to a preview label such as "Offline". */
const previewValue = (dialog: Locator, name: string) =>
  dialog
    .locator("dt", { hasText: new RegExp(`^${name}$`) })
    .locator("xpath=following-sibling::dd[1]");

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

/**
 * A-01 contest, A-02 waiting, A-03 offline, A-04 awaiting a fresh report,
 * A-05 older reset epoch, A-06 reset completed.
 */
function reviewFleet() {
  const fleet = targetFleet(6);
  fleet[1].convergence.session_control.actual!.foreground = "waiting";
  goOffline(fleet[2]);
  fleet[2].convergence.home.target_reset_epoch = 3;
  goOffline(fleet[3]);
  fleet[3].convergence.connection_state = "awaiting_fresh_state";
  fleet[3].convergence.home.target_reset_epoch = 1;
  fleet[4].convergence.home.target_reset_epoch = 2;
  fleet[4].convergence.home.actual = {
    state: "steady",
    completed_reset_epoch: 1,
  };
  fleet[4].convergence.home.status = "drifted";
  fleet[5].convergence.home.target_reset_epoch = 1;
  fleet[5].convergence.home.actual = {
    state: "steady",
    completed_reset_epoch: 1,
  };
  return fleet;
}

async function mockSummaries(
  page: Page,
  fleet: Fleet,
  { fail = false }: { fail?: boolean } = {},
) {
  await page.context().route("**/api/v2/journal/device-summaries*", (route) =>
    fail
      ? fulfillJson(route, 503, {
          code: "unavailable",
          title: "Unavailable",
          status: 503,
        })
      : fulfillJson(route, 200, {
          window_ms: 86_400_000,
          devices: [
            {
              device_id: fleet[2].device_id,
              last_connected_at: 1_700_000_000_000,
              last_disconnected_at: 1_700_000_050_000,
              last_disconnect_reason: "ping_silence",
              disconnects: 1,
            },
          ],
        }),
  );
}

test("fleet reset and power-off previews classify the same devices differently", async ({
  page,
  context,
}) => {
  const fleet = reviewFleet();
  const api = await mockTargets(context, fleet);
  await page.goto("/targets");
  await fleetActions(page)
    .getByRole("button", { name: "Reset home", exact: true })
    .click();
  const dialog = page.getByRole("alertdialog");
  await expect(previewValue(dialog, "Operation")).toHaveText("Reset home");
  await expect(previewValue(dialog, "Scope")).toHaveText("All enabled devices");
  await expect(previewValue(dialog, "Estimated affected")).toHaveText(
    "6 devices",
  );
  await expect(previewValue(dialog, "Offline")).toHaveText("1 device");
  await expect(dialog).toContainText(
    "Offline devices keep this target and may execute it after they reconnect.",
  );
  await expect(dialog).toContainText("the Server determines the final list");
  await expect(dialog).toContainText("unsaved work is lost");
  await dialog.getByText("On the contest desktop: 3 devices").click();
  await expect(dialog.getByRole("listitem")).toHaveText([
    "A-01",
    "A-05",
    "A-06",
  ]);
  await dialog.getByText("Unknown state: 2 devices").click();
  await expect(dialog.getByRole("listitem")).toHaveText([
    "A-01",
    "A-05",
    "A-06",
    "A-03",
    "A-04",
  ]);
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(api.writes).toHaveLength(0);

  await fleetActions(page)
    .getByRole("button", { name: /^Power off online devices/ })
    .click();
  await expect(previewValue(dialog, "Operation")).toHaveText(
    "Power off online devices",
  );
  await expect(previewValue(dialog, "Scope")).toHaveText(
    "Online enabled devices",
  );
  await expect(previewValue(dialog, "Estimated affected")).toHaveText(
    "4 devices",
  );
  await expect(previewValue(dialog, "Offline")).toHaveText("1 device");
  await expect(dialog).toContainText(
    "Offline devices are excluded and will not shut down later.",
  );
  await expect(dialog).toContainText("60 seconds");
  await expect(dialog.getByText("Unknown state: 0 devices")).toBeVisible();
  await expect(
    dialog.getByRole("button", { name: "Power off 4 devices", exact: true }),
  ).toBeDisabled();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  expect(api.writes).toHaveLength(0);
});

test("selected rows show an impact preview before reset", async ({
  page,
  context,
}) => {
  const fleet = reviewFleet();
  const api = await mockTargets(context, fleet);
  await page.goto("/targets");
  for (const seat of ["A-01", "A-03"]) {
    await page
      .getByRole("row")
      .filter({ hasText: fleet[Number(seat.slice(2)) - 1].machine_hardware_id })
      .getByRole("checkbox")
      .check();
  }
  const bar = page.getByRole("toolbar", { name: "Selection actions" });
  await bar.getByRole("button", { name: "Reset home", exact: true }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(previewValue(dialog, "Scope")).toHaveText("2 selected devices");
  await expect(previewValue(dialog, "Estimated affected")).toHaveText(
    "2 devices",
  );
  await expect(previewValue(dialog, "Offline")).toHaveText("1 device");
  await expect(
    dialog.getByText("On the contest desktop: 1 device"),
  ).toBeVisible();
  await expect(dialog.getByText("Unknown state: 1 device")).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  expect(api.writes).toHaveLength(0);
  await bar.getByRole("button", { name: "Terminate", exact: true }).click();
  await expect(dialog).toContainText("Home files are preserved");
  await expect(dialog).toContainText("may be lost");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  expect(api.writes).toHaveLength(0);
});

test("offline and reset unconfirmed views list targets with distinct reset states", async ({
  page,
  context,
}) => {
  const fleet = reviewFleet();
  await mockTargets(context, fleet);
  await mockSummaries(page, fleet);
  await page.goto("/targets");
  await expect(page.getByRole("radio")).toHaveText([
    "All devices (6)",
    "Offline (1)",
    "Reset unconfirmed (3)",
  ]);
  await page.getByRole("radio", { name: /^Offline/ }).click();
  const rows = page.locator("tbody tr");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText("A-03");
  await expect(rows.first()).toContainText("Reset epoch: #3");
  await expect(rows.first()).toContainText("Offline · no current confirmation");
  await expect(rows.first()).toContainText("Last seen");
  await expect(
    page.getByText("It does not prove the command was not delivered", {
      exact: false,
    }),
  ).toBeVisible();

  await page.getByRole("radio", { name: /^Reset unconfirmed/ }).click();
  await expect(rows).toHaveCount(3);
  for (const width of [1280, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    for (const name of ["Reset", "Last observation"]) {
      const box = await page
        .getByRole("columnheader", { name, exact: true })
        .boundingBox();
      expect(box!.x + box!.width, `${name} at ${width}px`).toBeLessThanOrEqual(
        width,
      );
    }
  }
  await expect(rows.filter({ hasText: "A-03" })).toContainText(
    "Offline · no current confirmation",
  );
  await expect(rows.filter({ hasText: "A-04" })).toContainText(
    "Awaiting first report",
  );
  await expect(rows.filter({ hasText: "A-05" })).toContainText(
    "Older reset confirmed (#1), target #2",
  );
  await expect(rows.filter({ hasText: "A-06" })).toHaveCount(0);

  await rows.filter({ hasText: "A-05" }).click();
  const sheet = page.getByRole("dialog");
  await expect(
    sheet.getByText("Older reset confirmed (#1), target #2"),
  ).toBeVisible();
  await expect(
    sheet.getByRole("link", { name: "Open in Devices" }),
  ).toHaveAttribute("href", "/devices?q=A-05");
  await expect(
    sheet.getByRole("button", { name: /revoke|cancel/i }),
  ).toHaveCount(0);
});

test("last connection is unknown when journal summaries fail", async ({
  page,
  context,
}) => {
  const fleet = reviewFleet();
  await mockTargets(context, fleet);
  await mockSummaries(page, fleet, { fail: true });
  await page.goto("/targets");
  await page.getByRole("radio", { name: /^Offline/ }).click();
  await expect(page.locator("tbody tr").first()).toContainText(
    "Last seen unknown",
  );
  await expect(
    page.getByText("Connection history is unavailable"),
  ).toBeVisible();
});

test("viewers see the review views without action controls", async ({
  page,
  context,
}) => {
  const fleet = reviewFleet();
  await mockTargets(context, fleet);
  await mockSummaries(page, fleet);
  await context.route("**/api/v2/session", (route) =>
    fulfillJson(route, 200, { ...operator, role: "viewer" }),
  );
  await page.goto("/targets");
  await page.getByRole("radio", { name: /^Reset unconfirmed/ }).click();
  await expect(page.locator("tbody tr")).toHaveCount(3);
  await expect(page.getByText("Awaiting first report")).toBeVisible();
  await expect(fleetActions(page)).toHaveCount(0);
  await expect(page.getByRole("checkbox", { name: /^Select/ })).toHaveCount(0);
});

test("a failed refresh keeps the alert and last rows in review views", async ({
  page,
  context,
}) => {
  const fleet = reviewFleet();
  await mockTargets(context, fleet);
  await mockSummaries(page, fleet);
  await page.clock.install();
  await page.goto("/targets");
  await page.getByRole("radio", { name: /^Offline/ }).click();
  await context.route(/\/api\/v2\/devices(?:\?.*)?$/, (route) =>
    fulfillJson(route, 503, {
      code: "unavailable",
      title: "Temporarily unavailable",
      status: 503,
    }),
  );
  await page.clock.runFor(10_000);
  await expect(page.getByRole("alert")).toContainText("Refresh failed");
  await expect(page.locator("tbody tr")).toHaveCount(1);
});

for (const [width, height] of [
  [390, 844],
  [1280, 720],
] as const) {
  test(`preview dialogs fit a ${width}x${height} viewport`, async ({
    page,
    context,
  }) => {
    await page.setViewportSize({ width, height });
    const fleet = reviewFleet();
    await mockTargets(context, fleet);
    await page.goto("/targets");
    const dialog = page.getByRole("alertdialog");
    for (const open of [
      () =>
        fleetActions(page)
          .getByRole("button", { name: "Reset home", exact: true })
          .click(),
      () =>
        fleetActions(page)
          .getByRole("button", { name: /^Power off online devices/ })
          .click(),
    ]) {
      await open();
      for (const summary of await dialog.locator("summary").all())
        await summary.click();
      await page.waitForTimeout(300);
      const box = (await dialog.boundingBox())!;
      expect(box.y).toBeGreaterThanOrEqual(0);
      expect(box.y + box.height).toBeLessThanOrEqual(height);
      // The dialog scrolls internally; Cancel stays reachable by keyboard.
      const cancel = dialog.getByRole("button", {
        name: "Cancel",
        exact: true,
      });
      await cancel.focus();
      await expect(cancel).toBeFocused();
      await expect(cancel).toBeInViewport();
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
    }
  });
}
