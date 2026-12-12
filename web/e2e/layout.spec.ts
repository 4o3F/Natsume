import { expect, test, type Page } from "@playwright/test";

import {
  device as baseDevice,
  emptyApiBody,
  operator,
} from "./fixtures/devices";

type Device = typeof baseDevice;
type Layout = {
  areas: { name: string; rows: number; columns: number }[];
  positions: { seat_id: string; area: string; row: number; column: number }[];
  device_groups: { name: string; device_ids: string[] }[];
};

function makeDevice(n: number, patch: (d: Device) => void = () => {}): Device {
  const copy: Device = structuredClone(baseDevice);
  copy.device_id = `device-${n}`;
  copy.machine_hardware_id = `machine-${n}`;
  patch(copy);
  return copy;
}

function dropActuals(d: Device, state: "offline" | "awaiting_fresh_state") {
  const c = d.convergence;
  c.connection_state = state;
  c.received_at_unix_ms = null;
  for (const key of [
    "gateway",
    "binding",
    "runtime_config",
    "session_control",
    "home",
  ] as const) {
    c[key] = { ...c[key], status: "awaiting_actual", actual: null } as never;
  }
}

// A-01 online ready; A-02 offline; A-03 online not ready; A-04 awaiting;
// B-01 online ready; B-02 unbound. device-9 is an unbound spare.
const seats = ["A-01", "A-02", "A-03", "A-04", "B-01", "B-02"].map(
  (seat_code, i) => ({ seat_id: `seat-${i + 1}`, seat_code }),
);
const bindings = [1, 2, 3, 4, 5].map((n) => ({
  binding_id: `binding-${n}`,
  seat_id: `seat-${n}`,
  device_id: `device-${n}`,
}));
const devices = [
  makeDevice(1),
  makeDevice(2, (d) => dropActuals(d, "offline")),
  makeDevice(3, (d) => {
    d.convergence.session_control.actual!.contest_ready = false;
    d.convergence.session_control.actual!.foreground = "waiting";
  }),
  makeDevice(4, (d) => dropActuals(d, "awaiting_fresh_state")),
  makeDevice(5),
  makeDevice(9),
];

// Hall has an aisle in column 3; B-02 is not placed.
const layout: Layout = {
  areas: [
    { name: "Hall", rows: 2, columns: 4 },
    { name: "Annex", rows: 1, columns: 2 },
  ],
  positions: [
    { seat_id: "seat-1", area: "Hall", row: 1, column: 1 },
    { seat_id: "seat-2", area: "Hall", row: 1, column: 2 },
    { seat_id: "seat-3", area: "Hall", row: 1, column: 4 },
    { seat_id: "seat-4", area: "Hall", row: 2, column: 1 },
    { seat_id: "seat-5", area: "Annex", row: 1, column: 1 },
  ],
  device_groups: [
    { name: "G1", device_ids: ["device-1", "device-2"] },
    { name: "G2", device_ids: ["device-2", "device-9"] },
  ],
};

type State = {
  layout: Layout;
  layoutFails: boolean;
  put: { status: number; body: unknown }[];
  putStatus: number;
};

async function mock(
  page: Page,
  role: "admin" | "viewer",
  state: Partial<State> = {},
) {
  const s: State = {
    layout: structuredClone(layout),
    layoutFails: false,
    put: [],
    putStatus: 204,
    ...state,
  };
  await page.route("**/api/v2/**", (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === "/api/v2/session")
      return route.fulfill({ json: { ...operator, role } });
    if (path === "/api/v2/workstation-layout") {
      if (request.method() === "PUT") {
        s.put.push({ status: s.putStatus, body: request.postDataJSON() });
        if (s.putStatus === 204) {
          s.layout = request.postDataJSON();
          return route.fulfill({ status: 204 });
        }
        return route.fulfill({
          status: s.putStatus,
          json: {
            code: "workstation_layout_invalid",
            title: "The layout is invalid",
            status: s.putStatus,
          },
        });
      }
      return s.layoutFails
        ? route.fulfill({
            status: 503,
            json: { code: "UNAVAILABLE", title: "Unavailable", status: 503 },
          })
        : route.fulfill({ json: s.layout });
    }
    const body: Record<string, unknown> = {
      "/api/v2/seats": seats,
      "/api/v2/bindings": bindings,
      "/api/v2/devices": devices,
    };
    return route.fulfill({ json: body[path] ?? emptyApiBody(path) });
  });
  return s;
}

const seatLink = (page: Page, code: string) =>
  page.getByRole("link", { name: new RegExp(`^${code},`) });

