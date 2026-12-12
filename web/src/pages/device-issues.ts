import type {
  DeviceResponse_Serialize as Device,
  DeviceSummary_Serialize as DeviceSummary,
} from "../api/generated/types";
import { convergenceParts } from "../components/device-status-style";
import { isFlapping } from "./device-summaries";

/**
 * Offline devices whose disconnects fall within this window of the first one
 * are shown as one group. Two minutes covers a switch or power event taking
 * machines down together without merging unrelated drops.
 */
export const BURST_WINDOW_MS = 2 * 60_000;
/** Fewer offline devices than this stay as ordinary rows. */
export const BURST_MIN_DEVICES = 3;

export type IssueReason =
  | {
      kind: "offline";
      /** Disconnect time; null when the terminal event was lost or replaced. */
      since: number | null;
    }
  | {
      kind: "component";
      status: "failed" | "drifted";
      label: string;
    }
  | { kind: "repeated_disconnects"; count: number };

export type DeviceIssue = {
  device: Device;
  seat: string | null;
  summary: DeviceSummary | undefined;
  /** Ordered most severe first; never empty. */
  reasons: IssueReason[];
};

export type IssueEntry =
  | ({ type: "device" } & DeviceIssue)
  | {
      type: "burst";
      from: number;
      to: number;
      /** Ordered by disconnect time. */
      members: DeviceIssue[];
    };

export type DeviceIssues = {
  entries: IssueEntry[];
  /** False when journal summaries are missing, so times and counts are unknown. */
  historyComplete: boolean;
  counts: {
    /** Enabled devices with at least one issue. */
    devices: number;
    offline: number;
    /** Devices with a failed or drifted component. */
    attention: number;
    /** Devices disconnected repeatedly in the summary window (see `isFlapping`). */
    repeated: number;
  };
};

/** Failed first, then offline groups, drifted, and repeated disconnects. */
const rank = { failed: 0, offline: 1, drifted: 2, repeated: 3 } as const;

function seatOf(device: Device) {
  const binding = device.convergence.binding.target;
  return binding?.state === "bound" ? binding.context.seat_code : null;
}

function offlineSince(summary: DeviceSummary | undefined) {
  if (!summary || summary.last_disconnected_at === null) return null;
  const connected = summary.last_connected_at;
  return connected === null || summary.last_disconnected_at >= connected
    ? summary.last_disconnected_at
    : null;
}

function reasonRank(reason: IssueReason) {
  switch (reason.kind) {
    case "offline":
      return rank.offline;
    case "component":
      return rank[reason.status];
    case "repeated_disconnects":
      return rank.repeated;
  }
}

function issueOf(
  device: Device,
  summary: DeviceSummary | undefined,
): DeviceIssue | null {
  const reasons: IssueReason[] = [];
  const { convergence } = device;
  if (convergence.connection_state === "offline")
    reasons.push({ kind: "offline", since: offlineSince(summary) });
  // Only a current lease exposes component observations.
  if (convergence.connection_state === "active")
    for (const [key, name] of convergenceParts) {
      const status = convergence[key].status;
      if (status === "failed" || status === "drifted")
        reasons.push({
          kind: "component",
          status,
          label: `${name === "Runtime" ? "Runtime config" : name} ${status}`,
        });
    }
  if (summary && isFlapping(summary))
    reasons.push({ kind: "repeated_disconnects", count: summary.disconnects });
  if (reasons.length === 0) return null;
  reasons.sort((a, b) => reasonRank(a) - reasonRank(b));
  return { device, seat: seatOf(device), summary, reasons };
}

/**
 * One-line wording of an issue reason. `at` formats a time; `partial` marks a
 * history window the journal does not fully cover.
 */
export function issueReasonText(
  reason: IssueReason,
  at: (ms: number) => string,
  partial: boolean,
) {
  switch (reason.kind) {
    case "offline":
      return reason.since === null
        ? "Offline · disconnect time unknown"
        : `Offline since ${at(reason.since)}`;
    case "component":
      return reason.label;
    case "repeated_disconnects":
      return `Disconnected ${reason.count} times in 24h${partial ? " or more" : ""}`;
  }
}

function offlineTime(issue: DeviceIssue) {
  const reason = issue.reasons.find((item) => item.kind === "offline");
  return reason?.kind === "offline" ? reason.since : null;
}

function entryRank(entry: IssueEntry) {
  return entry.type === "burst" ? rank.offline : reasonRank(entry.reasons[0]);
}

function entrySeat(entry: IssueEntry) {
  return (entry.type === "burst" ? entry.members[0].seat : entry.seat) ?? "";
}

/**
 * Current anomalies among enabled devices, one entry per device. A device with
 * no reason (recovered) is absent; its history stays in Events. Offline
 * devices disconnecting close together are grouped by time only: no area data
 * exists and no cause is inferred.
 */
export function classifyIssues(
  devices: readonly Device[],
  summaries: readonly DeviceSummary[] | null,
): DeviceIssues {
  const byId = summaries
    ? new Map(summaries.map((summary) => [summary.device_id, summary]))
    : null;
  const issues: DeviceIssue[] = [];
  for (const device of devices) {
    if (device.state !== "enabled") continue;
    const issue = issueOf(device, byId?.get(device.device_id));
    if (issue) issues.push(issue);
  }

  const timed = issues
    .filter((issue) => offlineTime(issue) !== null)
    .sort((a, b) => offlineTime(a)! - offlineTime(b)!);
  const grouped = new Set<DeviceIssue>();
  const entries: IssueEntry[] = [];
  for (let start = 0; start < timed.length;) {
    const from = offlineTime(timed[start])!;
    let end = start;
    while (
      end < timed.length &&
      offlineTime(timed[end])! - from <= BURST_WINDOW_MS
    )
      end++;
    const members = timed.slice(start, end);
    if (members.length >= BURST_MIN_DEVICES) {
      for (const member of members) grouped.add(member);
      entries.push({
        type: "burst",
        from,
        to: offlineTime(members[members.length - 1])!,
        members,
      });
    }
    start = end;
  }
  for (const issue of issues)
    if (!grouped.has(issue)) entries.push({ type: "device", ...issue });
  entries.sort(
    (a, b) =>
      entryRank(a) - entryRank(b) ||
      entrySeat(a).localeCompare(entrySeat(b), undefined, { numeric: true }),
  );

  const has = (issue: DeviceIssue, kind: IssueReason["kind"]) =>
    issue.reasons.some((reason) => reason.kind === kind);
  return {
    entries,
    historyComplete: byId !== null,
    counts: {
      devices: issues.length,
      offline: issues.filter((issue) => has(issue, "offline")).length,
      attention: issues.filter((issue) => has(issue, "component")).length,
      repeated: issues.filter((issue) => has(issue, "repeated_disconnects"))
        .length,
    },
  };
}
