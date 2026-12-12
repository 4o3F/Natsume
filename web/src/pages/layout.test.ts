import { describe, expect, it } from "vitest";

import {
  buildAreaGrids,
  formatLayoutCsv,
  normalizeLayout,
  parseCsv,
  parseLayoutDraft,
  resolveGroups,
  seatViewState,
  type Layout,
  type LayoutContext,
  type LayoutTexts,
} from "./layout";
import type { SeatHealth } from "./seat-health";

const context: LayoutContext = {
  seats: [1, 2, 3, 4].map((n) => ({ seat_id: `s${n}`, seat_code: `A-0${n}` })),
  devices: [1, 2, 3].map((n) => ({
    device_id: `d${n}`,
    machine_hardware_id: `m${n}`,
  })),
};

const texts = (patch: Partial<LayoutTexts> = {}): LayoutTexts => ({
  areas: "name,rows,columns\nHall,2,3",
  positions: "seat_code,area,row,column\nA-01,Hall,1,1\nA-02,Hall,1,3",
  groups: "group,device\nG1,m1\nG1,d2\nG2,m2",
  ...patch,
});

describe("parseCsv", () => {
  it("reads quotes, CRLF and blank lines with line numbers", () => {
    const { records } = parseCsv('a,"b,""c"""\r\n\r\nx,y');
    expect(records).toEqual([
      { line: 1, fields: ["a", 'b,"c"'] },
      { line: 3, fields: ["x", "y"] },
    ]);
  });

  it("reports an unterminated quote", () => {
    expect(parseCsv('a,"b').unterminatedLine).toBe(1);
  });
});

describe("parseLayoutDraft", () => {
  it("accepts a partial layout and resolves devices by either id", () => {
    const draft = parseLayoutDraft(texts(), context);
    expect(draft.errors).toEqual([]);
    expect(draft.layout).toEqual({
      areas: [{ name: "Hall", rows: 2, columns: 3 }],
      positions: [
        { seat_id: "s1", area: "Hall", row: 1, column: 1 },
        { seat_id: "s2", area: "Hall", row: 1, column: 3 },
      ],
      device_groups: [
        { name: "G1", device_ids: ["d1", "d2"] },
        { name: "G2", device_ids: ["d2"] },
      ],
    });
    expect(draft.summary).toEqual({
      areas: 1,
      placed: 2,
      totalSeats: 4,
      groups: 2,
      devices: 2,
    });
  });

  it("accepts the empty layout", () => {
    const draft = parseLayoutDraft(
      { areas: "", positions: "", groups: "" },
      context,
    );
    expect(draft.errors).toEqual([]);
    expect(draft.layout).toEqual({
      areas: [],
      positions: [],
      device_groups: [],
    });
  });

  it.each([
    [
      "duplicate cell",
      { positions: "seat_code,area,row,column\nA-01,Hall,1,1\nA-02,Hall,1,1" },
      "positions",
      3,
      /already holds seat A-01/,
    ],
    [
      "out of bounds",
      { positions: "seat_code,area,row,column\nA-01,Hall,3,1" },
      "positions",
      2,
      /outside area "Hall"/,
    ],
    [
      "column zero",
      { positions: "seat_code,area,row,column\nA-01,Hall,1,0" },
      "positions",
      2,
      /whole numbers/,
    ],
    [
      "unknown seat",
      { positions: "seat_code,area,row,column\nZ-99,Hall,1,1" },
      "positions",
      2,
      /Unknown seat "Z-99"/,
    ],
    [
      "unknown area",
      { positions: "seat_code,area,row,column\nA-01,Yard,1,1" },
      "positions",
      2,
      /Unknown area/,
    ],
    [
      "seat placed twice",
      {
        positions: "seat_code,area,row,column\nA-01,Hall,1,1\nA-01,Hall,2,2",
      },
      "positions",
      3,
      /more than once/,
    ],
    [
      "duplicate area",
      { areas: "name,rows,columns\nHall,1,1\nHall,2,2" },
      "areas",
      3,
      /Duplicate area/,
    ],
    [
      "zero rows",
      { areas: "name,rows,columns\nHall,0,2" },
      "areas",
      2,
      /whole numbers/,
    ],
    [
      "padded name",
      { areas: "name,rows,columns\n Hall,1,1" },
      "areas",
      2,
      /Area name/,
    ],
    [
      "unknown device",
      { groups: "group,device\nG1,nope" },
      "groups",
      2,
      /Unknown device/,
    ],
    [
      "device twice in one group",
      { groups: "group,device\nG1,m1\nG1,d1" },
      "groups",
      3,
      /already in group/,
    ],
    [
      "wrong field count",
      { groups: "group,device\nG1,m1,x" },
      "groups",
      2,
      /Expected 2 fields/,
    ],
    [
      "bad header",
      { groups: "name,dev\nG1,m1" },
      "groups",
      1,
      /Expected header/,
    ],
  ] as const)("rejects %s", (_name, patch, section, line, message) => {
    const draft = parseLayoutDraft(texts(patch), context);
    expect(draft.errors).toContainEqual(
      expect.objectContaining({
        section,
        line,
        message: expect.stringMatching(message),
      }),
    );
  });

  it("lists unresolved devices", () => {
    const draft = parseLayoutDraft(
      texts({ groups: "group,device\nG1,nope" }),
      context,
    );
    expect(draft.unresolved).toEqual([{ line: 2, value: "nope" }]);
  });

  it("round-trips through formatLayoutCsv", () => {
    const first = parseLayoutDraft(texts(), context).layout;
    const again = parseLayoutDraft(formatLayoutCsv(first, context), context);
    expect(again.errors).toEqual([]);
    expect(again.layout).toEqual(first);
  });

  it("keeps empty groups through the round trip", () => {
    const layout: Layout = {
      areas: [],
      positions: [],
      device_groups: [{ name: "Empty", device_ids: [] }],
    };
    expect(
      parseLayoutDraft(formatLayoutCsv(layout, context), context).layout,
    ).toEqual(layout);
  });
});

