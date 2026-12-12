import { describe, expect, it } from "vitest";

import type {
  BindingResponse,
  DeviceResponse_Serialize as Device,
} from "../api/generated/types";
import { EMPTY_LAYOUT, type Layout } from "./layout";
import { areaOverview, freshness, seatOverview } from "./monitor";
import { classifySeats, countBy } from "./seat-health";

function device(id: string, offline = false): Device {
  return {
    device_id: id,
    machine_hardware_id: `hw-${id}`,
    evidence_quality: "strong",
    state: "enabled",
    created_at_unix_ms: 1,
    network: null,
    convergence: {
      connection_state: offline ? "offline" : "awaiting_fresh_state",
      received_at_unix_ms: null,
      gateway: { status: "awaiting_actual", target: null, actual: null },
      binding: { status: "awaiting_actual", target: null, actual: null },
      runtime_config: {
        status: "awaiting_actual",
        target_domjudge_origin: null,
        actual: null,
      },
      session_control: {
        status: "awaiting_actual",
        target: null,
        actual: null,
      },
      home: { status: "awaiting_actual", target: null, actual: null },
    },
  } as unknown as Device;
}

const seats = [
  { seat_id: "s1", seat_code: "A-01" },
  { seat_id: "s2", seat_code: "A-02" },
  { seat_id: "s3", seat_code: "B-01" },
  { seat_id: "s4", seat_code: "B-02" },
];
const bindings: BindingResponse[] = [
  { binding_id: "b1", seat_id: "s1", device_id: "d1" },
  { binding_id: "b2", seat_id: "s2", device_id: "d2" },
  { binding_id: "b3", seat_id: "s3", device_id: "gone" },
];
const devices = [device("d1"), device("d2", true)];

describe("seatOverview", () => {
  it("equals the W01 counts used by the Seats overview", () => {
    const overview = seatOverview(seats, bindings, devices);
    const items = classifySeats(seats, bindings, devices);
    const health = countBy(items.map((i) => i.category));
    const contest = countBy(items.map((i) => i.contest));
    expect(overview.total).toBe(4);
    for (const [category, count] of Object.entries(overview.health))
      expect(count).toBe(health.get(category as never) ?? 0);
    for (const [value, count] of Object.entries(overview.contest))
      expect(count).toBe(contest.get(value as never) ?? 0);
    expect(overview.health).toMatchObject({
      unbound: 1,
      unavailable: 2,
      awaiting: 1,
    });
    expect(Object.values(overview.health).reduce((a, b) => a + b)).toBe(4);
  });
});

describe("areaOverview", () => {
  it("falls back to seat code prefixes without areas", () => {
    const { source, rows } = areaOverview(
      EMPTY_LAYOUT,
      seats,
      bindings,
      devices,
    );
    expect(source).toBe("prefix");
    expect(rows.map((r) => [r.name, r.kind, r.seats, r.attention])).toEqual([
      ["A", "prefix", 2, 2],
      ["B", "prefix", 2, 2],
    ]);
  });

  it("groups by area and keeps unplaced seats separate", () => {
    const layout: Layout = {
      ...EMPTY_LAYOUT,
      areas: [
        { name: "Hall", rows: 1, columns: 2 },
        { name: "Empty", rows: 1, columns: 1 },
      ],
      positions: [
        { seat_id: "s1", area: "Hall", row: 1, column: 1 },
        { seat_id: "s2", area: "Hall", row: 1, column: 2 },
      ],
    } as Layout;
    const { source, rows } = areaOverview(layout, seats, bindings, devices);
    expect(source).toBe("layout");
    expect(rows.map((r) => [r.name, r.kind, r.seats])).toEqual([
      ["Hall", "area", 2],
      ["Empty", "area", 0],
      ["Not placed", "unplaced", 2],
    ]);
    expect(rows[0].health.awaiting).toBe(1);
    expect(rows[0].health.unavailable).toBe(1);
  });
});

describe("freshness", () => {
  it("uses the oldest success as headline", () => {
    const f = freshness([
      { name: "Seats", updatedAt: 300, failed: false },
      { name: "Devices", updatedAt: 100, failed: false },
    ]);
    expect(f).toEqual({ headline: 100, outOfDateSince: null, failed: [] });
  });

  it("reports out of date since the oldest failed source with data", () => {
    const f = freshness([
      { name: "Seats", updatedAt: 300, failed: true },
      { name: "Devices", updatedAt: 200, failed: true },
      { name: "History", updatedAt: null, failed: true },
      { name: "Layout", updatedAt: 50, failed: false },
    ]);
    expect(f.headline).toBe(50);
    expect(f.outOfDateSince).toBe(200);
    expect(f.failed.map((s) => s.name)).toEqual([
      "Seats",
      "Devices",
      "History",
    ]);
    expect(f.failed[2].hasData).toBe(false);
  });

  it("is empty with no data", () => {
    expect(
      freshness([{ name: "A", updatedAt: null, failed: false }]).headline,
    ).toBeNull();
  });
});
