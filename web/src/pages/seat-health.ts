import type {
  BindingResponse,
  DeviceResponse_Serialize as Device,
  SeatResponse,
} from "../api/generated/types";
import { convergenceParts } from "../components/device-status-style";

/** Health categories, most severe first. A seat counts in exactly one. */
export const healthCategories = [
  "unbound",
  "unavailable",
  "problem",
  "awaiting",
  "in_progress",
  "target_met",
] as const;
export type HealthCategory = (typeof healthCategories)[number];

/** Contest desktop readiness is the device's last fresh report, never inferred. */
export type ContestReadiness = "ready" | "not_ready" | "unknown";
export const contestReadinessValues = [
  "ready",
  "not_ready",
  "unknown",
] as const;

export type HealthReason =
  | { kind: "unbound"; category: "unbound"; label: string }
  | { kind: "device_missing"; category: "unavailable"; label: string }
  | { kind: "device_disabled"; category: "unavailable"; label: string }
  | { kind: "device_revoked"; category: "unavailable"; label: string }
  | { kind: "offline"; category: "unavailable"; label: string }
  | { kind: "awaiting_fresh_state"; category: "awaiting"; label: string }
  | {
      kind: "component";
      category: "problem" | "in_progress" | "awaiting";
      component: (typeof convergenceParts)[number][0];
      label: string;
    };

export type SeatHealth<S extends SeatResponse = SeatResponse> = {
  seat: S;
  device: Device | null;
  category: HealthCategory;
  reasons: HealthReason[];
  contest: ContestReadiness;
  /** Time of the device's current report, or null when none is current. */
  updatedAt: number | null;
};

const severity = new Map(healthCategories.map((value, i) => [value, i]));

function componentReasons(device: Device): HealthReason[] {
  const reasons: HealthReason[] = [];
  for (const [key, name] of convergenceParts) {
    const status = device.convergence[key].status;
    const label = name === "Runtime" ? "Runtime config" : name;
    if (status === "failed" || status === "drifted") {
      reasons.push({
        kind: "component",
        category: "problem",
        component: key,
        label: `${label} ${status}`,
      });
    } else if (status === "reconciling") {
      reasons.push({
        kind: "component",
        category: "in_progress",
        component: key,
        label: `${label} in progress`,
      });
    } else if (status === "awaiting_actual") {
      reasons.push({
        kind: "component",
        category: "awaiting",
        component: key,
        label: `${label} awaiting report`,
      });
    }
  }
  return reasons;
}

function deviceReasons(device: Device | undefined): HealthReason[] {
  if (!device)
    return [
      {
        kind: "device_missing",
        category: "unavailable",
        label: "Device record unavailable",
      },
    ];
  if (device.state === "disabled")
    return [
      {
        kind: "device_disabled",
        category: "unavailable",
        label: "Device disabled",
      },
    ];
  if (device.state === "revoked")
    return [
      {
        kind: "device_revoked",
        category: "unavailable",
        label: "Device revoked",
      },
    ];
  switch (device.convergence.connection_state) {
    case "offline":
      return [
        {
          kind: "offline",
          category: "unavailable",
          label: "Offline, no current report",
        },
      ];
    case "awaiting_fresh_state":
      return [
        {
          kind: "awaiting_fresh_state",
          category: "awaiting",
          label: "Connected, awaiting fresh state",
        },
      ];
    case "active":
      return componentReasons(device);
  }
}

function contestOf(device: Device | undefined): ContestReadiness {
  if (!device || device.state !== "enabled") return "unknown";
  const convergence = device.convergence;
  if (convergence.connection_state !== "active") return "unknown";
  const actual = convergence.session_control.actual;
  if (!actual) return "unknown";
  return actual.contest_ready ? "ready" : "not_ready";
}

function updatedAtOf(device: Device | undefined) {
  return device?.state === "enabled" &&
    device.convergence.connection_state === "active"
    ? device.convergence.received_at_unix_ms
    : null;
}

/**
 * Classify every seat. Seats without a binding or device stay in the result,
 * so counts always sum to the number of seats given.
 */
export function classifySeats<S extends SeatResponse>(
  seats: readonly S[],
  bindings: readonly BindingResponse[],
  devices: readonly Device[],
): SeatHealth<S>[] {
  const deviceBySeat = new Map(
    bindings.map((binding) => [binding.seat_id, binding.device_id]),
  );
  const byId = new Map(devices.map((device) => [device.device_id, device]));
  return seats.map((seat) => {
    const deviceId = deviceBySeat.get(seat.seat_id);
    const device = deviceId === undefined ? undefined : byId.get(deviceId);
    const reasons: HealthReason[] =
      deviceId === undefined
        ? [
            {
              kind: "unbound",
              category: "unbound",
              label: "No device bound",
            },
          ]
        : deviceReasons(device);
    const category = reasons.reduce<HealthCategory>(
      (worst, { category }) =>
        severity.get(category)! < severity.get(worst)! ? category : worst,
      "target_met",
    );
    return {
      seat,
      device: device ?? null,
      category,
      reasons,
      contest: contestOf(device),
      updatedAt: updatedAtOf(device),
    };
  });
}

export function countBy<T extends string>(
  values: readonly T[],
): Map<T, number> {
  const counts = new Map<T, number>();
  for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
  return counts;
}
