import { expect, test, type Page } from "@playwright/test";

import type { SpareResponse, SpareStatus } from "../src/api/generated/types";
import {
  device as baseDevice,
  fulfillJson,
  operator,
} from "./fixtures/devices";
import { closeDetails, openDeviceDetails } from "./fixtures/ui";

type Device = typeof baseDevice;

const id = (n: number) =>
  `01923456-789a-7bcd-8ef0-${n.toString(16).padStart(12, "0")}`;

function makeDevice(
  n: number,
  options: { seat?: string; state?: Device["state"]; offline?: boolean } = {},
): Device {
  const current = structuredClone(baseDevice);
  current.device_id = id(n);
  current.machine_hardware_id = `machine-${String(n).padStart(2, "0")}`;
  current.state = options.state ?? "enabled";
  if (options.seat === undefined) {
    current.convergence.binding.target = {
      state: "unbound",
      negotiation_id: "negotiation-1",
    } as never;
  } else {
    current.convergence.binding.target = {
      state: "bound",
      context: {
        ...baseDevice.convergence.binding.target,
        seat_code: options.seat,
      },
    } as never;
  }
  if (options.offline) {
    const { convergence } = current;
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
  return current;
}

// 1 bound; 2 ready spare; 3 spare needing Home reset; 4 ordinary unbound;
// 5 ordinary unbound and offline; 6 disabled unbound; 7 offline spare.
function fleet() {
  return [
    makeDevice(1, { seat: "A-01" }),
    makeDevice(2),
    makeDevice(3),
    makeDevice(4),
    makeDevice(5, { offline: true }),
    makeDevice(6, { state: "disabled" }),
    makeDevice(7, { offline: true }),
  ];
}
const initialSpares = (): SpareResponse[] => [
  { device_id: id(2), status: "ready" },
  { device_id: id(3), status: "reset_required" },
  { device_id: id(7), status: "offline" },
];

type Server = {
  devices: Device[];
  spares: SpareResponse[];
  puts: { id: string; body: unknown }[];
  targets: unknown[];
  sparesFail: boolean;
  /** Reject the next PUT with this problem. */
  rejectPut: { status: number; code: string; title: string } | null;
  onReject: () => void;
};

async function mock(page: Page, role: "admin" | "viewer" = "admin") {
  const server: Server = {
    devices: fleet(),
    spares: initialSpares(),
    puts: [],
    targets: [],
    sparesFail: false,
    rejectPut: null,
    onReject: () => undefined,
  };
  await page.route("**/api/v2/**", (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    const method = request.method();
    if (path === "/api/v2/session")
      return fulfillJson(route, 200, { ...operator, role });
    if (path === "/api/v2/devices" && method === "GET") {
      const wanted = url.searchParams.get("state")?.split(",");
      return fulfillJson(
        route,
        200,
        server.devices.filter((d) => !wanted || wanted.includes(d.state)),
      );
    }
    if (path === "/api/v2/spares" && method === "GET")
      return server.sparesFail
        ? fulfillJson(route, 503, {
            code: "unavailable",
            title: "Unavailable",
            status: 503,
          })
        : fulfillJson(route, 200, server.spares);
    const put = path.match(/^\/api\/v2\/devices\/([^/]+)\/spare$/);
    if (put && method === "PUT") {
      const body = request.postDataJSON() as { reserved: boolean };
      server.puts.push({ id: put[1], body });
      if (server.rejectPut) {
        const problem = server.rejectPut;
        server.rejectPut = null;
        server.onReject();
        return fulfillJson(route, problem.status, problem);
      }
      server.spares = server.spares.filter((s) => s.device_id !== put[1]);
      if (body.reserved)
        server.spares.push({ device_id: put[1], status: "reset_required" });
      return route.fulfill({ status: 204 });
    }
    if (path === "/api/v2/target-submissions" && method === "POST") {
      const body = request.postDataJSON();
      server.targets.push(body);
      return fulfillJson(route, 200, {
        operation_id: body.operation_id,
        results: body.scope.device_ids.map((deviceId: string) => ({
          device_id: deviceId,
          status: "submitted",
        })),
      });
    }
    if (path === "/api/v2/journal/device-summaries")
      return fulfillJson(route, 404, {});
    return fulfillJson(route, 404, {});
  });
  return server;
}

const tile = (page: Page, name: RegExp) =>
  page
    .getByText(name.source.replace(/[\^$]/g, ""), { exact: true })
    .first()
    .locator("xpath=../..");
const rowOf = (page: Page, hardwareId: string) =>
  page
    .getByRole("row")
    .filter({ has: page.getByTitle(hardwareId, { exact: true }) });

test("spares are counted, marked in the Seat column and excluded from Without seat only when ready", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-02")).toBeVisible();

  const spares = tile(page, /^Spares/);
  await expect(spares).toContainText("1");
  await expect(spares).toContainText("of 3 ready");
  const withoutSeat = tile(page, /^Without seat/);
  // Devices 3-7 are unbound and not ready; the ready spare (2) is excluded.
  await expect(withoutSeat).toContainText("5");
  await expect(withoutSeat).toContainText("excl. 1 ready spare");

  await expect(rowOf(page, "machine-02")).toContainText("Spare");
  await expect(rowOf(page, "machine-02")).toContainText("Ready");
  await expect(rowOf(page, "machine-03")).toContainText("Home reset required");
  await expect(rowOf(page, "machine-07")).toContainText("Offline");
  // Unbound is never read as spare; ordinary and disabled devices have no badge.
  for (const hardware of ["machine-04", "machine-05", "machine-06"]) {
    await expect(rowOf(page, hardware)).not.toContainText("Spare");
    await expect(rowOf(page, hardware)).not.toContainText("Ready");
  }

  await spares.click();
  await expect(spares).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("status")).toHaveText("3 of 7 devices");
  await spares.click();
  await expect(page.getByRole("status")).toHaveText("7 of 7 devices");
});

