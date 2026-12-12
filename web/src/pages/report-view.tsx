import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useSearchParams } from "react-router";
import {
  CircleAlert,
  Download,
  Info,
  RotateCcw,
  TriangleAlert,
} from "lucide-react";

import { ApiError, unwrap } from "@/api/errors";
import type {
  BindingResponse,
  DeviceResponse,
  SeatResponse,
  WorkstationReport_Serialize as WorkstationReport,
} from "@/api/generated/types";
import { useSessionScope } from "@/auth/session-context";
import { EmptyState } from "@/components/data-state";
import { DataTable, type DataTableColumnDef } from "@/components/data-table";
import { shortId } from "@/components/event-labels";
import {
  JournalHealthNotice,
  RetainedSince,
} from "@/components/journal-health";
import { PageHeader } from "@/components/page-header";
import { StatGrid, StatTile } from "@/components/stat-tile";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import {
  browserOffsetMinutes,
  formatOffset,
  fromDateTimeLocal,
  toDateTimeLocal,
} from "@/lib/time";
import {
  batchActionLabel,
  coverageText,
  dayRangeNeedsRealign,
  describeMissing,
  deviceRows,
  hasJournalLoss,
  parseReportRange,
  reportCsv,
  reportFileName,
  reportPresetLabels,
  reportTotals,
  resetRows,
  resetsWithoutOutcome,
  resolveReportRange,
  serializeReportRange,
  sortBatches,
  sortReplacements,
  zoned,
  type DeviceFacts,
  type ReportDeviceRow,
  type ReportPreset,
  type ReportRange,
} from "./report";

const NO_RECORDS = "No records";

/** Page-level switch between the live feed and the technical report. */
export function EventsViewToggle({ view }: { view: "events" | "report" }) {
  const [, setSearchParams] = useSearchParams();
  return (
    <ToggleGroup
      type="single"
      value={view}
      onValueChange={(next) => {
        if (next === "report") setSearchParams({ view: "report" });
        else if (next === "events") setSearchParams({});
      }}
      aria-label="Events view"
    >
      <ToggleGroupItem value="events">Events</ToggleGroupItem>
      <ToggleGroupItem value="report">Report</ToggleGroupItem>
    </ToggleGroup>
  );
}

function usePrerequisites() {
  const { api } = useSessionScope();
  const devices = useQuery({
    queryKey: ["devices", "all"],
    queryFn: async ({ signal }) =>
      unwrap<DeviceResponse[]>(await api.listDevices(undefined, { signal })),
  });
  const bindings = useQuery({
    queryKey: ["bindings"],
    queryFn: async () => unwrap<BindingResponse[]>(await api.listBindings()),
  });
  const seats = useQuery({
    queryKey: ["seats"],
    queryFn: async () => unwrap<SeatResponse[]>(await api.listSeats()),
  });
  const facts = useMemo(() => {
    const seatCodes = new Map(
      (seats.data ?? []).map((seat) => [seat.seat_id, seat.seat_code]),
    );
    const byDevice = new Map<string, DeviceFacts>();
    for (const device of devices.data ?? [])
      byDevice.set(device.device_id, {
        hardwareId: device.machine_hardware_id,
        seatCode: null,
      });
    for (const binding of bindings.data ?? []) {
      const known = byDevice.get(binding.device_id);
      byDevice.set(binding.device_id, {
        hardwareId: known?.hardwareId ?? null,
        seatCode: seatCodes.get(binding.seat_id) ?? null,
      });
    }
    return byDevice;
  }, [devices.data, bindings.data, seats.data]);
  return {
    facts,
    // Seat and hardware ids are lookups; the report itself stands without them.
    lookupFailed: devices.isError || bindings.isError || seats.isError,
  };
}

