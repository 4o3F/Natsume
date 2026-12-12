import type {
  BindingResponse,
  DeviceResponse_Serialize as Device,
  SeatResponse,
} from "../api/generated/types";
import { NOT_PLACED, placementBySeat, prefixOf, type Layout } from "./layout";
import {
  classifySeats,
  countBy,
  healthCategories,
  type ContestReadiness,
  type HealthCategory,
} from "./seat-health";

export type SeatOverview = {
  total: number;
  health: Record<HealthCategory, number>;
  contest: Record<ContestReadiness, number>;
};

export type AreaRow = {
  /** Area name, or the seat code prefix when `kind` is "prefix". */
  name: string;
  kind: "area" | "prefix" | "unplaced";
  seats: number;
  health: Record<HealthCategory, number>;
  /** Seats not in `target_met`. */
  attention: number;
};

function emptyHealth(): Record<HealthCategory, number> {
  return Object.fromEntries(
    healthCategories.map((category) => [category, 0]),
  ) as Record<HealthCategory, number>;
}

/** The counts the Seats overview tiles show, from the same W01 classifier. */
export function seatOverview(
  seats: readonly SeatResponse[],
  bindings: readonly BindingResponse[],
  devices: readonly Device[],
): SeatOverview {
  const items = classifySeats(seats, bindings, devices);
  const health = countBy(items.map((item) => item.category));
  const contest = countBy(items.map((item) => item.contest));
  return {
    total: seats.length,
    health: Object.fromEntries(
      healthCategories.map((category) => [category, health.get(category) ?? 0]),
    ) as SeatOverview["health"],
    contest: {
      ready: contest.get("ready") ?? 0,
      not_ready: contest.get("not_ready") ?? 0,
      unknown: contest.get("unknown") ?? 0,
    },
  };
}

/**
 * Per-area seat health when the layout defines areas; otherwise one row per
 * seat code prefix, which says nothing about physical location.
 */
export function areaOverview(
  layout: Layout,
  seats: readonly SeatResponse[],
  bindings: readonly BindingResponse[],
  devices: readonly Device[],
): { source: "layout" | "prefix"; rows: AreaRow[] } {
  const items = classifySeats(seats, bindings, devices);
  const layoutAreas = layout.areas.length > 0;
  const placement = placementBySeat(layout);
  const rows = new Map<string, AreaRow>();
  const row = (key: string, name: string, kind: AreaRow["kind"]) => {
    let existing = rows.get(key);
    if (!existing) {
      existing = { name, kind, seats: 0, health: emptyHealth(), attention: 0 };
      rows.set(key, existing);
    }
    return existing;
  };
  if (layoutAreas)
    for (const area of layout.areas) row(area.name, area.name, "area");
  for (const item of items) {
    const at = placement.get(item.seat.seat_id);
    const target = layoutAreas
      ? at
        ? row(at.area, at.area, "area")
        : row(NOT_PLACED, "Not placed", "unplaced")
      : row(
          prefixOf(item.seat.seat_code),
          prefixOf(item.seat.seat_code),
          "prefix",
        );
    target.seats += 1;
    target.health[item.category] += 1;
    if (item.category !== "target_met") target.attention += 1;
  }
  const sorted = [...rows.values()].sort(
    (a, b) =>
      Number(a.kind === "unplaced") - Number(b.kind === "unplaced") ||
      (layoutAreas
        ? 0
        : a.name.localeCompare(b.name, undefined, { numeric: true })),
  );
  return { source: layoutAreas ? "layout" : "prefix", rows: sorted };
}

export type Source = {
  name: string;
  /** Last successful fetch; null when none yet. */
  updatedAt: number | null;
  /** The latest fetch failed. */
  failed: boolean;
};

export type Freshness = {
  /** Oldest last-success time across sources that have data. */
  headline: number | null;
  /** Oldest last-success time among failed sources that still hold data. */
  outOfDateSince: number | null;
  /** Failed sources and whether each still holds older data. */
  failed: { name: string; hasData: boolean }[];
};

export function freshness(sources: readonly Source[]): Freshness {
  const times = sources.flatMap((s) => (s.updatedAt ? [s.updatedAt] : []));
  const failed = sources.filter((s) => s.failed);
  const failedTimes = failed.flatMap((s) => (s.updatedAt ? [s.updatedAt] : []));
  return {
    headline: times.length ? Math.min(...times) : null,
    outOfDateSince: failedTimes.length ? Math.min(...failedTimes) : null,
    failed: failed.map((s) => ({
      name: s.name,
      hasData: s.updatedAt !== null,
    })),
  };
}
