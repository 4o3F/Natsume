import { useQuery } from "@tanstack/react-query";

import { ApiError, unwrap } from "@/api/errors";
import type { BatchDetailResponse_Serialize as BatchDetail } from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";

export const BATCH_KEY = ["target-submissions"] as const;

export function batchErrorText(error: unknown) {
  if (error instanceof ApiError) {
    return error.status === 404
      ? "Operation not found or not yours"
      : error.title;
  }
  return error instanceof Error ? error.message : "Request failed";
}

/** Fetches one batch detail; the key is shared by the result and history. */
export function useBatchDetail(operationId: string | null) {
  const { api } = useSessionScope();
  return useQuery({
    queryKey: [...BATCH_KEY, operationId],
    queryFn: async ({ signal }) =>
      unwrap<BatchDetail>(
        await api.getTargetSubmission(operationId ?? "", { signal }),
      ),
    enabled: operationId !== null,
    refetchInterval: LIST_POLL_MS,
  });
}
