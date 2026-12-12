import type {
  BindingResponse,
  WorkstationLayout,
} from "../api/generated/types";
import type { Tone } from "../components/device-status-style";
import type { SeatHealth } from "./seat-health";

export type Layout = WorkstationLayout;

export const EMPTY_LAYOUT: Layout = {
  areas: [],
  positions: [],
  device_groups: [],
};

/** Largest grid dimension the editor accepts. A client limit, not a server rule. */
export const MAX_DIMENSION = 200;

/** Sentinel for the "Not placed" bucket; area names cannot hold control chars. */
export const NOT_PLACED = "\u0000not-placed";

/** Tolerant read of the layout response; anything malformed counts as empty. */
export function normalizeLayout(raw: unknown): Layout {
  if (!raw || typeof raw !== "object") return EMPTY_LAYOUT;
  const value = raw as Partial<Layout>;
  return {
    areas: Array.isArray(value.areas) ? value.areas : [],
    positions: Array.isArray(value.positions) ? value.positions : [],
    device_groups: Array.isArray(value.device_groups)
      ? value.device_groups
      : [],
  };
}

export function hasAreas(layout: Layout) {
  return layout.areas.length > 0;
}

/** Mirrors the server `valid_name`. */
export function validName(name: string) {
  return (
    name.length > 0 &&
    new TextEncoder().encode(name).length <= 128 &&
    name.trim() === name &&
    !/\p{Cc}/u.test(name)
  );
}

export type LayoutContext = {
  seats: readonly { seat_id: string; seat_code: string }[];
  devices: readonly { device_id: string; machine_hardware_id: string }[];
};

export type LayoutSection = "areas" | "positions" | "groups";

export type LayoutError = {
  section: LayoutSection;
  /** 1-based line in that section's text; the header is line 1. */
  line: number;
  message: string;
};

export type LayoutTexts = Record<LayoutSection, string>;

export const layoutHeaders: Record<LayoutSection, string[]> = {
  areas: ["name", "rows", "columns"],
  positions: ["seat_code", "area", "row", "column"],
  groups: ["group", "device"],
};

type Record_ = { line: number; fields: string[] };

/** Small RFC 4180 reader: quoted fields, doubled quotes, CRLF or LF. */
export function parseCsv(text: string): {
  records: Record_[];
  unterminatedLine: number | null;
} {
  const records: Record_[] = [];
  let fields: string[] = [];
  let field = "";
  let quoted = false;
  let wasQuoted = false;
  let line = 1;
  let startLine = 1;
  const flush = () => {
    fields.push(field);
    if (!(fields.length === 1 && fields[0] === "" && !wasQuoted))
      records.push({ line: startLine, fields });
    fields = [];
    field = "";
    wasQuoted = false;
  };
  for (let i = 0; i < text.length; i += 1) {
    const char = text[i];
    if (quoted) {
      if (char === '"' && text[i + 1] === '"') {
        field += '"';
        i += 1;
      } else if (char === '"') quoted = false;
      else {
        if (char === "\n") line += 1;
        field += char;
      }
    } else if (char === '"' && field === "") {
      quoted = true;
      wasQuoted = true;
    } else if (char === ",") {
      fields.push(field);
      field = "";
    } else if (char === "\n") {
      flush();
      line += 1;
      startLine = line;
    } else if (char !== "\r") field += char;
  }
  if (quoted) return { records, unterminatedLine: startLine };
  if (field !== "" || fields.length || wasQuoted) flush();
  return { records, unterminatedLine: null };
}