test("without a layout the map is arranged by seat code prefix", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mock(page, "admin", {
    layout: { areas: [], positions: [], device_groups: [] },
  });
  await page.goto("/seats");
  await expect(
    page.getByText(
      "Arranged by seat code prefix; no physical layout configured.",
    ),
  ).toBeVisible();
  await expect(
    page.getByRole("group", { name: "Seat code prefix A" }),
  ).toBeVisible();
  await expect(page.getByRole("group", { name: /^Area / })).toHaveCount(0);
  await expect(page.getByRole("group", { name: "Area" })).toHaveCount(0);
  await page.screenshot({
    path: test.info().outputPath("w10-no-layout.png"),
    fullPage: true,
  });
});

test("areas render as grids with gaps and a Not placed section", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mock(page, "viewer");
  await page.goto("/seats");
  const hall = page.getByRole("group", { name: "Area Hall" });
  await expect(hall).toContainText("4 seats shown");
  await expect(hall).toContainText("2 rows × 4 columns");
  await expect(hall.locator("[data-cell]")).toHaveCount(4);
  // Hall is 2 rows by 4 columns; column 3 is an aisle. Only seats are nodes.
  await expect(hall.locator("[data-gap]")).toHaveCount(0);
  const grid = hall.getByTestId("area-grid-Hall");
  const cell = (r: number, c: number) =>
    hall.locator(`[data-cell="${r},${c}"]`);
  await expect(cell(1, 3)).toHaveCount(0);
  await expect(cell(1, 4)).toContainText("A-03");
  await expect(cell(2, 1)).toContainText("A-04");
  expect(
    await cell(1, 4).evaluate((el) => {
      const s = getComputedStyle(el);
      return [s.gridRowStart, s.gridColumnStart];
    }),
  ).toEqual(["1", "4"]);
  const box = async (r: number, c: number) => (await cell(r, c).boundingBox())!;
  const [b11, b12, b14, b21, outer] = [
    await box(1, 1),
    await box(1, 2),
    await box(1, 4),
    await box(2, 1),
    (await grid.boundingBox())!,
  ];
  // The aisle is a real gap of about one cell between columns 2 and 4.
  expect(b14.x - (b12.x + b12.width)).toBeGreaterThan(b12.width);
  expect(b12.x - (b11.x + b11.width)).toBeLessThan(b12.width / 2);
  expect(b21.y).toBeGreaterThan(b11.y + b11.height - 1);
  expect(b21.x).toBeCloseTo(b11.x, 0);
  expect(b14.x + b14.width).toBeLessThanOrEqual(outer.x + outer.width + 1);
  await expect(cell(1, 4)).toContainText("Row 1, column 4");
  await expect(page.getByRole("group", { name: "Area Annex" })).toContainText(
    "B-01",
  );
  const unplaced = page.getByRole("group", { name: "Not placed" });
  await expect(unplaced).toContainText("Not placed (1)");
  await expect(unplaced).toContainText("B-02");
  await page.screenshot({
    path: test.info().outputPath("w10-area-grid.png"),
    fullPage: true,
  });

  await page.getByRole("searchbox", { name: "Search seats" }).fill("B-02");
  await expect(seatLink(page, "B-02")).toBeVisible();
  await expect(page.getByRole("group", { name: "Area Hall" })).toBeVisible();
  await expect(hall).toContainText("0 seats shown");
});

test("the area filter hides areas and the list shows positions", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mock(page, "viewer");
  await page.goto("/seats");
  const area = page.getByRole("group", { name: "Area", exact: true });
  await area.getByRole("checkbox", { name: /^Hall/ }).locator("..").click();
  await expect(page.getByRole("group", { name: "Area Hall" })).toHaveCount(0);
  await expect(seatLink(page, "A-01")).toHaveCount(0);
  await expect(seatLink(page, "B-01")).toBeVisible();
  await page.getByRole("radio", { name: "List view" }).click();
  const rows = page.locator("tbody tr");
  await expect(rows).toHaveCount(2);
  await expect(rows.filter({ hasText: "B-01" })).toContainText(
    "Annex row 1, column 1",
  );
  await expect(rows.filter({ hasText: "B-02" })).toContainText("Not placed");
});

