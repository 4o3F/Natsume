import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";

import { unwrap } from "@/api/errors";
import type { EnvironmentOverview_Serialize as Overview } from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";

export const ENVIRONMENTS_KEY = ["workstation-environments"] as const;

/**
 * Environment baseline and per-device samples. `byId` is null until the first
 * successful load; after a failed refresh the last data is kept and `stale`
 * is true. The comparison verdict comes from the server.
 */
export function useEnvironments(enabled = true) {
  const { api } = useSessionScope();
  const query = useQuery({
    queryKey: ENVIRONMENTS_KEY,
    queryFn: async ({ signal }) =>
      unwrap<Overview>(await api.listWorkstationEnvironments({ signal })),
    refetchInterval: LIST_POLL_MS,
    enabled,
  });
  const byId = useMemo(
    () =>
      query.data
        ? new Map(query.data.devices.map((entry) => [entry.device_id, entry]))
        : null,
    [query.data],
  );
  return {
    query,
    byId,
    baseline: query.data?.baseline ?? null,
    stale: query.isError && query.data !== undefined,
    failed: query.isError && query.data === undefined,
  };
}
