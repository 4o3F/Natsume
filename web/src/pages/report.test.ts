import { describe, expect, it } from "vitest";

import type {
  DeviceReport,
  WorkstationReport_Serialize as WorkstationReport,
} from "../api/generated/types";
import {
  coverageText,
  csvCell,
  dayRangeNeedsRealign,
  describeMissing,
  deviceRows,
  missingReasons,
  parseReportRange,
  reportCsv,
  reportTotals,
  resolveReportRange,
  resetRows,
  zoned,
} from "./report";

const device = (over: Partial<DeviceReport>): DeviceReport => ({
  device_id: "d1",
  observed: true,
  disconnections: 0,
  home_reset_started: 0,
  home_reset_confirmed: 0,
  home_reset_failed: 0,
  ...over,
});

function report(over: Partial<WorkstationReport> = {}): WorkstationReport {
  return {
    from: Date.UTC(2026, 9, 28, 15, 0, 0),
    to: Date.UTC(2026, 9, 29, 2, 0, 0),
    observed_from: null,
    observed_to: null,
    journal: {
      status: "ready",
      paused: false,
      dropped_total: 0,
      dropped_since: null,
      oldest_retained_id: 1,
      oldest_retained_at: Date.UTC(2026, 9, 1),
      server_utc_offset_minutes: 480,
    },
    missing: [],
    devices: [],
    replacements: [],
    replacements_without_timestamp: 0,
    batches: [],
    ...over,
  };
}

describe("reportTotals", () => {
  it("excludes devices without records from every total", () => {
    const totals = reportTotals([
      device({
        disconnections: 3,
        home_reset_started: 2,
        home_reset_failed: 1,
      }),
      device({ device_id: "d2", disconnections: 1, home_reset_confirmed: 1 }),
      // A zeroed row for an unobserved device must not be read as a result.
      device({ device_id: "d3", observed: false, disconnections: 9 }),
    ]);
    expect(totals).toEqual({
      observedDevices: 2,
      unobservedDevices: 1,
      disconnections: 4,
      homeResetStarted: 2,
      homeResetConfirmed: 1,
      homeResetFailed: 1,
    });
  });
});

describe("deviceRows and resetRows", () => {
  it("sorts by disconnections with unobserved devices last", () => {
    const rows = deviceRows(
      [
        device({ device_id: "a", observed: false }),
        device({ device_id: "b", disconnections: 1 }),
        device({ device_id: "c", disconnections: 5, home_reset_started: 1 }),
      ],
      new Map([["c", { hardwareId: "hw-c", seatCode: "A-01" }]]),
    );
    expect(rows.map((row) => row.deviceId)).toEqual(["c", "b", "a"]);
    expect(rows[0]).toMatchObject({ seatCode: "A-01", hardwareId: "hw-c" });
    expect(resetRows(rows).map((row) => row.deviceId)).toEqual(["c"]);
  });
});

describe("csvCell", () => {
  it("quotes commas, quotes and newlines", () => {
    expect(csvCell('a,"b"\nc')).toBe('"a,""b""\nc"');
    expect(csvCell(7)).toBe("7");
    expect(csvCell(null)).toBe("");
  });

  it.each(["=SUM(A1)", "+1", "-1", "@cmd", "\tx"])(
    "neutralizes formula start %j",
    (value) => {
      expect(csvCell(value).replace(/^"|"$/g, "")).toBe(`'${value}`);
    },
  );
});

describe("time zone", () => {
  it("labels dates in the server zone across a day boundary", () => {
    // 16:30 UTC on the 28th is already the 29th in UTC+08:00.
    const ms = Date.UTC(2026, 9, 28, 16, 30, 0);
    expect(zoned(ms, 480)).toBe("2026-10-29 00:30:00 UTC+08:00");
    expect(zoned(ms, 0)).toBe("2026-10-28 16:30:00 UTC+00:00");
  });

  it("uses the same dates in the page coverage text and the CSV", () => {
    const data = report({
      observed_from: Date.UTC(2026, 9, 28, 16, 30, 0),
      observed_to: Date.UTC(2026, 9, 29, 1, 0, 0),
      devices: [device({ disconnections: 2 })],
    });
    const coverage = coverageText(data, 480);
    expect(coverage).toContain("records cover 2026-10-29 00:30:00 UTC+08:00");
    const csv = reportCsv(data, deviceRows(data.devices, new Map()), data.to);
    expect(csv).toContain("requested_from,2026-10-28 23:00:00");
    expect(csv).toContain("records_from,2026-10-29 00:30:00");
    expect(csv).toContain("time_zone,UTC+08:00");
  });

  it("resolves day presets in the given offset", () => {
    const now = Date.UTC(2026, 9, 28, 18, 0, 0); // 02:00 on the 29th at +08:00
    const today = resolveReportRange("today", now, 480);
    expect(zoned(today.from, 480)).toBe("2026-10-29 00:00:00 UTC+08:00");
    const yesterday = resolveReportRange("yesterday", now, 480);
    expect(zoned(yesterday.from, 480)).toBe("2026-10-28 00:00:00 UTC+08:00");
    expect(zoned(yesterday.to, 480)).toBe("2026-10-28 23:59:59 UTC+08:00");
    expect(dayRangeNeedsRealign(today, 480)).toBe(false);
    expect(dayRangeNeedsRealign(today, 0)).toBe(true);
  });

  it("keeps an explicit URL range", () => {
    const params = new URLSearchParams(
      "view=report&range=custom&from=10&to=20",
    );
    expect(parseReportRange(params, 999, 0)).toEqual({
      preset: "custom",
      from: 10,
      to: 20,
    });
  });
});

describe("csv content", () => {
  it("marks unobserved devices as no records instead of zero", () => {
    const data = report({
      devices: [device({ device_id: "x", observed: false })],
      batches: [
        {
          operation_id: "op-1",
          action: "reset_home",
          submitted_at_unix_ms: data0(),
          completed_at_unix_ms: null,
        },
      ],
    });
    const csv = reportCsv(data, deviceRows(data.devices, new Map()), 0);
    expect(csv).toContain("device,,,x,,,,no records,no records");
    expect(csv).toContain("devices_without_records,1");
    expect(csv).toContain("batch,");
    expect(csv).toContain("op-1,reset_home,not recorded");
  });
});

function data0() {
  return Date.UTC(2026, 9, 28, 16, 0, 0);
}

describe("describeMissing", () => {
  it("explains every code the server can send", () => {
    for (const code of Object.keys(missingReasons))
      expect(describeMissing(code)).not.toContain("Unrecognized");
    expect(Object.keys(missingReasons).sort()).toEqual(
      [
        "no_records",
        "retention_does_not_cover_start",
        "unreadable_events",
        "journal_loss_or_unavailable",
        "devices_without_observations",
        "replacements_without_timestamp",
        "batch_completion_timestamps_unavailable",
      ].sort(),
    );
  });

  it("surfaces unknown codes instead of hiding them", () => {
    expect(describeMissing("brand_new")).toContain("brand_new");
  });
});
