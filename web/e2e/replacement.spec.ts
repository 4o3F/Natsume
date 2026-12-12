import { expect, test, type Page } from "@playwright/test";

import type {
  ReplacementRequest,
  SpareResponse,
} from "../src/api/generated/types";
import {
  device as baseDevice,
  fulfillJson,
  operator,
} from "./fixtures/devices";
import { openDeviceDetails } from "./fixtures/ui";

type Device = typeof baseDevice;

const id = (n: number) =>
  `01923456-789a-7bcd-8ef0-${n.toString(16).padStart(12, "0")}`;
const SEAT_A23 = "seat-a23";
const OLD_BINDING = "binding-old";
const NEW_BINDING = "binding-new";

function makeDevice(
  n: number,
  options: { seat?: string; binding?: string; offline?: boolean } = {},
): Device {
  const current = structuredClone(baseDevice);
  current.device_id = id(n);
  current.machine_hardware_id = `machine-${String(n).padStart(2, "0")}`;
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
        binding_id: options.binding ?? `binding-${n}`,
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

// 1 original on A-23 (offline); 2 ready spare; 3 spare needing Home reset;
// 4 offline spare; 5 ordinary unbound; 6 bound on A-24.
function fleet() {
  return [
    makeDevice(1, { seat: "A-23", binding: OLD_BINDING, offline: true }),
    makeDevice(2),
    makeDevice(3),
    makeDevice(4, { offline: true }),
    makeDevice(5),
    makeDevice(6, { seat: "A-24" }),
  ];
}

type Reply =
  | { kind: "ok" }
  | { kind: "conflict"; code: string }
  | { kind: "lost" }
  | { kind: "unavailable" }
  | { kind: "unavailable_after_commit" };

type Server = {
  devices: Device[];
  spares: SpareResponse[];
  bindings: { binding_id: string; seat_id: string; device_id: string }[];
  posts: ReplacementRequest[];
  /** Replies to successive POSTs; the last one repeats. */
  replies: Reply[];
  committed: { replacement_binding_id: string } | null;
  /** The new machine reports a fully converged Waiting screen. */
  newMachineReady: boolean;
  /** Other admin took the spare: it disappears from the ready list. */
  steal(): void;
};

async function mock(page: Page, role: "admin" | "viewer" = "admin") {
  const server: Server = {
    devices: fleet(),
    spares: [
      { device_id: id(2), status: "ready" },
      { device_id: id(3), status: "reset_required" },
      { device_id: id(4), status: "offline" },
    ],
    bindings: [
      { binding_id: OLD_BINDING, seat_id: SEAT_A23, device_id: id(1) },
      { binding_id: "binding-6", seat_id: "seat-a24", device_id: id(6) },
    ],
    posts: [],
    replies: [{ kind: "ok" }],
    committed: null,
    newMachineReady: false,
    steal() {
      this.spares = this.spares.filter((s) => s.device_id !== id(2));
    },
  };

  function commit() {
    if (server.committed) return { ...server.committed, replayed: true };
    server.committed = { replacement_binding_id: NEW_BINDING };
    server.devices[0].state = "disabled";
    server.bindings = server.bindings.filter(
      (b) => b.binding_id !== OLD_BINDING,
    );
    server.bindings.push({
      binding_id: NEW_BINDING,
      seat_id: SEAT_A23,
      device_id: id(2),
    });
    server.spares = server.spares.filter((s) => s.device_id !== id(2));
    return { ...server.committed, replayed: false };
  }

  function spareObservation() {
    const spare = server.devices[1];
    const context = {
      ...baseDevice.convergence.binding.target,
      binding_id: NEW_BINDING,
      seat_code: "A-23",
    };
    spare.convergence.binding.target = { state: "bound", context } as never;
    const { convergence } = spare;
    if (server.newMachineReady) {
      convergence.binding.status = "converged";
      convergence.binding.actual = {
        assignment_state: "applied",
        credential_state: "applied",
        context,
      } as never;
      convergence.session_control.status = "converged";
      convergence.session_control.target = {
        foreground_target: "waiting",
        terminate_epoch: null,
      };
      convergence.session_control.actual = {
        session_state: "running",
        completed_terminate_epoch: null,
        foreground: "waiting",
        waiting_ready: true,
        contest_ready: true,
      };
    } else {
      convergence.binding.status = "reconciling";
      convergence.session_control.status = "reconciling";
      convergence.session_control.target = {
        foreground_target: "waiting",
        terminate_epoch: null,
      };
      convergence.session_control.actual = {
        session_state: "running",
        completed_terminate_epoch: null,
        foreground: "greeter",
        waiting_ready: false,
        contest_ready: false,
      };
    }
  }

  await page.route("**/api/v2/**", (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    const method = request.method();
    if (path === "/api/v2/session")
      return fulfillJson(route, 200, { ...operator, role });
    if (path === "/api/v2/devices" && method === "GET") {
      if (server.committed) spareObservation();
      return fulfillJson(route, 200, server.devices);
    }
    if (path === "/api/v2/spares")
      return fulfillJson(route, 200, server.spares);
    if (path === "/api/v2/bindings")
      return fulfillJson(route, 200, server.bindings);
    if (path === "/api/v2/seats")
      return fulfillJson(route, 200, [
        { seat_id: SEAT_A23, seat_code: "A-23" },
        { seat_id: "seat-a24", seat_code: "A-24" },
      ]);
    if (path === "/api/v2/accounts")
      return fulfillJson(route, 200, [
        {
          account_id: "acc-23",
          domjudge_username: "team23",
          credential_revision: 1,
          team: {
            seat_id: SEAT_A23,
            seat_code: "A-23",
            organization_id: "org",
            team_name_zh: "",
            team_name_en: "Team Twenty-Three",
            school_name_zh: "",
            school_name_en: "School",
          },
        },
      ]);
    if (path === `/api/v2/devices/${id(1)}/replacement` && method === "POST") {
      server.posts.push(request.postDataJSON());
      const reply =
        server.replies[
          Math.min(server.posts.length - 1, server.replies.length - 1)
        ];
      switch (reply.kind) {
        case "ok":
          return fulfillJson(route, 200, commit());
        case "conflict":
          return fulfillJson(route, 409, {
            code: reply.code,
            title: "Conflict",
            status: 409,
          });
        case "lost":
          commit();
          return route.abort("failed");
        case "unavailable_after_commit":
          commit();
          return fulfillJson(route, 503, {
            code: "unavailable",
            title: "Unavailable",
            status: 503,
          });
        case "unavailable":
          return fulfillJson(route, 503, {
            code: "unavailable",
            title: "Unavailable",
            status: 503,
          });
      }
    }
    return fulfillJson(route, 404, {});
  });
  return server;
}

async function openFromSeats(page: Page) {
  await page.goto("/seats");
  await page.getByRole("radio", { name: "List view" }).click();
  await page
    .getByRole("button", { name: "Replace device on seat A-23" })
    .click();
  const dialog = page.getByRole("dialog", { name: "Replace device" });
  await expect(dialog).toBeVisible();
  return dialog;
}

async function chooseAndConfirm(page: Page) {
  const dialog = page.getByRole("dialog", { name: "Replace device" });
  await dialog.getByRole("radio", { name: /machine-02/ }).check();
  await dialog
    .getByRole("checkbox", { name: "The original machine is isolated on site" })
    .check();
  await dialog.getByRole("button", { name: "Replace device" }).click();
  return dialog;
}

const expectedBody = (spare = 2): ReplacementRequest => ({
  previous_binding_id: OLD_BINDING,
  spare_device_id: id(spare),
  original_isolated: true,
});

test("replaces an offline original from Seats and reports binding and readiness separately", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const server = await mock(page);
  const dialog = await openFromSeats(page);

  await expect(dialog).toContainText("A-23");
  await expect(dialog).toContainText("Team Twenty-Three");
  await expect(dialog).toContainText("machine-01");
  await expect(dialog).toContainText("Offline");
  await expect(dialog).toContainText("contest session may still be running");
  await expect(dialog).toContainText("Local files are not transferred");

  // Only ready spares are selectable; others show why; ordinary unbound never.
  const radios = dialog.getByRole("radio");
  await expect(radios).toHaveCount(3);
  await expect(dialog.getByRole("radio", { name: /machine-02/ })).toBeEnabled();
  await expect(
    dialog.getByRole("radio", { name: /machine-03/ }),
  ).toBeDisabled();
  await expect(
    dialog.getByRole("radio", { name: /machine-04/ }),
  ).toBeDisabled();
  await expect(dialog).toContainText("Request a Home reset");
  await expect(dialog).not.toContainText("machine-05");

  const confirm = dialog.getByRole("button", { name: "Replace device" });
  await expect(confirm).toBeDisabled();
  await dialog.getByRole("radio", { name: /machine-02/ }).check();
  await expect(confirm).toBeDisabled();
  await dialog
    .getByRole("checkbox", { name: "The original machine is isolated on site" })
    .check();
  await expect(confirm).toBeEnabled();
  await confirm.click();

  await expect.poll(() => server.posts.length).toBe(1);
  expect(server.posts[0]).toEqual(expectedBody());

  const binding = dialog.getByRole("region", { name: "Binding change" });
  await expect(binding).toContainText(NEW_BINDING);
  // The stored request is cleared once the definite response is handled.
  await expect
    .poll(() =>
      page.evaluate(() =>
        Object.keys(window.sessionStorage).filter((key) =>
          key.startsWith("natsume.replacement."),
        ),
      ),
    )
    .toEqual([]);
  await expect(binding).not.toContainText("replayed");
  const machine = dialog.getByRole("region", { name: "New machine" });
  await expect(machine).toContainText("Not ready yet");
  await expect(machine).toContainText("Waiting screen not ready");
  await expect(machine).toContainText("Foreground is greeter");
  const remaining = dialog.getByRole("region", { name: "Remaining items" });
  await expect(remaining).toContainText("stays on Waiting");
  await expect(remaining.getByRole("link", { name: "Targets" })).toBeVisible();
  await expect(remaining).toContainText("original machine is disabled");
  // Seat and team are unchanged in the result.
  await expect(binding).toContainText("Seat A-23");
  await expect(dialog).toContainText("Team Twenty-Three");

  // The result keeps following the device's observations.
  server.newMachineReady = true;
  await expect(machine).toContainText("Ready on the Waiting screen", {
    timeout: 20_000,
  });
});

