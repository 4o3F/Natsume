import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router";
import {
  CircleCheck,
  CircleHelp,
  CircleX,
  Clock3,
  LayoutGrid,
  List,
  Pencil,
  ArrowRightLeft,
  Package,
  PackageCheck,
  RefreshCw,
  Search,
  TriangleAlert,
  Unlink,
  Users,
  WifiOff,
} from "lucide-react";

import { useSessionScope } from "@/auth/session-context";
import { unwrap } from "@/api/errors";
import type {
  AccountResponse_Serialize as AccountResponse,
  BindingResponse,
  DeviceResponse_Serialize as DeviceResponse,
  SeatResponse,
} from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { DataTable, type DataTableColumnDef } from "@/components/data-table";
import { DataState } from "@/components/data-state";
import {
  CheckboxFilter,
  CheckboxFilterOption,
} from "@/components/checkbox-filter";
import { RefreshCountdown, StatusIcon } from "@/components/device-status";
import { tones, type Tone } from "@/components/device-status-style";
import { PageHeader } from "@/components/page-header";
import { StatGrid, StatTile } from "@/components/stat-tile";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { InputGroup } from "@/components/ui/input";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip";
import { TeamName, TeamSchool, type Team } from "@/components/roster-team";
import {
  browserOffsetMinutes,
  formatOffset,
  formatTimestamp,
} from "@/lib/time";
import { cn } from "@/lib/utils";
import {
  classifySeats,
  countBy,
  type ContestReadiness,
  type HealthCategory,
  type SeatHealth,
} from "./seat-health";
import { countEnvironments } from "./environment";
import {
  NOT_PLACED,
  buildAreaGrids,
  hasAreas,
  placementBySeat,
  resolveGroups,
  seatViewState,
  viewByOptions,
  type SeatPlacement,
  type ViewBy,
} from "./layout";
import { LayoutEditor } from "./layout-editor";
import { AreaMap, PrefixMap } from "./layout-views";
import { useLayout } from "./use-layout";
import { countSpares } from "./spares";
import { useReplacementFlow } from "./use-replacement-flow";
import { useEnvironments } from "./use-environments";
import { useSpares } from "./use-spares";
import { Button } from "@/components/ui/button";

type Account = AccountResponse;
type Binding = BindingResponse;
type SeatFacts = SeatResponse;
type Device = DeviceResponse;
type Seat = SeatFacts & {
  team?: Team | null;
  bound: boolean;
  /** Physical position, or null when the seat is not placed. */
  placement: SeatPlacement | null;
  /** Null while the device list has not loaded. */
  health: SeatHealth | null;
};

const healthTiles: {
  category: HealthCategory;
  label: string;
  icon: typeof Unlink;
  badgeIcon: "unlinked" | "wifiOff" | "drift" | "clock" | "sync" | "check";
  tone: Tone;
}[] = [
  {
    category: "unbound",
    label: "Need a device",
    icon: Unlink,
    badgeIcon: "unlinked",
    tone: "warning",
  },
  {
    category: "unavailable",
    label: "Device unavailable",
    icon: WifiOff,
    badgeIcon: "wifiOff",
    tone: "danger",
  },
  {
    category: "awaiting",
    label: "Awaiting report",
    icon: Clock3,
    badgeIcon: "clock",
    tone: "warning",
  },
  {
    category: "in_progress",
    label: "In progress",
    icon: RefreshCw,
    badgeIcon: "sync",
    tone: "info",
  },
  {
    category: "problem",
    label: "Problem",
    icon: TriangleAlert,
    badgeIcon: "drift",
    tone: "danger",
  },
  {
    category: "target_met",
    label: "Target met",
    icon: CircleCheck,
    badgeIcon: "check",
    tone: "success",
  },
];
const healthLabels = Object.fromEntries(
  healthTiles.map((tile) => [tile.category, tile.label]),
) as Record<HealthCategory, string>;

