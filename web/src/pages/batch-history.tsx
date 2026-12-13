import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown, X } from "lucide-react";
import { useSearchParams } from "react-router";

import { unwrap } from "@/api/errors";
import type {
  BatchSummary_Serialize as BatchSummary,
  DeviceResponse_Serialize as Device,
} from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";
import { DataTable } from "@/components/data-table";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

import { batchActionLabels } from "./batch-progress";
import { BatchProgressPanel } from "./batch-progress-view";
import { BATCH_KEY, batchErrorText } from "./batch-queries";

const OPERATION_PARAM = "operation";

const shortId = (id: string) => id.slice(0, 8);

/**
 * The caller's recent target operations (admin only). The selected operation
 * lives in the URL so it survives a reload. Strictly read-only: there is no
 * retry or re-execution here.
 */
export function BatchHistory({
  devices,
  observationsCurrent,
}: {
  devices: readonly Device[];
  /** False when the device lists failed to refresh. */
  observationsCurrent: boolean;
}) {
  const { api } = useSessionScope();
  const [params, setParams] = useSearchParams();
  const operation = params.get(OPERATION_PARAM);
  const [open, setOpen] = useState(operation !== null);
  const list = useQuery({
    queryKey: [...BATCH_KEY, "list"],
    queryFn: async ({ signal }) =>
      unwrap<BatchSummary[]>(await api.listTargetSubmissions({ signal })),
    enabled: open,
    refetchInterval: LIST_POLL_MS,
  });
  const select = (id: string | null) =>
    setParams((current) => {
      const next = new URLSearchParams(current);
      if (id === null) next.delete(OPERATION_PARAM);
      else next.set(OPERATION_PARAM, id);
      return next;
    });
  const selected = list.data?.find((item) => item.operation_id === operation);

  return (
    <details
      className="group border bg-card"
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary className="flex cursor-pointer list-none items-center justify-between gap-3 px-4 py-3 text-sm font-medium hover:bg-muted/40 focus-visible:outline-2 focus-visible:outline-ring [&::-webkit-details-marker]:hidden">
        Recent operations
        <ChevronDown
          aria-hidden="true"
          className="size-4 text-muted-foreground transition-transform group-open:rotate-180"
        />
      </summary>
      <div className="space-y-4 border-t p-4">
        <p className="text-xs text-muted-foreground">
          Your last 50 operations, newest first. Read-only: opening one never
          sends it again.
        </p>
        {operation !== null && (
          <section
            aria-label="Operation detail"
            className="space-y-3 border p-4"
          >
            <div className="flex items-center justify-between gap-3">
              <p className="min-w-0 break-words font-semibold">
                {selected ? batchActionLabels[selected.action] : "Operation"}{" "}
                <span className="font-mono text-xs font-normal text-muted-foreground">
                  {shortId(operation)}
                </span>
              </p>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                onClick={() => select(null)}
              >
                <X aria-hidden="true" />
                Close
              </Button>
            </div>
            <BatchProgressPanel
              operationId={operation}
              devices={devices}
              observationsCurrent={observationsCurrent}
            />
          </section>
        )}
        {list.isError && (
          <Alert variant="destructive">
            <AlertTitle>Recent operations unavailable</AlertTitle>
            <AlertDescription>
              <p>
                {batchErrorText(list.error)}
                {list.data && ". Showing the last successful list."}
              </p>
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={list.isFetching}
                onClick={() => void list.refetch()}
              >
                Retry
              </Button>
            </AlertDescription>
          </Alert>
        )}
        {list.data &&
          (list.data.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              No recorded operations yet.
            </p>
          ) : (
            <DataTable<BatchSummary>
              label="Recent operations"
              scrollable
              data={list.data}
              getRowId={(item) => item.operation_id}
              onRowClick={(item) => select(item.operation_id)}
              activeRowId={operation}
              columns={[
                {
                  id: "action",
                  header: "Operation",
                  cell: ({ row: { original: item } }) => (
                    <span className="font-medium">
                      {batchActionLabels[item.action]}
                    </span>
                  ),
                },
                {
                  id: "submitted",
                  header: "Submitted",
                  cell: ({ row: { original: item } }) => (
                    <span className="tabular-nums">
                      {new Date(item.submitted_at_unix_ms).toLocaleString()}
                    </span>
                  ),
                },
                {
                  id: "id",
                  header: "ID",
                  cell: ({ row: { original: item } }) => (
                    <span
                      className="font-mono text-xs text-muted-foreground"
                      title={item.operation_id}
                    >
                      {shortId(item.operation_id)}
                    </span>
                  ),
                },
              ]}
            />
          ))}
        {!list.data && !list.isError && open && (
          <p role="status" className="text-sm text-muted-foreground">
            Loading recent operations...
          </p>
        )}
      </div>
    </details>
  );
}
