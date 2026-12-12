import type { SpareResponse, SpareStatus } from "../api/generated/types";

export type SpareDisplay = {
  label: string;
  explanation: string;
};

/** Server order: the first failing check wins. Only `ready` can replace. */
export const spareDisplays: Record<SpareStatus, SpareDisplay> = {
  disabled: {
    label: "Disabled",
    explanation: "The device is not enabled.",
  },
  offline: {
    label: "Offline",
    explanation: "The device has no live connection.",
  },
  awaiting_state: {
    label: "Awaiting state",
    explanation: "Connected, but no fresh state report has arrived yet.",
  },
  shutdown_pending: {
    label: "Shutdown pending",
    explanation: "A power-off request for this device is still valid.",
  },
  binding_unavailable: {
    label: "Binding not clear",
    explanation:
      "The device is not unbound, or its unbinding and credential clearing have not converged.",
  },
  reset_required: {
    label: "Home reset required",
    explanation: "Request a Home reset; designation does not clear files.",
  },
  home_not_ready: {
    label: "Home reset pending",
    explanation: "A Home reset was requested but Home has not converged.",
  },
  desktop_not_ready: {
    label: "Desktop not ready",
    explanation:
      "The device must show the Waiting screen with waiting and contest readiness reported and its session converged.",
  },
  gateway_not_ready: {
    label: "Gateway not ready",
    explanation:
      "The gateway must be blocked with the current credential and leaf.",
  },
  runtime_not_ready: {
    label: "Runtime not ready",
    explanation: "The runtime configuration has not converged.",
  },
  ready: {
    label: "Ready",
    explanation: "All checks pass; this device can replace a failed machine.",
  },
};

export function isSpareReady(status: SpareStatus) {
  return status === "ready";
}

export function spareLabel(status: SpareStatus) {
  return spareDisplays[status].label;
}

export type SpareBlock = "bound" | "disabled" | "revoked" | "already_spare";

export const spareBlockText: Record<SpareBlock, string> = {
  bound: "Bound to a seat; unbind it first.",
  disabled: "Disabled devices cannot be spares.",
  revoked: "Revoked devices cannot be spares.",
  already_spare: "Already a spare.",
};

/** Why a device cannot be marked as a spare, or null when it can. */
export function spareBlock(
  device: { state: "enabled" | "disabled" | "revoked"; bound: boolean },
  isSpare: boolean,
): SpareBlock | null {
  if (isSpare) return "already_spare";
  if (device.state === "revoked") return "revoked";
  if (device.state === "disabled") return "disabled";
  if (device.bound) return "bound";
  return null;
}

export type SpareCounts = {
  total: number;
  ready: number;
  notReady: number;
  /** Not-ready spares by their first failing check. */
  byReason: Partial<Record<Exclude<SpareStatus, "ready">, number>>;
};

export function countSpares(spares: readonly SpareResponse[]): SpareCounts {
  const counts: SpareCounts = {
    total: spares.length,
    ready: 0,
    notReady: 0,
    byReason: {},
  };
  for (const { status } of spares) {
    if (status === "ready") counts.ready += 1;
    else {
      counts.notReady += 1;
      counts.byReason[status] = (counts.byReason[status] ?? 0) + 1;
    }
  }
  return counts;
}

/** Ready spares among the given device IDs (for the seat-binding count). */
export function readySpareIds(spares: readonly SpareResponse[]) {
  return new Set(
    spares
      .filter((spare) => isSpareReady(spare.status))
      .map((s) => s.device_id),
  );
}
