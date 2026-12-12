import { describe, expect, it } from "vitest";

import { ApiError } from "../api/errors";
import type { DeviceResponse_Serialize as Device } from "../api/generated/types";
import {
  classifyReplacementFailure,
  clearStoredReplacement,
  newMachineReadiness,
  readStoredReplacement,
  replacementStorageKey,
  saveStoredReplacement,
  type StoredReplacement,
} from "./replacement";

const stored: StoredReplacement = {
  original_device_id: "dev-1",
  seat_code: "A-01",
  body: {
    previous_binding_id: "bind-1",
    spare_device_id: "dev-2",
    original_isolated: true,
  },
};

function memory() {
  const map = new Map<string, string>();
  return {
    map,
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => void map.set(key, value),
    removeItem: (key: string) => void map.delete(key),
  };
}

describe("stored replacement", () => {
  it("round-trips per operator and clears", () => {
    const storage = memory();
    expect(readStoredReplacement(storage, "op")).toEqual({ kind: "none" });
    saveStoredReplacement(storage, "op", stored);
    expect(storage.map.has(replacementStorageKey("op"))).toBe(true);
    expect(readStoredReplacement(storage, "op")).toEqual({
      kind: "found",
      value: stored,
    });
    expect(readStoredReplacement(storage, "other")).toEqual({ kind: "none" });
    clearStoredReplacement(storage, "op");
    expect(readStoredReplacement(storage, "op")).toEqual({ kind: "none" });
  });

  it("flags corrupt or non-isolated payloads instead of using them", () => {
    const storage = memory();
    storage.setItem(replacementStorageKey("op"), "{");
    expect(readStoredReplacement(storage, "op")).toEqual({ kind: "invalid" });
    storage.setItem(
      replacementStorageKey("op"),
      JSON.stringify({
        ...stored,
        body: { ...stored.body, original_isolated: false },
      }),
    );
    expect(readStoredReplacement(storage, "op")).toEqual({ kind: "invalid" });
  });
});

describe("classifyReplacementFailure", () => {
  it("maps conflicts to their meaning", () => {
    for (const code of [
      "binding_device_not_eligible",
      "binding_submission_conflict",
      "original_isolation_required",
    ]) {
      const result = classifyReplacementFailure(new ApiError(code, 409, "x"));
      expect(result).toMatchObject({ kind: "conflict", code });
    }
  });

  it("treats 4xx as rejected and everything else as unknown", () => {
    expect(
      classifyReplacementFailure(new ApiError("invalid", 400, "Bad")),
    ).toEqual({ kind: "rejected", message: "Bad" });
    for (const status of [401, 403])
      expect(
        classifyReplacementFailure(new ApiError("denied", status, "Denied")),
      ).toEqual({ kind: "unknown" });
    expect(
      classifyReplacementFailure(new ApiError("unavailable", 503, "Down")),
    ).toEqual({ kind: "unknown" });
    expect(classifyReplacementFailure(new TypeError("fetch failed"))).toEqual({
      kind: "unknown",
    });
  });
});

function device(patch: (convergence: Device["convergence"]) => void): Device {
  const bindingContext = {
    binding_id: "bind-new",
    account_id: "acc",
    credential_revision: 1,
    domjudge_username: "team1",
    seat_code: "A-01",
  };
  const convergence = {
    connection_state: "active",
    received_at_unix_ms: 1,
    gateway: { status: "converged", target: null, actual: null },
    binding: {
      status: "converged",
      target: { state: "bound", context: bindingContext },
      actual: {
        assignment_state: "applied",
        credential_state: "applied",
        context: bindingContext,
      },
    },
    runtime_config: { status: "converged" },
    session_control: {
      status: "converged",
      target: { foreground_target: "waiting", terminate_epoch: null },
      actual: {
        session_state: "running",
        completed_terminate_epoch: null,
        foreground: "waiting",
        waiting_ready: true,
        contest_ready: true,
      },
    },
    home: { status: "converged" },
  } as unknown as Device["convergence"];
  patch(convergence);
  return { device_id: "dev-2", convergence } as unknown as Device;
}

describe("newMachineReadiness", () => {
  it("is missing or awaiting a report without claiming readiness", () => {
    expect(newMachineReadiness(undefined, "bind-new")).toEqual({
      kind: "missing",
    });
    expect(
      newMachineReadiness(
        device((c) => {
          c.connection_state = "offline";
          c.received_at_unix_ms = null;
        }),
        "bind-new",
      ),
    ).toEqual({ kind: "awaiting_report", connection: "offline" });
  });

  it("is ready on Waiting only when binding, gateway and session converge", () => {
    const ready = newMachineReadiness(
      device(() => undefined),
      "bind-new",
    );
    expect(ready).toMatchObject({ kind: "reported", readyOnWaiting: true });
  });

  it("explains why the desktop is not ready", () => {
    const result = newMachineReadiness(
      device((c) => {
        c.session_control.status = "reconciling";
        if (c.session_control.actual) {
          c.session_control.actual.waiting_ready = false;
          c.session_control.actual.foreground = "greeter";
        }
      }),
      "bind-new",
    );
    expect(result).toMatchObject({ kind: "reported", readyOnWaiting: false });
    if (result.kind === "reported")
      expect(result.rows[2].detail).toBe(
        "Waiting screen not ready; Foreground is greeter",
      );
  });

  it("does not accept convergence on a different binding", () => {
    const result = newMachineReadiness(
      device(() => undefined),
      "someone-else",
    );
    expect(result).toMatchObject({ kind: "reported", readyOnWaiting: false });
    if (result.kind === "reported")
      expect(result.rows[0].status).toBe("reconciling");
  });
});
