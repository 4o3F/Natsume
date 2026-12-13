/** Status order of an incident; `resolved` is terminal. */
export const INCIDENT_STATUSES = [
  "investigating",
  "identified",
  "monitoring",
  "resolved",
] as const;
export type IncidentStatus = (typeof INCIDENT_STATUSES)[number];

/** Statuses an incident can be opened with. */
export const CREATE_STATUSES: readonly IncidentStatus[] = [
  "investigating",
  "identified",
  "monitoring",
];

/** Maximum number of unresolved incidents at the same time. */
export const MAX_ACTIVE_INCIDENTS = 4;

/** Limits in UTF-8 bytes, mirroring the server validation. */
export const INCIDENT_LIMITS = { title: 96, message: 512 } as const;
export type IncidentField = keyof typeof INCIDENT_LIMITS;
export type IncidentIssue = "empty" | "control" | "too_long";

export const STATUS_LABELS: Record<IncidentStatus, string> = {
  investigating: "Investigating",
  identified: "Identified",
  monitoring: "Monitoring",
  resolved: "Resolved",
};

const encoder = new TextEncoder();

/** UTF-8 byte length of the trimmed text, which is what the server stores. */
export function byteCount(text: string): number {
  return encoder.encode(text.trim()).length;
}

/** Single-line plain text: trimmed, non-empty, no control characters or U+2028/U+2029, bounded. */
export function incidentIssue(
  text: string,
  field: IncidentField,
): IncidentIssue | null {
  const trimmed = text.trim();
  if (trimmed === "") return "empty";
  if (/[\p{Cc}\u2028\u2029]/u.test(trimmed)) return "control";
  return byteCount(trimmed) > INCIDENT_LIMITS[field] ? "too_long" : null;
}

export function issueMessage(issue: IncidentIssue, field: IncidentField) {
  const name = field === "title" ? "Title" : "Message";
  if (issue === "empty") return `${name} is required.`;
  if (issue === "control")
    return `${name} contains control or line separator characters. Use single-line plain text.`;
  return `${name} is over the ${INCIDENT_LIMITS[field]} byte limit.`;
}

/** Minimal shape needed to group and sort incidents. */
export interface IncidentLike {
  incident_id: string;
  updates: { status: IncidentStatus; created_at_unix_ms: number }[];
}

/** Updates arrive newest first, so the first one carries the current status. */
export function currentStatus(incident: IncidentLike): IncidentStatus {
  return incident.updates[0]?.status ?? "investigating";
}

export function isResolved(incident: IncidentLike): boolean {
  return currentStatus(incident) === "resolved";
}

export function lastUpdateMs(incident: IncidentLike): number {
  return incident.updates[0]?.created_at_unix_ms ?? 0;
}

export function startedMs(incident: IncidentLike): number {
  return incident.updates[incident.updates.length - 1]?.created_at_unix_ms ?? 0;
}

/** Splits into active and resolved groups, most recently updated first. */
export function groupIncidents<T extends IncidentLike>(
  incidents: readonly T[],
) {
  const newest = (a: T, b: T) => lastUpdateMs(b) - lastUpdateMs(a);
  return {
    active: incidents.filter((i) => !isResolved(i)).sort(newest),
    resolved: incidents.filter(isResolved).sort(newest),
  };
}

/** Active incidents run until now; resolved ones end at their last update. */
export function incidentDurationMs(incident: IncidentLike, now: number) {
  const end = isResolved(incident) ? lastUpdateMs(incident) : now;
  return Math.max(0, end - startedMs(incident));
}

export type IncidentFailure =
  | "revision_changed"
  | "limit_reached"
  | "resolved"
  | "invalid"
  | "not_found"
  | "other";

/** Maps an API error code to the behavior the page needs. */
export function classifyIncidentError(code: string): IncidentFailure {
  switch (code.toLowerCase()) {
    case "incident_revision_changed":
      return "revision_changed";
    case "incident_limit_reached":
      return "limit_reached";
    case "incident_resolved":
      return "resolved";
    case "invalid_incident":
      return "invalid";
    case "incident_not_found":
      return "not_found";
    default:
      return "other";
  }
}

/** Editable starting points for common contest incidents. */
export const TITLE_TEMPLATES = [
  "Network connectivity issue",
  "Judging delay",
  "Printing unavailable",
  "Scoreboard delay",
] as const;

export const MESSAGE_TEMPLATES: Record<IncidentStatus, string> = {
  investigating:
    "We are investigating the issue. Please keep working; no action is needed.",
  identified: "The cause has been identified and we are working on a fix.",
  monitoring: "A fix has been applied and we are monitoring the result.",
  resolved: "The issue has been resolved. Thank you for your patience.",
};
