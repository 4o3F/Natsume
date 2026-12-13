import { describe, expect, it } from "vitest";

import type {
  BatchAction,
  BatchSummary_Serialize as BatchSummary,
  BatchVersionResponse_Serialize as BatchVersion,
  DeviceResponse_Serialize as Device,
  TargetSubmissionResponse,
} from "../api/generated/types";
import {
  classifyBatch,
  mergeObservedDevices,
  UNVERIFIABLE_REASON,
} from "./batch-progress";

type Convergence = Device["convergence"];

function makeDevice(id: string, patch: Partial<Convergence> = {}): Device {
  return {
    device_id: id,
    machine_hardware_id: `hw-${id}`,
    evidence_quality: "strong",
    state: "enabled",
    created_at_unix_ms: 1,
    network: null,
    convergence: {
      connection_state: "active",
      received_at_unix_ms: 5_000,
      gateway: {
        status: "converged",
        target: { credential_id: "c", gateway_leaf_sha256: "l" },
        actual: {
          credential_id: "c",
          state: "ready",
          gateway_leaf_sha256: "l",
        },
      },
      binding: {
        status: "converged",
        target: { state: "unbound" },
        actual: null,
      } as unknown as Convergence["binding"],
      runtime_config: {
        status: "converged",
        target_domjudge_origin: "https://dj",
        actual: { state: "applied", applied_domjudge_origin: "https://dj" },
      },
      session_control: {
        status: "converged",
        target: { foreground_target: "waiting", terminate_epoch: 1 },
        actual: {
          session_state: "running",
          completed_terminate_epoch: 1,
          foreground: "waiting",
          waiting_ready: true,
          contest_ready: true,
        },
      },
      home: {
        status: "converged",
        target_reset_epoch: 2,
        actual: { state: "steady", completed_reset_epoch: 2 },
      },
      ...patch,
    },
  };
}

function offline(id: string): Device {
  return makeDevice(id, {
    connection_state: "offline",
    received_at_unix_ms: null,
    session_control: {
      status: "awaiting_actual",
      target: { foreground_target: "waiting", terminate_epoch: 1 },
      actual: null,
    },
    home: { status: "awaiting_actual", target_reset_epoch: 2, actual: null },
  });
}

function receipt(
  accepted: string[],
  rejected: string[] = [],
): TargetSubmissionResponse {
  return {
    operation_id: "op",
    results: [
      ...accepted.map((id) => ({
        device_id: id,
        status: "submitted" as const,
      })),
      ...rejected.map((id) => ({
        device_id: id,
        status: "rejected" as const,
        code: "device_not_enabled" as const,
        message: "Device is not enabled",
      })),
    ],
  };
}

function summary(action: BatchAction, expires: number | null = null) {
  return {
    operation_id: "op",
    action,
    submitted_at_unix_ms: 1_000,
    expires_at_unix_ms: expires,
  } satisfies BatchSummary;
}

function version(id: string, submitted = "2", current: string | null = "2") {
  return {
    device_id: id,
    submitted_version: submitted,
    current_version: current,
  } satisfies BatchVersion;
}

function classify(
  action: BatchAction,
  device: Device | null,
  versionEntry: BatchVersion | null,
  nowMs = 2_000,
  expires: number | null = null,
) {
  return classifyBatch({
    receipt: receipt(["d"]),
    summary: summary(action, expires),
    versions: versionEntry ? [versionEntry] : [],
    devices: device ? [device] : [],
    nowMs,
  }).rows[0];
}

