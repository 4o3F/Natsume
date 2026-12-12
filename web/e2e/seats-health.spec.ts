import { expect, test, type Page } from "@playwright/test";

import { device as baseDevice, operator } from "./fixtures/devices";

type Device = typeof baseDevice;

function makeDevice(
  n: number,
  patch: (device: Device) => void = () => undefined,
  state: Device["state"] = "enabled",
): Device {
  const copy: Device = structuredClone(baseDevice);
  copy.device_id = `device-${n}`;
  copy.machine_hardware_id = `machine-${n}`;
  copy.state = state;
  patch(copy);
  return copy;
}

function goOffline(device: Device) {
  device.convergence.connection_state = "offline";
  device.convergence.received_at_unix_ms = null;
  device.convergence.gateway = {
    ...device.convergence.gateway,
    status: "awaiting_actual",
    actual: null,
  };
  device.convergence.binding = {
    ...device.convergence.binding,
    status: "awaiting_actual",
    actual: null,
  };
  device.convergence.runtime_config = {
    ...device.convergence.runtime_config,
    status: "awaiting_actual",
    actual: null,
  };
  device.convergence.session_control = {
    ...device.convergence.session_control,
    status: "awaiting_actual",
    actual: null,
  };
  device.convergence.home = {
    ...device.convergence.home,
    status: "awaiting_actual",
    actual: null,
  };
}

// A-01 unbound; A-02 offline; A-03 two problems; A-04 waiting met, contest not
// ready; A-05 target met and contest ready.
const seats = [1, 2, 3, 4, 5].map((n) => ({
  seat_id: `seat-${n}`,
  seat_code: `A-0${n}`,
}));
const bindings = [2, 3, 4, 5].map((n) => ({
  binding_id: `binding-${n}`,
  seat_id: `seat-${n}`,
  device_id: `device-${n}`,
}));
const devices = [
  makeDevice(2, goOffline),
  makeDevice(3, (d) => {
    d.convergence.home.status = "failed";
    d.convergence.session_control.status = "drifted";
  }),
  makeDevice(4, (d) => {
    d.convergence.session_control.actual!.contest_ready = false;
    d.convergence.session_control.actual!.foreground = "waiting";
  }),
  makeDevice(5),
];

async function mock(
  page: Page,
  role: "admin" | "viewer",
  state: { fail: boolean },
) {
  await page.route("**/api/v2/**", (route) => {
    expect(route.request().method()).toBe("GET");
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/v2/session")
      return route.fulfill({ json: { ...operator, role } });
    if (state.fail && path === "/api/v2/devices")
      return route.fulfill({
        status: 503,
        json: { code: "UNAVAILABLE", title: "Unavailable", status: 503 },
      });
    const body: Record<string, unknown> = {
      "/api/v2/seats": seats,
      "/api/v2/bindings": bindings,
      "/api/v2/accounts": [],
      "/api/v2/devices": devices,
    };
    return path in body
      ? route.fulfill({ json: body[path] })
      : route.fulfill({ status: 404, json: {} });
  });
}

for (const role of ["admin", "viewer"] as const) {
  test(`${role} sees seat health counts and filtered reasons`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mock(page, role, { fail: false });
    await page.goto("/seats");
    const health = page.getByRole("region", { name: "Seat health" });
    const tile = (name: string) =>
      health.getByRole("button", { name: new RegExp(`^${name}\\b`) });
    await expect(tile("Need a device")).toContainText("1");
    await expect(tile("Device unavailable")).toContainText("1");
    await expect(tile("Problem")).toContainText("1");
    await expect(tile("Target met")).toContainText("2");
    await expect(tile("Awaiting report")).toContainText("0");
    await expect(tile("Target met")).toContainText("of 5 seats");
    const contest = page.getByRole("region", { name: "Contest desktop" });
    await expect(
      contest.getByRole("button", { name: /^Ready\b/ }),
    ).toContainText("2");
    await expect(
      contest.getByRole("button", { name: /^Not ready\b/ }),
    ).toContainText("1");
    await expect(
      contest.getByRole("button", { name: /^No current report\b/ }),
    ).toContainText("2");
    await expect(contest).toContainText("does not confirm a DOMjudge login");

    await tile("Problem").click();
    await expect(tile("Problem")).toHaveAttribute("aria-pressed", "true");
    const rows = page.locator("tbody tr");
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("A-03");
    await expect(rows.first()).toContainText("Session drifted");
    await expect(rows.first()).toContainText("Home failed");
    await expect(rows.first()).toContainText("machine-3");
    await tile("Problem").click();
    await expect(rows).toHaveCount(5);

    await tile("Target met").click();
    await expect(rows).toHaveCount(2);
    await contest.getByRole("button", { name: /^Not ready\b/ }).click();
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("A-04");
    await expect(rows.first()).toContainText("Current target met");
    await expect(rows.first()).toContainText("Not ready");

    await tile("Target met").click();
    await contest.getByRole("button", { name: /^Not ready\b/ }).click();
    await tile("Device unavailable").click();
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("Offline, no current report");
    await expect(rows.first()).toContainText("No current report");
    await expect(
      page.getByRole("button", { name: /Create|Delete|Unbind|Revoke/ }),
    ).toHaveCount(0);
  });
}

test("refresh failure keeps old counts and states the last good time", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const state = { fail: false };
  await mock(page, "admin", state);
  await page.goto("/seats");
  const health = page.getByRole("region", { name: "Seat health" });
  await expect(
    health.getByRole("button", { name: /^Target met/ }),
  ).toContainText("2");
  state.fail = true;
  await page
    .getByRole("button", { name: /refresh/i })
    .first()
    .click();
  const alert = page.getByRole("alert").filter({ hasText: "Refresh failed" });
  await expect(alert).toContainText("last successful refresh at");
  await expect(alert).toContainText(/\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}/);
  await expect(
    health.getByRole("button", { name: /^Target met/ }),
  ).toContainText("2");
  await expect(health.getByRole("button", { name: /^Problem/ })).toContainText(
    "1",
  );
});

test("narrow screens keep the overview and list inside the viewport", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 900 });
  await mock(page, "admin", { fail: false });
  await page.goto("/seats");
  await page
    .getByRole("region", { name: "Seat health" })
    .getByRole("button", { name: /^Target met/ })
    .click();
  await expect(page.locator("tbody tr")).toHaveCount(2);
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
  ).toBeLessThanOrEqual(390);
});
