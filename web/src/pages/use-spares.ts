import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";

import { unwrap } from "@/api/errors";
import type { SpareResponse } from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";

export const SPARES_KEY = ["spares"] as const;

/**
 * Designated spares from `GET /spares`. Spare identity comes only from this
 * list; an unbound device is never assumed to be a spare. `byId` is null until
 * the first successful load; after a failed refresh the last list is kept and
 * `stale` is true.
 */
export function useSpares(enabled = true) {
  const { api } = useSessionScope();
  const query = useQuery({
    queryKey: SPARES_KEY,
    queryFn: async ({ signal }) =>
      unwrap<SpareResponse[]>(await api.listSpares({ signal })),
    refetchInterval: LIST_POLL_MS,
    enabled,
  });
  const byId = useMemo(
    () =>
      query.data
        ? new Map(query.data.map((spare) => [spare.device_id, spare]))
        : null,
    [query.data],
  );
  return {
    query,
    spares: query.data ?? null,
    byId,
    stale: query.isError && query.data !== undefined,
    failed: query.isError && query.data === undefined,
  };
}
