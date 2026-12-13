import type {
  DeviceEnvironment,
  EnvironmentBaseline,
  EnvironmentComparison,
} from "../api/generated/types";

export type EnvironmentDisplay = {
  /** Short heading for the sheet. */
  label: string;
  /** Why the comparison has this result. */
  explanation: string;
  /** Badge text in lists; null when the state stays quiet there. */
  listLabel: string | null;
};

const COMPARED = "Only client version and Home template version are compared.";

/**
 * The server computes the comparison; this only words it. An `unknown`
 * result gets its reason from the sample the server reported with it.
 */
export function describeEnvironment(
  environment: DeviceEnvironment | undefined,
): EnvironmentDisplay {
  const comparison = environment?.comparison ?? "unknown";
  switch (comparison) {
    case "no_baseline":
      return {
        label: "No baseline",
        explanation: `No baseline is confirmed, so nothing is compared. ${COMPARED}`,
        listLabel: null,
      };
    case "matches":
      return {
        label: "Matches baseline",
        explanation: `Client and Home template equal the baseline. ${COMPARED}`,
        listLabel: null,
      };
    case "different":
      return {
        label: "Differs from baseline",
        explanation: `Client version or Home template differs from the baseline. ${COMPARED}`,
        listLabel: "Env differs",
      };
    case "unknown": {
      const reason = !environment?.sample
        ? "No current sample (device not connected)"
        : environment.sample.template_version == null
          ? "Template version not reported"
          : "The sample could not be compared";
      return {
        label: "Incomplete sample",
        explanation: `${reason}, so the comparison is unknown.`,
        listLabel: "Env unknown",
      };
    }
  }
}

/** Spare pickers show every result except "no baseline". */
export function spareEnvironmentLabel(
  environment: DeviceEnvironment | undefined,
  hasBaseline: boolean,
) {
  if (!hasBaseline || environment?.comparison === "no_baseline") return null;
  switch (environment?.comparison ?? "unknown") {
    case "matches":
      return "Env matches";
    case "different":
      return "Env differs";
    default:
      return "Env unknown";
  }
}

export type FieldState = "match" | "different" | "missing" | "no_baseline";

export type FieldRow = {
  field: "Client version" | "Home template";
  expected: string | null;
  actual: string | null;
  state: FieldState;
};

function fieldState(
  baseline: string | null,
  actual: string | null,
  hasBaseline: boolean,
): FieldState {
  if (actual === null) return "missing";
  if (!hasBaseline) return "no_baseline";
  return baseline === actual ? "match" : "different";
}

/** Per-field display rows. The overall verdict is the server's, not these. */
export function fieldRows(
  baseline: EnvironmentBaseline | null,
  environment: DeviceEnvironment | undefined,
): FieldRow[] {
  const sample = environment?.sample ?? null;
  const hasBaseline = baseline !== null;
  const client = sample?.client_version ?? null;
  const template = sample?.template_version ?? null;
  return [
    {
      field: "Client version",
      expected: baseline?.client_version ?? null,
      actual: client,
      state: fieldState(baseline?.client_version ?? null, client, hasBaseline),
    },
    {
      field: "Home template",
      expected: baseline?.template_version ?? null,
      actual: template,
      state: fieldState(
        baseline?.template_version ?? null,
        template,
        hasBaseline,
      ),
    },
  ];
}

export const fieldStateText: Record<FieldState, string> = {
  match: "Match",
  different: "Different",
  missing: "Not reported",
  no_baseline: "No baseline",
};

const TEMPLATE_PREFIX = "sha256-";
const TEMPLATE_SHORT = 12;

/**
 * Shortened form of a version for tight spaces. Template digests keep the
 * prefix and the first 12 hex digits; callers must expose the full value.
 */
export function shortVersion(value: string) {
  if (value.startsWith(TEMPLATE_PREFIX)) {
    const digest = value.slice(TEMPLATE_PREFIX.length);
    return digest.length > TEMPLATE_SHORT
      ? `${TEMPLATE_PREFIX}${digest.slice(0, TEMPLATE_SHORT)}…`
      : value;
  }
  return value.length > 24 ? `${value.slice(0, 22)}…` : value;
}

export type EnvironmentCounts = Record<EnvironmentComparison, number>;

/**
 * Comparison counts over the given device IDs. A device the environment list
 * does not mention counts as unknown, never as matching.
 */
export function countEnvironments(
  deviceIds: readonly string[],
  byId: ReadonlyMap<string, DeviceEnvironment>,
): EnvironmentCounts {
  const counts: EnvironmentCounts = {
    no_baseline: 0,
    unknown: 0,
    matches: 0,
    different: 0,
  };
  for (const id of deviceIds)
    counts[byId.get(id)?.comparison ?? "unknown"] += 1;
  return counts;
}

/** A saveable sample has both versions; the server requires the same. */
export function baselineCandidate(
  environment: DeviceEnvironment | undefined,
): { client_version: string; template_version: string } | null {
  const sample = environment?.sample;
  if (!sample?.template_version || !sample.client_version) return null;
  return {
    client_version: sample.client_version,
    template_version: sample.template_version,
  };
}

/** Badge tone for an environment comparison; a missing entry is unknown. */
export function environmentTone(environment: DeviceEnvironment | undefined) {
  const comparison = environment?.comparison ?? "unknown";
  return comparison === "different"
    ? "different"
    : comparison === "matches"
      ? "matches"
      : "unknown";
}