export function ReportView() {
  const { api } = useSessionScope();
  const [searchParams, setSearchParams] = useSearchParams();
  const [openedAt] = useState(() => Date.now());
  const [browserOffset] = useState(() => browserOffsetMinutes(Date.now()));
  const range = useMemo(
    () => parseReportRange(searchParams, openedAt, browserOffset),
    [searchParams, openedAt, browserOffset],
  );
  const setRange = (next: ReportRange) =>
    setSearchParams(serializeReportRange(next), { replace: true });

  // Keep the resolved range in the URL so a refresh asks for the same one.
  const urlHasRange = searchParams.has("from") && searchParams.has("to");
  useEffect(() => {
    if (!urlHasRange)
      setSearchParams(serializeReportRange(range), { replace: true });
  }, [urlHasRange, range, setSearchParams]);

  const validRange = Number.isSafeInteger(range.from) && range.to >= 0;
  const report = useQuery({
    queryKey: ["workstation-report", range.from, range.to],
    queryFn: async ({ signal }) =>
      unwrap<WorkstationReport>(
        await api.getWorkstationReport(
          { from: range.from, to: range.to },
          { signal },
        ),
      ),
    enabled: validRange,
    retry: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  });
  const data = report.data;
  const offset = data?.journal.server_utc_offset_minutes ?? browserOffset;

  // Day presets resolved before the server offset was known are re-aligned.
  const realign =
    data !== undefined && dayRangeNeedsRealign(range, offset)
      ? (range.preset as Exclude<ReportPreset, "custom">)
      : null;
  useEffect(() => {
    if (realign !== null)
      setSearchParams(
        serializeReportRange(resolveReportRange(realign, Date.now(), offset)),
        { replace: true },
      );
  }, [realign, offset, setSearchParams]);

  const { facts, lookupFailed } = usePrerequisites();
  const rows = useMemo(
    () => (data ? deviceRows(data.devices, facts) : []),
    [data, facts],
  );

  function choosePreset(preset: ReportPreset) {
    if (preset === "custom") setRange({ ...range, preset });
    else setRange(resolveReportRange(preset, Date.now(), offset));
  }

  function download() {
    if (!data) return;
    const url = URL.createObjectURL(
      new Blob([reportCsv(data, rows, Date.now())], {
        type: "text/csv;charset=utf-8",
      }),
    );
    const link = document.createElement("a");
    link.href = url;
    link.download = reportFileName(data);
    document.body.append(link);
    link.click();
    link.remove();
    URL.revokeObjectURL(url);
  }

  return (
    <div className="min-w-0 space-y-6">
      <PageHeader
        title="Events"
        description="Contest technical report: device disconnections, replacements, Home resets and batch operations over a chosen range."
        actions={
          <>
            <EventsViewToggle view="report" />
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!data}
              onClick={download}
            >
              <Download aria-hidden="true" />
              Export CSV
            </Button>
          </>
        }
      />

      <section aria-label="Report range" className="space-y-2">
        <div className="flex flex-wrap items-end gap-x-4 gap-y-2">
          <ToggleGroup
            type="single"
            value={range.preset}
            onValueChange={(value) =>
              value && choosePreset(value as ReportPreset)
            }
            aria-label="Report range preset"
            className="max-w-full overflow-x-auto"
          >
            {(Object.keys(reportPresetLabels) as ReportPreset[]).map(
              (preset) => (
                <ToggleGroupItem key={preset} value={preset}>
                  {reportPresetLabels[preset]}
                </ToggleGroupItem>
              ),
            )}
          </ToggleGroup>
          {range.preset === "custom" && (
            <div className="flex flex-wrap items-end gap-2">
              <RangeField
                label={`From (${formatOffset(offset)})`}
                value={range.from}
                offset={offset}
                onChange={(from) =>
                  from !== null && setRange({ ...range, from })
                }
              />
              <RangeField
                label={`To (${formatOffset(offset)})`}
                value={range.to}
                offset={offset}
                onChange={(to) => to !== null && setRange({ ...range, to })}
              />
            </div>
          )}
          <Button
            type="button"
            variant="ghost"
            size="sm"
            loading={report.isFetching}
            onClick={() =>
              range.preset === "24h" || range.preset === "today"
                ? setRange(resolveReportRange(range.preset, Date.now(), offset))
                : void report.refetch()
            }
          >
            <RotateCcw aria-hidden="true" />
            Refresh
          </Button>
        </div>
        <p className="text-xs text-muted-foreground tabular-nums">
          {data
            ? coverageText(data, offset)
            : `Requested ${zoned(range.from, offset)} to ${zoned(range.to, offset)}`}
          {" · "}Times in {formatOffset(offset)}
        </p>
        {data && <RetainedSince journal={data.journal} />}
      </section>

      {report.isLoading ? (
        <div role="status" aria-label="Loading report" className="space-y-3">
          <Skeleton className="h-24 w-full" />
          <Skeleton className="h-48 w-full" />
        </div>
      ) : report.error ? (
        <ReportError
          error={report.error}
          onRetry={() => void report.refetch()}
        />
      ) : data ? (
        <ReportBody
          report={data}
          rows={rows}
          offset={offset}
          lookupFailed={lookupFailed}
        />
      ) : null}
    </div>
  );
}

