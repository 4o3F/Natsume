import type {
  BatchReport_Serialize as BatchReport,
  DeviceReport,
  ReplacementReport,
  WorkstationReport_Serialize as WorkstationReport,
} from "../api/generated/types";
import { formatOffset, formatTimestamp, startOfDay } from "../lib/time";

const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;

export type ReportPreset = "24h" | "today" | "yesterday" | "custom";

export const reportPresetLabels: Record<ReportPreset, string> = {
  "24h": "Last 24 hours",
  today: "Today",
  yesterday: "Yesterday",
  custom: "Custom",
};

export interface ReportRange {
  preset: ReportPreset;
  from: number;
  to: number;
}

/** Inclusive range for a preset; day presets follow the given UTC offset. */
export function resolveReportRange(
  preset: Exclude<ReportPreset, "custom">,
  now: number,
  offsetMinutes: number,
): ReportRange {
  switch (preset) {
    case "24h":
      return { preset, from: now - DAY_MS, to: now };
    case "today":
      return { preset, from: startOfDay(now, offsetMinutes), to: now };
    case "yesterday": {
      const today = startOfDay(now, offsetMinutes);
      return { preset, from: today - DAY_MS, to: today - 1 };
    }
  }
}

function wholeNumber(value: string | null) {
  if (value === null || !/^\d{1,15}$/.test(value)) return null;
  return Number(value);
}

/**
 * Reads the range from URL parameters. Explicit `from`/`to` win so a refresh
 * keeps the same range; otherwise the preset (default: last 24 hours) is
 * resolved at `now`.
 */
export function parseReportRange(
  params: URLSearchParams,
  now: number,
  offsetMinutes: number,
): ReportRange {
  const preset = params.get("range");
  const kind: ReportPreset =
    preset === "today" || preset === "yesterday" || preset === "custom"
      ? preset
      : "24h";
  const from = wholeNumber(params.get("from"));
  const to = wholeNumber(params.get("to"));
  if (from !== null && to !== null) return { preset: kind, from, to };
  if (kind === "custom") return { preset: kind, from: now - DAY_MS, to: now };
  return resolveReportRange(kind, now, offsetMinutes);
}

export function serializeReportRange(range: ReportRange) {
  return new URLSearchParams({
    view: "report",
    range: range.preset,
    from: String(range.from),
    to: String(range.to),
  });
}

/**
 * A day preset resolved with the browser offset is wrong once the server
 * offset is known; true when the stored range is not aligned to that offset.
 */
export function dayRangeNeedsRealign(
  range: ReportRange,
  offsetMinutes: number,
) {
  if (range.preset !== "today" && range.preset !== "yesterday") return false;
  const local = range.from + offsetMinutes * 60_000;
  return ((local % DAY_MS) + DAY_MS) % DAY_MS !== 0;
}

/** `2026-10-28 23:30:00 UTC+08:00`. */
export function zoned(ms: number, offsetMinutes: number) {
  return `${formatTimestamp(ms, offsetMinutes)} ${formatOffset(offsetMinutes)}`;
}

export const missingReasons = {
  no_records: "The journal has no readable device events in this range.",
  retention_does_not_cover_start:
    "The journal no longer retains events from the start of the range, so earlier activity is unknown.",
  unreadable_events:
    "Some stored events in this range could not be read and are not counted.",
  journal_loss_or_unavailable:
    "The journal dropped events or was unavailable, so counts are lower bounds.",
  devices_without_observations:
    "Some devices have no events in this range. They are listed as having no records, not as having no failures.",
  replacements_without_timestamp:
    "Older replacement records have no timestamp and cannot be placed in any range.",
  batch_completion_timestamps_unavailable:
    "Batch completion times are not recorded, so no durations can be shown.",
} as const;

export type MissingReasonCode = keyof typeof missingReasons;

export function describeMissing(code: string) {
  return Object.hasOwn(missingReasons, code)
    ? missingReasons[code as MissingReasonCode]
    : `Unrecognized reason "${code}"; the report may be incomplete.`;
}

export const batchActionLabels: Record<string, string> = {
  waiting: "Show Waiting",
  contest: "Show Contest",
  terminate_session: "Terminate session",
  reset_home: "Reset Home directory",
  power_off: "Power off",
};

