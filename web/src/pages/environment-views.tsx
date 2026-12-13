import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  CircleCheck,
  CircleHelp,
  Minus,
  TriangleAlert,
  type LucideIcon,
} from "lucide-react";

import { ApiError, unwrap } from "@/api/errors";
import type {
  DeviceEnvironment,
  EnvironmentBaseline,
} from "@/api/generated/types";
import { useSessionScope } from "@/auth/session-context";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { usePageToast } from "@/components/use-page-toast";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { formatOffset, formatTimestamp } from "@/lib/time";
import {
  baselineCandidate,
  describeEnvironment,
  fieldRows,
  fieldStateText,
  shortVersion,
  type EnvironmentCounts,
  type FieldState,
} from "./environment";
import { ENVIRONMENTS_KEY } from "./use-environments";

const REVIEW_MESSAGE = "The sample changed; review it again.";
const CHANGED_MESSAGE =
  "The sample changed or the device disconnected; review the latest sample.";

/** Short form with the full value on hover and in the accessible title. */
export function Version({ value }: { value: string }) {
  const short = shortVersion(value);
  return (
    <code className="font-mono text-xs" title={value}>
      {short}
    </code>
  );
}

type Baseline = { client_version: string; template_version: string };

/** The exact sample the admin was shown when opening the confirmation. */
type Snapshot = Baseline & {
  deviceId: string;
  /** Latched once the live sample stopped matching, even if it returns. */
  invalid: boolean;
};

/** Small list badge: only differs and unknown are shown. */
export function EnvironmentBadge({
  label,
  tone,
}: {
  label: string;
  tone: "different" | "unknown" | "matches";
}) {
  return (
    <Badge
      variant={
        tone === "different"
          ? "warning"
          : tone === "matches"
            ? "success"
            : "muted"
      }
    >
      {label}
    </Badge>
  );
}

/**
 * Baseline summary above the device list, with the filter toggle for devices
 * that differ. Counts cover enabled devices only.
 */
export function EnvironmentBar({
  baseline,
  failed,
  stale,
  loading,
  counts,
  sourceLabel,
  updatedAt,
  offset,
  active,
  onToggle,
}: {
  baseline: EnvironmentBaseline | null;
  failed: boolean;
  stale: boolean;
  loading: boolean;
  counts: EnvironmentCounts | null;
  sourceLabel: string | undefined;
  updatedAt: number;
  offset: number;
  active: boolean;
  onToggle: () => void;
}) {
  return (
    <section
      aria-label="Environment baseline"
      className="border bg-card px-3 py-1.5"
    >
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <p className="min-w-0 text-sm">
          <span className="font-semibold">Environment</span>
          <span className="text-muted-foreground"> · </span>
          {failed ? (
            <span>Unknown: the environment data failed to load.</span>
          ) : loading ? (
            <span className="text-muted-foreground">Loading…</span>
          ) : baseline ? (
            <>
              Baseline: client{" "}
              <code className="font-mono text-xs">
                {baseline.client_version}
              </code>{" "}
              · template <Version value={baseline.template_version} /> · saved{" "}
              {formatTimestamp(baseline.saved_at_unix_ms, offset)}{" "}
              {formatOffset(offset)} from{" "}
              <span className="font-mono text-xs">{sourceLabel}</span>
            </>
          ) : (
            <span>No baseline confirmed</span>
          )}
        </p>
        <Button
          type="button"
          variant="outline"
          size="xs"
          title="Only client version and Home template version are compared, for enabled devices with a current connection sample. This does not affect control or replacement."
          aria-pressed={active}
          disabled={!baseline || counts === null}
          onClick={onToggle}
          className={active ? "border-foreground bg-muted" : undefined}
        >
          <TriangleAlert aria-hidden="true" />
          Env differs {counts && baseline ? counts.different : "—"}
          <span className="text-muted-foreground">
            · {counts && baseline ? counts.unknown : "—"} unknown
          </span>
        </Button>
      </div>
      {stale && (
        <p className="mt-1 text-xs text-warning-strong">
          The environment data failed to refresh. Showing data from{" "}
          {formatTimestamp(updatedAt, offset)} {formatOffset(offset)}.
        </p>
      )}
    </section>
  );
}

const fieldIcons: Record<FieldState, LucideIcon> = {
  match: CircleCheck,
  different: TriangleAlert,
  missing: CircleHelp,
  no_baseline: Minus,
};

