import { describe, expect, it } from "vitest";

import type {
  DeviceResponse_Serialize as Device,
  DeviceSummary_Serialize as DeviceSummary,
} from "../api/generated/types";
import {
  BURST_MIN_DEVICES,
  BURST_WINDOW_MS,
  classifyIssues,
} from "./device-issues";

const T0 = 1_700_000_000_000;

function makeDevice(
  index: number,
  patch: {
    state?: Device["state"];
    connection?: Device["convergence"]["connection_state"];
    home?: Device["convergence"]["home"]["status"];
  } = {},
): Device {
  const id = `dev-${index}`;
  const connection = patch.connection ?? "active";
  const status = connection === "active" ? "converged" : "awaiting_actual";
  return {
    device_id: id,
    machine_hardware_id: `hw-${index}`,
    evidence_quality: "strong",
    state: patch.state ?? "enabled",
    created_at_unix_ms: 1,
    network: null,
    convergence: {
      connection_state: connection,
      received_at_unix_ms: null,
      gateway: { status, target: null, actual: null },
      binding: {
        status,
        actual: null,
        target: {
          state: "bound",
          context: {
            binding_id: "b",
            account_id: "a",
            credential_revision: 1,
            domjudge_username: "t",
            seat_code: `A-${String(index).padStart(2, "0")}`,
          },
        },
      },
      runtime_config: { status, target_domjudge_origin: null, actual: null },
      session_control: { status, target: null, actual: null },
      home: {
        status: patch.home ?? status,
        target_reset_epoch: null,
        actual: null,
      },
    },
  };
}

function summary(
  index: number,
  patch: Partial<DeviceSummary> = {},
): DeviceSummary {
  return {
    device_id: `dev-${index}`,
    last_connected_at: T0 - 60_000,
    last_disconnected_at: null,
    last_disconnect_reason: null,
    disconnects: 0,
    ...patch,
  };
}

describe("classifyIssues", () => {
  it("groups 12 devices offline within 40 s into one burst", () => {
    const devices = Array.from({ length: 12 }, (_, i) =>
      makeDevice(i, { connection: "offline" }),
    );
    const summaries = devices.map((_, i) =>
      summary(i, {
        last_disconnected_at: T0 + i * 3_000,
        last_disconnect_reason: "ping_silence",
      }),
    );
    const result = classifyIssues(devices, summaries);
    expect(result.entries).toHaveLength(1);
    const [entry] = result.entries;
    expect(entry.type).toBe("burst");
    if (entry.type !== "burst") return;
    expect(entry.members).toHaveLength(12);
    expect(entry.from).toBe(T0);
    expect(entry.to).toBe(T0 + 33_000);
    expect(result.counts).toMatchObject({ devices: 12, offline: 12 });
    expect(result.historyComplete).toBe(true);
  });

  it("keeps devices offline far apart as separate rows", () => {
    const devices = [0, 1].map((i) => makeDevice(i, { connection: "offline" }));
    const result = classifyIssues(devices, [
      summary(0, { last_disconnected_at: T0 }),
      summary(1, { last_disconnected_at: T0 + 10 * 60_000 }),
    ]);
    expect(result.entries.map((entry) => entry.type)).toEqual([
      "device",
      "device",
    ]);
  });

  it("does not group below the minimum or beyond the window", () => {
    expect(BURST_MIN_DEVICES).toBe(3);
    const devices = [0, 1, 2].map((i) =>
      makeDevice(i, { connection: "offline" }),
    );
    const result = classifyIssues(devices, [
      summary(0, { last_disconnected_at: T0 }),
      summary(1, { last_disconnected_at: T0 + 1_000 }),
      summary(2, { last_disconnected_at: T0 + BURST_WINDOW_MS + 1 }),
    ]);
    expect(result.entries.every((entry) => entry.type === "device")).toBe(true);
  });

  it("treats a lost terminal event as unknown time and does not group it", () => {
    const devices = Array.from({ length: 4 }, (_, i) =>
      makeDevice(i, { connection: "offline" }),
    );
    const result = classifyIssues(devices, [
      summary(0, { last_disconnected_at: T0 }),
      summary(1, { last_disconnected_at: T0 }),
      summary(2, { last_disconnected_at: T0 }),
      // Connected after the recorded disconnect: terminal lost or replaced.
      summary(3, { last_connected_at: T0 + 5_000, last_disconnected_at: T0 }),
    ]);
    const lost = result.entries.find(
      (entry) => entry.type === "device" && entry.device.device_id === "dev-3",
    );
    expect(lost?.type === "device" && lost.reasons[0]).toEqual({
      kind: "offline",
      since: null,
    });
    expect(result.entries.filter((e) => e.type === "burst")).toHaveLength(1);
  });

  it("merges a flapping online device into one row with its count", () => {
    const result = classifyIssues(
      [makeDevice(1)],
      [summary(1, { disconnects: 4 })],
    );
    expect(result.entries).toHaveLength(1);
    const [entry] = result.entries;
    expect(entry.type === "device" && entry.reasons).toEqual([
      { kind: "repeated_disconnects", count: 4 },
    ]);
    expect(result.counts.repeated).toBe(1);
  });

  it("merges offline, component and repeated reasons per device by severity", () => {
    const failed = makeDevice(1, { home: "failed" });
    const result = classifyIssues([failed], [summary(1, { disconnects: 5 })]);
    const [entry] = result.entries;
    expect(entry.type === "device" && entry.reasons.map((r) => r.kind)).toEqual(
      ["component", "repeated_disconnects"],
    );
  });

  it("drops recovered, disabled and transient devices", () => {
    const result = classifyIssues(
      [
        makeDevice(1),
        makeDevice(2, { state: "disabled", connection: "offline" }),
        makeDevice(3, { state: "revoked", home: "failed" }),
        makeDevice(4, { connection: "awaiting_fresh_state" }),
        makeDevice(5, { home: "reconciling" }),
      ],
      [summary(1, { disconnects: 2 })],
    );
    expect(result.entries).toHaveLength(0);
    expect(result.counts.devices).toBe(0);
  });

  it("marks history incomplete without summaries and never forms bursts", () => {
    const devices = Array.from({ length: 5 }, (_, i) =>
      makeDevice(i, { connection: "offline" }),
    );
    const result = classifyIssues(devices, null);
    expect(result.historyComplete).toBe(false);
    expect(result.entries).toHaveLength(5);
    expect(
      result.entries.every(
        (entry) =>
          entry.type === "device" &&
          entry.reasons[0].kind === "offline" &&
          entry.reasons[0].since === null,
      ),
    ).toBe(true);
  });

  it("orders failed before offline before drifted before repeated", () => {
    const result = classifyIssues(
      [
        makeDevice(1, { home: "drifted" }),
        makeDevice(2),
        makeDevice(3, { connection: "offline" }),
        makeDevice(4, { home: "failed" }),
      ],
      [summary(2, { disconnects: 3 })],
    );
    expect(
      result.entries.map((e) => e.type === "device" && e.device.device_id),
    ).toEqual(["dev-4", "dev-3", "dev-1", "dev-2"]);
  });

  it("handles 500 devices quickly", () => {
    const devices = Array.from({ length: 500 }, (_, i) =>
      makeDevice(i, { connection: i % 2 ? "offline" : "active" }),
    );
    const summaries = devices.map((_, i) =>
      summary(i, { last_disconnected_at: T0 + i * 1_000, disconnects: i % 7 }),
    );
    const start = performance.now();
    const result = classifyIssues(devices, summaries);
    expect(performance.now() - start).toBeLessThan(200);
    expect(result.counts.offline).toBe(250);
  });
});