test("overlapping device groups count a shared device once", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mock(page, "viewer");
  await page.goto("/seats");
  const groups = page.getByRole("group", { name: "Device group" });
  const note = page.getByRole("status").filter({ hasText: "devices in" });
  await groups.getByRole("checkbox", { name: /^G1/ }).locator("..").click();
  await expect(note).toContainText("2 devices in the selected group");
  await expect(note).toContainText("2 on seats");
  await expect(seatLink(page, "A-02")).toBeVisible();
  await expect(seatLink(page, "A-01")).toBeVisible();
  await expect(seatLink(page, "A-03")).toHaveCount(0);
  await groups.getByRole("checkbox", { name: /^G2/ }).locator("..").click();
  // device-1, device-2, device-9 once each; device-9 holds no seat.
  await expect(note).toContainText("3 devices in the selected groups");
  await expect(note).toContainText("2 on seats");
  await expect(note).toContainText("1 not on a seat (unbound or spare)");
  await page.screenshot({
    path: test.info().outputPath("w10-group-filter.png"),
    fullPage: true,
  });
});

test("view by connection, desktop and binding relabels each seat", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mock(page, "viewer");
  await page.goto("/seats");
  const tile = (code: string) => seatLink(page, code);
  await expect(tile("A-01")).toContainText("Bound");
  await expect(tile("B-02")).toContainText("Unbound");

  await page.getByRole("radio", { name: "View by connection" }).click();
  await expect(tile("A-01")).toContainText("Online");
  await expect(tile("A-02")).toContainText("Offline");
  await expect(tile("A-04")).toContainText("Awaiting report");
  await expect(tile("B-02")).toContainText("No device");

  await page.getByRole("radio", { name: "View by desktop" }).click();
  await expect(tile("A-01")).toContainText("Contest ready");
  await expect(tile("A-03")).toContainText("Not ready");
  // Offline and awaiting devices have no current report; never inferred.
  await expect(tile("A-02")).toContainText("No current report");
  await expect(tile("A-04")).toContainText("No current report");
  await page.screenshot({
    path: test.info().outputPath("w10-view-desktop.png"),
    fullPage: true,
  });
});

test("a viewer has no layout editor", async ({ page }) => {
  await mock(page, "viewer");
  await page.goto("/seats");
  await expect(seatLink(page, "A-01")).toBeVisible();
  await expect(page.getByRole("button", { name: "Edit layout" })).toHaveCount(
    0,
  );
});

test("the admin editor validates rows and saves the exact body", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  const state = await mock(page, "admin");
  await page.goto("/seats");
  await page.getByRole("button", { name: "Edit layout" }).click();
  const dialog = page.getByRole("dialog", { name: "Edit layout" });
  await expect(dialog).toContainText("does not change any workstation");
  await expect(dialog.getByTestId("layout-summary")).toHaveText(
    "2 areas, 5 of 6 seats placed, 2 groups / 3 devices",
  );
  const positions = dialog.getByRole("textbox", { name: "Positions CSV" });
  await expect(positions).toHaveValue(/A-03,Hall,1,4/);
  const save = dialog.getByRole("button", { name: "Save layout" });
  await expect(save).toBeEnabled();

  await positions.fill(
    [
      "seat_code,area,row,column",
      "A-01,Hall,1,1",
      "A-02,Hall,1,1",
      "A-03,Hall,3,1",
      "Z-99,Hall,1,2",
    ].join("\n"),
  );
  await expect(dialog).toContainText("3 problems to fix");
  await expect(dialog).toContainText(
    'Positions, line 3: Cell row 1, column 1 in "Hall" already holds seat A-01.',
  );
  await expect(dialog).toContainText(
    'Positions, line 4: Row 3, column 1 is outside area "Hall" (2 rows, 4 columns).',
  );
  await expect(dialog).toContainText('Positions, line 5: Unknown seat "Z-99".');
  await expect(save).toBeDisabled();
  await page.screenshot({
    path: test.info().outputPath("w10-editor-errors.png"),
  });

  await positions.fill(
    ["seat_code,area,row,column", "A-01,Hall,1,1", "B-02,Annex,1,2"].join("\n"),
  );
  await dialog
    .getByRole("textbox", { name: "Device groups CSV" })
    .fill("group,device\nG1,machine-1\nG1,device-2\nG3,machine-9");
  await expect(dialog.getByTestId("layout-summary")).toHaveText(
    "2 areas, 2 of 6 seats placed, 2 groups / 3 devices",
  );
  await save.click();
  await expect(dialog).toHaveCount(0);
  expect(state.put).toEqual([
    {
      status: 204,
      body: {
        areas: layout.areas,
        positions: [
          { seat_id: "seat-1", area: "Hall", row: 1, column: 1 },
          { seat_id: "seat-6", area: "Annex", row: 1, column: 2 },
        ],
        device_groups: [
          { name: "G1", device_ids: ["device-1", "device-2"] },
          { name: "G3", device_ids: ["device-9"] },
        ],
      },
    },
  ]);
  // The layout query was invalidated: the map shows the new placement.
  await expect(page.getByRole("group", { name: "Not placed" })).toContainText(
    "A-02",
  );
});

