import type { DeviceResponse_Serialize as Device } from "../api/generated/types";
import type { TargetOperation } from "./target-operations";

/** Seat code from the durable binding target, if the device is bound. */
export function seatCodeOf(device: Device): string | undefined {
  const target = device.convergence.binding.target;
  return target?.state === "bound" ? target.context.seat_code : undefined;
}

/** Seat code, or the shortened hardware ID of an unbound device. */
export function deviceLabel(device: Device): string {
  const seat = seatCodeOf(device);
  if (seat) return seat;
  const hardware = device.machine_hardware_id;
  return hardware.length > 14 ? `${hardware.slice(0, 12)}…` : hardware;
}

/** Whether a device currently exposes a fresh report from its live lease. */
function hasCurrentReport(device: Device) {
  return device.convergence.connection_state === "active";
}

/**
 * What the Server will do with offline devices for an operation.
 * `retained`: the durable target stays and may run after reconnect.
 * `excluded`: the device is left out of the submission entirely.
 */
export type OfflineDisposition = "retained" | "excluded";

export type ImpactPreview = {
  operation: TargetOperation;
  /** Devices the submission is expected to cover. */
  affected: Device[];
  /** Offline devices in the previewed set. */
  offline: Device[];
  offlineDisposition: OfflineDisposition;
  /** Affected devices whose fresh report shows the contest desktop. */
  onContest: Device[];
  /** Affected devices with no current report (offline or awaiting one). */
  unknown: Device[];
};

/**
 * Classify enabled devices for an operation's confirmation preview. Power off
 * covers only devices online at submission; every other operation keeps the
 * target for offline devices. The Server decides the final list.
 */
export function classifyImpact(
  devices: Device[],
  operation: TargetOperation,
): ImpactPreview {
  const poweroff = operation === "poweroff";
  const affected = poweroff ? devices.filter(hasCurrentReport) : devices;
  return {
    operation,
    affected,
    offline: devices.filter(
      (device) => device.convergence.connection_state === "offline",
    ),
    offlineDisposition: poweroff ? "excluded" : "retained",
    onContest: affected.filter(
      (device) =>
        device.convergence.session_control.actual?.foreground === "contest" &&
        hasCurrentReport(device),
    ),
    unknown: affected.filter((device) => !hasCurrentReport(device)),
  };
}

export type ResetStatus =
  | { kind: "not_requested" }
  | { kind: "completed"; epoch: number }
  | { kind: "offline"; target: number }
  | { kind: "awaiting_report"; target: number }
  | { kind: "failed"; target: number }
  | { kind: "resetting"; target: number }
  | { kind: "older_epoch"; target: number; completed: number | null }
  | { kind: "mismatch"; target: number; completed: number | null };

/**
 * Whether the current reset target is confirmed. Only a fresh report from an
 * active lease with the target epoch completed and Home converged counts as
 * complete; offline devices keep their durable target but have no current
 * confirmation, which says nothing about whether the command was delivered.
 */
export function resetStatus(device: Device): ResetStatus {
  const { connection_state: connection, home } = device.convergence;
  const target = home.target_reset_epoch;
  if (target === null) return { kind: "not_requested" };
  if (connection === "offline") return { kind: "offline", target };
  const actual = home.actual;
  if (connection === "awaiting_fresh_state" || actual === null)
    return { kind: "awaiting_report", target };
  if (actual.state === "recovery_required" || home.status === "failed")
    return { kind: "failed", target };
  if (actual.state === "resetting") return { kind: "resetting", target };
  const completed = actual.completed_reset_epoch;
  if (completed === target && home.status === "converged")
    return { kind: "completed", epoch: target };
  if (completed === null || completed < target)
    return { kind: "older_epoch", target, completed };
  return { kind: "mismatch", target, completed };
}

export function resetStatusLabel(status: ResetStatus): string {
  switch (status.kind) {
    case "not_requested":
      return "Not requested";
    case "completed":
      return "Completed";
    case "offline":
      return "Offline · no current confirmation";
    case "awaiting_report":
      return "Awaiting first report";
    case "failed":
      return "Failed";
    case "resetting":
      return "Resetting";
    case "older_epoch":
      return status.completed === null
        ? "No reset confirmed yet"
        : `Older reset confirmed (#${status.completed}), target #${status.target}`;
    case "mismatch":
      return "Mismatch";
  }
}

/** Reset has been requested but no current report confirms it. */
export function isResetUnconfirmed(device: Device) {
  const status = resetStatus(device);
  return status.kind !== "not_requested" && status.kind !== "completed";
}

export function isOffline(device: Device) {
  return device.convergence.connection_state === "offline";
}

export type TargetView = "all" | "offline" | "reset_unconfirmed";

export function matchesView(device: Device, view: TargetView) {
  switch (view) {
    case "all":
      return true;
    case "offline":
      return isOffline(device);
    case "reset_unconfirmed":
      return isResetUnconfirmed(device);
  }
}

/**
 * Fleet-preview line for enabled spares. Spare status is independent of
 * lifecycle, so "all enabled devices" includes enabled spares. Null spare IDs
 * mean the spare list is unavailable.
 */
export function spareScopeNote(
  enabled: Device[],
  spareIds: ReadonlySet<string> | null,
): string {
  if (spareIds === null) return "Spares unknown";
  const included = enabled.filter((device) =>
    spareIds.has(device.device_id),
  ).length;
  return `Includes ${included} enabled ${included === 1 ? "spare" : "spares"}`;
}