test("filtering by Without seat matches its count and hides ready spares", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-02")).toBeVisible();
  const withoutSeat = tile(page, /^Without seat/);
  await withoutSeat.click();
  await expect(page.getByRole("status")).toHaveText("5 of 7 devices");
  await expect(rowOf(page, "machine-02")).toHaveCount(0);
  await expect(rowOf(page, "machine-03")).toBeVisible();
});

test("a spare that became unavailable is no longer ready", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-02")).toContainText("Ready");
  server.spares = server.spares.map((spare) =>
    spare.device_id === id(2)
      ? { ...spare, status: "offline" as SpareStatus }
      : spare,
  );
  await page.reload();
  await expect(rowOf(page, "machine-02")).toContainText("Offline");
  await expect(rowOf(page, "machine-02")).not.toContainText("Ready");
  await expect(tile(page, /^Spares/)).toContainText("0");
  await expect(tile(page, /^Without seat/)).toContainText("6");
  await expect(tile(page, /^Without seat/)).not.toContainText("excl.");
});

test("admin marks and removes a spare, and ineligible devices say why", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = await mock(page);
  await page.goto("/devices");

  let sheet = await openDeviceDetails(page, "machine-01");
  await expect(
    sheet.getByRole("button", { name: "Mark as spare" }),
  ).toBeDisabled();
  await expect(sheet).toContainText("Bound to a seat");
  sheet = await openDeviceDetails(page, "machine-06");
  await expect(
    sheet.getByRole("button", { name: "Mark as spare" }),
  ).toBeDisabled();
  await expect(sheet).toContainText("Disabled devices cannot be spares");

  sheet = await openDeviceDetails(page, "machine-04");
  await sheet.getByRole("button", { name: "Mark as spare" }).click();
  await expect
    .poll(() => server.puts)
    .toEqual([{ id: id(4), body: { reserved: true } }]);
  await closeDetails(page);
  await expect(rowOf(page, "machine-04")).toContainText("Home reset required");
  await expect(tile(page, /^Spares/)).toContainText("of 4 ready");

  sheet = await openDeviceDetails(page, "machine-04");
  await expect(
    sheet.getByRole("group", { name: "Spare status" }),
  ).toContainText("Request a Home reset; designation does not clear files.");
  await sheet.getByRole("button", { name: "Remove spare" }).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Remove spare" })
    .click();
  await expect.poll(() => server.puts.length).toBe(2);
  expect(server.puts[1]).toEqual({ id: id(4), body: { reserved: false } });
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await closeDetails(page);
  await expect(rowOf(page, "machine-04")).not.toContainText("Spare");
  await expect(tile(page, /^Spares/)).toContainText("of 3 ready");
});