export function batchActionLabel(action: string) {
  return batchActionLabels[action] ?? action.replaceAll("_", " ");
}

export interface DeviceFacts {
  hardwareId: string | null;
  seatCode: string | null;
}

export interface ReportDeviceRow {
  deviceId: string;
  hardwareId: string | null;
  seatCode: string | null;
  observed: boolean;
  disconnections: number;
  homeResetStarted: number;
  homeResetConfirmed: number;
  homeResetFailed: number;
}

export interface ReportTotals {
  observedDevices: number;
  unobservedDevices: number;
  disconnections: number;
  homeResetStarted: number;
  homeResetConfirmed: number;
  homeResetFailed: number;
}

/** Totals over devices that have records only; unobserved devices add nothing. */
export function reportTotals(devices: readonly DeviceReport[]): ReportTotals {
  const totals: ReportTotals = {
    observedDevices: 0,
    unobservedDevices: 0,
    disconnections: 0,
    homeResetStarted: 0,
    homeResetConfirmed: 0,
    homeResetFailed: 0,
  };
  for (const device of devices) {
    if (!device.observed) {
      totals.unobservedDevices += 1;
      continue;
    }
    totals.observedDevices += 1;
    totals.disconnections += device.disconnections;
    totals.homeResetStarted += device.home_reset_started;
    totals.homeResetConfirmed += device.home_reset_confirmed;
    totals.homeResetFailed += device.home_reset_failed;
  }
  return totals;
}

export function hasJournalLoss(report: Pick<WorkstationReport, "missing">) {
  return report.missing.includes("journal_loss_or_unavailable");
}

/** Rows ordered by most disconnections; devices without records come last. */
export function deviceRows(
  devices: readonly DeviceReport[],
  facts: ReadonlyMap<string, DeviceFacts>,
): ReportDeviceRow[] {
  return devices
    .map((device) => {
      const known = facts.get(device.device_id);
      return {
        deviceId: device.device_id,
        hardwareId: known?.hardwareId ?? null,
        seatCode: known?.seatCode ?? null,
        observed: device.observed,
        disconnections: device.disconnections,
        homeResetStarted: device.home_reset_started,
        homeResetConfirmed: device.home_reset_confirmed,
        homeResetFailed: device.home_reset_failed,
      };
    })
    .sort(
      (a, b) =>
        Number(b.observed) - Number(a.observed) ||
        b.disconnections - a.disconnections ||
        (a.seatCode ?? "~").localeCompare(b.seatCode ?? "~") ||
        a.deviceId.localeCompare(b.deviceId),
    );
}

/** Observed devices with any Home reset activity, most failures first. */
export function resetRows(rows: readonly ReportDeviceRow[]) {
  return rows
    .filter(
      (row) =>
        row.observed &&
        row.homeResetStarted + row.homeResetConfirmed + row.homeResetFailed > 0,
    )
    .sort(
      (a, b) =>
        b.homeResetFailed - a.homeResetFailed ||
        b.homeResetStarted - a.homeResetStarted ||
        a.deviceId.localeCompare(b.deviceId),
    );
}

/** Resets that started but have no recorded confirmed or failed outcome. */
export function resetsWithoutOutcome(row: ReportDeviceRow) {
  return Math.max(
    0,
    row.homeResetStarted - row.homeResetConfirmed - row.homeResetFailed,
  );
}

export function sortReplacements(items: readonly ReplacementReport[]) {
  return [...items].sort(
    (a, b) => b.replaced_at_unix_ms - a.replaced_at_unix_ms,
  );
}

export function sortBatches(items: readonly BatchReport[]) {
  return [...items].sort(
    (a, b) => b.submitted_at_unix_ms - a.submitted_at_unix_ms,
  );
}

/** Coverage sentence comparing the request with what the journal holds. */
export function coverageText(
  report: Pick<
    WorkstationReport,
    "from" | "to" | "observed_from" | "observed_to"
  >,
  offsetMinutes: number,
) {
  const requested = `Requested ${zoned(report.from, offsetMinutes)} to ${zoned(report.to, offsetMinutes)}`;
  if (report.observed_from === null || report.observed_to === null)
    return `${requested}; no device records in this range`;
  return `${requested}; records cover ${zoned(report.observed_from, offsetMinutes)} to ${zoned(report.observed_to, offsetMinutes)}`;
}

