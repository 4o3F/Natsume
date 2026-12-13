import type {
  BatchAction,
  BatchSummary_Serialize as BatchSummary,
  BatchVersionResponse_Serialize as BatchVersion,
  DeviceResponse_Serialize as Device,
  TargetSubmissionResponse,
} from "../api/generated/types";

/** Observed-progress categories. A receipt device counts in exactly one. */
export const batchCategories = [
  "rejected",
  "confirmed",
  "in_progress",
  "offline",
  "overridden",
  "unknown",
] as const;
export type BatchCategory = (typeof batchCategories)[number];

export const batchCategoryLabels: Record<BatchCategory, string> = {
  rejected: "Rejected",
  confirmed: "Confirmed",
  in_progress: "In progress",
  offline: "Offline",
  overridden: "Overridden",
  unknown: "Unknown",
};

export const batchActionLabels: Record<BatchAction, string> = {
  waiting: "Show waiting screen",
  contest: "Show contest desktop",
  terminate_session: "Terminate",
  reset_home: "Reset home",
  power_off: "Power off online devices",
};

/** Shown when the Server holds only the receipt of an older operation. */
export const UNVERIFIABLE_REASON =
  "Progress cannot be verified for operations submitted before history was recorded";

/** Shown when the batch detail or device observations failed to refresh. */
export const OBSERVATION_STALE_REASON = "Observation out of date";

export type BatchRow = {
  deviceId: string;
  /** Live device record, or null when it is no longer in the device list. */
  device: Device | null;
  category: BatchCategory;
  reason: string;
};

export type BatchProgress = {
  /** One row per device in the original receipt, in receipt order. */
  rows: BatchRow[];
  counts: Record<BatchCategory, number>;
  /** Receipt split: accepted plus rejected equals the receipt size. */
  accepted: number;
  rejected: number;
  /** False when no batch record exists, so progress cannot be judged. */
  verifiable: boolean;
};

/**
 * Merge device lists from queries that fetched at different times. For a
 * device in several lists the newer observation wins: a later
 * `received_at_unix_ms`, otherwise the list fetched later. An older response
 * never replaces a newer one.
 */
export function mergeObservedDevices(
  sources: readonly { devices: readonly Device[]; fetchedAtMs: number }[],
): Device[] {
  const best = new Map<string, { device: Device; fetchedAtMs: number }>();
  for (const { devices, fetchedAtMs } of sources) {
    for (const device of devices) {
      const held = best.get(device.device_id);
      if (held) {
        const heldAt = held.device.convergence.received_at_unix_ms;
        const nextAt = device.convergence.received_at_unix_ms;
        const newer =
          heldAt !== null && nextAt !== null && heldAt !== nextAt
            ? nextAt > heldAt
            : fetchedAtMs > held.fetchedAtMs;
        if (!newer) continue;
      }
      best.set(device.device_id, { device, fetchedAtMs });
    }
  }
  return [...best.values()].map((entry) => entry.device);
}

type Verdict = { category: BatchCategory; reason: string };

function parseVersion(value: string | null): bigint | null {
  return value !== null && /^\d+$/.test(value) ? BigInt(value) : null;
}

function inProgressReason(
  action: BatchAction,
  device: Device,
  summary: BatchSummary,
  nowMs: number,
): string {
  const { session_control: session, home } = device.convergence;
  switch (action) {
    case "reset_home":
      if (home.actual?.state === "resetting") return "Home reconciling";
      if (home.actual?.state === "recovery_required")
        return "Home recovery required";
      return "Home reset not yet completed";
    case "terminate_session":
      return session.status === "failed"
        ? "Session control failed"
        : "Session termination not yet completed";
    case "waiting":
    case "contest": {
      if (session.status === "failed") return "Session control failed";
      const foreground = session.actual?.foreground;
      return foreground
        ? `Foreground: ${foreground}, target: ${action}`
        : `Awaiting foreground report, target: ${action}`;
    }
    case "power_off": {
      const expires = summary.expires_at_unix_ms;
      return expires !== null && nowMs >= expires
        ? "Shutdown window expired, still online (per this browser's clock)"
        : "Shutdown requested, still online";
    }
  }
}

/**
 * Device epochs count only when they are exact JSON integers; a larger number
 * has already lost precision when parsed. Compared as decimal strings.
 */
function exactEpoch(value: number | null | undefined): string | null {
  return typeof value === "number" && Number.isSafeInteger(value)
    ? String(value)
    : null;
}

const EPOCH_UNUSABLE = "Device epoch unusable; progress cannot be verified";
const TARGET_CONFLICT =
  "Device target conflicts with the batch record; progress cannot be verified";

type Evidence =
  | { kind: "confirmed"; reason: string }
  | { kind: "unknown"; reason: string }
  | { kind: "pending" };

const pending: Evidence = { kind: "pending" };
const conflict = (reason: string): Evidence => ({ kind: "unknown", reason });

