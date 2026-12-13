import { useMemo, useState } from "react";
import {
  CircleCheck,
  CircleHelp,
  CircleX,
  Info,
  LoaderCircle,
  Replace,
  WifiOff,
} from "lucide-react";

import type {
  BatchDetailResponse_Serialize as BatchDetail,
  DeviceResponse_Serialize as Device,
} from "@/api/generated/types";
import { DataTable } from "@/components/data-table";
import { tones, type Tone } from "@/components/device-status-style";
import { StatGrid, StatTile } from "@/components/stat-tile";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

import { batchErrorText, useBatchDetail } from "./batch-queries";
import {
  batchCategories,
  batchCategoryLabels,
  classifyBatch,
  UNVERIFIABLE_REASON,
  type BatchCategory,
  type BatchRow,
} from "./batch-progress";

const categoryStyle: Record<
  BatchCategory,
  { tone: Tone; icon: typeof CircleX }
> = {
  rejected: { tone: "danger", icon: CircleX },
  confirmed: { tone: "success", icon: CircleCheck },
  in_progress: { tone: "info", icon: LoaderCircle },
  offline: { tone: "warning", icon: WifiOff },
  overridden: { tone: "muted", icon: Replace },
  unknown: { tone: "muted", icon: CircleHelp },
};

/**
 * Observed progress of one recorded batch, read-only. The batch is the fixed
 * receipt device list; live devices are only used to observe it.
 */
