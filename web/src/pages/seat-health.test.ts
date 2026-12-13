import { describe, expect, it } from "vitest";

import type {
  BindingResponse,
  DeviceResponse_Serialize as Device,
  SeatResponse,
} from "../api/generated/types";
import {
  classifySeats,
  countBy,
  healthCategories,
  type HealthCategory,
} from "./seat-health";

const bindingContext = {
  binding_id: "b",
  account_id: "a",
  credential_revision: 1,
  domjudge_username: "team",
  seat_code: "A-01",
};

function makeDevice(
  id: string,
  patch: Partial<Device["convergence"]> = {},
  state: Device["state"] = "enabled",
): Device {
  return {
    device_id: id,
    machine_hardware_id: `hw-${id}`,
    evidence_quality: "strong",
    state,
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
        target: { state: "bound", context: bindingContext },
        actual: {
          assignment_state: "applied",
          credential_state: "applied",
          context: bindingContext,
        },
      },
      runtime_config: {
        status: "converged",
        target_domjudge_origin: "https://dj",
        actual: { state: "applied", applied_domjudge_origin: "https://dj" },
      },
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
      home: {
        status: "converged",
        target_reset_epoch: null,
        actual: { state: "steady", completed_reset_epoch: null },
      },
      ...patch,
    },
  };
}

function offline(id: string, state: Device["state"] = "enabled"): Device {
  const base = makeDevice(id, {}, state);
  return {
    ...base,
    convergence: {
      ...base.convergence,
      connection_state: "offline",
      received_at_unix_ms: null,
      gateway: {
        ...base.convergence.gateway,
        status: "awaiting_actual",
        actual: null,
      },
      session_control: {
        ...base.convergence.session_control,
        status: "awaiting_actual",
        actual: null,
      },
    },
  };
}

function one(device: Device | null) {
  const seat: SeatResponse = { seat_id: "s", seat_code: "A-01" };
  const bindings: BindingResponse[] = device
    ? [{ binding_id: "b", seat_id: "s", device_id: device.device_id }]
    : [];
  return classifySeats([seat], bindings, device ? [device] : [])[0];
}

describe("classifySeats", () => {
  it("counts 500 mixed seats exactly once each, keeping seats without devices", () => {
    const seats: SeatResponse[] = [];
    const bindings: BindingResponse[] = [];
    const devices: Device[] = [];
    for (let i = 0; i < 500; i++) {
      seats.push({ seat_id: `s${i}`, seat_code: `A-${i}` });
      if (i % 10 === 0) continue; // unbound
      const id = `d${i}`;
      bindings.push({ binding_id: `b${i}`, seat_id: `s${i}`, device_id: id });
      if (i % 10 === 1) continue; // device record missing
      if (i % 10 === 2) devices.push(offline(id));
      else if (i % 10 === 3) devices.push(makeDevice(id, {}, "disabled"));
      else if (i % 10 === 4)
        devices.push(
          makeDevice(id, { connection_state: "awaiting_fresh_state" }),
        );
      else if (i % 10 === 5) {
        const d = makeDevice(id);
        d.convergence.home.status = "failed";
        d.convergence.runtime_config.status = "drifted";
        devices.push(d);
      } else if (i % 10 === 6) {
        const d = makeDevice(id);
        d.convergence.session_control.status = "reconciling";
        devices.push(d);
      } else devices.push(makeDevice(id));
    }
    const health = classifySeats(seats, bindings, devices);
    const counts = countBy(health.map((h) => h.category));
    expect(health).toHaveLength(500);
    expect(
      healthCategories.reduce((sum, c) => sum + (counts.get(c) ?? 0), 0),
    ).toBe(500);
    const expected: Record<HealthCategory, number> = {
      unbound: 50,
      unavailable: 150,
      problem: 50,
      awaiting: 50,
      in_progress: 50,
      target_met: 150,
    };
    for (const c of healthCategories)
      expect(counts.get(c) ?? 0).toBe(expected[c]);
  });

  it("counts a seat with two problems once and keeps both reasons", () => {
    const d = makeDevice("d");
    d.convergence.home.status = "failed";
    d.convergence.session_control.status = "drifted";
    const health = one(d);
    expect(health.category).toBe("problem");
    expect(health.reasons.map((r) => r.label)).toEqual([
      "Session drifted",
      "Home failed",
    ]);
  });

  it("shows waiting target met and contest not ready as separate facts", () => {
    const d = makeDevice("d");
    const actual = d.convergence.session_control.actual!;
    actual.contest_ready = false;
    const health = one(d);
    expect(health.category).toBe("target_met");
    expect(health.reasons).toEqual([]);
    expect(health.contest).toBe("not_ready");
    expect(health.updatedAt).toBe(5_000);
  });

  it("marks offline and disabled devices unavailable with unknown contest", () => {
    const off = one(offline("d"));
    expect(off.category).toBe("unavailable");
    expect(off.contest).toBe("unknown");
    expect(off.updatedAt).toBeNull();
    const disabled = one(makeDevice("d", {}, "disabled"));
    expect(disabled.category).toBe("unavailable");
    expect(disabled.contest).toBe("unknown");
    expect(one(makeDevice("d", {}, "revoked")).reasons[0].kind).toBe(
      "device_revoked",
    );
  });

  it("reports an unbound seat and a missing device record separately", () => {
    expect(one(null).category).toBe("unbound");
    const seat: SeatResponse = { seat_id: "s", seat_code: "A-01" };
    const [health] = classifySeats(
      [seat],
      [{ binding_id: "b", seat_id: "s", device_id: "gone" }],
      [],
    );
    expect(health.category).toBe("unavailable");
    expect(health.reasons[0].label).toBe("Device record unavailable");
    expect(health.contest).toBe("unknown");
  });

  it("never reports contest ready from gateway convergence alone", () => {
    const d = makeDevice("d", { connection_state: "awaiting_fresh_state" });
    d.convergence.session_control.actual = null;
    d.convergence.session_control.status = "awaiting_actual";
    const health = one(d);
    expect(d.convergence.gateway.status).toBe("converged");
    expect(health.contest).toBe("unknown");
    expect(health.category).toBe("awaiting");
  });
});