/** Epoch comparison shared by reset and termination. */
function epochEvidence(
  target: number | null | undefined,
  completed: number | null | undefined,
  hasActual: boolean,
  converged: boolean,
  submitted: string,
  label: string,
): Evidence {
  if (target !== null && target !== undefined && exactEpoch(target) === null)
    return conflict(EPOCH_UNUSABLE);
  if (exactEpoch(target) !== submitted) return conflict(TARGET_CONFLICT);
  if (!hasActual || completed === null || completed === undefined)
    return pending;
  const done = exactEpoch(completed);
  if (done === null) return conflict(EPOCH_UNUSABLE);
  return done === submitted && converged
    ? { kind: "confirmed", reason: `${label} #${submitted} confirmed` }
    : pending;
}

/**
 * Evidence that this submission's own effect was observed on the device.
 * Only called for an active connection whose batch versions are equal.
 */
function confirmation(
  action: BatchAction,
  device: Device,
  submitted: string,
): Evidence {
  const { session_control: session, home } = device.convergence;
  switch (action) {
    case "reset_home":
      return epochEvidence(
        home.target_reset_epoch,
        home.actual?.completed_reset_epoch,
        home.actual != null,
        home.status === "converged",
        submitted,
        "Reset",
      );
    case "terminate_session":
      return epochEvidence(
        session.target?.terminate_epoch,
        session.actual?.completed_terminate_epoch,
        session.actual != null,
        session.status === "converged",
        submitted,
        "Termination",
      );
    case "waiting":
    case "contest":
      if (session.target?.foreground_target !== action)
        return conflict(TARGET_CONFLICT);
      return session.actual?.foreground === action &&
        session.status === "converged"
        ? { kind: "confirmed", reason: `Foreground ${action} confirmed` }
        : pending;
    // A disconnect proves only that the device is offline.
    case "power_off":
      return pending;
  }
}

function classifyAccepted(
  action: BatchAction,
  device: Device | undefined,
  version: BatchVersion | undefined,
  summary: BatchSummary,
  nowMs: number,
  observationsCurrent: boolean,
): Verdict {
  if (!version) return { category: "unknown", reason: "No version record" };
  if (!device)
    return { category: "unknown", reason: "Device record unavailable" };
  if (device.state !== "enabled")
    return { category: "unknown", reason: `Device ${device.state}` };
  const submitted = parseVersion(version.submitted_version);
  if (submitted === null)
    return { category: "unknown", reason: "Version record invalid" };
  const current = parseVersion(version.current_version);
  if (current === null)
    return { category: "unknown", reason: "Target record unavailable" };
  if (!observationsCurrent)
    return { category: "unknown", reason: OBSERVATION_STALE_REASON };
  if (current !== submitted)
    return {
      category: "overridden",
      reason:
        "Overridden by a later operation; whether this target completed is unknown",
    };

  const { connection_state: connection } = device.convergence;
  switch (connection) {
    case "offline":
      return {
        category: "offline",
        reason:
          action === "power_off"
            ? "Offline · shutdown not proven"
            : "Offline · target kept",
      };
    case "awaiting_fresh_state":
      return { category: "in_progress", reason: "Awaiting fresh report" };
    case "active": {
      const evidence = confirmation(action, device, submitted.toString());
      if (evidence.kind === "confirmed")
        return { category: "confirmed", reason: evidence.reason };
      if (evidence.kind === "unknown")
        return { category: "unknown", reason: evidence.reason };
      return {
        category: "in_progress",
        reason: inProgressReason(action, device, summary, nowMs),
      };
    }
  }
}

/**
 * Classify the devices of one original receipt against live device state.
 * Devices outside the receipt are never counted. Without a batch record
 * (`summary === null`) accepted devices stay unknown. When the observations
 * are not current (`observationsCurrent === false`) the receipt split and
 * rejected rows stay, but every accepted device is unknown.
 */
export function classifyBatch({
  receipt,
  summary,
  versions,
  devices,
  nowMs,
  observationsCurrent = true,
}: {
  receipt: TargetSubmissionResponse;
  summary: BatchSummary | null;
  versions: readonly BatchVersion[];
  devices: readonly Device[];
  nowMs: number;
  observationsCurrent?: boolean;
}): BatchProgress {
  const deviceById = new Map(
    devices.map((device) => [device.device_id, device]),
  );
  const versionById = new Map(versions.map((item) => [item.device_id, item]));
  const counts = Object.fromEntries(
    batchCategories.map((category) => [category, 0]),
  ) as Record<BatchCategory, number>;
  let rejected = 0;
  const rows = receipt.results.map((result): BatchRow => {
    const device = deviceById.get(result.device_id) ?? null;
    let verdict: Verdict;
    if (result.status === "rejected") {
      rejected += 1;
      verdict = { category: "rejected", reason: result.message };
    } else if (summary === null) {
      verdict = { category: "unknown", reason: UNVERIFIABLE_REASON };
    } else {
      verdict = classifyAccepted(
        summary.action,
        device ?? undefined,
        versionById.get(result.device_id),
        summary,
        nowMs,
        observationsCurrent,
      );
    }
    counts[verdict.category] += 1;
    return { deviceId: result.device_id, device, ...verdict };
  });
  return {
    rows,
    counts,
    accepted: rows.length - rejected,
    rejected,
    verifiable: summary !== null,
  };
}
