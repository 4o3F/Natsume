import { useMemo, useState } from "react";
import { Link } from "react-router";
import { ChevronDown, ChevronRight, TriangleAlert } from "lucide-react";

import type { JournalHealth_Serialize as JournalHealth } from "@/api/generated/types";
import { DataTable, type DataTableColumnDef } from "@/components/data-table";
import { DataState } from "@/components/data-state";
import { disconnectReasonLabels, labelFor } from "@/components/event-labels";
import {
  JournalHealthNotice,
  RetainedSince,
} from "@/components/journal-health";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { buttonVariants } from "@/components/ui/button";
import { formatOffset, formatTimestamp } from "@/lib/time";

import {
  classifyIssues,
  issueReasonText,
  type DeviceIssue,
  type IssueEntry,
  type IssueReason,
} from "./device-issues";
import { SUMMARY_WINDOW_MS } from "./device-summaries";
import { defaultEventFilters, serializeEventFilters } from "./event-filters";

/** Padding around a burst so its disconnect events are inside the range. */
const WINDOW_PADDING_MS = 60_000;

function deviceEventsLink(deviceId: string) {
  return `/events?${serializeEventFilters({ ...defaultEventFilters, deviceId })}`;
}

function windowEventsLink(from: number, to: number) {
  return `/events?${serializeEventFilters({
    ...defaultEventFilters,
    range: "custom",
    from: from - WINDOW_PADDING_MS,
    to: to + WINDOW_PADDING_MS,
    kinds: ["disconnected"],
  })}`;
}

function entryKey(entry: IssueEntry) {
  return entry.type === "burst"
    ? `burst:${entry.members[0].device.device_id}`
    : entry.device.device_id;
}

function IssueDevice({ issue }: { issue: DeviceIssue }) {
  const hardware = issue.device.machine_hardware_id;
  return (
    <div className="min-w-0 leading-tight">
      <code className="block font-mono text-xs" title={hardware}>
        {hardware.length > 14 ? `${hardware.slice(0, 12)}…` : hardware}
      </code>
      <span className="font-mono text-xs text-muted-foreground">
        {issue.device.device_id.slice(0, 8)}
      </span>
    </div>
  );
}

function SeatCode({ seat }: { seat: string | null }) {
  return seat ? (
    <span className="font-mono text-sm font-semibold">{seat}</span>
  ) : (
    <span className="text-muted-foreground">—</span>
  );
}

function DisconnectReason({ issue }: { issue: DeviceIssue }) {
  const reason = issue.summary?.last_disconnect_reason;
  return reason ? (
    <span className="text-sm">{labelFor(disconnectReasonLabels, reason)}</span>
  ) : (
    <span className="text-xs text-muted-foreground">Not recorded</span>
  );
}

function EventsLink({ issue }: { issue: DeviceIssue }) {
  return (
    <Link
      className={buttonVariants({ variant: "link", size: "xs" })}
      to={deviceEventsLink(issue.device.device_id)}
      aria-label={`Events for ${issue.seat ?? issue.device.machine_hardware_id}`}
    >
      Events
    </Link>
  );
}