/** Environment section of the device sheet; admins can save the baseline. */
export function EnvironmentSection({
  deviceId,
  deviceEnabled,
  environment,
  baseline,
  failed,
  stale,
  isAdmin,
  offset,
}: {
  deviceId: string;
  deviceEnabled: boolean;
  environment: DeviceEnvironment | undefined;
  baseline: EnvironmentBaseline | null;
  failed: boolean;
  stale: boolean;
  isAdmin: boolean;
  offset: number;
}) {
  const { api } = useSessionScope();
  const queryClient = useQueryClient();
  const toast = usePageToast();
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const display = describeEnvironment(environment);
  const rows = fieldRows(baseline, environment);
  const candidate = deviceEnabled ? baselineCandidate(environment) : null;
  const sample = environment?.sample ?? null;
  const save = useMutation({
    mutationFn: async ({ deviceId: target, ...body }: Snapshot) =>
      unwrap<EnvironmentBaseline>(
        await api.setEnvironmentBaseline(target, {
          client_version: body.client_version,
          template_version: body.template_version,
        }),
      ),
    onSuccess: async () => {
      setMessage(null);
      toast.success("Environment baseline saved");
      await queryClient.invalidateQueries({ queryKey: ENVIRONMENTS_KEY });
    },
    onError: async (error) => {
      setMessage(
        error instanceof ApiError && error.status === 409
          ? CHANGED_MESSAGE
          : error instanceof ApiError
            ? error.title
            : "Saving the baseline failed",
      );
      await queryClient.invalidateQueries({ queryKey: ENVIRONMENTS_KEY });
    },
  });

  const live = failed || stale ? null : candidate;
  const snapshotMatches =
    snapshot !== null &&
    live !== null &&
    snapshot.deviceId === deviceId &&
    snapshot.client_version === live.client_version &&
    snapshot.template_version === live.template_version;
  // Once the live sample stops matching, the confirmation stays invalid until
  // the admin reviews the current sample again.
  if (snapshot && !snapshot.invalid && !snapshotMatches)
    setSnapshot({ ...snapshot, invalid: true });
  const snapshotInvalid =
    snapshot !== null && (snapshot.invalid || !snapshotMatches);
  const review = () => {
    if (live) setSnapshot({ deviceId, ...live, invalid: false });
  };

  return (
    <section aria-label="Environment" className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm font-semibold">Environment</p>
        {!failed && (
          <Badge
            variant={
              environment?.comparison === "different"
                ? "warning"
                : environment?.comparison === "matches"
                  ? "success"
                  : "muted"
            }
          >
            {display.label}
          </Badge>
        )}
      </div>
      {failed ? (
        <p className="text-xs text-warning-strong">
          Unknown: the environment data failed to load.
        </p>
      ) : (
        <>
          <p className="text-xs text-muted-foreground">{display.explanation}</p>
          <table className="w-full border text-left text-xs">
            <caption className="sr-only">Environment comparison</caption>
            <thead className="bg-muted">
              <tr>
                <th scope="col" className="px-2 py-1.5 font-medium">
                  Field
                </th>
                <th scope="col" className="px-2 py-1.5 font-medium">
                  Expected
                </th>
                <th scope="col" className="px-2 py-1.5 font-medium">
                  Actual
                </th>
                <th scope="col" className="px-2 py-1.5 font-medium">
                  State
                </th>
              </tr>
            </thead>
            <tbody className="divide-y">
              {rows.map((row) => {
                const Icon = fieldIcons[row.state];
                return (
                  <tr key={row.field}>
                    <th scope="row" className="px-2 py-1.5 font-medium">
                      {row.field}
                    </th>
                    <td className="px-2 py-1.5">
                      <FullValue value={row.expected} empty="—" />
                    </td>
                    <td className="px-2 py-1.5">
                      <FullValue value={row.actual} empty="Not reported" />
                    </td>
                    <td className="px-2 py-1.5">
                      <span className="flex items-center gap-1">
                        <Icon aria-hidden="true" className="size-3.5" />
                        {fieldStateText[row.state]}
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          <p className="text-xs text-muted-foreground">
            {sample
              ? `Sampled ${formatTimestamp(sample.sampled_at_unix_ms, offset)} ${formatOffset(offset)} (workstation clock), once when the connection started.`
              : "No current sample."}
          </p>
        </>
      )}
      {stale && (
        <p className="mt-1 text-xs text-warning-strong">
          The environment data failed to refresh; this may be out of date.
        </p>
      )}
      {message && (
        <p role="alert" className="text-xs text-destructive">
          {message}
        </p>
      )}
      {isAdmin && (
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={candidate === null || save.isPending || failed || stale}
          onClick={review}
        >
          Use as baseline
        </Button>
      )}
      {isAdmin && snapshot && (
        <ConfirmDialog
          open
          onOpenChange={(open) => {
            if (!open) setSnapshot(null);
          }}
          tone="warning"
          title="Use this device as the baseline?"
          description="This replaces the current baseline for all devices. It does not change any workstation."
          confirmLabel="Save baseline"
          disabled={save.isPending || snapshotInvalid}
          onConfirm={() => save.mutate(snapshot)}
        >
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 border p-3 text-xs">
            <dt className="text-muted-foreground">Client version</dt>
            <dd className="font-mono break-all">{snapshot.client_version}</dd>
            <dt className="text-muted-foreground">Home template</dt>
            <dd className="font-mono break-all">{snapshot.template_version}</dd>
          </dl>
          {snapshotInvalid && (
            <div role="alert" className="space-y-2 text-xs text-destructive">
              <p>{REVIEW_MESSAGE}</p>
              <Button
                type="button"
                variant="outline"
                size="xs"
                disabled={live === null}
                onClick={review}
              >
                Review current sample
              </Button>
            </div>
          )}
        </ConfirmDialog>
      )}
    </section>
  );
}

function FullValue({ value, empty }: { value: string | null; empty: string }) {
  return value === null ? (
    <span className="text-muted-foreground">{empty}</span>
  ) : (
    <code className="font-mono break-all select-all">{value}</code>
  );
}
