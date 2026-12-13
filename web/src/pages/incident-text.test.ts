import { describe, expect, it } from "vitest";

import {
  byteCount,
  classifyIncidentError,
  groupIncidents,
  incidentDurationMs,
  incidentIssue,
  type IncidentStatus,
} from "./incident-text";

function incident(id: string, ...updates: [IncidentStatus, number][]) {
  return {
    incident_id: id,
    updates: updates.map(([status, created_at_unix_ms]) => ({
      status,
      created_at_unix_ms,
    })),
  };
}

describe("incidentIssue", () => {
  it("rejects empty and whitespace-only text", () => {
    expect(incidentIssue("", "title")).toBe("empty");
    expect(incidentIssue("   ", "message")).toBe("empty");
  });

  it("rejects control characters but allows surrounding whitespace", () => {
    expect(incidentIssue("a\nb", "message")).toBe("control");
    expect(incidentIssue("a\u0007b", "title")).toBe("control");
    expect(incidentIssue("  ok  ", "title")).toBeNull();
    expect(incidentIssue("ok\n", "title")).toBeNull();
  });

  it("rejects the Unicode line and paragraph separators", () => {
    expect(incidentIssue("a\u2028b", "message")).toBe("control");
    expect(incidentIssue("a\u2029b", "title")).toBe("control");
  });

  it("counts UTF-8 bytes of the trimmed text", () => {
    expect(byteCount("  é  ")).toBe(2);
    expect(incidentIssue("a".repeat(96), "title")).toBeNull();
    expect(incidentIssue("a".repeat(97), "title")).toBe("too_long");
    // 48 two-byte characters are exactly 96 bytes; 49 are over.
    expect(incidentIssue("é".repeat(48), "title")).toBeNull();
    expect(incidentIssue("é".repeat(49), "title")).toBe("too_long");
    expect(incidentIssue("a".repeat(512), "message")).toBeNull();
    expect(incidentIssue("a".repeat(513), "message")).toBe("too_long");
    expect(incidentIssue("😀".repeat(128), "message")).toBeNull();
    expect(incidentIssue("😀".repeat(129), "message")).toBe("too_long");
  });
});

describe("groupIncidents", () => {
  it("splits by newest status and sorts by latest update", () => {
    const old = incident("old", ["investigating", 100], ["identified", 50]);
    const fresh = incident("fresh", ["monitoring", 300], ["investigating", 10]);
    const done = incident("done", ["resolved", 200], ["investigating", 20]);
    const done2 = incident("done2", ["resolved", 400], ["investigating", 30]);
    const groups = groupIncidents([old, done, fresh, done2]);
    expect(groups.active.map((i) => i.incident_id)).toEqual(["fresh", "old"]);
    expect(groups.resolved.map((i) => i.incident_id)).toEqual([
      "done2",
      "done",
    ]);
  });

  it("measures duration to now for active and to the last update when resolved", () => {
    const active = incident(
      "a",
      ["monitoring", 5_000],
      ["investigating", 1_000],
    );
    const done = incident("d", ["resolved", 4_000], ["investigating", 1_000]);
    expect(incidentDurationMs(active, 11_000)).toBe(10_000);
    expect(incidentDurationMs(done, 99_000)).toBe(3_000);
  });
});

describe("classifyIncidentError", () => {
  it("maps documented codes", () => {
    expect(classifyIncidentError("incident_revision_changed")).toBe(
      "revision_changed",
    );
    expect(classifyIncidentError("incident_limit_reached")).toBe(
      "limit_reached",
    );
    expect(classifyIncidentError("incident_resolved")).toBe("resolved");
    expect(classifyIncidentError("invalid_incident")).toBe("invalid");
    expect(classifyIncidentError("incident_not_found")).toBe("not_found");
    expect(classifyIncidentError("INTERNAL_ERROR")).toBe("other");
  });
});