/** Quotes a CSV cell and neutralizes spreadsheet formula injection. */
export function csvCell(value: string | number | null) {
  if (value === null) return "";
  let text = String(value);
  if (typeof value === "string" && /^[=+\-@\t\r]/.test(text)) text = `'${text}`;
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

function csvLine(cells: (string | number | null)[]) {
  return cells.map(csvCell).join(",");
}

const NO_RECORDS = "no records";

/**
 * One CSV file: a `key,value` metadata block, a blank line, then one table
 * whose first column `section` names the kind of row. One file keeps the
 * download a single action and the metadata next to every row; sections that
 * do not use a column leave it empty.
 */
export function reportCsv(
  report: WorkstationReport,
  rows: readonly ReportDeviceRow[],
  generatedAt: number,
): string {
  const offset = report.journal.server_utc_offset_minutes;
  const time = (ms: number) => formatTimestamp(ms, offset);
  const facts = new Map(rows.map((row) => [row.deviceId, row]));
  const totals = reportTotals(report.devices);
  const lines: string[] = [
    csvLine(["key", "value"]),
    csvLine(["time_zone", formatOffset(offset)]),
    csvLine(["requested_from", time(report.from)]),
    csvLine(["requested_to", time(report.to)]),
    csvLine([
      "records_from",
      report.observed_from === null ? NO_RECORDS : time(report.observed_from),
    ]),
    csvLine([
      "records_to",
      report.observed_to === null ? NO_RECORDS : time(report.observed_to),
    ]),
    csvLine(["generated_at", time(generatedAt)]),
    csvLine(["journal_status", report.journal.status]),
    csvLine(["journal_paused", report.journal.paused ? "yes" : "no"]),
    csvLine(["journal_dropped_total", report.journal.dropped_total]),
    csvLine([
      "journal_retained_since",
      report.journal.oldest_retained_at === null
        ? NO_RECORDS
        : time(report.journal.oldest_retained_at),
    ]),
    csvLine(["missing", report.missing.join(" ")]),
    csvLine(["devices_with_records", totals.observedDevices]),
    csvLine(["devices_without_records", totals.unobservedDevices]),
    csvLine([
      "replacements_without_timestamp",
      report.replacements_without_timestamp,
    ]),
    "",
    csvLine([
      "section",
      `time (${formatOffset(offset)})`,
      "seat",
      "device_id",
      "hardware_id",
      "replacement_device_id",
      "replacement_hardware_id",
      "disconnections",
      "home_reset_started",
      "home_reset_confirmed",
      "home_reset_failed",
      "operation_id",
      "action",
      "completion",
    ]),
  ];
  const count = (row: ReportDeviceRow, value: number) =>
    row.observed ? value : NO_RECORDS;
  for (const row of rows)
    lines.push(
      csvLine([
        "device",
        null,
        row.seatCode,
        row.deviceId,
        row.hardwareId,
        null,
        null,
        count(row, row.disconnections),
        count(row, row.homeResetStarted),
        count(row, row.homeResetConfirmed),
        count(row, row.homeResetFailed),
        null,
        null,
        null,
      ]),
    );
  for (const item of sortReplacements(report.replacements))
    lines.push(
      csvLine([
        "replacement",
        time(item.replaced_at_unix_ms),
        null,
        item.original_device_id,
        facts.get(item.original_device_id)?.hardwareId ?? null,
        item.replacement_device_id,
        facts.get(item.replacement_device_id)?.hardwareId ?? null,
        null,
        null,
        null,
        null,
        null,
        null,
        null,
      ]),
    );
  for (const item of sortBatches(report.batches))
    lines.push(
      csvLine([
        "batch",
        time(item.submitted_at_unix_ms),
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        item.operation_id,
        item.action,
        "not recorded",
      ]),
    );
  return `${lines.join("\r\n")}\r\n`;
}

/** File name carrying the requested range in the server zone. */
export function reportFileName(report: WorkstationReport) {
  const stamp = (ms: number) =>
    formatTimestamp(ms, report.journal.server_utc_offset_minutes)
      .replaceAll("-", "")
      .replaceAll(":", "")
      .replace(" ", "-")
      .slice(0, 13);
  return `natsume-report-${stamp(report.from)}_${stamp(report.to)}.csv`;
}
