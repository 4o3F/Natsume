import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";

import { unwrap } from "@/api/errors";
import type {
  BindingResponse,
  DeviceResponse_Serialize as Device,
  DeviceSummaries_Serialize as DeviceSummaries,
  SeatResponse,
} from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";
import { SUMMARY_WINDOW_MS } from "./device-summaries";
import { classifyIssues } from "./device-issues";
import { EMPTY_LAYOUT, normalizeLayout } from "./layout";
import { LAYOUT_KEY } from "./use-layout";
import { areaOverview, freshness, seatOverview, type Source } from "./monitor";

// An unattended wall must keep polling in a hidden or unfocused tab, so every
// query opts in to background refetching. Query keys match the Seats and
// Devices pages, which share the cache.
const poll = {
  refetchInterval: LIST_POLL_MS,
  refetchIntervalInBackground: true,
} as const;

/** All data behind the monitoring wall; read-only GET queries only. */
export function useMonitor() {
  const { api } = useSessionScope();
  const seats = useQuery({
    queryKey: ["seats"],
    queryFn: async () => unwrap<SeatResponse[]>(await api.listSeats()),
    ...poll,
  });
  const bindings = useQuery({
    queryKey: ["bindings"],
    queryFn: async () => unwrap<BindingResponse[]>(await api.listBindings()),
    ...poll,
  });
  const devices = useQuery({
    queryKey: ["devices", "all"],
    queryFn: async ({ signal }) =>
      unwrap<Device[]>(await api.listDevices(undefined, { signal })),
    ...poll,
  });
  const summaries = useQuery({
    queryKey: ["journal", "device-summaries", SUMMARY_WINDOW_MS],
    queryFn: async ({ signal }) =>
      unwrap<DeviceSummaries>(
        await api.listDeviceSummaries(SUMMARY_WINDOW_MS, { signal }),
      ),
    ...poll,
  });
  const layoutQuery = useQuery({
    queryKey: LAYOUT_KEY,
    queryFn: async ({ signal }) =>
      normalizeLayout(
        await unwrap<unknown>(await api.getWorkstationLayout({ signal })),
      ),
    ...poll,
  });

  const core = seats.data && bindings.data && devices.data;
  const overview = useMemo(
    () =>
      seats.data && bindings.data && devices.data
        ? seatOverview(seats.data, bindings.data, devices.data)
        : null,
    [seats.data, bindings.data, devices.data],
  );
  const areas = useMemo(
    () =>
      seats.data && bindings.data && devices.data
        ? areaOverview(
            layoutQuery.data ?? EMPTY_LAYOUT,
            seats.data,
            bindings.data,
            devices.data,
          )
        : null,
    [layoutQuery.data, seats.data, bindings.data, devices.data],
  );
  const issues = useMemo(
    () =>
      devices.data
        ? classifyIssues(devices.data, summaries.data?.devices ?? null)
        : null,
    [devices.data, summaries.data],
  );
  const sources: Source[] = [
    ["Seats", seats],
    ["Bindings", bindings],
    ["Devices", devices],
    ["Connection history", summaries],
    ["Layout", layoutQuery],
  ].map(([name, query]) => {
    const q = query as typeof seats;
    return {
      name: name as string,
      updatedAt: q.data !== undefined ? q.dataUpdatedAt : null,
      failed: q.isError,
    };
  });
  return {
    overview,
    areas,
    issues,
    journal: summaries.data?.journal,
    fresh: freshness(sources),
    coreMissing: !core,
    loading: !core && !seats.isError && !bindings.isError && !devices.isError,
    summariesUnavailable: summaries.isError && !summaries.data,
  };
}
