import { z } from "zod";

import { ApiError } from "../api/errors";
import type {
  DeviceResponse_Serialize as Device,
  ReplacementRequest,
} from "../api/generated/types";

/** The one replacement request per operator and tab that may be unresolved. */
export type StoredReplacement = {
  original_device_id: string;
  seat_code: string;
  body: ReplacementRequest;
};

const storedSchema: z.ZodType<StoredReplacement> = z
  .object({
    original_device_id: z.string().min(1),
    seat_code: z.string(),
    body: z
      .object({
        previous_binding_id: z.string().min(1),
        spare_device_id: z.string().min(1),
        original_isolated: z.literal(true),
      })
      .strict(),
  })
  .strict();

export const replacementStorageKey = (operatorId: string) =>
  `natsume.replacement.${operatorId}`;

export type StoredRead =
  | { kind: "none" }
  | { kind: "found"; value: StoredReplacement }
  | { kind: "invalid" };

export function readStoredReplacement(
  storage: Pick<Storage, "getItem">,
  operatorId: string,
): StoredRead {
  try {
    const saved = storage.getItem(replacementStorageKey(operatorId));
    if (saved === null) return { kind: "none" };
    return { kind: "found", value: storedSchema.parse(JSON.parse(saved)) };
  } catch {
    return { kind: "invalid" };
  }
}

/** Throws when the request cannot be persisted; nothing may be sent then. */
export function saveStoredReplacement(
  storage: Pick<Storage, "setItem">,
  operatorId: string,
  value: StoredReplacement,
) {
  storage.setItem(
    replacementStorageKey(operatorId),
    JSON.stringify(storedSchema.parse(value)),
  );
}

export function clearStoredReplacement(
  storage: Pick<Storage, "removeItem">,
  operatorId: string,
) {
  storage.removeItem(replacementStorageKey(operatorId));
}

export const conflictText: Record<string, string> = {
  binding_device_not_eligible:
    "The spare is no longer eligible, for example because another administrator already used it. The seat keeps its original binding.",
  binding_submission_conflict:
    "The original machine's binding changed, or this binding was already transferred to a different spare. The seat keeps its current binding.",
  original_isolation_required:
    "The server requires confirmation that the original machine is isolated on site. Nothing was changed.",
};

export type ReplacementFailure =
  | { kind: "unknown" }
  | { kind: "conflict"; code: string; message: string }
  | { kind: "rejected"; message: string };

/**
 * Only 400, 404, 409 and 422 settle the request. Transport errors, timeouts,
 * and 5xx (or auth) responses cannot show whether the transfer committed.
 */
export function classifyReplacementFailure(error: unknown): ReplacementFailure {
  if (!(error instanceof ApiError)) return { kind: "unknown" };
  if (error.status === 409)
    return {
      kind: "conflict",
      code: error.code,
      message:
        conflictText[error.code] ??
        `The server rejected the replacement (${error.title}). The seat keeps its current binding.`,
    };
  if (error.status === 400 || error.status === 404 || error.status === 422)
    return { kind: "rejected", message: error.title };
  return { kind: "unknown" };
}

type Convergence = Device["convergence"];
type Status = Convergence["gateway"]["status"];

export type ReadinessRow = {
  name: string;
  status: Status | null;
  detail: string | null;
};

export type NewMachineReadiness =
  | { kind: "missing" }
  | { kind: "awaiting_report"; connection: Convergence["connection_state"] }
  | { kind: "reported"; rows: ReadinessRow[]; readyOnWaiting: boolean };

/**
 * Readiness of the replacement machine from its latest device observation.
 * The database receipt never counts as readiness. While the device is not
 * reporting, every actual is null and nothing is claimed.
 */
export function newMachineReadiness(
  device: Device | undefined,
  replacementBindingId: string,
): NewMachineReadiness {
  if (!device) return { kind: "missing" };
  const { convergence } = device;
  if (
    convergence.connection_state !== "active" ||
    convergence.received_at_unix_ms === null
  )
    return {
      kind: "awaiting_report",
      connection: convergence.connection_state,
    };

  const binding = convergence.binding;
  const target = binding.target;
  const targetsReplacement =
    target?.state === "bound" &&
    target.context.binding_id === replacementBindingId;
  const actualContext = binding.actual?.context;
  const bindingDetail = !targetsReplacement
    ? "Device target does not show the new binding yet"
    : actualContext && actualContext.binding_id !== replacementBindingId
      ? "Device still reports a different binding"
      : binding.status === "converged"
        ? `Bound to seat ${target.context.seat_code}`
        : null;
  const bindingStatus: Status =
    targetsReplacement && binding.status === "converged"
      ? "converged"
      : binding.status === "converged"
        ? "reconciling"
        : binding.status;

  const session = convergence.session_control;
  const sessionDetails: string[] = [];
  if (session.actual) {
    if (!session.actual.waiting_ready)
      sessionDetails.push("Waiting screen not ready");
    if (session.actual.foreground !== "waiting")
      sessionDetails.push(`Foreground is ${session.actual.foreground}`);
    if (session.actual.session_state !== "running")
      sessionDetails.push(`Session ${session.actual.session_state}`);
  } else sessionDetails.push("No session report yet");

  const rows: ReadinessRow[] = [
    { name: "Binding", status: bindingStatus, detail: bindingDetail },
    {
      name: "Gateway",
      status: convergence.gateway.status,
      detail:
        convergence.gateway.status === "converged"
          ? "Gateway state matches its target; this is not a DOMjudge login"
          : null,
    },
    {
      name: "Session and desktop",
      status: session.status,
      detail: sessionDetails.length
        ? sessionDetails.join("; ")
        : "Waiting ready",
    },
  ];
  const readyOnWaiting =
    bindingStatus === "converged" &&
    convergence.gateway.status === "converged" &&
    session.status === "converged" &&
    session.target?.foreground_target === "waiting" &&
    session.actual?.waiting_ready === true &&
    session.actual.foreground === "waiting";
  return { kind: "reported", rows, readyOnWaiting };
}
