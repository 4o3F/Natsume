import { useRef, useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { CircleAlert, CircleCheck, TriangleAlert } from "lucide-react";

import { ApiError, unwrap } from "@/api/errors";
import type {
  WorkstationWaiting,
  WorkstationWaitingStatus_Serialize as WaitingStatus,
} from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";
import { useSession } from "@/auth/use-session";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { DataState } from "@/components/data-state";
import { PageHeader } from "@/components/page-header";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { browserOffsetMinutes, formatTimestamp } from "@/lib/time";
import { cn } from "@/lib/utils";
import { WaitingPreview } from "./waiting-preview";
import { RotationReadOnly, RotationSwitch } from "./waiting-rotation";
import {
  describeChanges,
  hasAnnouncement,
  isWaitingUnchanged,
  scalarCount,
  singleParagraph,
  trimmedWaiting,
  waitingIssues,
  WAITING_LIMITS,
  type WaitingField,
  type WaitingIssue,
  type WaitingText,
} from "./waiting-text";

const QUERY_KEY = ["workstation-waiting"] as const;
const SAVED_BODY =
  "Connected workstations on the Waiting screen update automatically; offline ones show it after they reconnect.";

const FIELDS: { field: WaitingField; label: string; multiline: boolean }[] = [
  { field: "contest_name", label: "Contest name", multiline: false },
  { field: "announcement_zh", label: "Announcement (中文)", multiline: true },
  {
    field: "announcement_en",
    label: "Announcement (English)",
    multiline: true,
  },
];

const textareaClass =
  "block min-h-28 w-full resize-y rounded-none border-0 border-b border-border-strong bg-input px-4 py-2.5 text-sm outline-none placeholder:text-subtle-foreground focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring aria-invalid:outline-2 aria-invalid:-outline-offset-2 aria-invalid:outline-destructive";

function textOf(value: WaitingText): WaitingText {
  return {
    contest_name: value.contest_name,
    announcement_zh: value.announcement_zh,
    announcement_en: value.announcement_en,
    photo_rotation_enabled: value.photo_rotation_enabled,
  };
}

function formatTime(ms: number) {
  return formatTimestamp(ms, browserOffsetMinutes(ms));
}

function issueMessage(issue: WaitingIssue, over: number) {
  return issue === "control"
    ? "Contains control characters. Plain text in a single paragraph only; line breaks are not allowed."
    : `Over the limit by ${over}.`;
}

type Draft = { base: WaitingStatus; text: WaitingText };
type Pending = "save" | "withdraw" | null;

export function WaitingPage() {
  const { api, queryClient } = useSessionScope();
  const isAdmin = useSession().data?.role === "admin";
  const [edits, setEdits] = useState<Draft | null>(null);
  const [conflict, setConflict] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending>(null);
  const saveRef = useRef<HTMLButtonElement>(null);
  const withdrawRef = useRef<HTMLButtonElement>(null);

  const waiting = useQuery({
    queryKey: QUERY_KEY,
    queryFn: async ({ signal }) =>
      unwrap<WaitingStatus>(await api.getWorkstationWaiting({ signal })),
    refetchInterval: LIST_POLL_MS,
  });
  const server = waiting.data;

  const dirty =
    !!edits && !!server && !isWaitingUnchanged(edits.text, edits.base);
  const draft = dirty ? edits : null;
  const text = draft?.text ?? (server ? textOf(server) : null);
  const stale = !!draft && !!server && draft.base.revision !== server.revision;
  const changed = stale || conflict;
  const issues = text ? waitingIssues(text) : {};
  const invalid = Object.keys(issues).length > 0;

  const save = useMutation({
    mutationFn: async (body: WorkstationWaiting) =>
      unwrap<WaitingStatus>(await api.setWorkstationWaiting(body)),
    onSuccess: (saved) => {
      queryClient.setQueryData(QUERY_KEY, saved);
      setEdits(null);
      setConflict(false);
      setFailure(null);
      setNote(SAVED_BODY);
    },
    onError: (error) => {
      setNote(null);
      if (error instanceof ApiError && error.status === 409) {
        setConflict(true);
        setFailure(null);
        void waiting.refetch();
      } else {
        setFailure(
          error instanceof Error ? error.message : "The save request failed.",
        );
      }
    },
  });

  function edit<K extends keyof WaitingText>(field: K, value: WaitingText[K]) {
    if (!server || !text) return;
    const start = draft ?? { base: server, text };
    setNote(null);
    setFailure(null);
    setEdits({
      base: start.base,
      text: { ...start.text, [field]: value },
    });
  }

  function loadLatest() {
    setEdits(null);
    setConflict(false);
    setFailure(null);
    void waiting.refetch();
  }

  function confirm(kind: Exclude<Pending, null>) {
    if (!server || !text) return;
    setPending(null);
    if (kind === "save" && draft)
      save.mutate({
        revision: draft.base.revision,
        ...trimmedWaiting(draft.text),
      });
    if (kind === "withdraw")
      save.mutate({
        revision: server.revision,
        contest_name: server.contest_name,
        announcement_zh: "",
        announcement_en: "",
        photo_rotation_enabled: server.photo_rotation_enabled,
      });
  }

  const canSave = isAdmin && dirty && !invalid && !changed && !save.isPending;
  const canWithdraw =
    isAdmin &&
    !!server &&
    hasAnnouncement(server) &&
    !dirty &&
    !conflict &&
    !save.isPending;
  const changes =
    draft && server ? describeChanges(draft.base, draft.text) : [];

  return (
    <div className="min-w-0 space-y-6">
      <PageHeader
        title="Waiting screen"
        description="Contest name and manual announcement shown on workstations that are on the Waiting screen. Plain text only."
        actions={
          server && (
            <p className="text-sm text-muted-foreground">
              Revision {server.revision} · Last loaded{" "}
              {formatTime(waiting.dataUpdatedAt)}
            </p>
          )
        }
      />

      {server && waiting.isError && (
        <Alert variant="warning">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Refresh failed</AlertTitle>
          <AlertDescription>
            Values shown are from the last successful load at{" "}
            {formatTime(waiting.dataUpdatedAt)} and may be out of date.
          </AlertDescription>
        </Alert>
      )}
      {note && (
        <Alert variant="success" role="status">
          <CircleCheck aria-hidden="true" />
          <AlertTitle>Saved</AlertTitle>
          <AlertDescription>{SAVED_BODY}</AlertDescription>
        </Alert>
      )}
      {failure && (
        <Alert variant="destructive">
          <CircleAlert aria-hidden="true" />
          <AlertTitle>Save failed</AlertTitle>
          <AlertDescription>
            {failure}. Your edits are kept; nothing was retried automatically.
          </AlertDescription>
        </Alert>
      )}
      {changed && server && (
        <Alert variant="warning">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Changed by another administrator</AlertTitle>
          <AlertDescription>
            <div className="space-y-2">
              <p>
                Someone else saved while you were editing (latest revision{" "}
                {server.revision}).
                {draft
                  ? " Your edits are kept below but cannot be saved over it."
                  : ""}
              </p>
              <dl
                className="grid gap-x-3 gap-y-1 sm:grid-cols-[max-content_1fr]"
                aria-label="Latest saved values"
              >
                {FIELDS.map(({ field, label }) => (
                  <div key={field} className="contents">
                    <dt className="text-muted-foreground">{label}</dt>
                    <dd className="[overflow-wrap:anywhere]">
                      {server[field] || "—"}
                    </dd>
                  </div>
                ))}
                <dt className="text-muted-foreground">Team photo rotation</dt>
                <dd>{server.photo_rotation_enabled ? "On" : "Off"}</dd>
              </dl>
              <Button size="sm" variant="outline" onClick={loadLatest}>
                Load latest
              </Button>
            </div>
          </AlertDescription>
        </Alert>
      )}

      <DataState
        isLoading={waiting.isLoading}
        error={server ? null : waiting.error}
        isEmpty={!server}
        emptyLabel="Waiting screen settings unavailable"
      >
        {server && text && (
          <div className="grid gap-8 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
            {isAdmin ? (
              <form
                className="min-w-0 space-y-5"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (canSave) setPending("save");
                }}
              >
                {FIELDS.map(({ field, label, multiline }) => {
                  const limit = WAITING_LIMITS[field];
                  const count = scalarCount(text[field]);
                  const issue = issues[field];
                  const id = `waiting-${field}`;
                  const common = {
                    id,
                    value: text[field],
                    "aria-invalid": issue ? true : undefined,
                    "aria-describedby": `${id}-count${issue ? ` ${id}-error` : ""}`,
                  };
                  return (
                    <div key={field} className="space-y-1.5">
                      <div className="flex items-baseline justify-between gap-3">
                        <Label htmlFor={id}>{label}</Label>
                        <span
                          id={`${id}-count`}
                          className={cn(
                            "text-xs tabular-nums text-muted-foreground",
                            count > limit && "font-medium text-destructive",
                          )}
                        >
                          {count} / {limit}
                        </span>
                      </div>
                      {multiline ? (
                        <textarea
                          {...common}
                          className={textareaClass}
                          onKeyDown={(event) => {
                            if (event.key === "Enter") event.preventDefault();
                          }}
                          onChange={(event) =>
                            edit(field, singleParagraph(event.target.value))
                          }
                        />
                      ) : (
                        <Input
                          {...common}
                          onChange={(event) =>
                            edit(field, singleParagraph(event.target.value))
                          }
                        />
                      )}
                      {issue && (
                        <p
                          id={`${id}-error`}
                          className="text-xs text-destructive"
                        >
                          {issueMessage(issue, count - limit)}
                        </p>
                      )}
                    </div>
                  );
                })}
                <RotationSwitch
                  enabled={text.photo_rotation_enabled}
                  onChange={(value) => edit("photo_rotation_enabled", value)}
                  photoCount={server.photo_count}
                  teamCount={server.team_count}
                />
                <p className="text-xs text-muted-foreground">
                  Each announcement is a single paragraph of plain text.
                  Surrounding spaces are removed when saved. Leaving both
                  announcements empty withdraws the announcement.
                </p>
                <div className="flex flex-wrap items-center gap-2">
                  <Button ref={saveRef} type="submit" disabled={!canSave}>
                    Save and publish
                  </Button>
                  <Button
                    ref={withdrawRef}
                    type="button"
                    variant="destructive-outline"
                    disabled={!canWithdraw}
                    onClick={() => setPending("withdraw")}
                  >
                    Withdraw announcement
                  </Button>
                  {dirty && (
                    <Button type="button" variant="ghost" onClick={loadLatest}>
                      Discard edits
                    </Button>
                  )}
                </div>
                <p className="text-xs text-muted-foreground">
                  The Web cannot see which workstations display this. Connected
                  workstations on the Waiting screen update automatically;
                  offline ones show it after they reconnect.
                </p>
              </form>
            ) : (
              <dl
                className="min-w-0 space-y-4"
                aria-label="Current Waiting screen text"
              >
                {FIELDS.map(({ field, label }) => (
                  <div key={field} className="space-y-1">
                    <dt className="text-sm text-muted-foreground">{label}</dt>
                    <dd className="text-sm [overflow-wrap:anywhere]">
                      {server[field] || "—"}
                    </dd>
                  </div>
                ))}
                <RotationReadOnly
                  enabled={server.photo_rotation_enabled}
                  photoCount={server.photo_count}
                  teamCount={server.team_count}
                />
                <p className="text-xs text-muted-foreground">
                  Read-only. Only administrators can change the Waiting screen.
                </p>
              </dl>
            )}
            <WaitingPreview text={text} />
          </div>
        )}
      </DataState>

      <ConfirmDialog
        open={pending === "save"}
        onOpenChange={(open) => !open && setPending(null)}
        tone="info"
        title="Save and publish?"
        description="Publishes this text to all connected workstations on the Waiting screen. Offline workstations show it after they reconnect."
        confirmLabel="Save and publish"
        onConfirm={() => confirm("save")}
        returnFocusRef={saveRef}
      >
        {changes.length > 0 && (
          <ul className="list-disc space-y-1 pl-5 text-sm">
            {changes.map((line) => (
              <li key={line} className="[overflow-wrap:anywhere]">
                {line}
              </li>
            ))}
          </ul>
        )}
      </ConfirmDialog>
      <ConfirmDialog
        open={pending === "withdraw"}
        onOpenChange={(open) => !open && setPending(null)}
        tone="warning"
        title="Withdraw announcement?"
        description="Clears both announcements and keeps the contest name. Connected workstations on the Waiting screen stop showing the announcement."
        confirmLabel="Withdraw announcement"
        onConfirm={() => confirm("withdraw")}
        returnFocusRef={withdrawRef}
      />
    </div>
  );
}
