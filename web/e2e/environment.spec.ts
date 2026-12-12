import { expect, test, type Page } from "@playwright/test";

import type {
  DeviceEnvironment_Serialize as DeviceEnvironment,
  EnvironmentBaseline,
  EnvironmentComparison,
  SpareResponse,
} from "../src/api/generated/types";
import {
  device as baseDevice,
  fulfillJson,
  operator,
} from "./fixtures/devices";
import { closeDetails, openDeviceDetails } from "./fixtures/ui";

type Device = typeof baseDevice;

const id = (n: number) =>
  `01923456-789a-7bcd-8ef0-${n.toString(16).padStart(12, "0")}`;
const hash = (c: string) => `sha256-${c.repeat(64)}`;
const SAMPLED = 1_700_000_050_000;
const SAVED = 1_700_000_000_000;

function makeDevice(
  n: number,
  options: { seat?: string; state?: Device["state"] } = {},
): Device {
  const current = structuredClone(baseDevice);
  current.device_id = id(n);
  current.machine_hardware_id = `machine-${String(n).padStart(2, "0")}`;
  current.state = options.state ?? "enabled";
  current.convergence.binding.target =
    options.seat === undefined
      ? ({ state: "unbound", negotiation_id: "negotiation-1" } as never)
      : ({
          state: "bound",
          context: {
            ...baseDevice.convergence.binding.target,
            binding_id: `binding-${n}`,
            seat_code: options.seat,
          },
        } as never);
  return current;
}

// 1 matches; 2 differs (client); 3 template missing; 4 no sample (offline);
// 5 ready spare that matches; 6 spare that differs; 7 disabled.
const fleet = () => [
  makeDevice(1, { seat: "A-01" }),
  makeDevice(2, { seat: "A-02" }),
  makeDevice(3, { seat: "A-03" }),
  makeDevice(4, { seat: "A-04" }),
  makeDevice(5),
  makeDevice(6),
  makeDevice(7, { state: "disabled" }),
];

type Sample = NonNullable<DeviceEnvironment["sample"]>;
const sample = (client: string, template: string | null): Sample => ({
  client_version: client,
  template_version: template,
  sampled_at_unix_ms: SAMPLED,
});

function compare(
  baseline: EnvironmentBaseline | null,
  current: Sample | null,
): EnvironmentComparison {
  if (!baseline) return "no_baseline";
  if (!current) return "unknown";
  if (current.client_version !== baseline.client_version) return "different";
  if (current.template_version === null) return "unknown";
  return current.template_version === baseline.template_version
    ? "matches"
    : "different";
}

type Server = {
  baseline: EnvironmentBaseline | null;
  samples: Map<string, Sample | null>;
  puts: { id: string; body: unknown }[];
  /** `GET` answers 503 while set. */
  failEnvironments: boolean;
  /** The next PUT answers 409 after this change. */
  conflictOnNextPut: (() => void) | null;
};

const initialBaseline: EnvironmentBaseline = {
  source_device_id: id(1),
  saved_at_unix_ms: SAVED,
  client_version: "1.2.0",
  template_version: hash("a"),
};