describe("normalizeLayout", () => {
  it("treats malformed bodies as empty", () => {
    expect(normalizeLayout([])).toEqual({
      areas: [],
      positions: [],
      device_groups: [],
    });
    expect(normalizeLayout(null).areas).toEqual([]);
  });
});

describe("buildAreaGrids", () => {
  const layout = parseLayoutDraft(texts(), context).layout;
  const seats = context.seats.map((s) => ({ seat_id: s.seat_id }));

  it("lists placed seats in row-major order and lists unplaced seats", () => {
    const { areas, notPlaced } = buildAreaGrids(layout, [...seats].reverse());
    expect(areas).toHaveLength(1);
    expect(areas[0].seats).toEqual([
      { seat: { seat_id: "s1" }, row: 1, column: 1 },
      { seat: { seat_id: "s2" }, row: 1, column: 3 },
    ]);
    expect(areas[0].seatCount).toBe(2);
    expect(notPlaced.map((s) => s.seat_id)).toEqual(["s4", "s3"]);
  });

  it("sorts by row before column", () => {
    const wide: Layout = {
      areas: [{ name: "W", rows: 3, columns: 3 }],
      positions: [
        { seat_id: "s1", area: "W", row: 2, column: 1 },
        { seat_id: "s2", area: "W", row: 1, column: 3 },
        { seat_id: "s3", area: "W", row: 1, column: 2 },
      ],
      device_groups: [],
    };
    const { areas } = buildAreaGrids(wide, seats);
    expect(areas[0].seats.map((p) => p.seat.seat_id)).toEqual([
      "s3",
      "s2",
      "s1",
    ]);
  });

  it("does not allocate rows by columns storage, even beyond the editor limit", () => {
    const huge: Layout = {
      areas: [{ name: "Huge", rows: 4_000_000_000, columns: 4_000_000_000 }],
      positions: [
        { seat_id: "s1", area: "Huge", row: 3_999_999_999, column: 7 },
        { seat_id: "s2", area: "Huge", row: 1, column: 3_999_999_999 },
      ],
      device_groups: [],
    };
    const { areas, notPlaced } = buildAreaGrids(huge, seats);
    expect(areas[0].seats).toEqual([
      { seat: { seat_id: "s2" }, row: 1, column: 3_999_999_999 },
      { seat: { seat_id: "s1" }, row: 3_999_999_999, column: 7 },
    ]);
    expect(areas[0]).not.toHaveProperty("cells");
    expect(notPlaced.map((s) => s.seat_id)).toEqual(["s3", "s4"]);
  });

  it("treats positions of unknown seats as absent", () => {
    const { areas } = buildAreaGrids(layout, [{ seat_id: "s2" }]);
    expect(areas[0].seatCount).toBe(1);
  });
});

describe("resolveGroups", () => {
  const layout = parseLayoutDraft(texts(), context).layout;
  const bindings = [
    { binding_id: "b1", seat_id: "s1", device_id: "d1" },
    { binding_id: "b2", seat_id: "s2", device_id: "d2" },
  ];

  it("counts a shared device once", () => {
    const result = resolveGroups(layout, new Set(["G1", "G2"]), bindings);
    expect([...result.deviceIds].sort()).toEqual(["d1", "d2"]);
    expect([...result.seatIds].sort()).toEqual(["s1", "s2"]);
    expect(result.notOnSeat).toEqual([]);
  });

  it("lists devices that hold no seat", () => {
    const result = resolveGroups(layout, new Set(["G1"]), [bindings[0]]);
    expect(result.notOnSeat).toEqual(["d2"]);
    expect([...result.seatIds]).toEqual(["s1"]);
  });
});

describe("seatViewState", () => {
  const health = (
    patch: Partial<SeatHealth> & {
      connection?: "active" | "awaiting_fresh_state" | "offline";
    },
  ) =>
    ({
      seat: { seat_id: "s", seat_code: "A" },
      device: {
        state: "enabled",
        convergence: { connection_state: patch.connection ?? "active" },
      },
      category: "target_met",
      reasons: [],
      contest: "unknown",
      updatedAt: null,
      ...patch,
    }) as unknown as SeatHealth;

  it("binding view", () => {
    expect(seatViewState("binding", false, null).label).toBe("Unbound");
    expect(seatViewState("binding", true, null).label).toBe("Bound");
    expect(seatViewState("binding", true, health({ device: null })).label).toBe(
      "Device unavailable",
    );
    expect(seatViewState("binding", true, health({})).label).toBe("Bound");
  });

  it("connection view", () => {
    expect(seatViewState("connection", true, health({})).label).toBe("Online");
    expect(
      seatViewState("connection", true, health({ connection: "offline" }))
        .label,
    ).toBe("Offline");
    expect(
      seatViewState(
        "connection",
        true,
        health({ connection: "awaiting_fresh_state" }),
      ).label,
    ).toBe("Awaiting report");
    expect(
      seatViewState("connection", false, health({ device: null })).label,
    ).toBe("No device");
    expect(seatViewState("connection", true, null).label).toBe("Unknown");
  });

  it("desktop view never infers readiness", () => {
    expect(
      seatViewState("desktop", true, health({ contest: "ready" })).label,
    ).toBe("Contest ready");
    expect(
      seatViewState("desktop", true, health({ contest: "not_ready" })).label,
    ).toBe("Not ready");
    expect(
      seatViewState("desktop", true, health({ contest: "unknown" })).label,
    ).toBe("No current report");
  });
});