function RangeField({
  label,
  value,
  offset,
  onChange,
}: {
  label: string;
  value: number;
  offset: number;
  onChange: (value: number | null) => void;
}) {
  const id = `report-${label.split(" ")[0].toLowerCase()}`;
  return (
    <div className="grid gap-1">
      <Label htmlFor={id}>{label}</Label>
      <Input
        id={id}
        type="datetime-local"
        className="h-8 w-52"
        value={toDateTimeLocal(value, offset)}
        onChange={(event) =>
          onChange(fromDateTimeLocal(event.target.value, offset))
        }
      />
    </div>
  );
}

function ReportError({
  error,
  onRetry,
}: {
  error: unknown;
  onRetry: () => void;
}) {
  const status = error instanceof ApiError ? error.status : null;
  const [title, description] =
    status === 400
      ? [
          "The requested range is invalid",
          "Choose a start that is not after the end and try again.",
        ]
      : status === 503
        ? [
            "Journal unavailable; no report",
            "Device facts come from the journal, so no report can be built right now. Try again when it recovers.",
          ]
        : [
            error instanceof ApiError
              ? error.title
              : "Loading the report failed",
            "The report could not be loaded.",
          ];
  return (
    <EmptyState
      tone="danger"
      icon={<CircleAlert aria-hidden="true" />}
      title={title}
      description={description}
      action={
        status === 400 ? undefined : (
          <Button type="button" variant="outline" size="sm" onClick={onRetry}>
            <RotateCcw aria-hidden="true" />
            Retry
          </Button>
        )
      }
    />
  );
}