test("opens from the Devices sheet of a bound device", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const server = await mock(page);
  await page.goto("/devices");
  const sheet = await openDeviceDetails(page, "machine-01");
  await sheet.getByRole("button", { name: "Replace device" }).click();
  const dialog = page.getByRole("dialog", { name: "Replace device" });
  await expect(dialog).toContainText("Team Twenty-Three");
  await expect(dialog.getByRole("radio")).toHaveCount(3);
  await chooseAndConfirm(page);
  await expect.poll(() => server.posts.length).toBe(1);
  expect(server.posts[0]).toEqual(expectedBody());
  await expect(
    dialog.getByRole("region", { name: "Binding change" }),
  ).toContainText(NEW_BINDING);

  // An unbound device offers no replace control.
  await dialog
    .getByRole("button", { name: "Close", exact: true })
    .first()
    .click();
  const unbound = await openDeviceDetails(page, "machine-05");
  await expect(
    unbound.getByRole("button", { name: "Replace device" }),
  ).toHaveCount(0);
});

test("another admin taking the spare gives a conflict and the seat keeps its binding", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const server = await mock(page);
  server.replies = [{ kind: "conflict", code: "binding_device_not_eligible" }];
  await openFromSeats(page);
  const dialog = await chooseAndConfirm(page);
  await expect(dialog).toContainText("Replacement not applied");
  await expect(dialog).toContainText("spare is no longer eligible");
  expect(server.posts).toHaveLength(1);
  expect(
    await page.evaluate(() =>
      Object.keys(window.sessionStorage).filter((key) =>
        key.startsWith("natsume.replacement."),
      ),
    ),
  ).toEqual([]);
  await dialog
    .getByRole("button", { name: "Close", exact: true })
    .first()
    .click();
  await expect(
    page.getByRole("button", { name: "Replace device on seat A-23" }),
  ).toBeVisible();
  // The server still maps the seat to the original device.
  expect(server.bindings[0].binding_id).toBe(OLD_BINDING);
});