const contestTiles: {
  value: ContestReadiness;
  label: string;
  icon: typeof Unlink;
  tone: Tone;
}[] = [
  { value: "ready", label: "Ready", icon: CircleCheck, tone: "success" },
  { value: "not_ready", label: "Not ready", icon: CircleX, tone: "warning" },
  {
    value: "unknown",
    label: "No current report",
    icon: CircleHelp,
    tone: "muted",
  },
];
const contestLabels = Object.fromEntries(
  contestTiles.map((tile) => [tile.value, tile.label]),
) as Record<ContestReadiness, string>;

function formatUpdated(ms: number) {
  return formatTimestamp(ms, browserOffsetMinutes(ms));
}

const columns: DataTableColumnDef<Seat>[] = [
  {
    accessorKey: "seat_code",
    header: "Seat",
    enableSorting: true,
    cell: ({ row }) => (
      <span className="font-mono text-sm font-semibold">
        {row.original.seat_code}
      </span>
    ),
  },
  {
    accessorKey: "bound",
    header: "Binding",
    cell: ({ row }) => (
      <span className="flex items-center gap-1.5">
        <StatusIcon
          icon={row.original.bound ? "linked" : "unlinked"}
          tone={row.original.bound ? tones.success.text : tones.warning.text}
          label={row.original.bound ? "Binding: bound" : "Binding: unbound"}
          className="size-4"
        />
        {row.original.bound ? "Bound" : "Unbound"}
      </span>
    ),
  },
  {
    id: "team",
    header: "Team",
    cell: ({ row }) => <TeamName team={row.original.team} />,
  },
  {
    id: "school",
    header: "School",
    cell: ({ row }) => <TeamSchool team={row.original.team} />,
  },
  {
    id: "health",
    header: "Health",
    cell: ({ row }) => {
      const health = row.original.health;
      if (!health)
        return <span className="text-muted-foreground">Unknown</span>;
      const tile = healthTiles.find(
        (item) => item.category === health.category,
      )!;
      return (
        <span className="flex items-center gap-1.5 whitespace-nowrap">
          <StatusIcon
            icon={tile.badgeIcon}
            tone={tones[tile.tone].text}
            label={`Health: ${tile.label}`}
            className="size-4"
          />
          {tile.label}
        </span>
      );
    },
  },
  {
    id: "device",
    header: "Device",
    cell: ({ row }) => {
      const device = row.original.health?.device;
      if (!device)
        return (
          <span className="text-muted-foreground">
            {row.original.bound ? "Record unavailable" : "None"}
          </span>
        );
      return (
        <span className="flex items-center gap-1.5">
          <code
            className="font-mono text-xs"
            title={device.machine_hardware_id}
          >
            {device.machine_hardware_id.length > 12
              ? `${device.machine_hardware_id.slice(0, 12)}…`
              : device.machine_hardware_id}
          </code>
          {device.state !== "enabled" && (
            <Badge
              variant={device.state === "disabled" ? "muted" : "destructive"}
            >
              {device.state === "disabled" ? "Disabled" : "Revoked"}
            </Badge>
          )}
        </span>
      );
    },
  },
  {
    id: "reasons",
    header: "Reasons",
    cell: ({ row }) => {
      const health = row.original.health;
      if (!health)
        return <span className="text-muted-foreground">Unknown</span>;
      if (!health.reasons.length)
        return (
          <span className="text-muted-foreground">Current target met</span>
        );
      return (
        <ul className="min-w-40 space-y-0.5 text-xs">
          {health.reasons.map((reason) => (
            <li key={`${reason.kind}-${reason.label}`}>{reason.label}</li>
          ))}
        </ul>
      );
    },
  },
  {
    id: "contest",
    header: "Contest desktop",
    cell: ({ row }) => {
      const health = row.original.health;
      if (!health)
        return <span className="text-muted-foreground">Unknown</span>;
      return (
        <span
          className={cn(
            "whitespace-nowrap",
            health.contest === "unknown" && "text-muted-foreground",
          )}
        >
          {contestLabels[health.contest]}
        </span>
      );
    },
  },
  {
    id: "updated",
    header: "Updated",
    cell: ({ row }) => {
      const health = row.original.health;
      if (!health)
        return <span className="text-muted-foreground">Unknown</span>;
      return health.updatedAt === null ? (
        <span className="whitespace-nowrap text-muted-foreground">
          No current report
        </span>
      ) : (
        <time
          className="font-mono text-xs whitespace-nowrap"
          dateTime={new Date(health.updatedAt).toISOString()}
          title={formatOffset(browserOffsetMinutes(health.updatedAt))}
        >
          {formatUpdated(health.updatedAt)}
        </time>
      );
    },
  },
  {
    accessorKey: "seat_id",
    header: "Seat ID",
    cell: ({ row }) => (
      <code
        className="font-mono text-xs text-muted-foreground"
        title={row.original.seat_id}
      >
        {row.original.seat_id.length > 8
          ? `${row.original.seat_id.slice(0, 8)}…`
          : row.original.seat_id}
      </code>
    ),
  },
];

