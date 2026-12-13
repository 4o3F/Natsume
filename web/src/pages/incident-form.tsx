import { TriangleAlert } from "lucide-react";

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { cn } from "@/lib/utils";
import {
  byteCount,
  CREATE_STATUSES,
  INCIDENT_LIMITS,
  INCIDENT_STATUSES,
  incidentIssue,
  issueMessage,
  MESSAGE_TEMPLATES,
  STATUS_LABELS,
  TITLE_TEMPLATES,
  type IncidentField,
  type IncidentStatus,
} from "./incident-text";

/** What the open form edits. `create` has no incident yet. */
export type FormTarget = { kind: "create" } | { kind: "update"; id: string };

/**
 * Edit draft. `revision` is the overview revision captured when the form was
 * opened (or last reconfirmed); background refreshes never replace it.
 */
export interface IncidentDraft {
  target: FormTarget;
  revision: number;
  title: string;
  status: IncidentStatus;
  message: string;
}

function FieldCounter({
  id,
  text,
  field,
}: {
  id: string;
  text: string;
  field: IncidentField;
}) {
  const bytes = byteCount(text);
  const limit = INCIDENT_LIMITS[field];
  return (
    <span
      id={id}
      className={cn(
        "text-xs tabular-nums text-muted-foreground",
        bytes > limit && "font-medium text-destructive",
      )}
    >
      {bytes} / {limit} bytes
    </span>
  );
}

/** Inline create or update form. Plain text only; the page owns submission. */
export function IncidentForm({
  draft,
  onChange,
  onSubmit,
  onCancel,
  onReconfirm,
  stale,
  blocked,
  busy,
}: {
  draft: IncidentDraft;
  onChange: (next: IncidentDraft) => void;
  onSubmit: () => void;
  onCancel: () => void;
  /** Adopt the latest overview revision and keep the text. */
  onReconfirm: () => void;
  /** The overview moved on since this form captured its revision. */
  stale: boolean;
  /** Reason publishing is impossible regardless of the text, if any. */
  blocked: string | null;
  busy: boolean;
}) {
  const creating = draft.target.kind === "create";
  const statuses = creating ? CREATE_STATUSES : INCIDENT_STATUSES;
  const { target } = draft;
  const prefix =
    target.kind === "create" ? "incident-new" : `incident-${target.id}`;
  const titleIssue = creating ? incidentIssue(draft.title, "title") : null;
  const messageIssue = incidentIssue(draft.message, "message");
  const invalid = !!titleIssue || !!messageIssue;
  const set = (patch: Partial<IncidentDraft>) =>
    onChange({ ...draft, ...patch });

  return (
    <form
      aria-label={creating ? "New incident" : "Post update"}
      className="min-w-0 space-y-4 border bg-card p-4"
      onSubmit={(event) => {
        event.preventDefault();
        if (!invalid && !stale && !blocked && !busy) onSubmit();
      }}
    >
      <p className="text-sm font-semibold">
        {creating ? "New incident" : "Post update"}
      </p>
      <p className="text-xs text-muted-foreground">
        Based on incident revision {draft.revision}. Write single-line English
        plain text that contestants can read; it is shown as typed.
      </p>
      {stale && (
        <Alert variant="warning">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Incidents changed</AlertTitle>
          <AlertDescription>
            <div className="space-y-2">
              <p>
                Another change was published after you opened this form. Your
                text is kept. Review the latest incidents, then reconfirm to
                continue.
              </p>
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={onReconfirm}
              >
                Reconfirm with latest
              </Button>
            </div>
          </AlertDescription>
        </Alert>
      )}
      {blocked && (
        <Alert variant="warning">
          <TriangleAlert aria-hidden="true" />
          <AlertTitle>Cannot publish</AlertTitle>
          <AlertDescription>{blocked}</AlertDescription>
        </Alert>
      )}

      {creating && (
        <div className="space-y-1.5">
          <div className="flex items-baseline justify-between gap-3">
            <Label htmlFor={`${prefix}-title`}>Title</Label>
            <FieldCounter
              id={`${prefix}-title-count`}
              text={draft.title}
              field="title"
            />
          </div>
          <Input
            id={`${prefix}-title`}
            value={draft.title}
            aria-invalid={titleIssue && draft.title !== "" ? true : undefined}
            aria-describedby={`${prefix}-title-count`}
            onChange={(event) => set({ title: event.target.value })}
          />
          {titleIssue && draft.title !== "" && (
            <p className="text-xs text-destructive">
              {issueMessage(titleIssue, "title")}
            </p>
          )}
          <div
            className="flex flex-wrap items-center gap-1"
            role="group"
            aria-label="Suggested wording"
          >
            <span className="text-xs text-muted-foreground">Templates</span>
            {TITLE_TEMPLATES.map((template) => (
              <Button
                key={template}
                type="button"
                size="xs"
                variant="ghost"
                onClick={() => set({ title: template })}
              >
                {template}
              </Button>
            ))}
          </div>
        </div>
      )}

      <fieldset className="space-y-1.5">
        <legend className="text-sm font-medium">Status</legend>
        <div className="flex flex-wrap gap-x-4 gap-y-1">
          {statuses.map((status) => (
            <label
              key={status}
              className="flex min-h-8 items-center gap-2 text-sm touch:min-h-12"
            >
              <input
                type="radio"
                name={`${prefix}-status`}
                checked={draft.status === status}
                onChange={() => set({ status })}
              />
              {STATUS_LABELS[status]}
            </label>
          ))}
        </div>
        {draft.status === "resolved" && (
          <p className="text-xs text-muted-foreground">
            Resolved is final: the incident cannot be updated again.
          </p>
        )}
      </fieldset>

      <div className="space-y-1.5">
        <div className="flex items-baseline justify-between gap-3">
          <Label htmlFor={`${prefix}-message`}>Message</Label>
          <FieldCounter
            id={`${prefix}-message-count`}
            text={draft.message}
            field="message"
          />
        </div>
        <Input
          id={`${prefix}-message`}
          value={draft.message}
          aria-invalid={messageIssue && draft.message !== "" ? true : undefined}
          aria-describedby={`${prefix}-message-count`}
          onChange={(event) => set({ message: event.target.value })}
        />
        {messageIssue && draft.message !== "" && (
          <p className="text-xs text-destructive">
            {issueMessage(messageIssue, "message")}
          </p>
        )}
        <Button
          type="button"
          size="xs"
          variant="ghost"
          onClick={() => set({ message: MESSAGE_TEMPLATES[draft.status] })}
        >
          Use template message for {STATUS_LABELS[draft.status].toLowerCase()}
        </Button>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" disabled={invalid || stale || !!blocked || busy}>
          {creating ? "Review and publish" : "Review and post"}
        </Button>
        <Button
          type="button"
          variant="ghost"
          disabled={busy}
          onClick={onCancel}
        >
          Cancel
        </Button>
      </div>
    </form>
  );
}
