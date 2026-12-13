import { useRef, useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { CircleAlert, CircleCheck, Plus, TriangleAlert } from "lucide-react";

import { ApiError, unwrap } from "@/api/errors";
import type { Incident, IncidentOverview } from "@/api/generated/types";
import { useSessionScope } from "@/auth/session-context";
import { useSession } from "@/auth/use-session";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataState } from "@/components/data-state";
import { PageHeader } from "@/components/page-header";
import { StatTile } from "@/components/stat-tile";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  browserOffsetMinutes,
  formatDuration,
  formatTimestamp,
} from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { IncidentForm, type IncidentDraft } from "./incident-form";
import {
  classifyIncidentError,
  currentStatus,
  groupIncidents,
  incidentDurationMs,
  isResolved,
  lastUpdateMs,
  MAX_ACTIVE_INCIDENTS,
  STATUS_LABELS,
  type IncidentFailure,
  type IncidentStatus,
} from "./incident-text";

const QUERY_KEY = ["workstation-incidents"] as const;
/** Incidents are time-critical, so they refresh faster than other lists. */
const INCIDENT_POLL_MS = 5_000;

const STATUS_BADGE: Record<
  IncidentStatus,
  "warning" | "info" | "success" | "muted"
> = {
  investigating: "warning",
  identified: "info",
  monitoring: "info",
  resolved: "success",
};

const FAILURE_TEXT: Record<IncidentFailure, string> = {
  revision_changed:
    "Incidents changed while you were editing. Review the latest incidents, then reconfirm.",
  limit_reached: `Already ${MAX_ACTIVE_INCIDENTS} incidents are active. Resolve one before opening another.`,
  resolved: "This incident is already resolved and cannot be updated.",
  invalid: "The server rejected the content or status as invalid.",
  not_found: "The incident no longer exists.",
  other: "The request failed.",
};

function formatTime(ms: number) {
  return formatTimestamp(ms, browserOffsetMinutes(ms));
}

function StatusBadge({ status }: { status: IncidentStatus }) {
  return (
    <Badge variant={STATUS_BADGE[status]} dot>
      {STATUS_LABELS[status]}
    </Badge>
  );
}

function IncidentCard({
  incident,
  enabledCount,
  now,
  admin,
  formOpen,
  disableActions,
  onPost,
  onResolve,
  children,
}: {
  incident: Incident;
  enabledCount: number;
  now: number;
  admin: boolean;
  formOpen: boolean;
  disableActions: boolean;
  onPost: () => void;
  onResolve: () => void;
  children?: React.ReactNode;
}) {
  const resolved = isResolved(incident);
  return (
    <li
      aria-label={incident.title}
      className="min-w-0 space-y-3 border bg-card p-4"
    >
      <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <div className="min-w-0 space-y-1">
          <h3 className="text-base font-semibold [overflow-wrap:anywhere]">
            {incident.title}
          </h3>
          <p className="text-xs text-muted-foreground">
            Updated {formatTime(lastUpdateMs(incident))} ·{" "}
            {resolved ? "Lasted" : "Open for"}{" "}
            {formatDuration(incidentDurationMs(incident, now))}
          </p>
        </div>
        <StatusBadge status={currentStatus(incident)} />
      </div>
      {!resolved && (
        <p className="text-sm" data-testid="delivered">
          Delivered to{" "}
          <span className="font-semibold tabular-nums">
            {incident.delivered_count} / {enabledCount}
          </span>{" "}
          enabled workstations
        </p>
      )}
      <ol className="space-y-2 border-l pl-4" aria-label="Timeline">
        {incident.updates.map((update) => (
          <li key={update.revision} className="space-y-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <StatusBadge status={update.status} />
              <time className="text-xs text-muted-foreground">
                {formatTime(update.created_at_unix_ms)}
              </time>
            </div>
            <p className="text-sm [overflow-wrap:anywhere]">{update.message}</p>
          </li>
        ))}
      </ol>
      {admin && !resolved && !formOpen && (
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            variant="outline"
            disabled={disableActions}
            onClick={onPost}
          >
            Post update
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={disableActions}
            onClick={onResolve}
          >
            Resolve
          </Button>
        </div>
      )}
      {children}
    </li>
  );
}

