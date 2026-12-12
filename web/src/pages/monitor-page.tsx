import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  CircleCheck,
  CircleHelp,
  CircleX,
  Clock3,
  Maximize,
  Minimize,
  RefreshCw,
  TriangleAlert,
  Unlink,
  WifiOff,
} from "lucide-react";

import { tones, type Tone } from "@/components/device-status-style";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import {
  browserOffsetMinutes,
  formatOffset,
  formatTimestamp,
} from "@/lib/time";
import {
  issueReasonText,
  type DeviceIssue,
  type IssueEntry,
} from "./device-issues";
import { SUMMARY_WINDOW_MS } from "./device-summaries";
import type { AreaRow } from "./monitor";
import type { ContestReadiness, HealthCategory } from "./seat-health";
import { useMonitor } from "./use-monitor";

// Same wording as the Seats overview tiles.
const healthTiles: {
  category: HealthCategory;
  label: string;
  icon: typeof Unlink;
  tone: Tone;
}[] = [
  {
    category: "unbound",
    label: "Need a device",
    icon: Unlink,
    tone: "warning",
  },
  {
    category: "unavailable",
    label: "Device unavailable",
    icon: WifiOff,
    tone: "danger",
  },
  {
    category: "awaiting",
    label: "Awaiting report",
    icon: Clock3,
    tone: "warning",
  },
  {
    category: "in_progress",
    label: "In progress",
    icon: RefreshCw,
    tone: "info",
  },
  {
    category: "problem",
    label: "Problem",
    icon: TriangleAlert,
    tone: "danger",
  },
  {
    category: "target_met",
    label: "Target met",
    icon: CircleCheck,
    tone: "success",
  },
];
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
const categoryLabels = Object.fromEntries(
  healthTiles.map((tile) => [tile.category, tile.label]),
) as Record<HealthCategory, string>;

const accentBars: Record<Tone, string> = {
  success: "before:bg-success",
  info: "before:bg-info",
  warning: "before:bg-warning",
  danger: "before:bg-destructive",
  muted: "",
};

function Tile({
  label,
  value,
  hint,
  tone,
  icon,
}: {
  label: string;
  value: ReactNode;
  hint?: string;
  tone: Tone;
  icon: ReactNode;
}) {
  return (
    <div
      role="group"
      aria-label={label}
      className={cn(
        "relative min-w-0 overflow-hidden border bg-card px-4 py-3 before:absolute before:inset-y-0 before:left-0 before:w-1",
        accentBars[tone],
      )}
    >
      <div className="flex items-start justify-between gap-2">
        <span className="text-sm leading-tight text-muted-foreground">
          {label}
        </span>
        <span className={cn("[&_svg]:size-5", tones[tone].text)}>{icon}</span>
      </div>
      <div className="mt-1 flex flex-wrap items-baseline gap-x-2">
        <span className="text-5xl font-light tabular-nums">{value}</span>
        {hint && <span className="text-sm text-muted-foreground">{hint}</span>}
      </div>
    </div>
  );
}

function useFullScreen() {
  const wall = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState(false);
  const exit = useCallback(() => {
    setActive(false);
    if (document.fullscreenElement) void document.exitFullscreen();
  }, []);
  const enter = useCallback(() => {
    // The wall also fills the window itself, so the page stays chrome-less
    // where the Fullscreen API is unavailable or refused.
    setActive(true);
    void wall.current?.requestFullscreen?.().catch(() => undefined);
  }, []);
  useEffect(() => {
    const onChange = () => {
      if (!document.fullscreenElement) setActive(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setActive(false);
      if (document.fullscreenElement) void document.exitFullscreen();
    };
    document.addEventListener("fullscreenchange", onChange);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("fullscreenchange", onChange);
      document.removeEventListener("keydown", onKey);
    };
  }, []);
  return { wall, active, enter, exit };
}