function ReportBody({
  report,
  rows,
  offset,
  lookupFailed,
}: {
  report: WorkstationReport;
  rows: ReportDeviceRow[];
  offset: number;
  lookupFailed: boolean;
}) {
  const totals = reportTotals(report.devices);
  const noDeviceRecords = totals.observedDevices === 0;
  const loss = hasJournalLoss(report);
  const figure = (value: number) => (noDeviceRecords ? "—" : value);
  const noRecordsHint = noDeviceRecords ? NO_RECORDS : undefined;
  const replacements = sortReplacements(report.replacements);
  const batches = sortBatches(report.batches);
  const resets = resetRows(rows);

  return (
    <>
      <JournalHealthNotice journal={report.journal} />

      <section aria-label="Missing data" className="space-y-2">
        {report.missing.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            The server reports no missing data for this range.
          </p>
        ) : (
          <Alert variant="warning">
            <TriangleAlert aria-hidden="true" />
            <AlertTitle>
              Data missing from this report ({report.missing.length})
            </AlertTitle>
            <AlertDescription>
              <ul className="list-disc space-y-1 pl-4">
                {report.missing.map((code) => (
                  <li key={code}>
                    <code className="font-mono text-xs">{code}</code>
                    {": "}
                    {describeMissing(code)}
                  </li>
                ))}
              </ul>
            </AlertDescription>
          </Alert>
        )}
        {lookupFailed && (
          <p role="status" className="text-xs text-warning-strong">
            Seat codes or hardware ids could not be loaded; rows show device ids
            only.
          </p>
        )}
      </section>

      <section aria-label="Summary" className="space-y-3">
        <StatGrid>
          <StatTile
            label="Devices with records"
            value={totals.observedDevices}
            hint={`of ${report.devices.length}`}
          />
          <StatTile
            label="Devices without records"
            value={totals.unobservedDevices}
            tone={totals.unobservedDevices > 0 ? "warning" : "muted"}
            hint="not counted"
          />
          <StatTile
            label={loss ? "Disconnections (at least)" : "Disconnections"}
            value={figure(totals.disconnections)}
            hint={noRecordsHint}
            tone={totals.disconnections > 0 ? "warning" : "muted"}
          />
          <StatTile
            label="Home resets started"
            value={figure(totals.homeResetStarted)}
            hint={noRecordsHint}
          />
          <StatTile
            label="Home resets confirmed"
            value={figure(totals.homeResetConfirmed)}
            hint={noRecordsHint}
            tone={totals.homeResetConfirmed > 0 ? "success" : "muted"}
          />
          <StatTile
            label="Home resets failed"
            value={figure(totals.homeResetFailed)}
            hint={noRecordsHint}
            tone={totals.homeResetFailed > 0 ? "danger" : "muted"}
          />
        </StatGrid>
        <StatGrid className="xl:grid-cols-3">
          <StatTile
            label="Replacements in range"
            value={replacements.length}
            hint={
              report.replacements_without_timestamp > 0
                ? `${report.replacements_without_timestamp} older ${
                    report.replacements_without_timestamp === 1
                      ? "replacement has"
                      : "replacements have"
                  } no time`
                : undefined
            }
          />
          <StatTile
            label="Batch operations submitted"
            value={batches.length}
            hint="Completion times are not recorded"
          />
        </StatGrid>
        <p className="text-xs text-muted-foreground">
          {totals.unobservedDevices}{" "}
          {totals.unobservedDevices === 1 ? "device" : "devices"} without
          records {totals.unobservedDevices === 1 ? "is" : "are"} left out of
          the totals above; having no records is not the same as having no
          failures.
        </p>
      </section>

      <ReportSection
        title="Device disconnections"
        note="Disconnections are Disconnected events. Seats come from current bindings, not from the time of each event."
      >
        {rows.length === 0 ? (
          <NoRecords description="No devices exist and none appear in the journal." />
        ) : (
          <DataTable
            label="Device disconnections"
            columns={disconnectionColumns}
            data={rows}
            getRowId={(row) => row.deviceId}
            rowClassName={(row) =>
              row.observed ? "" : "text-muted-foreground"
            }
          />
        )}
      </ReportSection>

      <ReportSection title="Replacements">
        {replacements.length === 0 ? (
          <NoRecords
            description={
              report.replacements_without_timestamp > 0
                ? `No timed replacements in this range. ${report.replacements_without_timestamp} older replacement${report.replacements_without_timestamp === 1 ? " has" : "s have"} no time and cannot be placed in any range.`
                : "No replacements in this range."
            }
          />
        ) : (
          <DataTable
            label="Replacements"
            columns={replacementColumns(offset, rows)}
            data={replacements}
            getRowId={(item) =>
              `${item.replaced_at_unix_ms}-${item.original_device_id}-${item.replacement_device_id}`
            }
          />
        )}
      </ReportSection>

      <ReportSection
        title="Home reset confirmation"
        note="Confirmed means a Home reset went from Resetting to Steady; failed means Resetting to Recovery required. A fast reset that never reported Resetting is not counted."
      >
        {resets.length === 0 ? (
          <NoRecords description="No Home reset events were recorded for devices with records." />
        ) : (
          <DataTable
            label="Home reset confirmation"
            columns={resetColumns}
            data={resets}
            getRowId={(row) => row.deviceId}
          />
        )}
      </ReportSection>

      <ReportSection
        title="Batch operations"
        note="All operators, by submission time. Completion times are not recorded, so no durations are shown."
      >
        {batches.length === 0 ? (
          <NoRecords description="No batch operations were submitted in this range." />
        ) : (
          <DataTable
            label="Batch operations"
            columns={batchColumns(offset)}
            data={batches}
            getRowId={(item) => item.operation_id}
          />
        )}
      </ReportSection>
    </>
  );
}