async function mock(
  page: Page,
  options: { role?: "admin" | "viewer"; baseline?: boolean } = {},
) {
  const devices = fleet();
  const server: Server = {
    baseline: options.baseline === false ? null : { ...initialBaseline },
    samples: new Map([
      [id(1), sample("1.2.0", hash("a"))],
      [id(2), sample("1.3.0", hash("a"))],
      [id(3), sample("1.2.0", null)],
      [id(4), null],
      [id(5), sample("1.2.0", hash("a"))],
      [id(6), sample("1.2.0", hash("b"))],
      [id(7), null],
    ]),
    puts: [],
    failEnvironments: false,
    conflictOnNextPut: null,
  };
  const spares: SpareResponse[] = [
    { device_id: id(5), status: "ready" },
    { device_id: id(6), status: "reset_required" },
  ];
  await page.route("**/api/v2/**", (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    const method = request.method();
    if (path === "/api/v2/session")
      return fulfillJson(route, 200, {
        ...operator,
        role: options.role ?? "admin",
      });
    if (path === "/api/v2/devices" && method === "GET") {
      const wanted = url.searchParams.get("state")?.split(",");
      return fulfillJson(
        route,
        200,
        devices.filter((d) => !wanted || wanted.includes(d.state)),
      );
    }
    if (path === "/api/v2/spares") return fulfillJson(route, 200, spares);
    if (path === "/api/v2/bindings")
      return fulfillJson(
        route,
        200,
        devices
          .filter((d) => d.convergence.binding.target?.state === "bound")
          .map((d, index) => ({
            binding_id: `binding-${index}`,
            seat_id: `seat-${index}`,
            device_id: d.device_id,
          })),
      );
    if (path === "/api/v2/seats")
      return fulfillJson(
        route,
        200,
        [1, 2, 3, 4].map((n) => ({
          seat_id: `seat-${n - 1}`,
          seat_code: `A-0${n}`,
        })),
      );
    if (path === "/api/v2/accounts") return fulfillJson(route, 200, []);
    if (path === "/api/v2/workstation-environments") {
      if (server.failEnvironments)
        return fulfillJson(route, 503, {
          code: "unavailable",
          title: "Unavailable",
          status: 503,
        });
      return fulfillJson(route, 200, {
        baseline: server.baseline,
        devices: devices.map((d): DeviceEnvironment => ({
          device_id: d.device_id,
          sample: server.samples.get(d.device_id) ?? null,
          comparison: compare(
            server.baseline,
            server.samples.get(d.device_id) ?? null,
          ),
        })),
      });
    }
    const put = path.match(
      /^\/api\/v2\/devices\/([^/]+)\/environment-baseline$/,
    );
    if (put && method === "PUT") {
      const body = request.postDataJSON() as {
        client_version: string;
        template_version: string;
      };
      server.puts.push({ id: put[1], body });
      if (server.conflictOnNextPut) {
        server.conflictOnNextPut();
        server.conflictOnNextPut = null;
        return fulfillJson(route, 409, {
          code: "environment_sample_unavailable_or_changed",
          title: "Sample changed",
          status: 409,
        });
      }
      server.baseline = {
        source_device_id: put[1],
        saved_at_unix_ms: SAVED + 3_600_000,
        ...body,
      };
      return fulfillJson(route, 200, server.baseline);
    }
    return fulfillJson(route, 404, {});
  });
  return server;
}

const rowOf = (page: Page, hardwareId: string) =>
  page
    .getByRole("row")
    .filter({ has: page.getByTitle(hardwareId, { exact: true }) });
const bar = (page: Page) =>
  page.getByRole("region", { name: "Environment baseline" });
const section = (page: Page) =>
  page.getByRole("dialog").getByRole("region", { name: "Environment" });

test("the baseline bar names the baseline versions, time and source", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-01")).toBeVisible();
  await expect(bar(page)).toContainText("Baseline: client 1.2.0");
  await expect(bar(page).getByTitle(hash("a"))).toHaveText(
    `sha256-${"a".repeat(12)}…`,
  );
  await expect(bar(page)).toContainText("saved 2023-11-14 22:13:20 UTC+00:00");
  await expect(bar(page)).toContainText("from A-01 · machine-01");
  // Differs: devices 2 and 6; unknown: devices 3 and 4 (enabled only).
  await expect(
    bar(page).getByRole("button", { name: /Env differs 2/ }),
  ).toContainText("2 unknown");
});