test("an ineligible device conflict is reported and the list shows the server state", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = await mock(page);
  await page.goto("/devices");
  const sheet = await openDeviceDetails(page, "machine-04");
  server.rejectPut = {
    status: 409,
    code: "binding_device_not_eligible",
    title: "Device is not eligible",
  };
  // Another admin disabled the device meanwhile.
  server.onReject = () => {
    server.devices = server.devices.map((d) =>
      d.device_id === id(4) ? { ...d, state: "disabled" } : d,
    );
  };
  await sheet.getByRole("button", { name: "Mark as spare" }).click();
  await expect(page.getByText("Device is not eligible")).toBeVisible();
  await expect(
    sheet.getByRole("button", { name: "Mark as spare" }),
  ).toBeDisabled();
  await expect(sheet).toContainText("Disabled devices cannot be spares");
  await expect(tile(page, /^Spares/)).toContainText("of 3 ready");
});

test("Reset home goes through the target store for that spare only", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = await mock(page);
  await page.goto("/devices");

  let sheet = await openDeviceDetails(page, "machine-02");
  await expect(
    sheet.getByRole("button", { name: "Remove spare" }),
  ).toBeVisible();
  await expect(sheet.getByRole("button", { name: "Reset home" })).toHaveCount(
    0,
  );

  sheet = await openDeviceDetails(page, "machine-03");
  await sheet.getByRole("button", { name: "Reset home" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Home files on");
  await expect(dialog).toContainText("will be cleared");
  expect(server.targets).toHaveLength(0);
  await dialog.getByRole("button", { name: "Reset home" }).click();
  await expect.poll(() => server.targets.length).toBe(1);
  expect(server.targets[0]).toMatchObject({
    scope: { kind: "devices", device_ids: [id(3)] },
    action: { kind: "reset_home" },
  });
  await expect(page.getByText("Home reset requested")).toBeVisible();
});

test("a viewer sees spares but has no actions", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await mock(page, "viewer");
  await page.goto("/devices");
  await expect(tile(page, /^Spares/)).toContainText("of 3 ready");
  await expect(rowOf(page, "machine-03")).toContainText("Home reset required");
  const sheet = await openDeviceDetails(page, "machine-03");
  await expect(
    sheet.getByRole("group", { name: "Spare status" }),
  ).toBeVisible();
  await expect(
    sheet.getByRole("button", { name: /spare|Reset home/i }),
  ).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Actions for/ })).toHaveCount(
    0,
  );
});

test("a failed spare list shows Unknown and never guesses spares", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = await mock(page);
  server.sparesFail = true;
  await page.goto("/devices");
  const spares = tile(page, /^Spares/);
  await expect(spares).toContainText("Unknown");
  await expect(
    page.getByText("The spare list failed to load.", { exact: false }),
  ).toBeVisible();
  // Unbound devices are all counted; nothing is labelled as a spare.
  const withoutSeat = tile(page, /^Without seat/);
  await expect(withoutSeat).toContainText("6");
  await expect(withoutSeat).toContainText("Spares unknown");
  await expect(page.getByText("Spare", { exact: true })).toHaveCount(0);
  const sheet = await openDeviceDetails(page, "machine-04");
  await expect(
    sheet.getByRole("button", { name: "Mark as spare" }),
  ).toBeDisabled();
  await expect(sheet).toContainText("The spare list is unavailable");
});