describe("classifyBatch", () => {
  it("splits 500 devices exactly once each", () => {
    const ids = Array.from({ length: 500 }, (_, i) => `d${i}`);
    const rejected = ids.slice(0, 2);
    const accepted = ids.slice(2);
    const devices: Device[] = [];
    for (const [i, id] of accepted.entries()) {
      if (i < 493) devices.push(makeDevice(id));
      else if (i < 496) {
        // still resetting
        devices.push(
          makeDevice(id, {
            home: {
              status: "reconciling",
              target_reset_epoch: 2,
              actual: { state: "resetting", completed_reset_epoch: 1 },
            },
          }),
        );
      } else devices.push(offline(id));
    }
    const start = performance.now();
    const result = classifyBatch({
      receipt: receipt(accepted, rejected),
      summary: summary("reset_home"),
      versions: accepted.map((id) => version(id)),
      devices,
      nowMs: 2_000,
    });
    const elapsed = performance.now() - start;
    expect(result.counts).toEqual({
      rejected: 2,
      confirmed: 493,
      in_progress: 3,
      offline: 2,
      overridden: 0,
      unknown: 0,
    });
    expect(Object.values(result.counts).reduce((a, b) => a + b, 0)).toBe(500);
    expect(result.rows).toHaveLength(500);
    expect(result.accepted).toBe(498);
    expect(result.rejected).toBe(2);
    expect(elapsed).toBeLessThan(500);
  });

  it("never counts devices added to the fleet after submission", () => {
    const result = classifyBatch({
      receipt: receipt(["a"]),
      summary: summary("reset_home"),
      versions: [version("a")],
      devices: [makeDevice("a"), makeDevice("late")],
      nowMs: 0,
    });
    expect(result.rows.map((row) => row.deviceId)).toEqual(["a"]);
    expect(Object.values(result.counts).reduce((a, b) => a + b, 0)).toBe(1);
  });

  it("keeps rejected reasons from the receipt", () => {
    const result = classifyBatch({
      receipt: receipt([], ["r"]),
      summary: summary("waiting"),
      versions: [],
      devices: [],
      nowMs: 0,
    });
    expect(result.rows[0]).toMatchObject({
      category: "rejected",
      reason: "Device is not enabled",
    });
  });

  it("reports overridden only when versions differ", () => {
    const device = makeDevice("d", {
      home: {
        status: "reconciling",
        target_reset_epoch: 3,
        actual: { state: "resetting", completed_reset_epoch: 1 },
      },
    });
    expect(
      classify("reset_home", device, version("d", "2", "3")).category,
    ).toBe("overridden");
    const same = makeDevice("d", {
      home: {
        status: "reconciling",
        target_reset_epoch: 2,
        actual: { state: "resetting", completed_reset_epoch: 1 },
      },
    });
    expect(classify("reset_home", same, version("d", "2", "2")).category).toBe(
      "in_progress",
    );
  });

  it("never confirms an older reset after a later operation skipped versions", () => {
    const device = makeDevice("d", {
      home: {
        status: "converged",
        target_reset_epoch: 4,
        actual: { state: "steady", completed_reset_epoch: 4 },
      },
    });
    expect(
      classify("reset_home", device, version("d", "2", "4")).category,
    ).toBe("overridden");
  });

  it("never confirms an older termination after a later operation", () => {
    const device = makeDevice("d", {
      session_control: {
        ...makeDevice("d").convergence.session_control,
        target: { foreground_target: "waiting", terminate_epoch: 4 },
        actual: {
          session_state: "running",
          completed_terminate_epoch: 4,
          foreground: "waiting",
          waiting_ready: true,
          contest_ready: true,
        },
      },
    });
    expect(
      classify("terminate_session", device, version("d", "2", "4")).category,
    ).toBe("overridden");
  });

  it("confirms termination by exact target and completed epoch", () => {
    const device = makeDevice("d");
    const row = classify("terminate_session", device, version("d", "1", "1"));
    expect(row).toMatchObject({
      category: "confirmed",
      reason: "Termination #1 confirmed",
    });
    const behind = makeDevice("d", {
      session_control: {
        ...device.convergence.session_control,
        status: "reconciling",
        target: { foreground_target: "waiting", terminate_epoch: 2 },
      },
    });
    expect(
      classify("terminate_session", behind, version("d", "2", "2")).category,
    ).toBe("in_progress");
    // A completed epoch past the target is not this submission's evidence.
    const ahead = makeDevice("d", {
      session_control: {
        ...device.convergence.session_control,
        target: { foreground_target: "waiting", terminate_epoch: 1 },
        actual: {
          ...device.convergence.session_control.actual!,
          completed_terminate_epoch: 2,
        },
      },
    });
    expect(
      classify("terminate_session", ahead, version("d", "1", "1")).category,
    ).toBe("in_progress");
  });

  it("shows unknown for epochs beyond the safe integer range", () => {
    // JSON.parse rounds 9007199254740995 up to 9007199254740996.
    const parsed = JSON.parse("9007199254740995") as number;
    expect(Number.isSafeInteger(parsed)).toBe(false);
    const reset = makeDevice("d", {
      home: {
        status: "converged",
        target_reset_epoch: parsed,
        actual: { state: "steady", completed_reset_epoch: parsed },
      },
    });
    const row = classify(
      "reset_home",
      reset,
      version("d", "9007199254740996", "9007199254740996"),
    );
    expect(row.category).toBe("unknown");
    const terminate = makeDevice("d", {
      session_control: {
        ...makeDevice("d").convergence.session_control,
        target: { foreground_target: "waiting", terminate_epoch: parsed },
        actual: {
          session_state: "running",
          completed_terminate_epoch: parsed,
          foreground: "waiting",
          waiting_ready: true,
          contest_ready: true,
        },
      },
    });
    expect(
      classify(
        "terminate_session",
        terminate,
        version("d", "9007199254740996", "9007199254740996"),
      ).category,
    ).toBe("unknown");
  });

  it("does not confirm a reset while Home needs recovery or is not converged", () => {
    const recovery = makeDevice("d", {
      home: {
        status: "failed",
        target_reset_epoch: 2,
        actual: { state: "recovery_required", completed_reset_epoch: 2 },
      },
    });
    expect(classify("reset_home", recovery, version("d")).category).toBe(
      "in_progress",
    );
    const drifted = makeDevice("d", {
      home: {
        status: "drifted",
        target_reset_epoch: 2,
        actual: { state: "steady", completed_reset_epoch: 2 },
      },
    });
    expect(classify("reset_home", drifted, version("d")).category).toBe(
      "in_progress",
    );
  });

  it("is unknown when the live target conflicts with the batch record", () => {
    // Batch says reset #5 is current, but the device targets epoch 2.
    expect(
      classify("reset_home", makeDevice("d"), version("d", "5", "5")).category,
    ).toBe("unknown");
    const contest = makeDevice("d");
    expect(classify("contest", contest, version("d", "5", "5"))).toMatchObject({
      category: "unknown",
    });
  });

  it("confirms foreground only with matching target, actual and converged status", () => {
    const device = makeDevice("d");
    expect(classify("waiting", device, version("d", "5", "5")).category).toBe(
      "confirmed",
    );
    expect(classify("waiting", device, version("d", "5", "6")).category).toBe(
      "overridden",
    );
    const contesting = makeDevice("d", {
      session_control: {
        ...device.convergence.session_control,
        target: { foreground_target: "contest", terminate_epoch: 1 },
      },
    });
    expect(
      classify("contest", contesting, version("d", "5", "5")).category,
    ).toBe("in_progress");
    const drifted = makeDevice("d", {
      session_control: {
        ...device.convergence.session_control,
        status: "reconciling",
      },
    });
    expect(classify("waiting", drifted, version("d", "5", "5")).category).toBe(
      "in_progress",
    );
  });

  it("keeps the receipt split but shows accepted devices unknown when observations are out of date", () => {
    const result = classifyBatch({
      receipt: receipt(["a", "b"], ["r"]),
      summary: summary("reset_home"),
      versions: [version("a"), version("b")],
      devices: [makeDevice("a"), offline("b")],
      nowMs: 0,
      observationsCurrent: false,
    });
    expect(result.rows.map((row) => row.category)).toEqual([
      "unknown",
      "unknown",
      "rejected",
    ]);
    expect(result.rows[0].reason).toBe("Observation out of date");
    expect(result.rows[2].reason).toBe("Device is not enabled");
    expect(result.accepted).toBe(2);
    expect(result.rejected).toBe(1);
    expect(result.counts.unknown).toBe(2);
  });

  it("never confirms power off", () => {
    const online = classify(
      "power_off",
      makeDevice("d"),
      version("d"),
      500,
      900,
    );
    expect(online).toMatchObject({
      category: "in_progress",
      reason: "Shutdown requested, still online",
    });
    const expired = classify(
      "power_off",
      makeDevice("d"),
      version("d"),
      1_000,
      900,
    );
    expect(expired.reason).toContain("Shutdown window expired");
    const gone = classify("power_off", offline("d"), version("d"));
    expect(gone).toMatchObject({
      category: "offline",
      reason: "Offline · shutdown not proven",
    });
  });

  it("treats offline and awaiting-fresh devices without evidence conservatively", () => {
    expect(classify("reset_home", offline("d"), version("d"))).toMatchObject({
      category: "offline",
      reason: "Offline · target kept",
    });
    const awaiting = makeDevice("d", {
      connection_state: "awaiting_fresh_state",
    });
    expect(classify("reset_home", awaiting, version("d"))).toMatchObject({
      category: "in_progress",
      reason: "Awaiting fresh report",
    });
  });

  it("is unknown without a batch record, a version, a device or a target", () => {
    const none = classifyBatch({
      receipt: receipt(["d"], ["r"]),
      summary: null,
      versions: [],
      devices: [makeDevice("d")],
      nowMs: 0,
    });
    expect(none.verifiable).toBe(false);
    expect(none.rows.map((row) => row.category)).toEqual([
      "unknown",
      "rejected",
    ]);
    expect(none.rows[0].reason).toBe(UNVERIFIABLE_REASON);
    expect(classify("reset_home", makeDevice("d"), null).reason).toBe(
      "No version record",
    );
    expect(classify("reset_home", null, version("d"))).toMatchObject({
      category: "unknown",
      reason: "Device record unavailable",
    });
    expect(
      classify("reset_home", makeDevice("d"), version("d", "2", null)),
    ).toMatchObject({
      category: "unknown",
      reason: "Target record unavailable",
    });
  });
});

describe("mergeObservedDevices", () => {
  const seen = (id: string, at: number | null, foreground = "waiting") => {
    const device = makeDevice(id);
    device.convergence.received_at_unix_ms = at;
    device.machine_hardware_id = foreground;
    return device;
  };

  it("keeps the newer observation whatever the source order", () => {
    const older = seen("d", 1_000, "older");
    const newer = seen("d", 2_000, "newer");
    for (const sources of [
      [
        { devices: [newer], fetchedAtMs: 10 },
        // Fetched later but carrying an older observation.
        { devices: [older], fetchedAtMs: 20 },
      ],
      [
        { devices: [older], fetchedAtMs: 20 },
        { devices: [newer], fetchedAtMs: 10 },
      ],
    ])
      expect(
        mergeObservedDevices(sources).map((d) => d.machine_hardware_id),
      ).toEqual(["newer"]);
  });

  it("falls back to the later fetch without comparable observation times", () => {
    const early = seen("d", null, "early");
    const late = seen("d", null, "late");
    expect(
      mergeObservedDevices([
        { devices: [late], fetchedAtMs: 20 },
        { devices: [early], fetchedAtMs: 10 },
      ]).map((d) => d.machine_hardware_id),
    ).toEqual(["late"]);
  });
});