test("each comparison is visibly distinct in the list and the sheet", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-01")).toBeVisible();

  await expect(rowOf(page, "machine-01")).not.toContainText("Env ");
  await expect(rowOf(page, "machine-02")).toContainText("Env differs");
  await expect(rowOf(page, "machine-03")).toContainText("Env unknown");
  await expect(rowOf(page, "machine-04")).toContainText("Env unknown");
  await expect(rowOf(page, "machine-07")).not.toContainText("Env ");

  await openDeviceDetails(page, "machine-01");
  await expect(section(page)).toContainText("Matches baseline");
  await closeDetails(page);

  await openDeviceDetails(page, "machine-02");
  await expect(section(page)).toContainText("Differs from baseline");
  const cells = section(page).getByRole("row", { name: /Client version/ });
  await expect(cells).toContainText("1.2.0");
  await expect(cells).toContainText("1.3.0");
  await expect(cells).toContainText("Different");
  await expect(section(page)).toContainText(
    "Sampled 2023-11-14 22:14:10 UTC+00:00 (workstation clock)",
  );
  // The full template digest is available in the sheet.
  await expect(
    section(page).getByText(hash("a"), { exact: true }).first(),
  ).toBeVisible();
  await closeDetails(page);

  const sheet = await openDeviceDetails(page, "machine-03");
  await expect(section(page)).toContainText("Incomplete sample");
  await expect(section(page)).toContainText("Template version not reported");
  await expect(
    section(page).getByRole("row", { name: /Home template/ }),
  ).toContainText("Not reported");
  await expect(
    sheet.getByRole("button", { name: "Use as baseline" }),
  ).toBeDisabled();
  await closeDetails(page);

  await openDeviceDetails(page, "machine-04");
  await expect(section(page)).toContainText("No current sample");
  await expect(section(page)).toContainText("device not connected");
  await expect(
    page.getByRole("dialog").getByRole("button", { name: "Use as baseline" }),
  ).toBeDisabled();
});

test("without a baseline nothing is compared and the filter is off", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page, { baseline: false });
  await page.goto("/devices");
  await expect(rowOf(page, "machine-01")).toBeVisible();
  await expect(bar(page)).toContainText("No baseline confirmed");
  await expect(bar(page).getByRole("button")).toBeDisabled();
  for (const hardware of ["machine-01", "machine-02", "machine-04"])
    await expect(rowOf(page, hardware)).not.toContainText("Env ");
  await openDeviceDetails(page, "machine-02");
  await expect(section(page)).toContainText("No baseline");
  await expect(section(page)).toContainText("No baseline is confirmed");
});

test("the differing filter lists exactly the differing devices and follows the URL", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page);
  await page.goto("/devices?environment=different");
  await expect(rowOf(page, "machine-02")).toBeVisible();
  await expect(page.getByRole("status").first()).toHaveText("2 of 7 devices");
  // Device 6 is a differing spare; the sample of device 2 differs in client.
  await expect(rowOf(page, "machine-06")).toBeVisible();
  for (const hardware of ["machine-01", "machine-03", "machine-04"])
    await expect(rowOf(page, hardware)).toHaveCount(0);
  const toggle = bar(page).getByRole("button", { name: /Env differs/ });
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await toggle.click();
  await expect(page.getByRole("status").first()).toHaveText("7 of 7 devices");
});

test("a failed refresh keeps the last data with a stale note; a failed first load says Unknown", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const server = await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-02")).toContainText("Env differs");
  server.failEnvironments = true;
  await page.evaluate(() =>
    window.dispatchEvent(new Event("visibilitychange")),
  );
  await expect(bar(page)).toContainText("failed to refresh");
  await expect(rowOf(page, "machine-02")).toContainText("Env differs");
  await expect(bar(page)).toContainText("Baseline: client 1.2.0");

  const failedPage = await page.context().newPage();
  await failedPage.setViewportSize({ width: 1280, height: 800 });
  await mock(failedPage);
  // Unmocked override: every environments request fails.
  await failedPage.route("**/api/v2/workstation-environments", (route) =>
    fulfillJson(route, 503, { code: "unavailable", title: "x", status: 503 }),
  );
  await failedPage.goto("/devices");
  await expect(rowOf(failedPage, "machine-02")).toBeVisible();
  await expect(bar(failedPage)).toContainText("Unknown");
  await expect(bar(failedPage)).toContainText("failed to load");
  await expect(rowOf(failedPage, "machine-02")).not.toContainText("Env ");
});