const areaColumn: DataTableColumnDef<Seat> = {
  id: "area",
  header: "Area",
  cell: ({ row }) => {
    const at = row.original.placement;
    return at ? (
      <span className="whitespace-nowrap">
        {at.area}{" "}
        <span className="text-xs text-muted-foreground">
          row {at.row}, column {at.column}
        </span>
      </span>
    ) : (
      <span className="text-muted-foreground">Not placed</span>
    );
  },
};

const viewTone: Record<Tone, string> = {
  success: "border-success/30 bg-success-subtle/60 hover:border-success/60",
  warning:
    "border-dashed border-warning/50 bg-warning-subtle/60 hover:border-warning",
  danger: "border-destructive/40 bg-destructive/10 hover:border-destructive",
  info: "border-info/40 bg-info/10 hover:border-info",
  muted: "border-border bg-muted/40 hover:border-border-strong",
};

export function SeatsPage() {
  const { api, identity } = useSessionScope();
  const isAdmin = identity?.role === "admin";
  const replacement = useReplacementFlow();
  const startReplacement = replacement.start;
  const [view, setView] = useState<"map" | "list">("map");
  const [search, setSearch] = useState("");
  const [bindingFilter, setBindingFilter] = useState({
    bound: true,
    unbound: true,
  });
  const [viewBy, setViewBy] = useState<ViewBy>("binding");
  const [hiddenAreas, setHiddenAreas] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const [selectedGroups, setSelectedGroups] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const [editing, setEditing] = useState(false);
  const [healthFilter, setHealthFilter] = useState<HealthCategory | null>(null);
  const [contestFilter, setContestFilter] = useState<ContestReadiness | null>(
    null,
  );
  const seats = useQuery({
    queryKey: ["seats"],
    queryFn: async () => unwrap<SeatFacts[]>(await api.listSeats()),
    refetchInterval: LIST_POLL_MS,
  });

  const accounts = useQuery({
    queryKey: ["accounts"],
    queryFn: async () => unwrap<Account[]>(await api.listAccounts()),
    refetchInterval: LIST_POLL_MS,
  });
  const bindings = useQuery({
    queryKey: ["bindings"],
    queryFn: async () => unwrap<Binding[]>(await api.listBindings()),
    refetchInterval: LIST_POLL_MS,
  });
  const devices = useQuery({
    queryKey: ["devices", "all"],
    queryFn: async ({ signal }) =>
      unwrap<Device[]>(await api.listDevices(undefined, { signal })),
    refetchInterval: LIST_POLL_MS,
  });
  const layoutState = useLayout();
  const layout = layoutState.layout;
  const placements = useMemo(() => placementBySeat(layout), [layout]);
  const spareList = useSpares();
  const spareCounts = spareList.spares ? countSpares(spareList.spares) : null;
  const environments = useEnvironments();
  // Enabled devices that hold a seat; spares are not seats.
  const environmentCounts =
    environments.byId && devices.data
      ? countEnvironments(
          devices.data
            .filter(
              (device) =>
                device.state === "enabled" &&
                device.convergence.binding.target?.state === "bound",
            )
            .map((device) => device.device_id),
          environments.byId,
        )
      : null;
  const rows = useMemo(() => {
    const teams = new Map(
      accounts.data?.flatMap((account) =>
        account.team ? [[account.team.seat_id, account.team] as const] : [],
      ),
    );
    const boundSeats = new Set(
      bindings.data?.map((binding) => binding.seat_id),
    );
    const health =
      seats.data && bindings.data && devices.data
        ? new Map(
            classifySeats(seats.data, bindings.data, devices.data).map(
              (item) => [item.seat.seat_id, item] as const,
            ),
          )
        : null;
    return (
      seats.data?.map((seat) => ({
        ...seat,
        team: teams.get(seat.seat_id),
        bound: boundSeats.has(seat.seat_id),
        placement: placements.get(seat.seat_id) ?? null,
        health: health?.get(seat.seat_id) ?? null,
      })) ?? []
    );
  }, [seats.data, accounts.data, bindings.data, devices.data, placements]);
  const healthCounts = useMemo(
    () =>
      countBy(
        rows.flatMap((seat) => (seat.health ? [seat.health.category] : [])),
      ),
    [rows],
  );
  const contestCounts = useMemo(
    () =>
      countBy(
        rows.flatMap((seat) => (seat.health ? [seat.health.contest] : [])),
      ),
    [rows],
  );
  const query = search.trim().toLowerCase();
  const groupSelection = useMemo(
    () =>
      selectedGroups.size && bindings.data
        ? resolveGroups(layout, selectedGroups, bindings.data)
        : null,
    [layout, selectedGroups, bindings.data],
  );
  const visibleRows = rows.filter(
    (seat) =>
      !hiddenAreas.has(seat.placement?.area ?? NOT_PLACED) &&
      (!groupSelection || groupSelection.seatIds.has(seat.seat_id)) &&
      (seat.bound ? bindingFilter.bound : bindingFilter.unbound) &&
      (!healthFilter || seat.health?.category === healthFilter) &&
      (!contestFilter || seat.health?.contest === contestFilter) &&
      (!query ||
        [
          seat.seat_code,
          seat.team?.team_name_zh,
          seat.team?.team_name_en,
          seat.team?.school_name_zh,
          seat.team?.school_name_en,
        ].some((value) => value?.toLowerCase().includes(query))),
  );
  const areasConfigured = hasAreas(layout);
  const grids = useMemo(
    () =>
      view === "map" && areasConfigured
        ? buildAreaGrids(layout, visibleRows)
        : null,
    [view, areasConfigured, layout, visibleRows],
  );
  const baseColumns = useMemo(
    () =>
      areasConfigured ? [columns[0], areaColumn, ...columns.slice(1)] : columns,
    [areasConfigured],
  );
  const seatColumns = useMemo(() => {
    if (!isAdmin) return baseColumns;
    const actions: DataTableColumnDef<Seat> = {
      id: "actions",
      header: () => <span className="sr-only">Actions</span>,
      cell: ({ row }) => {
        const deviceId = bindings.data?.find(
          (binding) => binding.seat_id === row.original.seat_id,
        )?.device_id;
        return deviceId ? (
          <div className="flex justify-end">
            <Button
              type="button"
              variant="outline"
              size="sm"
              aria-label={`Replace device on seat ${row.original.seat_code}`}
              onClick={(event) => {
                event.stopPropagation();
                startReplacement(deviceId);
              }}
            >
              <ArrowRightLeft aria-hidden="true" />
              Replace
            </Button>
          </div>
        ) : null;
      },
    };
    return [...baseColumns, actions];
  }, [isAdmin, baseColumns, bindings.data, startReplacement]);
  const queries = [seats, accounts, bindings, devices];
  const failedWithData = queries.filter((query) => query.isError && query.data);
  const lastGood = Math.min(
    ...queries.flatMap((query) => (query.data ? [query.dataUpdatedAt] : [])),
  );
  const devicesUnavailable = !devices.data && devices.isError;
  const healthReady = rows.length > 0 && rows.every((seat) => seat.health);
  const toggleHealth = (category: HealthCategory) => {
    setHealthFilter(healthFilter === category ? null : category);
    setView("list");
  };
  const toggleContest = (value: ContestReadiness) => {
    setContestFilter(contestFilter === value ? null : value);
    setView("list");
  };
  const tileValue = (count: number | undefined) =>
    healthReady ? (count ?? 0) : "—";
  const tileTone = (tone: Tone, count: number | undefined): Tone =>
    count ? tone : "muted";
  const boundCount = rows.filter((seat) => seat.bound).length;
  const withTeam = rows.filter((seat) => seat.team).length;
  const coverage = rows.length
    ? Math.round((boundCount / rows.length) * 100)
    : 0;

  return (
    <div className="min-w-0 space-y-6">
      <PageHeader
        title="Seats"
        description="Seat map, team assignments, and seats that still need a device."
        actions={
          <RefreshCountdown
            resource="seat"
            updatedAt={Math.min(
              ...queries.map((query) =>
                Math.max(query.dataUpdatedAt, query.errorUpdatedAt),
              ),
            )}
            isFetching={queries.some((query) => query.isFetching)}
            isPaused={queries.some((query) => query.isPaused)}
            isError={queries.some((query) => query.isError)}
            onRefresh={() => queries.forEach((query) => void query.refetch())}
          />
        }
      />

      {failedWithData.length > 0 && (
        <Alert variant="warning">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Refresh failed</AlertTitle>
          <AlertDescription>
            Values shown are from the last successful refresh at{" "}
            {formatUpdated(lastGood)}.
          </AlertDescription>
        </Alert>
      )}
      {isAdmin && replacement.notice}
      {isAdmin && replacement.dialog}
      {editing && seats.data && devices.data && (
        <LayoutEditor
          layout={layout}
          context={{ seats: seats.data, devices: devices.data }}
          onClose={() => setEditing(false)}
        />
      )}
      {devicesUnavailable && (
        <Alert variant="destructive">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Device state unavailable</AlertTitle>
          <AlertDescription>
            Seat health and contest desktop readiness cannot be shown until
            devices load.
          </AlertDescription>
        </Alert>
      )}

      <section aria-label="Seat health" className="space-y-2">
        <h2 className="text-sm font-semibold">Seat health</h2>
        <StatGrid>
          {healthTiles.map((tile) => {
            const count = healthCounts.get(tile.category);
            const Icon = tile.icon;
            return (
              <StatTile
                key={tile.category}
                label={tile.label}
                value={tileValue(count)}
                hint={`of ${rows.length} seats`}
                tone={tileTone(tile.tone, count)}
                icon={<Icon aria-hidden="true" />}
                active={healthFilter === tile.category}
                onClick={() => toggleHealth(tile.category)}
              />
            );
          })}
        </StatGrid>
      </section>

      <section aria-label="Contest desktop" className="space-y-2">
        <h2 className="text-sm font-semibold">Contest desktop</h2>
        <StatGrid>
          {contestTiles.map((tile) => {
            const count = contestCounts.get(tile.value);
            const Icon = tile.icon;
            return (
              <StatTile
                key={tile.value}
                label={tile.label}
                value={tileValue(count)}
                hint={`of ${rows.length} seats`}
                tone={tileTone(tile.tone, count)}
                icon={<Icon aria-hidden="true" />}
                active={contestFilter === tile.value}
                onClick={() => toggleContest(tile.value)}
              />
            );
          })}
          <StatTile
            label="With roster team"
            value={withTeam}
            icon={<Users aria-hidden="true" />}
            hint={`of ${rows.length}`}
          />
          <div className="col-span-2 flex flex-col justify-center gap-3 border bg-card px-4 py-4">
            <div className="flex items-baseline justify-between">
              <span className="text-caption text-muted-foreground">
                Binding coverage
              </span>
              <span className="text-headline font-light tabular-nums">
                {coverage}%
              </span>
            </div>
            <div
              role="progressbar"
              aria-label="Binding coverage"
              aria-valuenow={coverage}
              aria-valuemin={0}
              aria-valuemax={100}
              className="h-1 overflow-hidden bg-surface-2"
            >
              <div
                className="h-full bg-success transition-[width] duration-500"
                style={{ width: `${coverage}%` }}
              />
            </div>
          </div>
        </StatGrid>
        <p className="text-xs text-muted-foreground">
          Contest desktop readiness is the device&apos;s last fresh report.
          Gateway or runtime convergence does not confirm a DOMjudge login.
        </p>
      </section>

      <section aria-label="Spares" className="space-y-2">
        <h2 className="text-sm font-semibold">Spares</h2>
        <StatGrid>
          <StatTile
            label="Ready"
            value={spareCounts ? spareCounts.ready : "Unknown"}
            hint={spareCounts && `of ${spareCounts.total} spares`}
            tone={spareCounts?.ready ? "success" : "muted"}
            icon={<PackageCheck aria-hidden="true" />}
          />
          <StatTile
            label="Not ready"
            value={spareCounts ? spareCounts.notReady : "Unknown"}
            tone={spareCounts?.notReady ? "warning" : "muted"}
            icon={<TriangleAlert aria-hidden="true" />}
          />
          <StatTile
            label="Total"
            value={spareCounts ? spareCounts.total : "Unknown"}
            icon={<Package aria-hidden="true" />}
          />
        </StatGrid>
        <p className="text-xs text-muted-foreground">
          Spares are not seats and are not part of the seat counts above.
          {spareList.failed && " The spare list failed to load."}
          {spareList.stale &&
            " The spare list failed to refresh; counts may be out of date."}{" "}
          <Link to="/devices?spares=1" className="underline">
            View spares in Devices
          </Link>
        </p>
      </section>

      <section aria-label="Environment" className="space-y-2">
        <h2 className="text-sm font-semibold">Environment</h2>
        <StatGrid>
          <StatTile
            label="Env differs"
            value={
              environmentCounts && environments.baseline
                ? environmentCounts.different
                : environments.failed
                  ? "Unknown"
                  : "—"
            }
            hint={
              environments.baseline
                ? "seat devices"
                : environments.failed
                  ? "Not loaded"
                  : environments.byId
                    ? "No baseline"
                    : undefined
            }
            tone={environmentCounts?.different ? "warning" : "muted"}
            icon={<TriangleAlert aria-hidden="true" />}
          />
          <StatTile
            label="Env unknown"
            value={
              environmentCounts && environments.baseline
                ? environmentCounts.unknown
                : "—"
            }
            hint={environments.baseline ? "seat devices" : undefined}
            tone={environmentCounts?.unknown ? "info" : "muted"}
            icon={<PackageCheck aria-hidden="true" />}
          />
        </StatGrid>
        <p className="text-xs text-muted-foreground">
          Compares client and Home template versions for enabled devices bound
          to a seat. It does not change seat health.
          {environments.stale &&
            " The environment data failed to refresh; counts may be out of date."}{" "}
          <Link to="/devices?environment=different" className="underline">
            View differing devices
          </Link>
        </p>
      </section>

      <section aria-label="Seat list" className="space-y-3">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <InputGroup
            type="search"
            aria-label="Search seats"
            placeholder="Seat, team, or school"
            icon={<Search aria-hidden="true" />}
            className="w-full sm:w-64"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
          <CheckboxFilter label="Binding">
            {(["bound", "unbound"] as const).map((state) => (
              <CheckboxFilterOption
                key={state}
                label={state === "bound" ? "Bound" : "Unbound"}
                count={
                  state === "bound" ? boundCount : rows.length - boundCount
                }
                checked={bindingFilter[state]}
                onCheckedChange={(checked) =>
                  setBindingFilter({ ...bindingFilter, [state]: checked })
                }
              />
            ))}
          </CheckboxFilter>
          {areasConfigured && (
            <CheckboxFilter label="Area">
              {[...layout.areas.map((a) => a.name), NOT_PLACED].map((name) => (
                <CheckboxFilterOption
                  key={name}
                  label={name === NOT_PLACED ? "Not placed" : name}
                  count={
                    rows.filter(
                      (seat) => (seat.placement?.area ?? NOT_PLACED) === name,
                    ).length
                  }
                  checked={!hiddenAreas.has(name)}
                  onCheckedChange={(checked) => {
                    const next = new Set(hiddenAreas);
                    if (checked) next.delete(name);
                    else next.add(name);
                    setHiddenAreas(next);
                  }}
                />
              ))}
            </CheckboxFilter>
          )}
          {layout.device_groups.length > 0 && (
            <CheckboxFilter label="Device group">
              {layout.device_groups.map((group) => (
                <CheckboxFilterOption
                  key={group.name}
                  label={group.name}
                  count={group.device_ids.length}
                  checked={selectedGroups.has(group.name)}
                  onCheckedChange={(checked) => {
                    const next = new Set(selectedGroups);
                    if (checked) next.add(group.name);
                    else next.delete(group.name);
                    setSelectedGroups(next);
                  }}
                />
              ))}
            </CheckboxFilter>
          )}
          <ToggleGroup
            type="single"
            value={viewBy}
            onValueChange={(value) => value && setViewBy(value as ViewBy)}
            aria-label="View by"
          >
            {viewByOptions.map((option) => (
              <ToggleGroupItem
                key={option.value}
                value={option.value}
                aria-label={`View by ${option.label.toLowerCase()}`}
              >
                {option.label}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
          <div className="ml-auto flex items-center gap-3">
            {isAdmin && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={!layoutState.loaded || !seats.data || !devices.data}
                onClick={() => setEditing(true)}
              >
                <Pencil aria-hidden="true" />
                Edit layout
              </Button>
            )}
            {seats.data && bindings.data && (
              <p
                role="status"
                className="text-xs text-muted-foreground tabular-nums"
              >
                {visibleRows.length} of {seats.data.length} seats
              </p>
            )}
            <ToggleGroup
              type="single"
              value={view}
              onValueChange={(value) =>
                value && setView(value as "map" | "list")
              }
              aria-label="View"
            >
              <ToggleGroupItem value="map" aria-label="Map view">
                <LayoutGrid aria-hidden="true" />
                Map
              </ToggleGroupItem>
              <ToggleGroupItem value="list" aria-label="List view">
                <List aria-hidden="true" />
                List
              </ToggleGroupItem>
            </ToggleGroup>
          </div>
        </div>
        {(layoutState.failed || layoutState.stale) && (
          <p className="text-xs text-muted-foreground">
            {layoutState.failed
              ? "The physical layout failed to load; seats are shown by seat code prefix."
              : "The physical layout failed to refresh; the arrangement may be out of date."}
          </p>
        )}
        {groupSelection && (
          <p className="text-xs text-muted-foreground" role="status">
            {groupSelection.deviceIds.size}{" "}
            {groupSelection.deviceIds.size === 1 ? "device" : "devices"} in the
            selected {selectedGroups.size === 1 ? "group" : "groups"} (shared
            devices counted once), {groupSelection.seatIds.size} on{" "}
            {groupSelection.seatIds.size === 1 ? "a seat" : "seats"}
            {groupSelection.notOnSeat.length > 0 &&
              `, ${groupSelection.notOnSeat.length} not on a seat (unbound or spare)`}
            .
          </p>
        )}
        <DataState
          isLoading={
            seats.isLoading || accounts.isLoading || bindings.isLoading
          }
          error={
            (seats.data ? null : seats.error) ??
            (accounts.data ? null : accounts.error) ??
            (bindings.data ? null : bindings.error)
          }
          isEmpty={!visibleRows.length}
          emptyLabel="No seats match"
          emptyDescription="Try a different search or binding filter."
        >
          {view === "map" ? (
            grids ? (
              <AreaMap
                areas={grids.areas.filter(
                  (area) => !hiddenAreas.has(area.name),
                )}
                notPlaced={grids.notPlaced}
                renderSeat={(seat) => <SeatTile seat={seat} viewBy={viewBy} />}
              />
            ) : (
              <PrefixMap
                seats={visibleRows}
                note="Arranged by seat code prefix; no physical layout configured."
                renderSeat={(seat) => <SeatTile seat={seat} viewBy={viewBy} />}
              />
            )
          ) : (
            <DataTable
              label="Seats"
              columns={seatColumns}
              data={visibleRows}
              getRowId={(seat) => seat.seat_id}
              rowClassName={(seat) =>
                seat.bound ? "" : "bg-warning-subtle/50 hover:bg-warning-subtle"
              }
            />
          )}
        </DataState>
      </section>
    </div>
  );
}

function SeatTile({ seat, viewBy }: { seat: Seat; viewBy: ViewBy }) {
  const state = seatViewState(viewBy, seat.bound, seat.health);
  const team = seat.team?.team_name_zh || seat.team?.team_name_en;
  const school = seat.team?.school_name_zh || seat.team?.school_name_en;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Link
          to={`/devices?q=${encodeURIComponent(seat.seat_code)}`}
          aria-label={`${seat.seat_code}, ${state.label}${seat.health ? `, ${healthLabels[seat.health.category]}` : ""}${team ? `, ${team}` : ""}`}
          className={cn(
            "group flex min-w-0 flex-col gap-0.5 rounded-lg border px-2.5 py-2 transition-colors outline-none hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring",
            viewTone[state.tone],
          )}
        >
          <span className="flex items-center justify-between gap-1">
            <span className="font-mono text-xs font-semibold">
              {seat.seat_code}
            </span>
            <StatusIcon
              icon={state.icon}
              tone={tones[state.tone].text}
              label={state.label}
              className="size-3"
            />
          </span>
          <span
            className={cn(
              "truncate text-xs",
              team ? "text-foreground" : "text-muted-foreground",
            )}
          >
            {team ?? "No team"}
          </span>
          <span className="truncate text-xs text-muted-foreground">
            {state.label}
          </span>
        </Link>
      </TooltipTrigger>
      <TooltipContent side="top" className="max-w-64">
        <p className="font-medium">{team ?? "No roster profile"}</p>
        {school && <p className="opacity-70">{school}</p>}
        <p className="mt-1 opacity-70">
          {seat.bound ? "Device bound" : "No device bound"}
        </p>
        {seat.placement && (
          <p className="opacity-70">
            {seat.placement.area}, row {seat.placement.row}, column{" "}
            {seat.placement.column}
          </p>
        )}
        {seat.health && (
          <p className="opacity-70">
            Health: {healthLabels[seat.health.category]}
            {seat.health.reasons.length > 0 &&
              ` (${seat.health.reasons.map((reason) => reason.label).join(", ")})`}
          </p>
        )}
      </TooltipContent>
    </Tooltip>
  );
}
