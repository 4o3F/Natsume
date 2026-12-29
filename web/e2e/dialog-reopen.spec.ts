import { expect, test, type Locator, type Page } from "@playwright/test";

import { mockTargets, operator, targetFleet } from "./fixtures/devices";

// Reopens in the first frame without an overlay, when a layer that closes more
// slowly than its overlay is still mounted and would end up underneath the new one.
async function expectUsableAfterQuickReopen(
  page: Page,
  trigger: Locator,
  layer: Locator,
  closeName: string,
) {
  const close = layer.getByRole("button", { name: closeName, exact: true });
  // The open modal hides the trigger from role queries, so resolve it first.
  const opener = await trigger.elementHandle();
  await trigger.click();
  await expect(close).toBeVisible();
  await page.evaluate(
    async ([closeButton, openButton]) => {
      (closeButton as HTMLElement).click();
      // The sheet overlay has no data-slot, so match any portalled overlay.
      while (document.querySelector("body > .inset-0[data-state]"))
        await new Promise(requestAnimationFrame);
      (openButton as HTMLElement).click();
    },
    [await close.elementHandle(), opener],
  );
  await close.click({ timeout: 2_000 });
  await expect(layer).toHaveCount(0);
}

test("alert dialog stays usable when reopened while closing", async ({
  page,
  context,
}) => {
  await mockTargets(context, targetFleet());
  await page.goto("/targets");
  await expectUsableAfterQuickReopen(
    page,
    page
      .getByRole("region", { name: "All device actions", exact: true })
      .getByRole("button", { name: "Power off online devices (5)" }),
    page.getByRole("alertdialog"),
    "Cancel",
  );
});

test("dialog stays usable when reopened while closing", async ({ page }) => {
  await page.route("**/api/v2/**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/session")) return route.fulfill({ json: operator });
    if (path.endsWith("/print/sources")) return route.fulfill({ json: [] });
    return route.fulfill({ status: 404, json: {} });
  });
  await page.goto("/print/sources");
  await expectUsableAfterQuickReopen(
    page,
    page.getByRole("button", { name: "Create source", exact: true }),
    page.getByRole("dialog"),
    "Cancel",
  );
});

test("sheet stays usable when reopened while closing", async ({
  page,
  context,
}) => {
  const fleet = targetFleet();
  await mockTargets(context, fleet);
  await page.goto("/targets");
  await expectUsableAfterQuickReopen(
    page,
    page
      .getByRole("table", { name: "Device targets", exact: true })
      .getByRole("row")
      .filter({ has: page.getByTitle(fleet[0].device_id, { exact: true }) }),
    page.getByRole("dialog"),
    "Close",
  );
});
