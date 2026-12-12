import { describe, expect, it } from "vitest";

import type {
  DeviceEnvironment,
  EnvironmentBaseline,
} from "../api/generated/types";
import {
  baselineCandidate,
  countEnvironments,
  describeEnvironment,
  fieldRows,
  shortVersion,
  spareEnvironmentLabel,
} from "./environment";

const template = `sha256-${"a".repeat(64)}`;
const baseline: EnvironmentBaseline = {
  source_device_id: "s",
  saved_at_unix_ms: 1,
  client_version: "1.2.0",
  template_version: template,
};
const env = (
  comparison: DeviceEnvironment["comparison"],
  sample: DeviceEnvironment["sample"] = {
    client_version: "1.2.0",
    template_version: template,
    sampled_at_unix_ms: 2,
  },
): DeviceEnvironment => ({ device_id: "d", comparison, sample });

describe("describeEnvironment", () => {
  it("keeps match and no baseline quiet in lists", () => {
    expect(describeEnvironment(env("matches")).listLabel).toBeNull();
    expect(describeEnvironment(env("no_baseline")).listLabel).toBeNull();
    expect(describeEnvironment(env("matches")).label).toBe("Matches baseline");
  });

  it("flags difference", () => {
    const shown = describeEnvironment(env("different"));
    expect(shown.label).toBe("Differs from baseline");
    expect(shown.listLabel).toBe("Env differs");
  });

  it("derives the unknown reason from the sample", () => {
    expect(describeEnvironment(env("unknown", null)).explanation).toContain(
      "device not connected",
    );
    expect(
      describeEnvironment(
        env("unknown", {
          client_version: "1.2.0",
          template_version: null,
          sampled_at_unix_ms: 2,
        }),
      ).explanation,
    ).toContain("Template version not reported");
    expect(describeEnvironment(undefined).label).toBe("Incomplete sample");
  });
});

describe("spareEnvironmentLabel", () => {
  it("shows nothing without a baseline", () => {
    expect(spareEnvironmentLabel(env("no_baseline"), false)).toBeNull();
    expect(spareEnvironmentLabel(env("matches"), false)).toBeNull();
  });
  it("labels each comparison", () => {
    expect(spareEnvironmentLabel(env("matches"), true)).toBe("Env matches");
    expect(spareEnvironmentLabel(env("different"), true)).toBe("Env differs");
    expect(spareEnvironmentLabel(env("unknown", null), true)).toBe(
      "Env unknown",
    );
    expect(spareEnvironmentLabel(undefined, true)).toBe("Env unknown");
  });
});

describe("fieldRows", () => {
  it("marks equal and different fields", () => {
    const rows = fieldRows(
      baseline,
      env("different", {
        client_version: "1.3.0",
        template_version: template,
        sampled_at_unix_ms: 2,
      }),
    );
    expect(rows.map((row) => row.state)).toEqual(["different", "match"]);
  });
  it("marks a missing template and a missing sample", () => {
    const missing = fieldRows(
      baseline,
      env("unknown", {
        client_version: "1.2.0",
        template_version: null,
        sampled_at_unix_ms: 2,
      }),
    );
    expect(missing.map((row) => row.state)).toEqual(["match", "missing"]);
    expect(
      fieldRows(baseline, env("unknown", null)).map((row) => row.state),
    ).toEqual(["missing", "missing"]);
  });
  it("has no expected value without a baseline", () => {
    const rows = fieldRows(null, env("no_baseline"));
    expect(rows.map((row) => row.state)).toEqual([
      "no_baseline",
      "no_baseline",
    ]);
    expect(rows[0].expected).toBeNull();
  });
});

describe("shortVersion", () => {
  it("shortens template digests only", () => {
    expect(shortVersion(template)).toBe(`sha256-${"a".repeat(12)}…`);
    expect(shortVersion("sha256-abc")).toBe("sha256-abc");
    expect(shortVersion("1.2.0")).toBe("1.2.0");
  });
});

describe("countEnvironments", () => {
  it("counts a device missing from the list as unknown", () => {
    const byId = new Map([
      ["a", { ...env("different"), device_id: "a" }],
      ["b", { ...env("matches"), device_id: "b" }],
    ]);
    expect(countEnvironments(["a", "b", "c"], byId)).toEqual({
      no_baseline: 0,
      unknown: 1,
      matches: 1,
      different: 1,
    });
  });
});

describe("baselineCandidate", () => {
  it("requires both fields", () => {
    expect(baselineCandidate(env("matches"))).toEqual({
      client_version: "1.2.0",
      template_version: template,
    });
    expect(baselineCandidate(env("unknown", null))).toBeNull();
    expect(
      baselineCandidate(
        env("unknown", {
          client_version: "1.2.0",
          template_version: null,
          sampled_at_unix_ms: 2,
        }),
      ),
    ).toBeNull();
  });
});