test("a lost response shows Result unknown; Check result resends the identical body", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const server = await mock(page);
  server.replies = [{ kind: "lost" }, { kind: "ok" }];
  await openFromSeats(page);
  const dialog = await chooseAndConfirm(page);
  await expect(dialog).toContainText("Result unknown");
  await dialog.getByRole("button", { name: "Check result" }).click();
  await expect.poll(() => server.posts.length).toBe(2);
  expect(server.posts[1]).toEqual(server.posts[0]);
  await expect(
    dialog.getByRole("region", { name: "Binding change" }),
  ).toContainText("replayed");
  await expect(
    dialog.getByRole("region", { name: "Binding change" }),
  ).toContainText(NEW_BINDING);
});

test("a 503 keeps the stored request; after reload Check result resends it", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const server = await mock(page);
  server.replies = [{ kind: "unavailable_after_commit" }, { kind: "ok" }];
  await openFromSeats(page);
  const dialog = await chooseAndConfirm(page);
  await expect(dialog).toContainText("Result unknown");
  await dialog
    .getByRole("button", { name: "Close", exact: true })
    .first()
    .click();
  await page.reload();

  const notice = page.getByRole("alert").filter({
    hasText: "Unresolved device replacement",
  });
  await expect(notice).toBeVisible();
  await expect(notice).toContainText("A-23");
  await notice.getByRole("button", { name: "Check result" }).click();
  await expect.poll(() => server.posts.length).toBe(2);
  expect(server.posts[1]).toEqual(server.posts[0]);
  await expect(
    page
      .getByRole("dialog", { name: "Replace device" })
      .getByRole("region", { name: "Binding change" }),
  ).toContainText("replayed");
  await expect(notice).toHaveCount(0);
});