test("admin saves the shown sample as the new baseline", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const server = await mock(page);
  await page.goto("/devices");
  const sheet = await openDeviceDetails(page, "machine-02");
  await sheet.getByRole("button", { name: "Use as baseline" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("replaces the current baseline");
  await expect(dialog).toContainText("does not change any workstation");
  await expect(dialog).toContainText("1.3.0");
  await expect(dialog).toContainText(hash("a"));
  expect(server.puts).toHaveLength(0);
  await dialog.getByRole("button", { name: "Save baseline" }).click();
  await expect
    .poll(() => server.puts)
    .toEqual([
      {
        id: id(2),
        body: { client_version: "1.3.0", template_version: hash("a") },
      },
    ]);
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await closeDetails(page);
  await expect(bar(page)).toContainText("Baseline: client 1.3.0");
  await expect(bar(page)).toContainText("saved 2023-11-14 23:13:20 UTC+00:00");
  await expect(bar(page)).toContainText("from A-02 · machine-02");
  // Devices on the old version now differ.
  await expect(rowOf(page, "machine-01")).toContainText("Env differs");
  await expect(rowOf(page, "machine-02")).not.toContainText("Env ");
});

test("a 409 says the sample changed and shows the latest sample", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const server = await mock(page);
  await page.goto("/devices");
  const sheet = await openDeviceDetails(page, "machine-02");
  await sheet.getByRole("button", { name: "Use as baseline" }).click();
  server.conflictOnNextPut = () =>
    server.samples.set(id(2), sample("1.4.0", hash("c")));
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Save baseline" })
    .click();
  await expect(sheet.getByRole("alert")).toHaveText(
    "The sample changed or the device disconnected; review the latest sample.",
  );
  await expect(
    section(page).getByRole("row", { name: /Client version/ }),
  ).toContainText("1.4.0");
  // The baseline is unchanged.
  await closeDetails(page);
  await expect(bar(page)).toContainText("Baseline: client 1.2.0");
});

const refetch = (page: Page) =>
  page.evaluate(() => window.dispatchEvent(new Event("visibilitychange")));

async function openBaselineDialog(page: Page) {
  const sheet = await openDeviceDetails(page, "machine-02");
  await sheet.getByRole("button", { name: "Use as baseline" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("1.3.0");
  return dialog;
}

test("a sample that changes while the dialog is open must be reviewed again", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const server = await mock(page);
  await page.goto("/devices");
  const dialog = await openBaselineDialog(page);
  server.samples.set(id(2), sample("1.5.0", hash("b")));
  await refetch(page);
  await expect(dialog.getByRole("alert")).toHaveText(
    /The sample changed; review it again\./,
  );
  const save = dialog.getByRole("button", { name: "Save baseline" });
  await expect(save).toBeDisabled();
  // The dialog still shows exactly what was confirmed.
  await expect(dialog).toContainText("1.3.0");
  await expect(dialog).not.toContainText("1.5.0");
  await save.click({ force: true });
  expect(server.puts).toEqual([]);

  await dialog.getByRole("button", { name: "Review current sample" }).click();
  await expect(dialog).toContainText("1.5.0");
  await expect(dialog.getByRole("alert")).toHaveCount(0);
  expect(server.puts).toEqual([]);
  await save.click();
  await expect
    .poll(() => server.puts)
    .toEqual([
      {
        id: id(2),
        body: { client_version: "1.5.0", template_version: hash("b") },
      },
    ]);
});

test("a sample that disappears and returns still needs a new review", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const server = await mock(page);
  await page.goto("/devices");
  const dialog = await openBaselineDialog(page);
  const save = dialog.getByRole("button", { name: "Save baseline" });
  server.samples.set(id(2), null);
  await refetch(page);
  await expect(dialog.getByRole("alert")).toContainText("review it again");
  await expect(save).toBeDisabled();
  await expect(
    dialog.getByRole("button", { name: "Review current sample" }),
  ).toBeDisabled();
  // The same sample comes back; the earlier confirmation stays void.
  server.samples.set(id(2), sample("1.3.0", hash("a")));
  await refetch(page);
  await expect(
    dialog.getByRole("button", { name: "Review current sample" }),
  ).toBeEnabled();
  await expect(save).toBeDisabled();
  expect(server.puts).toEqual([]);
  await dialog.getByRole("button", { name: "Review current sample" }).click();
  await expect(save).toBeEnabled();
  await save.click();
  await expect
    .poll(() => server.puts)
    .toEqual([
      {
        id: id(2),
        body: { client_version: "1.3.0", template_version: hash("a") },
      },
    ]);
});