export function BatchProgressPanel({
  operationId,
  devices,
  observationsCurrent,
  showSubmission = true,
}: {
  operationId: string;
  devices: readonly Device[];
  /** False when the device lists failed to refresh. */
  observationsCurrent: boolean;
  /** The caller already shows the receipt split. */
  showSubmission?: boolean;
}) {
  const detail = useBatchDetail(operationId);
  if (detail.data) {
    return (
      <div className="space-y-3">
        {detail.isError && (
          <Alert role="status">
            <AlertTitle>Progress refresh failed</AlertTitle>
            <AlertDescription>
              <p>
                Showing the last successful result; it may be outdated.
                {` ${batchErrorText(detail.error)}.`}
              </p>
            </AlertDescription>
          </Alert>
        )}
        <BatchProgressView
          detail={detail.data}
          devices={devices}
          observationsCurrent={observationsCurrent && !detail.isError}
          nowMs={detail.dataUpdatedAt}
          showSubmission={showSubmission}
        />
      </div>
    );
  }
  if (detail.isError) {
    return (
      <Alert variant="destructive">
        <AlertTitle>
          Progress unavailable: {batchErrorText(detail.error)}
        </AlertTitle>
        <AlertDescription>
          <p>
            Device progress for this operation could not be loaded. Nothing is
            assumed about whether it completed.
          </p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={detail.isFetching}
            onClick={() => void detail.refetch()}
          >
            Retry
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  return (
    <p role="status" className="text-sm text-muted-foreground">
      Loading progress...
    </p>
  );
}

export function BatchProgressView({
  detail,
  devices,
  nowMs,
  observationsCurrent,
  showSubmission = true,
}: {
  detail: BatchDetail;
  devices: readonly Device[];
  /** False when the detail or device observations are out of date. */
  observationsCurrent: boolean;
  /** Browser time of the latest successful poll. */
  nowMs: number;
  showSubmission?: boolean;
}) {
  const [selected, setSelected] = useState<BatchCategory | null>(null);
  const { summary } = detail;
  // Re-evaluated whenever the polled detail or devices change.
  const progress = useMemo(
    () =>
      classifyBatch({
        receipt: detail.receipt,
        summary,
        versions: detail.versions,
        devices,
        nowMs,
        observationsCurrent,
      }),
    [detail, summary, devices, nowMs, observationsCurrent],
  );
  const shown = useMemo(
    () =>
      selected === null
        ? []
        : progress.rows.filter((row) => row.category === selected),
    [progress.rows, selected],
  );
  const total = progress.rows.length;

  return (
    <div className="space-y-4">
      {showSubmission && (
        <section aria-label="Submission" className="space-y-1">
          <h3 className="text-sm font-semibold">Submission</h3>
          <p className="text-sm text-muted-foreground tabular-nums">
            Accepted {progress.accepted} · Rejected {progress.rejected}
            {summary &&
              ` · Submitted ${new Date(summary.submitted_at_unix_ms).toLocaleString()}`}
          </p>
        </section>
      )}
      <section aria-label="Observed progress" className="space-y-3">
        <div className="flex flex-wrap items-baseline justify-between gap-x-4">
          <h3 className="text-sm font-semibold">Observed progress</h3>
          {!showSubmission && summary && (
            <p className="text-xs text-muted-foreground">
              Submitted{" "}
              {new Date(summary.submitted_at_unix_ms).toLocaleString()}
            </p>
          )}
        </div>
        {!progress.verifiable && (
          <p
            role="status"
            className="flex items-start gap-2 border bg-muted/40 px-3 py-2 text-sm"
          >
            <Info aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
            <span>
              <strong className="font-semibold">
                Progress cannot be verified.
              </strong>{" "}
              {UNVERIFIABLE_REASON}.
            </span>
          </p>
        )}
        <StatGrid>
          {batchCategories.map((category) => {
            const { tone, icon: Icon } = categoryStyle[category];
            const count = progress.counts[category];
            return (
              <StatTile
                key={category}
                label={batchCategoryLabels[category]}
                value={count}
                hint={`of ${total}`}
                tone={count === 0 ? "muted" : tone}
                icon={<Icon aria-hidden="true" />}
                active={selected === category}
                onClick={() =>
                  setSelected((current) =>
                    current === category ? null : category,
                  )
                }
              />
            );
          })}
        </StatGrid>
        <p className="flex items-start gap-2 text-xs text-muted-foreground">
          <Info aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
          Counts compare each device in the original submission with its current
          report. Server acceptance is not completion, and no completion time is
          recorded.
        </p>
        <p role="status" className="sr-only">
          {batchCategories
            .map(
              (category) =>
                `${progress.counts[category]} ${batchCategoryLabels[category].toLowerCase()}`,
            )
            .join(", ")}
          .
        </p>
        {selected !== null && (
          <DataTable<BatchRow>
            label={`${batchCategoryLabels[selected]} devices`}
            scrollable
            virtualized
            data={shown}
            getRowId={(row) => row.deviceId}
            emptyLabel="No devices in this category."
            columns={[
              {
                id: "seat",
                header: "Seat",
                cell: ({ row: { original: row } }) => (
                  <span className="font-medium">{seatOf(row.device)}</span>
                ),
              },
              {
                id: "device",
                header: "Device",
                cell: ({ row: { original: row } }) => (
                  <span
                    className="font-mono text-xs text-muted-foreground"
                    title={row.deviceId}
                  >
                    {row.device?.machine_hardware_id ?? row.deviceId}
                  </span>
                ),
              },
              {
                id: "category",
                header: "Category",
                cell: ({ row: { original: row } }) => {
                  const { tone, icon: Icon } = categoryStyle[row.category];
                  return (
                    <span
                      className={`inline-flex items-center gap-1.5 text-sm font-medium [&>svg]:size-3.5 [&>svg]:shrink-0 ${tones[tone].text}`}
                    >
                      <Icon aria-hidden="true" />
                      {batchCategoryLabels[row.category]}
                    </span>
                  );
                },
              },
              {
                id: "reason",
                header: "Reason",
                cell: ({ row: { original: row } }) => (
                  <p className="min-w-48 whitespace-normal break-words text-muted-foreground">
                    {row.reason}
                  </p>
                ),
              },
            ]}
          />
        )}
      </section>
    </div>
  );
}

function seatOf(device: Device | null) {
  const binding = device?.convergence.binding.target;
  return binding?.state === "bound" ? binding.context.seat_code : "—";
}