export function IncidentsPage() {
  const { api, queryClient } = useSessionScope();
  const isAdmin = useSession().data?.role === "admin";
  const [draft, setDraft] = useState<IncidentDraft | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [failure, setFailure] = useState<{
    kind: IncidentFailure;
    detail: string | null;
  } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const returnRef = useRef<HTMLButtonElement>(null);

  const overview = useQuery({
    queryKey: QUERY_KEY,
    queryFn: async ({ signal }) =>
      unwrap<IncidentOverview>(await api.listIncidents({ signal })),
    refetchInterval: INCIDENT_POLL_MS,
  });
  const server = overview.data;
  const now = useNow(1_000, !!server);
  const groups = groupIncidents(server?.incidents ?? []);
  const atLimit = groups.active.length >= MAX_ACTIVE_INCIDENTS;

  const submit = useMutation({
    mutationFn: async (value: IncidentDraft) => {
      const body = {
        revision: value.revision,
        status: value.status,
        message: value.message.trim(),
      };
      if (value.target.kind === "create")
        return unwrap<void>(
          await api.createIncident({ ...body, title: value.title.trim() }),
        );
      return unwrap<void>(await api.postIncidentUpdate(value.target.id, body));
    },
    onSuccess: (_, value) => {
      setDraft(null);
      setFailure(null);
      setNote(
        value.target.kind === "create"
          ? "Incident published to the venue."
          : value.status === "resolved"
            ? "Incident resolved."
            : "Update posted to the venue.",
      );
      void queryClient.invalidateQueries({ queryKey: QUERY_KEY });
    },
    onError: (error) => {
      setNote(null);
      if (error instanceof ApiError) {
        setFailure({
          kind: classifyIncidentError(error.code),
          detail: null,
        });
      } else {
        // Not an API answer: the request may or may not have been recorded.
        setFailure({
          kind: "other",
          detail:
            "The server could not be reached, so the outcome is unknown. Check the list below before sending again; nothing was retried automatically.",
        });
      }
      void overview.refetch();
    },
  });

  const targetId = draft?.target.kind === "update" ? draft.target.id : null;
  const targetIncident = server?.incidents.find(
    (i) => i.incident_id === targetId,
  );
  const stale = !!draft && !!server && draft.revision !== server.revision;
  let blocked: string | null = null;
  if (draft?.target.kind === "create" && atLimit)
    blocked = FAILURE_TEXT.limit_reached;
  else if (draft?.target.kind === "update" && server) {
    if (!targetIncident) blocked = FAILURE_TEXT.not_found;
    else if (isResolved(targetIncident)) blocked = FAILURE_TEXT.resolved;
  }

  function open(next: Omit<IncidentDraft, "revision">) {
    if (!server) return;
    setFailure(null);
    setNote(null);
    setDraft({ ...next, revision: server.revision });
  }

  function reconfirm() {
    if (!server) return;
    setFailure(null);
    setDraft((current) =>
      current ? { ...current, revision: server.revision } : current,
    );
  }

  function publish() {
    setConfirming(false);
    if (draft && !submit.isPending) submit.mutate(draft);
  }

  const form = draft && (
    <IncidentForm
      draft={draft}
      onChange={setDraft}
      onSubmit={() => setConfirming(true)}
      onCancel={() => {
        setDraft(null);
        setFailure(null);
      }}
      onReconfirm={reconfirm}
      stale={stale}
      blocked={blocked}
      busy={submit.isPending}
    />
  );
  const creating = draft?.target.kind === "create";
  const resolving = draft?.status === "resolved";

  return (
    <div className="min-w-0 space-y-6">
      <PageHeader
        title="Incidents"
        description="Venue-wide notices shown to contestants on workstations. Plain text only; each update is added to the incident timeline."
        actions={
          server && (
            <p className="text-sm text-muted-foreground">
              Revision {server.revision} · Last loaded{" "}
              {formatTime(overview.dataUpdatedAt)}
            </p>
          )
        }
      />

      {server && overview.isError && (
        <Alert variant="warning">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Refresh failed</AlertTitle>
          <AlertDescription>
            Values shown are from the last successful load at{" "}
            {formatTime(overview.dataUpdatedAt)} and may be out of date,
            including delivery counts.
          </AlertDescription>
        </Alert>
      )}
      {note && (
        <Alert variant="success" role="status">
          <CircleCheck aria-hidden="true" />
          <AlertTitle>Done</AlertTitle>
          <AlertDescription>{note}</AlertDescription>
        </Alert>
      )}
      {failure && (
        <Alert variant="destructive">
          <CircleAlert aria-hidden="true" />
          <AlertTitle>Request failed</AlertTitle>
          <AlertDescription>
            {failure.detail ?? FAILURE_TEXT[failure.kind]} Your text is kept.
          </AlertDescription>
        </Alert>
      )}

      <DataState
        isLoading={overview.isLoading}
        error={server ? null : overview.error}
        isEmpty={!server}
        emptyLabel="Incidents unavailable"
      >
        {server && (
          <>
            <div className="grid gap-3 sm:grid-cols-2">
              <StatTile
                label="Active incidents"
                value={`${groups.active.length} / ${MAX_ACTIVE_INCIDENTS}`}
                tone={atLimit ? "warning" : "muted"}
              />
              <StatTile
                label="Enabled workstations"
                value={server.enabled_count}
              />
            </div>
            <p className="text-xs text-muted-foreground">
              Delivered counts workstations that are online now and have
              confirmed the latest version of the incident. The count drops when
              a workstation disconnects.
            </p>

            {isAdmin ? (
              <section aria-label="New incident" className="space-y-3">
                {atLimit && !creating && (
                  <Alert variant="warning">
                    <TriangleAlert aria-hidden="true" />
                    <AlertTitle>Active incident limit reached</AlertTitle>
                    <AlertDescription>
                      {FAILURE_TEXT.limit_reached} Active incidents can still be
                      updated or resolved.
                    </AlertDescription>
                  </Alert>
                )}
                {creating ? (
                  form
                ) : (
                  <Button
                    disabled={atLimit || !!draft}
                    onClick={() =>
                      open({
                        target: { kind: "create" },
                        title: "",
                        status: "investigating",
                        message: "",
                      })
                    }
                  >
                    <Plus aria-hidden="true" />
                    New incident
                  </Button>
                )}
              </section>
            ) : (
              <p className="text-xs text-muted-foreground">
                Read-only. Only administrators can publish or update incidents.
              </p>
            )}

            <section aria-label="Active incidents" className="space-y-3">
              <h2 className="text-lg font-semibold">
                Active ({groups.active.length})
              </h2>
              {groups.active.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No active incidents.
                </p>
              ) : (
                <ul className="space-y-3">
                  {groups.active.map((incident) => {
                    const own =
                      draft?.target.kind === "update" &&
                      draft.target.id === incident.incident_id;
                    return (
                      <IncidentCard
                        key={incident.incident_id}
                        incident={incident}
                        enabledCount={server.enabled_count}
                        now={now}
                        admin={isAdmin}
                        formOpen={own}
                        disableActions={!!draft}
                        onPost={() =>
                          open({
                            target: {
                              kind: "update",
                              id: incident.incident_id,
                            },
                            title: "",
                            status: currentStatus(incident),
                            message: "",
                          })
                        }
                        onResolve={() =>
                          open({
                            target: {
                              kind: "update",
                              id: incident.incident_id,
                            },
                            title: "",
                            status: "resolved",
                            message: "",
                          })
                        }
                      >
                        {own && form}
                      </IncidentCard>
                    );
                  })}
                </ul>
              )}
            </section>

            <section aria-label="Resolved incidents" className="space-y-3">
              <h2 className="text-lg font-semibold">
                Resolved ({groups.resolved.length})
              </h2>
              {groups.resolved.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No resolved incidents.
                </p>
              ) : (
                <ul className="space-y-3">
                  {groups.resolved.map((incident) => (
                    <IncidentCard
                      key={incident.incident_id}
                      incident={incident}
                      enabledCount={server.enabled_count}
                      now={now}
                      admin={isAdmin}
                      formOpen={false}
                      disableActions
                      onPost={() => {}}
                      onResolve={() => {}}
                    />
                  ))}
                </ul>
              )}
            </section>
          </>
        )}
      </DataState>

      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        tone={resolving ? "warning" : "info"}
        title={
          creating
            ? "Publish to the whole venue?"
            : resolving
              ? "Resolve and notify the whole venue?"
              : "Post update to the whole venue?"
        }
        description={
          <>
            This is sent to every enabled workstation in the venue and shown to
            contestants. It cannot be edited afterwards
            {resolving
              ? ", and a resolved incident cannot be updated again"
              : ""}
            . Check spelling and wording first.
          </>
        }
        confirmLabel={
          creating ? "Publish" : resolving ? "Resolve" : "Post update"
        }
        onConfirm={publish}
        returnFocusRef={returnRef}
      >
        {draft && (
          <dl className="space-y-1 text-sm">
            {creating && (
              <div className="flex gap-2">
                <dt className="text-muted-foreground">Title</dt>
                <dd className="[overflow-wrap:anywhere]">
                  {draft.title.trim()}
                </dd>
              </div>
            )}
            <div className="flex gap-2">
              <dt className="text-muted-foreground">Status</dt>
              <dd>{STATUS_LABELS[draft.status]}</dd>
            </div>
            <div className="flex gap-2">
              <dt className="text-muted-foreground">Message</dt>
              <dd className="[overflow-wrap:anywhere]">
                {draft.message.trim()}
              </dd>
            </div>
          </dl>
        )}
      </ConfirmDialog>
    </div>
  );
}
