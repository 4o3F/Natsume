import { describe, expect, it } from "vitest";

import type { SpareStatus } from "../api/generated/types";
import {
  countSpares,
  isSpareReady,
  readySpareIds,
  spareBlock,
  spareDisplays,
} from "./spares";

const statuses = Object.keys(spareDisplays) as SpareStatus[];

describe("spare status", () => {
  it("describes every status and only ready is ready", () => {
    expect(statuses).toHaveLength(11);
    for (const status of statuses) {
      expect(spareDisplays[status].label).not.toBe("");
      expect(spareDisplays[status].explanation).not.toBe("");
      expect(isSpareReady(status)).toBe(status === "ready");
    }
    expect(spareDisplays.reset_required.label).toBe("Home reset required");
  });
});

describe("spareBlock", () => {
  const free = { state: "enabled", bound: false } as const;
  it("allows enabled unbound non-spares", () => {
    expect(spareBlock(free, false)).toBeNull();
  });
  it("names the reason, spare first, then lifecycle, then binding", () => {
    expect(spareBlock(free, true)).toBe("already_spare");
    expect(spareBlock({ ...free, state: "revoked" }, false)).toBe("revoked");
    expect(spareBlock({ ...free, state: "disabled", bound: true }, false)).toBe(
      "disabled",
    );
    expect(spareBlock({ ...free, bound: true }, false)).toBe("bound");
  });
});

describe("countSpares", () => {
  it("counts ready and groups not-ready by reason", () => {
    const counts = countSpares([
      { device_id: "a", status: "ready" },
      { device_id: "b", status: "offline" },
      { device_id: "c", status: "offline" },
      { device_id: "d", status: "reset_required" },
    ]);
    expect(counts).toEqual({
      total: 4,
      ready: 1,
      notReady: 3,
      byReason: { offline: 2, reset_required: 1 },
    });
    expect(countSpares([])).toEqual({
      total: 0,
      ready: 0,
      notReady: 0,
      byReason: {},
    });
  });
  it("collects only ready device IDs", () => {
    expect(
      readySpareIds([
        { device_id: "a", status: "ready" },
        { device_id: "b", status: "desktop_not_ready" },
      ]),
    ).toEqual(new Set(["a"]));
  });
});