test("a failed environment refresh disables saving until the sample is reviewed", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const server = await mock(page);
  await page.goto("/devices");
  const dialog = await openBaselineDialog(page);
  const save = dialog.getByRole("button", { name: "Save baseline" });
  server.failEnvironments = true;
  await refetch(page);
  await expect(dialog.getByRole("alert")).toContainText("review it again");
  await expect(save).toBeDisabled();
  expect(server.puts).toEqual([]);
  server.failEnvironments = false;
  await refetch(page);
  await expect(save).toBeDisabled();
  await dialog.getByRole("button", { name: "Review current sample" }).click();
  await expect(save).toBeEnabled();
  await save.click();
  await expect.poll(() => server.puts).toHaveLength(1);
});

test("a viewer sees the environment but cannot save a baseline", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page, { role: "viewer" });
  await page.goto("/devices");
  const sheet = await openDeviceDetails(page, "machine-02");
  await expect(section(page)).toContainText("Differs from baseline");
  await expect(
    sheet.getByRole("button", { name: "Use as baseline" }),
  ).toHaveCount(0);
  await closeDetails(page);
  await expect(bar(page)).toContainText("Baseline: client 1.2.0");
});

test("spares show their environment in the list, the sheet and the replacement dialog", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page);
  await page.goto("/devices");
  await expect(rowOf(page, "machine-05")).toContainText("Env matches");
  await expect(rowOf(page, "machine-06")).toContainText("Env differs");
  const sheet = await openDeviceDetails(page, "machine-06");
  await expect(
    sheet.getByRole("group", { name: "Spare status" }),
  ).toContainText("Env differs");
  await closeDetails(page);

  const original = await openDeviceDetails(page, "machine-01");
  await original.getByRole("button", { name: "Replace device" }).click();
  const dialog = page.getByRole("dialog", { name: "Replace device" });
  await expect(
    dialog.getByRole("radio", { name: /machine-05/ }).locator("xpath=../.."),
  ).toContainText("Env matches");
  const unready = dialog
    .getByRole("radio", { name: /machine-06/ })
    .locator("xpath=../..");
  await expect(unready).toContainText("Env differs");
  // The comparison never changes selectability.
  await expect(dialog.getByRole("radio", { name: /machine-05/ })).toBeEnabled();
  await expect(
    dialog.getByRole("radio", { name: /machine-06/ }),
  ).toBeDisabled();
});

test("Seats shows the environment counts and links to the differing devices", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mock(page);
  await page.goto("/seats");
  const region = page.getByRole("region", { name: "Environment" });
  await expect(region).toBeVisible();
  const differs = region
    .getByText("Env differs", { exact: true })
    .locator("../..");
  const unknown = region
    .getByText("Env unknown", { exact: true })
    .locator("../..");
  await expect(differs).toContainText("1");
  await expect(unknown).toContainText("2");
  await region.getByRole("link", { name: "View differing devices" }).click();
  await expect(page).toHaveURL(/\/devices\?environment=different$/);
  await expect(rowOf(page, "machine-02")).toBeVisible();
  await expect(rowOf(page, "machine-01")).toHaveCount(0);
});

for (const width of [1280, 390]) {
  test(`the environment views fit ${width}px without horizontal overflow`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 844 });
    await mock(page);
    await page.goto("/devices");
    await expect(bar(page)).toBeVisible();
    await openDeviceDetails(page, "machine-02");
    await expect(section(page)).toBeVisible();
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
    await expect
      .poll(async () => {
        const box = await page.getByRole("dialog").boundingBox();
        return box ? box.x + box.width : Infinity;
      })
      .toBeLessThanOrEqual(width + 1);
    const content = await page
      .getByRole("dialog")
      .evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(content).toBeLessThanOrEqual(0);
  });
}
