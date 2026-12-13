import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";

import { unwrap } from "@/api/errors";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";
import { EMPTY_LAYOUT, normalizeLayout, type Layout } from "./layout";

export const LAYOUT_KEY = ["workstation-layout"] as const;

/**
 * Physical layout and device groups. Until the first successful load, and
 * after a failed first load, `layout` is empty so seats fall back to the seat
 * code prefix map. After a failed refresh the last layout is kept and `stale`
 * is true.
 */
export function useLayout() {
  const { api } = useSessionScope();
  const query = useQuery({
    queryKey: LAYOUT_KEY,
    queryFn: async ({ signal }) =>
      normalizeLayout(
        await unwrap<unknown>(await api.getWorkstationLayout({ signal })),
      ),
    refetchInterval: LIST_POLL_MS,
  });
  const layout: Layout = useMemo(
    () => query.data ?? EMPTY_LAYOUT,
    [query.data],
  );
  return {
    query,
    layout,
    loaded: query.data !== undefined,
    stale: query.isError && query.data !== undefined,
    failed: query.isError && query.data === undefined,
  };
}