function csvField(value: string) {
  return /[",\r\n]/.test(value) ? `"${value.replaceAll('"', '""')}"` : value;
}

function csvLine(fields: readonly (string | number)[]) {
  return fields.map((field) => csvField(String(field))).join(",");
}

/** Render the current layout as the editor's three CSV texts. */
export function formatLayoutCsv(
  layout: Layout,
  context: LayoutContext,
): LayoutTexts {
  const codeById = new Map(context.seats.map((s) => [s.seat_id, s.seat_code]));
  const hardwareById = new Map(
    context.devices.map((d) => [d.device_id, d.machine_hardware_id]),
  );
  const body = (section: LayoutSection, rows: (string | number)[][]) =>
    [layoutHeaders[section], ...rows].map(csvLine).join("\n");
  return {
    areas: body(
      "areas",
      layout.areas.map((a) => [a.name, a.rows, a.columns]),
    ),
    positions: body(
      "positions",
      layout.positions.map((p) => [
        codeById.get(p.seat_id) ?? p.seat_id,
        p.area,
        p.row,
        p.column,
      ]),
    ),
    groups: body(
      "groups",
      layout.device_groups.flatMap((g) =>
        g.device_ids.length
          ? g.device_ids.map((id) => [g.name, hardwareById.get(id) ?? id])
          : [[g.name, ""]],
      ),
    ),
  };
}

export type LayoutSummary = {
  areas: number;
  placed: number;
  totalSeats: number;
  groups: number;
  devices: number;
};

export type LayoutDraft = {
  layout: Layout;
  errors: LayoutError[];
  /** Group rows whose device matched no known hardware or device id. */
  unresolved: { line: number; value: string }[];
  summary: LayoutSummary;
};

function positiveInt(value: string): number | null {
  return /^\d+$/.test(value) && Number(value) >= 1 && Number(value) <= 2 ** 32
    ? Number(value)
    : null;
}

/**
 * Parse and validate the three CSV texts, mirroring the server rules with
 * row-numbered messages. The returned layout holds only valid rows; it may be
 * sent only when `errors` is empty.
 */
export function parseLayoutDraft(
  texts: LayoutTexts,
  context: LayoutContext,
): LayoutDraft {
  const errors: LayoutError[] = [];
  const fail = (section: LayoutSection, line: number, message: string) =>
    errors.push({ section, line, message });
  const seatByCode = new Map(
    context.seats.map((s) => [s.seat_code, s.seat_id]),
  );
  const deviceByKey = new Map<string, string>();
  for (const d of context.devices) {
    deviceByKey.set(d.machine_hardware_id, d.device_id);
    deviceByKey.set(d.device_id, d.device_id);
  }

  const read = (section: LayoutSection) => {
    const { records, unterminatedLine } = parseCsv(texts[section]);
    if (unterminatedLine !== null)
      fail(section, unterminatedLine, "Unterminated quoted field.");
    const header = layoutHeaders[section];
    const first = records[0];
    if (
      first &&
      first.fields.map((f) => f.trim().toLowerCase()).join(",") ===
        header.join(",")
    )
      records.shift();
    else if (first)
      fail(section, first.line, `Expected header ${header.join(",")}.`);
    return records.filter((record) => {
      if (record.fields.length === header.length) return true;
      fail(
        section,
        record.line,
        `Expected ${header.length} fields, found ${record.fields.length}.`,
      );
      return false;
    });
  };

  const areas = new Map<string, Layout["areas"][number]>();
  for (const { line, fields } of read("areas")) {
    const [name, rawRows, rawColumns] = fields;
    const rows = positiveInt(rawRows.trim());
    const columns = positiveInt(rawColumns.trim());
    if (!validName(name))
      fail(
        "areas",
        line,
        "Area name must be 1-128 bytes with no leading or trailing space or control characters.",
      );
    else if (areas.has(name)) fail("areas", line, `Duplicate area "${name}".`);
    else if (rows === null || columns === null)
      fail(
        "areas",
        line,
        "Rows and columns must be whole numbers of 1 or more.",
      );
    else if (rows > MAX_DIMENSION || columns > MAX_DIMENSION)
      fail("areas", line, `Rows and columns are limited to ${MAX_DIMENSION}.`);
    else areas.set(name, { name, rows, columns });
  }

  const positions: Layout["positions"] = [];
  const placed = new Set<string>();
  const cells = new Map<string, string>();
  for (const { line, fields } of read("positions")) {
    const code = fields[0].trim();
    const areaName = fields[1];
    const row = positiveInt(fields[2].trim());
    const column = positiveInt(fields[3].trim());
    const seatId = seatByCode.get(code);
    const area = areas.get(areaName);
    if (seatId === undefined)
      fail("positions", line, `Unknown seat "${code}".`);
    else if (!area) fail("positions", line, `Unknown area "${areaName}".`);
    else if (row === null || column === null)
      fail(
        "positions",
        line,
        "Row and column must be whole numbers of 1 or more.",
      );
    else if (row > area.rows || column > area.columns)
      fail(
        "positions",
        line,
        `Row ${row}, column ${column} is outside area "${area.name}" (${area.rows} rows, ${area.columns} columns).`,
      );
    else if (placed.has(seatId))
      fail("positions", line, `Seat ${code} is placed more than once.`);
    else {
      const cell = `${area.name}\u0000${row}\u0000${column}`;
      const other = cells.get(cell);
      if (other !== undefined)
        fail(
          "positions",
          line,
          `Cell row ${row}, column ${column} in "${area.name}" already holds seat ${other}.`,
        );
      else {
        placed.add(seatId);
        cells.set(cell, code);
        positions.push({ seat_id: seatId, area: area.name, row, column });
      }
    }
  }

  const groups = new Map<string, Set<string>>();
  const unresolved: LayoutDraft["unresolved"] = [];
  for (const { line, fields } of read("groups")) {
    const name = fields[0];
    const value = fields[1].trim();
    if (!validName(name)) {
      fail(
        "groups",
        line,
        "Group name must be 1-128 bytes with no leading or trailing space or control characters.",
      );
      continue;
    }
    const members = groups.get(name) ?? new Set<string>();
    groups.set(name, members);
    if (value === "") continue;
    const id = deviceByKey.get(value);
    if (id === undefined) {
      unresolved.push({ line, value });
      fail("groups", line, `Unknown device "${value}".`);
    } else if (members.has(id))
      fail("groups", line, `Device "${value}" is already in group "${name}".`);
    else members.add(id);
  }

  const layout: Layout = {
    areas: [...areas.values()],
    positions,
    device_groups: [...groups].map(([name, ids]) => ({
      name,
      device_ids: [...ids],
    })),
  };
  errors.sort((a, b) => a.section.localeCompare(b.section) || a.line - b.line);
  return {
    layout,
    errors,
    unresolved,
    summary: {
      areas: layout.areas.length,
      placed: positions.length,
      totalSeats: context.seats.length,
      groups: layout.device_groups.length,
      devices: new Set(layout.device_groups.flatMap((g) => g.device_ids)).size,
    },
  };
}

/** Seat code prefix used to group seats when no physical layout exists. */
export function prefixOf(seatCode: string) {
  return /^[A-Za-z]+/.exec(seatCode)?.[0].toUpperCase() ?? "#";
}

export type PlacedSeat<S> = { seat: S; row: number; column: number };

export type AreaGrid<S> = {
  name: string;
  rows: number;
  columns: number;
  /** Placed seats only, sorted by row then column; empty cells are not stored. */
  seats: PlacedSeat<S>[];
  seatCount: number;
};

export type SeatPlacement = { area: string; row: number; column: number };

/** Seat id to its position; positions in unknown areas or out of bounds are ignored. */
export function placementBySeat(layout: Layout) {
  const areas = new Map(layout.areas.map((a) => [a.name, a]));
  const map = new Map<string, SeatPlacement>();
  for (const p of layout.positions) {
    const area = areas.get(p.area);
    if (
      area &&
      p.row >= 1 &&
      p.row <= area.rows &&
      p.column >= 1 &&
      p.column <= area.columns
    )
      map.set(p.seat_id, { area: p.area, row: p.row, column: p.column });
  }
  return map;
}

/**
 * Per-area placed-seat lists for the given seats plus the seats without a
 * position. Never allocates rows by columns storage, so a huge sparse area
 * costs only its seats.
 */
export function buildAreaGrids<S extends { seat_id: string }>(
  layout: Layout,
  seats: readonly S[],
): { areas: AreaGrid<S>[]; notPlaced: S[] } {
  const placement = placementBySeat(layout);
  const grids = new Map<string, AreaGrid<S>>(
    layout.areas.map((a) => [
      a.name,
      {
        name: a.name,
        rows: a.rows,
        columns: a.columns,
        seats: [],
        seatCount: 0,
      },
    ]),
  );
  const notPlaced: S[] = [];
  for (const seat of seats) {
    const at = placement.get(seat.seat_id);
    if (!at) {
      notPlaced.push(seat);
      continue;
    }
    const grid = grids.get(at.area)!;
    grid.seats.push({ seat, row: at.row, column: at.column });
    grid.seatCount += 1;
  }
  for (const grid of grids.values())
    grid.seats.sort((a, b) => a.row - b.row || a.column - b.column);
  return { areas: [...grids.values()], notPlaced };
}

export type GroupSelection = {
  /** Distinct devices across the selected groups; a shared device counts once. */
  deviceIds: Set<string>;
  /** Seats that currently hold one of those devices. */
  seatIds: Set<string>;
  /** Group devices that hold no seat (unbound or spare). */
  notOnSeat: string[];
};

export function resolveGroups(
  layout: Layout,
  selected: ReadonlySet<string>,
  bindings: readonly BindingResponse[],
): GroupSelection {
  const seatByDevice = new Map(bindings.map((b) => [b.device_id, b.seat_id]));
  const deviceIds = new Set<string>();
  for (const group of layout.device_groups)
    if (selected.has(group.name))
      for (const id of group.device_ids) deviceIds.add(id);
  const seatIds = new Set<string>();
  const notOnSeat: string[] = [];
  for (const id of deviceIds) {
    const seat = seatByDevice.get(id);
    if (seat === undefined) notOnSeat.push(id);
    else seatIds.add(seat);
  }
  return { deviceIds, seatIds, notOnSeat };
}

export type ViewBy = "binding" | "connection" | "desktop";

export const viewByOptions: { value: ViewBy; label: string }[] = [
  { value: "binding", label: "Binding" },
  { value: "connection", label: "Connection" },
  { value: "desktop", label: "Desktop" },
];

export type SeatViewState = {
  label: string;
  tone: Tone;
  /** Icon key understood by StatusIcon. */
  icon:
    | "linked"
    | "unlinked"
    | "wifi"
    | "wifiOff"
    | "clock"
    | "check"
    | "unknown"
    | "drift";
};

/**
 * What a map cell shows for the chosen "view by". Everything derives from the
 * W01 classification; contest readiness is the device's fresh report only.
 */
export function seatViewState(
  view: ViewBy,
  bound: boolean,
  health: SeatHealth | null,
): SeatViewState {
  const unknown: SeatViewState = {
    label: "Unknown",
    tone: "muted",
    icon: "unknown",
  };
  if (view === "binding") {
    if (!bound) return { label: "Unbound", tone: "warning", icon: "unlinked" };
    if (!health) return { label: "Bound", tone: "success", icon: "linked" };
    if (!health.device || health.device.state !== "enabled")
      return { label: "Device unavailable", tone: "danger", icon: "drift" };
    return { label: "Bound", tone: "success", icon: "linked" };
  }
  if (!health) return unknown;
  if (view === "desktop") {
    if (health.contest === "ready")
      return { label: "Contest ready", tone: "success", icon: "check" };
    if (health.contest === "not_ready")
      return { label: "Not ready", tone: "warning", icon: "drift" };
    return { label: "No current report", tone: "muted", icon: "unknown" };
  }
  if (!health.device)
    return bound
      ? unknown
      : { label: "No device", tone: "muted", icon: "unlinked" };
  switch (health.device.convergence.connection_state) {
    case "active":
      return { label: "Online", tone: "success", icon: "wifi" };
    case "awaiting_fresh_state":
      return { label: "Awaiting report", tone: "warning", icon: "clock" };
    case "offline":
      return { label: "Offline", tone: "danger", icon: "wifiOff" };
  }
}