function ReportSection({
  title,
  note,
  children,
}: {
  title: string;
  note?: string;
  children: React.ReactNode;
}) {
  return (
    <section aria-label={title} className="space-y-2">
      <h2 className="text-lg font-light">{title}</h2>
      {note && (
        <p className="flex items-start gap-1.5 text-xs text-muted-foreground">
          <Info aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
          {note}
        </p>
      )}
      {children}
    </section>
  );
}

function NoRecords({ description }: { description: string }) {
  return (
    <EmptyState title="No records in this range" description={description} />
  );
}

function DeviceCell({ row }: { row: ReportDeviceRow }) {
  return (
    <div className="leading-tight">
      <span className="block font-mono text-sm font-semibold">
        {row.seatCode ?? "No current seat"}
      </span>
      <code
        className="font-mono text-xs text-muted-foreground"
        title={row.deviceId}
      >
        {row.hardwareId ?? shortId(row.deviceId)}
      </code>
    </div>
  );
}

function count(row: ReportDeviceRow, value: number) {
  return row.observed ? (
    <span className="tabular-nums">{value}</span>
  ) : (
    <span className="text-xs">{NO_RECORDS}</span>
  );
}

const disconnectionColumns: DataTableColumnDef<ReportDeviceRow>[] = [
  {
    id: "device",
    header: "Seat / hardware id",
    cell: ({ row }) => <DeviceCell row={row.original} />,
  },
  {
    id: "disconnections",
    header: "Disconnections",
    cell: ({ row }) => count(row.original, row.original.disconnections),
  },
];

const resetColumns: DataTableColumnDef<ReportDeviceRow>[] = [
  {
    id: "device",
    header: "Seat / hardware id",
    cell: ({ row }) => <DeviceCell row={row.original} />,
  },
  {
    id: "started",
    header: "Started",
    cell: ({ row }) => count(row.original, row.original.homeResetStarted),
  },
  {
    id: "confirmed",
    header: "Confirmed",
    cell: ({ row }) => count(row.original, row.original.homeResetConfirmed),
  },
  {
    id: "failed",
    header: "Failed",
    cell: ({ row }) => count(row.original, row.original.homeResetFailed),
  },
  {
    id: "pending",
    header: "Started, no outcome",
    cell: ({ row }) => count(row.original, resetsWithoutOutcome(row.original)),
  },
];

function replacementColumns(
  offset: number,
  rows: readonly ReportDeviceRow[],
): DataTableColumnDef<WorkstationReport["replacements"][number]>[] {
  const hardware = new Map(rows.map((row) => [row.deviceId, row.hardwareId]));
  const label = (id: string) => hardware.get(id) ?? shortId(id);
  return [
    {
      id: "time",
      header: `Time (${formatOffset(offset)})`,
      cell: ({ row }) => (
        <span className="font-mono text-xs whitespace-nowrap tabular-nums">
          {zoned(row.original.replaced_at_unix_ms, offset).slice(0, 19)}
        </span>
      ),
    },
    {
      id: "devices",
      header: "Original → replacement",
      cell: ({ row }) => (
        <code className="font-mono text-xs">
          {label(row.original.original_device_id)} →{" "}
          {label(row.original.replacement_device_id)}
        </code>
      ),
    },
  ];
}

function batchColumns(
  offset: number,
): DataTableColumnDef<WorkstationReport["batches"][number]>[] {
  return [
    {
      id: "time",
      header: `Submitted (${formatOffset(offset)})`,
      cell: ({ row }) => (
        <span className="font-mono text-xs whitespace-nowrap tabular-nums">
          {zoned(row.original.submitted_at_unix_ms, offset).slice(0, 19)}
        </span>
      ),
    },
    {
      id: "action",
      header: "Action",
      cell: ({ row }) => batchActionLabel(row.original.action),
    },
    {
      id: "operation",
      header: "Operation id",
      cell: ({ row }) => (
        <code className="font-mono text-xs">{row.original.operation_id}</code>
      ),
    },
    {
      id: "completion",
      header: "Completion",
      cell: () => (
        <span className="text-xs text-muted-foreground">Not recorded</span>
      ),
    },
  ];
}
