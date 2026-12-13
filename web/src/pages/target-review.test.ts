import { describe, expect, it } from "vitest";

import type { DeviceResponse_Serialize as Device } from "../api/generated/types";
import { device as baseDevice } from "../../e2e/fixtures/devices";
import {
  classifyImpact,
  deviceLabel,
  matchesView,
  resetStatus,
  resetStatusLabel,
  spareScopeNote,
} from "./target-review";

function make(
  id: string,
  options: {
    connection?: Device["convergence"]["connection_state"];
    foreground?: "waiting" | "contest" | null;
    seat?: string | null;
    home?: Partial<Device["convergence"]["home"]>;
  } = {},
): Device {
  const current = structuredClone(baseDevice);
  current.device_id = id;
  current.machine_hardware_id = `hardware-${id}-long-identifier`;
  const { convergence } = current;
  convergence.connection_state = options.connection ?? "active";
  if (options.seat === null) {
    convergence.binding.target = {
      state: "unbound",
      negotiation_id: "negotiation-1",
    };
  } else if (options.seat && convergence.binding.target?.state === "bound") {
    convergence.binding.target.context.seat_code = options.seat;
  }
  if (convergence.connection_state !== "active") {
    convergence.received_at_unix_ms = null;
    convergence.session_control.actual = null;
    convergence.home.actual = null;
  } else if (options.foreground !== undefined) {
    if (convergence.session_control.actual && options.foreground)
      convergence.session_control.actual.foreground = options.foreground;
  }
  Object.assign(convergence.home, options.home);
  return current;
}

describe("classifyImpact", () => {
  const fleet = [
    make("a", { seat: "A-01", foreground: "contest" }),
    make("b", { seat: "A-02", foreground: "waiting" }),
    make("c", { seat: "A-03", connection: "offline" }),
    make("d", { seat: null, connection: "awaiting_fresh_state" }),
  ];

  it("keeps offline devices as targets for reset", () => {
    const impact = classifyImpact(fleet, "reset");
    expect(impact.affected).toHaveLength(4);
    expect(impact.offlineDisposition).toBe("retained");
    expect(impact.offline.map(deviceLabel)).toEqual(["A-03"]);
    expect(impact.onContest.map(deviceLabel)).toEqual(["A-01"]);
    expect(impact.unknown.map(deviceLabel)).toEqual(["A-03", "hardware-d-l…"]);
  });

  it("excludes devices without a live lease from power off", () => {
    const impact = classifyImpact(fleet, "poweroff");
    expect(impact.affected.map(deviceLabel)).toEqual(["A-01", "A-02"]);
    expect(impact.offlineDisposition).toBe("excluded");
    expect(impact.offline).toHaveLength(1);
    expect(impact.unknown).toEqual([]);
    expect(impact.onContest.map(deviceLabel)).toEqual(["A-01"]);
  });
});

describe("resetStatus", () => {
  const steady = (
    completed: number | null,
    status: Device["convergence"]["home"]["status"] = "converged",
  ) => ({
    target_reset_epoch: 2,
    status,
    actual: { state: "steady" as const, completed_reset_epoch: completed },
  });

  it("reports not requested without a reset target", () => {
    const status = resetStatus(make("a"));
    expect(status.kind).toBe("not_requested");
    expect(resetStatusLabel(status)).toBe("Not requested");
  });

  it("reports an older epoch, or none, as unconfirmed", () => {
    const old = resetStatus(make("a", { home: steady(1, "converged") }));
    expect(old).toEqual({ kind: "older_epoch", target: 2, completed: 1 });
    expect(resetStatusLabel(old)).toBe("Older reset confirmed (#1), target #2");
    const none = resetStatus(make("a", { home: steady(null, "converged") }));
    expect(resetStatusLabel(none)).toBe("No reset confirmed yet");
  });

  it("reports offline devices as lacking current confirmation", () => {
    const status = resetStatus(
      make("a", { connection: "offline", home: { target_reset_epoch: 2 } }),
    );
    expect(status.kind).toBe("offline");
    expect(resetStatusLabel(status)).toBe("Offline · no current confirmation");
  });

  it("reports awaiting first report", () => {
    expect(
      resetStatus(
        make("a", {
          connection: "awaiting_fresh_state",
          home: { target_reset_epoch: 2 },
        }),
      ).kind,
    ).toBe("awaiting_report");
    expect(
      resetStatus(make("a", { home: { target_reset_epoch: 2, actual: null } }))
        .kind,
    ).toBe("awaiting_report");
  });

  it("reports failed and resetting", () => {
    expect(
      resetStatus(
        make("a", {
          home: {
            target_reset_epoch: 2,
            status: "failed",
            actual: { state: "recovery_required", completed_reset_epoch: 1 },
          },
        }),
      ).kind,
    ).toBe("failed");
    expect(
      resetStatus(
        make("a", {
          home: {
            target_reset_epoch: 2,
            status: "reconciling",
            actual: { state: "resetting", completed_reset_epoch: 1 },
          },
        }),
      ).kind,
    ).toBe("resetting");
  });

  it("completes only for an active, converged, matching epoch", () => {
    expect(resetStatus(make("a", { home: steady(2) })).kind).toBe("completed");
    expect(resetStatus(make("a", { home: steady(2, "drifted") })).kind).toBe(
      "mismatch",
    );
    expect(resetStatus(make("a", { home: steady(3) })).kind).toBe("mismatch");
    expect(
      resetStatus(make("a", { connection: "offline", home: steady(2) })).kind,
    ).toBe("offline");
  });

  it("filters views", () => {
    const done = make("a", { home: steady(2) });
    const offline = make("b", { connection: "offline" });
    const pending = make("c", { home: steady(1) });
    expect(matchesView(done, "reset_unconfirmed")).toBe(false);
    expect(matchesView(pending, "reset_unconfirmed")).toBe(true);
    expect(matchesView(offline, "offline")).toBe(true);
    expect(matchesView(done, "offline")).toBe(false);
    expect(matchesView(done, "all")).toBe(true);
  });
});

describe("spareScopeNote", () => {
  it("counts enabled spares in the fleet scope", () => {
    const devices = [make("a"), make("b"), make("c")];
    expect(spareScopeNote(devices, new Set(["a", "c", "zzz"]))).toBe(
      "Includes 2 enabled spares",
    );
    expect(spareScopeNote(devices, new Set(["b"]))).toBe(
      "Includes 1 enabled spare",
    );
    expect(spareScopeNote(devices, new Set())).toBe(
      "Includes 0 enabled spares",
    );
  });
  it("does not guess when the spare list is unavailable", () => {
    expect(spareScopeNote([make("a")], null)).toBe("Spares unknown");
  });
});