function AreaPanel({
  source,
  rows,
}: {
  source: "layout" | "prefix";
  rows: AreaRow[];
}) {
  return (
    <section
      aria-label="Area overview"
      className="flex min-h-0 flex-col border bg-card"
    >
      <div className="border-b px-4 py-2">
        <h2 className="text-base font-semibold">
          {source === "layout" ? "Areas" : "Seat code prefixes"}
        </h2>
        {source === "prefix" && (
          <p className="text-xs text-muted-foreground">
            No physical layout is configured or it could not be loaded. Seats
            are grouped by seat code prefix, not by location.
          </p>
        )}
      </div>
      <ul className="min-h-0 flex-1 divide-y overflow-y-auto">
        {rows.map((row) => (
          <li
            key={row.kind + row.name}
            aria-label={`${row.kind === "prefix" ? "Prefix" : "Area"} ${row.name}`}
            className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-2"
          >
            <span className="min-w-20 text-lg font-semibold">{row.name}</span>
            <span className="text-sm text-muted-foreground tabular-nums">
              {row.seats} seats
            </span>
            {row.attention === 0 ? (
              <Badge variant="success" dot>
                All target met
              </Badge>
            ) : (
              <ul className="flex flex-wrap gap-1.5">
                {healthTiles
                  .filter((tile) => tile.category !== "target_met")
                  .filter((tile) => row.health[tile.category] > 0)
                  .map((tile) => (
                    <li key={tile.category}>
                      <Badge
                        variant={
                          tile.tone === "danger" ? "destructive" : "warning"
                        }
                        dot
                      >
                        {categoryLabels[tile.category]}{" "}
                        {row.health[tile.category]}
                      </Badge>
                    </li>
                  ))}
              </ul>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

function hardware(id: string) {
  return id.length > 14 ? `${id.slice(0, 12)}…` : id;
}

function IssuePanel({
  entries,
  historyComplete,
  at,
  partial,
}: {
  entries: IssueEntry[];
  historyComplete: boolean;
  at: (ms: number) => string;
  partial: boolean;
}) {
  const reasons = (issue: DeviceIssue) =>
    issue.reasons.map((reason) => issueReasonText(reason, at, partial));
  return (
    <section
      aria-label="Current issues"
      className="flex min-h-0 flex-col border bg-card"
    >
      <div className="border-b px-4 py-2">
        <h2 className="text-base font-semibold">Current issues</h2>
        {!historyComplete && (
          <p className="text-xs text-muted-foreground">
            History incomplete: disconnect times and repeated disconnects are
            unknown.
          </p>
        )}
      </div>
      {entries.length === 0 ? (
        <p className="px-4 py-3 text-sm text-muted-foreground">
          No current issues among enabled devices.
        </p>
      ) : (
        <ul className="min-h-0 flex-1 divide-y overflow-y-auto">
          {entries.map((entry) =>
            entry.type === "burst" ? (
              <li
                key={`burst:${entry.members[0].device.device_id}`}
                className="space-y-1 px-4 py-2"
              >
                <Badge variant="destructive" dot className="whitespace-normal">
                  {entry.members.length} devices offline · disconnected between{" "}
                  {at(entry.from)} and {at(entry.to)}
                </Badge>
                <p className="font-mono text-sm">
                  {entry.members
                    .map(
                      (m) => m.seat ?? hardware(m.device.machine_hardware_id),
                    )
                    .join(", ")}
                </p>
                <p className="text-xs text-muted-foreground">
                  Disconnected close together. This does not identify a cause.
                </p>
              </li>
            ) : (
              <li
                key={entry.device.device_id}
                className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-2"
              >
                <span className="min-w-16 font-mono text-lg font-semibold">
                  {entry.seat ?? "—"}
                </span>
                <code
                  className="font-mono text-xs text-muted-foreground"
                  title={entry.device.machine_hardware_id}
                >
                  {hardware(entry.device.machine_hardware_id)}
                </code>
                <ul className="flex flex-wrap gap-1.5">
                  {reasons(entry).map((text, index) => (
                    <li key={text}>
                      <Badge
                        variant={
                          entry.reasons[index].kind === "offline" ||
                          (entry.reasons[index].kind === "component" &&
                            entry.reasons[index].status === "failed")
                            ? "destructive"
                            : "warning"
                        }
                        dot
                        className="whitespace-normal"
                      >
                        {text}
                      </Badge>
                    </li>
                  ))}
                </ul>
              </li>
            ),
          )}
        </ul>
      )}
    </section>
  );
}

export function MonitorPage() {
  const monitor = useMonitor();
  const { wall, active, enter, exit } = useFullScreen();
  const { overview, issues, areas, fresh } = monitor;
  const time = (ms: number) => formatTimestamp(ms, browserOffsetMinutes(ms));
  const zone = (ms: number) => formatOffset(browserOffsetMinutes(ms));
  const offset = monitor.journal?.server_utc_offset_minutes ?? 0;
  const at = (ms: number) =>
    `${formatTimestamp(ms, offset)} ${formatOffset(offset)}`;
  const partial =
    monitor.journal !== undefined &&
    monitor.journal.oldest_retained_at !== null &&
    fresh.headline !== null &&
    monitor.journal.oldest_retained_at > fresh.headline - SUMMARY_WINDOW_MS;
  const value = (count: number | undefined) => (overview ? (count ?? 0) : "—");
  const tone = (t: Tone, count: number | undefined): Tone =>
    count ? t : "muted";
  const incompleteHistory = !issues?.historyComplete;

  return (
    <div
      ref={wall}
      className={cn(
        "flex flex-col gap-3 bg-background",
        active
          ? "fixed inset-0 z-50 overflow-auto p-4"
          : "lg:h-[calc(100vh-7rem)] lg:min-h-[34rem]",
      )}
    >
      <header className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <h1 className="text-xl font-semibold">Monitor</h1>
        <p className="text-sm text-muted-foreground">
          Read-only. Refreshes every 10 seconds.
        </p>
        <div className="ml-auto flex items-center gap-3">
          <span className="text-sm tabular-nums">
            {fresh.headline !== null ? (
              <>
                Updated <time>{time(fresh.headline)}</time>{" "}
                <span className="text-muted-foreground">
                  {zone(fresh.headline)}
                </span>
              </>
            ) : (
              "Not updated yet"
            )}
          </span>
          {active ? (
            <Button type="button" variant="outline" size="sm" onClick={exit}>
              <Minimize aria-hidden="true" />
              Exit full screen
            </Button>
          ) : (
            <Button type="button" variant="outline" size="sm" onClick={enter}>
              <Maximize aria-hidden="true" />
              Full screen
            </Button>
          )}
        </div>
      </header>

      {fresh.outOfDateSince !== null && (
        <Alert variant="destructive">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>
            Data out of date since {time(fresh.outOfDateSince)}{" "}
            {zone(fresh.outOfDateSince)}
          </AlertTitle>
          <AlertDescription>
            Refresh failed for {fresh.failed.map((f) => f.name).join(", ")}.
            Showing the last successful data; retrying automatically.
          </AlertDescription>
        </Alert>
      )}
      {monitor.coreMissing && !monitor.loading && (
        <Alert variant="destructive">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Data unavailable</AlertTitle>
          <AlertDescription>
            Seats, bindings, or devices could not be loaded. Retrying
            automatically.
          </AlertDescription>
        </Alert>
      )}

      <section aria-label="Seat health" className="space-y-1">
        <h2 className="sr-only">Seat health</h2>
        <div className="grid grid-cols-2 gap-2 md:grid-cols-3 xl:grid-cols-6">
          {healthTiles.map((tile) => {
            const count = overview?.health[tile.category];
            const Icon = tile.icon;
            return (
              <Tile
                key={tile.category}
                label={tile.label}
                value={value(count)}
                hint={overview ? `of ${overview.total} seats` : undefined}
                tone={tone(tile.tone, count)}
                icon={<Icon aria-hidden="true" />}
              />
            );
          })}
        </div>
      </section>

      <div className="grid grid-cols-2 gap-2 md:grid-cols-4 xl:grid-cols-7">
        <section aria-label="Contest desktop" className="contents">
          <h2 className="sr-only">Contest desktop</h2>
          {contestTiles.map((tile) => {
            const count = overview?.contest[tile.value];
            const Icon = tile.icon;
            return (
              <Tile
                key={tile.value}
                label={`Desktop: ${tile.label}`}
                value={value(count)}
                tone={tone(tile.tone, count)}
                icon={<Icon aria-hidden="true" />}
              />
            );
          })}
        </section>
        <section aria-label="Issue counts" className="contents">
          <h2 className="sr-only">Issue counts</h2>
          <Tile
            label="Devices with issues"
            value={issues ? issues.counts.devices : "—"}
            tone={tone("danger", issues?.counts.devices)}
            icon={<TriangleAlert aria-hidden="true" />}
          />
          <Tile
            label="Offline"
            value={issues ? issues.counts.offline : "—"}
            tone={tone("danger", issues?.counts.offline)}
            icon={<WifiOff aria-hidden="true" />}
          />
          <Tile
            label="Failed or drifted"
            value={issues ? issues.counts.attention : "—"}
            tone={tone("danger", issues?.counts.attention)}
            icon={<CircleX aria-hidden="true" />}
          />
          <Tile
            label="Repeated disconnects"
            value={issues && !incompleteHistory ? issues.counts.repeated : "—"}
            hint={issues && incompleteHistory ? "history incomplete" : "24h"}
            tone={tone("warning", issues?.counts.repeated)}
            icon={<RefreshCw aria-hidden="true" />}
          />
        </section>
      </div>
      <p className="text-xs text-muted-foreground">
        Contest desktop readiness is the device&apos;s last fresh report.
        Gateway or runtime convergence does not confirm a DOMjudge login.
      </p>

      <div className="grid min-h-0 flex-1 gap-3 lg:grid-cols-2">
        {areas ? (
          <AreaPanel source={areas.source} rows={areas.rows} />
        ) : (
          <section
            aria-label="Area overview"
            className="border bg-card p-4 text-sm text-muted-foreground"
          >
            No data yet.
          </section>
        )}
        {issues ? (
          <IssuePanel
            entries={issues.entries}
            historyComplete={issues.historyComplete}
            at={at}
            partial={partial}
          />
        ) : (
          <section
            aria-label="Current issues"
            className="border bg-card p-4 text-sm text-muted-foreground"
          >
            No data yet.
          </section>
        )}
      </div>
    </div>
  );
}