test("an unknown device is listed and blocks saving", async ({ page }) => {
  await mock(page, "admin");
  await page.goto("/seats");
  await page.getByRole("button", { name: "Edit layout" }).click();
  const dialog = page.getByRole("dialog", { name: "Edit layout" });
  await dialog
    .getByRole("textbox", { name: "Device groups CSV" })
    .fill("group,device\nG1,machine-404");
  await expect(dialog).toContainText(
    'Device groups, line 2: Unknown device "machine-404".',
  );
  await expect(
    dialog.getByRole("button", { name: "Save layout" }),
  ).toBeDisabled();
});

test("a rejected save shows the server code and keeps the draft", async ({
  page,
}) => {
  const state = await mock(page, "admin", { putStatus: 400 });
  await page.goto("/seats");
  await page.getByRole("button", { name: "Edit layout" }).click();
  const dialog = page.getByRole("dialog", { name: "Edit layout" });
  const areas = dialog.getByRole("textbox", { name: "Areas CSV" });
  await areas.fill("name,rows,columns\nHall,2,4\nAnnex,1,2\nYard,3,3");
  await dialog.getByRole("button", { name: "Save layout" }).click();
  await expect(dialog).toContainText("workstation_layout_invalid");
  await expect(dialog).toContainText("The draft is kept");
  await expect(areas).toHaveValue(/Yard,3,3/);
  expect(state.put).toHaveLength(1);
});

test("a failed layout query falls back to the prefix map", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mock(page, "admin", { layoutFails: true });
  await page.goto("/seats");
  await expect(
    page.getByText(
      "The physical layout failed to load; seats are shown by seat code prefix.",
    ),
  ).toBeVisible();
  await expect(
    page.getByText(
      "Arranged by seat code prefix; no physical layout configured.",
    ),
  ).toBeVisible();
  for (const seat of seats)
    await expect(seatLink(page, seat.seat_code)).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Edit layout" }),
  ).toBeDisabled();
});

test("the layout map fits a 390 px viewport", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 });
  await mock(page, "admin");
  await page.goto("/seats");
  await expect(page.getByRole("group", { name: "Area Hall" })).toBeVisible();
  await expect(page.getByRole("group", { name: "Not placed" })).toBeVisible();
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
  ).toBeLessThanOrEqual(390);
  await page.screenshot({
    path: test.info().outputPath("w10-390.png"),
    fullPage: true,
  });
});

async function mockSparse(page: Page, rows: number, columns: number) {
  await mock(page, "viewer", {
    layout: {
      areas: [{ name: "Hall", rows, columns }],
      positions: layout.positions
        .filter((p) => p.area === "Hall")
        .map((p) => ({ ...p, row: p.row * 50, column: p.column * 50 })),
      device_groups: [],
    },
  });
}

test("a 200 x 200 sparse area renders only its placed seats", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mockSparse(page, 200, 200);
  await page.goto("/seats");
  const hall = page.getByRole("group", { name: "Area Hall" });
  await expect(hall).toContainText("4 seats shown");
  await expect(hall).toContainText("200 rows × 200 columns");
  await expect(hall.locator("[data-cell]")).toHaveCount(4);
  const nodes = await hall
    .getByTestId("area-grid-Hall")
    .evaluate((el) => el.querySelectorAll("*").length);
  // Four seats with their tiles; never anywhere near 40,000 cells.
  expect(nodes).toBeLessThan(120);
  await expect(hall.locator("[data-cell]").first()).toContainText("Row ");
  // The grid scrolls inside its panel instead of widening the page.
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
  ).toBeLessThanOrEqual(1280);
});

test("an area beyond the editor limit falls back to a list with positions", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mockSparse(page, 5000, 5000);
  await page.goto("/seats");
  const hall = page.getByRole("group", { name: "Area Hall" });
  await expect(hall).toContainText("5000 rows × 5000 columns");
  await expect(hall.getByTestId("area-grid-Hall")).toHaveCount(0);
  const list = hall.getByTestId("area-list-Hall");
  const items = list.getByRole("listitem");
  await expect(items).toHaveCount(4);
  await expect(items.first()).toContainText("Row 50, column 50");
  await expect(items.first()).toContainText("A-01");
  await expect(items.nth(2)).toContainText("Row 50, column 200");
});