test("Discard removes an unresolved stored request", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const server = await mock(page);
  await page.addInitScript(
    ([key, value]) => window.sessionStorage.setItem(key, value),
    [
      `natsume.replacement.${operator.operator_id}`,
      JSON.stringify({
        original_device_id: id(1),
        seat_code: "A-23",
        body: expectedBody(),
      }),
    ],
  );
  await page.goto("/devices");
  const notice = page.getByRole("alert").filter({
    hasText: "Unresolved device replacement",
  });
  await expect(notice).toBeVisible();
  await notice.getByRole("button", { name: "Discard" }).click();
  await expect(notice).toHaveCount(0);
  expect(server.posts).toHaveLength(0);
});

test("a spare that stops being ready cannot be confirmed", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const server = await mock(page);
  await openFromSeats(page);
  const dialog = page.getByRole("dialog", { name: "Replace device" });
  await dialog.getByRole("radio", { name: /machine-02/ }).check();
  await dialog
    .getByRole("checkbox", { name: "The original machine is isolated on site" })
    .check();
  server.spares = server.spares.map((spare) =>
    spare.device_id === id(2) ? { ...spare, status: "offline" } : spare,
  );
  await expect(
    dialog.getByRole("button", { name: "Replace device" }),
  ).toBeDisabled({
    timeout: 20_000,
  });
  expect(server.posts).toHaveLength(0);
});

test("viewers have no replace control", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  await mock(page, "viewer");
  await page.goto("/seats");
  await page.getByRole("radio", { name: "List view" }).click();
  await expect(page.getByRole("table")).toBeVisible();
  await expect(page.getByRole("button", { name: /^Replace/ })).toHaveCount(0);
  await page.goto("/devices");
  const sheet = await openDeviceDetails(page, "machine-01");
  await expect(
    sheet.getByRole("button", { name: "Replace device" }),
  ).toHaveCount(0);
});

for (const size of [
  { width: 390, height: 844 },
  { width: 1280, height: 720 },
]) {
  test(`dialog fits ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await mock(page);
    const dialog = await openFromSeats(page);
    const box = await dialog.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.y).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(size.width);
    expect(box!.y + box!.height).toBeLessThanOrEqual(size.height);
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= window.innerWidth,
      ),
    ).toBe(true);
    // Confirm stays reachable by scrolling inside the dialog.
    await dialog
      .getByRole("button", { name: "Replace device" })
      .scrollIntoViewIfNeeded();
  });
}