export function DeviceIssuesView({
  issues,
  isLoading,
  error,
  refreshFailed,
  summariesUnavailable,
  journal,
  updatedAt,
  selectedId,
  onSelect,
}: {
  issues: ReturnType<typeof classifyIssues> | null;
  isLoading: boolean;
  /** Devices query error with no data to show. */
  error: unknown;
  /** A refresh failed after rows were already loaded. */
  refreshFailed: boolean;
  /** Journal summaries failed and no earlier data exists. */
  summariesUnavailable: boolean;
  journal: JournalHealth | undefined;
  /** When the journal summaries were last fetched. */
  updatedAt: number;
  selectedId: string | null;
  onSelect: (deviceId: string) => void;
}) {
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const offset = journal?.server_utc_offset_minutes ?? 0;
  const zone = formatOffset(offset);
  const at = (ms: number) => `${formatTimestamp(ms, offset)} ${zone}`;
  const entries = issues?.entries ?? [];
  const partial =
    journal !== undefined &&
    journal.oldest_retained_at !== null &&
    journal.oldest_retained_at > updatedAt - SUMMARY_WINDOW_MS;

  function toggle(key: string) {
    setExpanded((current) => {
      const next = new Set(current);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  }

  const reasonText = (reason: IssueReason) =>
    issueReasonText(reason, at, partial);

  const columns = useMemo(() => {
    const columns: DataTableColumnDef<IssueEntry>[] = [
      {
        id: "seat",
        header: "Seat",
        cell: ({ row }) => {
          const entry = row.original;
          if (entry.type === "device") return <SeatCode seat={entry.seat} />;
          const key = entryKey(entry);
          const open = expanded.has(key);
          const Chevron = open ? ChevronDown : ChevronRight;
          return (
            <button
              type="button"
              aria-expanded={open}
              className="inline-flex cursor-pointer items-center gap-1.5 text-sm font-semibold outline-none focus-visible:outline-2 focus-visible:outline-ring"
              onClick={() => toggle(key)}
            >
              <Chevron aria-hidden="true" className="size-4" />
              {entry.members.length} devices
            </button>
          );
        },
      },
      {
        id: "device",
        header: "Device",
        cell: ({ row }) =>
          row.original.type === "device" ? (
            <IssueDevice issue={row.original} />
          ) : (
            <span className="text-xs text-muted-foreground">
              {row.original.members.length} machines
            </span>
          ),
      },
      {
        id: "issues",
        header: "Issues",
        cell: ({ row }) => {
          const entry = row.original;
          if (entry.type === "burst")
            return (
              <Badge variant="destructive" dot className="whitespace-normal">
                {entry.members.length} devices offline · disconnected between{" "}
                {at(entry.from)} and {at(entry.to)}
              </Badge>
            );
          return (
            <ul className="flex flex-wrap gap-1.5">
              {entry.reasons.map((reason) => (
                <li key={reason.kind + reasonText(reason)}>
                  <Badge
                    variant={
                      reason.kind === "repeated_disconnects"
                        ? "warning"
                        : reason.kind === "component" &&
                            reason.status === "drifted"
                          ? "warning"
                          : "destructive"
                    }
                    dot
                    className="whitespace-normal"
                  >
                    {reasonText(reason)}
                  </Badge>
                </li>
              ))}
            </ul>
          );
        },
      },
      {
        id: "last-disconnect",
        header: "Last disconnect (journal)",
        cell: ({ row }) =>
          row.original.type === "device" ? (
            <DisconnectReason issue={row.original} />
          ) : (
            <span className="text-muted-foreground">—</span>
          ),
      },
      {
        id: "history",
        header: "History",
        cell: ({ row }) =>
          row.original.type === "device" ? (
            <EventsLink issue={row.original} />
          ) : (
            <Link
              className={buttonVariants({ variant: "link", size: "xs" })}
              to={windowEventsLink(row.original.from, row.original.to)}
            >
              Events in this window
            </Link>
          ),
      },
    ];
    return columns;
    // `at` depends only on offset; reasonText on offset and partial.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [expanded, offset, partial]);

  return (
    <div className="space-y-3">
      <div className="space-y-1 text-xs text-muted-foreground">
        <p>Recovered devices leave this list; their history stays in Events.</p>
        <p>Grouped by disconnect time only; no area data.</p>
        {journal && partial && <RetainedSince journal={journal} />}
      </div>
      {summariesUnavailable && (
        <Alert variant="warning" role="status">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Connection history is unavailable</AlertTitle>
          <AlertDescription>
            Records are incomplete. Disconnect times and counts are unknown.
          </AlertDescription>
        </Alert>
      )}
      {journal && <JournalHealthNotice journal={journal} />}
      {refreshFailed && (
        <Alert variant="destructive">
          <AlertTitle>Refresh failed</AlertTitle>
          <AlertDescription>
            Showing the last successful result; it may be outdated.
          </AlertDescription>
        </Alert>
      )}
      <DataState
        isLoading={isLoading}
        error={error}
        isEmpty={entries.length === 0}
        emptyLabel="No current issues among enabled devices."
      >
        <DataTable
          label="Current issues"
          columns={columns}
          data={entries}
          getRowId={entryKey}
          onRowClick={(entry) => {
            if (entry.type === "device") onSelect(entry.device.device_id);
          }}
          activeRowId={selectedId}
          renderExpandedRow={(entry) =>
            entry.type === "burst" && expanded.has(entryKey(entry)) ? (
              <BurstMembers
                members={entry.members}
                at={at}
                onSelect={onSelect}
              />
            ) : null
          }
        />
      </DataState>
    </div>
  );
}

function BurstMembers({
  members,
  at,
  onSelect,
}: {
  members: DeviceIssue[];
  at: (ms: number) => string;
  onSelect: (deviceId: string) => void;
}) {
  return (
    <div className="space-y-2">
      <p className="text-xs text-muted-foreground">
        Disconnected close together. This does not identify a cause.
      </p>
      <div className="overflow-x-auto">
        <table className="w-full text-left text-sm">
          <caption className="sr-only">Devices in this group</caption>
          <thead className="text-xs text-muted-foreground">
            <tr>
              <th className="py-1 pr-4 font-medium">Seat</th>
              <th className="py-1 pr-4 font-medium">Device</th>
              <th className="py-1 pr-4 font-medium">Disconnected at</th>
              <th className="py-1 pr-4 font-medium">Last disconnect reason</th>
              <th className="py-1 pr-4 font-medium">Drops in 24h</th>
              <th className="py-1 font-medium">History</th>
            </tr>
          </thead>
          <tbody>
            {members.map((issue) => {
              const reason = issue.reasons.find(
                (item) => item.kind === "offline",
              );
              return (
                <tr key={issue.device.device_id} className="border-t">
                  <td className="py-1.5 pr-4">
                    <button
                      type="button"
                      className="cursor-pointer outline-none focus-visible:outline-2 focus-visible:outline-ring"
                      aria-label={`Open ${issue.seat ?? issue.device.machine_hardware_id}`}
                      onClick={() => onSelect(issue.device.device_id)}
                    >
                      <SeatCode seat={issue.seat} />
                    </button>
                  </td>
                  <td className="py-1.5 pr-4">
                    <IssueDevice issue={issue} />
                  </td>
                  <td className="py-1.5 pr-4 tabular-nums">
                    {reason?.kind === "offline" && reason.since !== null
                      ? at(reason.since)
                      : "Unknown"}
                  </td>
                  <td className="py-1.5 pr-4">
                    <DisconnectReason issue={issue} />
                  </td>
                  <td className="py-1.5 pr-4 tabular-nums">
                    {issue.summary?.disconnects ?? "Unknown"}
                  </td>
                  <td className="py-1.5">
                    <EventsLink issue={issue} />
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
