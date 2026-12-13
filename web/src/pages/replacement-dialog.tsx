import { useEffect, useState, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router";
import { TriangleAlert } from "lucide-react";

import { unwrap } from "@/api/errors";
import type {
  AccountResponse_Serialize as Account,
  BindingResponse,
  DeviceResponse_Serialize as Device,
  ReplacementResponse,
  SeatResponse,
} from "@/api/generated/types";
import { LIST_POLL_MS } from "@/api/polling";
import { useSessionScope } from "@/auth/session-context";
import { ConvergenceBadge } from "@/components/device-status";
import { connections, tones } from "@/components/device-status-style";
import { TeamName } from "@/components/roster-team";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import {
  classifyReplacementFailure,
  clearStoredReplacement,
  newMachineReadiness,
  saveStoredReplacement,
  type StoredReplacement,
} from "./replacement";
import { environmentTone, spareEnvironmentLabel } from "./environment";
import { EnvironmentBadge } from "./environment-views";
import { isSpareReady, spareDisplays } from "./spares";
import { useEnvironments } from "./use-environments";
import { SPARES_KEY, useSpares } from "./use-spares";

type Phase =
  | { kind: "compose" }
  | { kind: "sending"; request: StoredReplacement }
  | { kind: "unknown"; request: StoredReplacement }
  | {
      kind: "done";
      request: StoredReplacement;
      response: ReplacementResponse;
    }
  | { kind: "stopped"; request: StoredReplacement; message: string };

const COPY =
  "Local files are not transferred. The original machine keeps its files, will be disabled, and cannot regain this seat. The new machine stays on the Waiting screen.";

function useInvalidateReplacement() {
  const queryClient = useQueryClient();
  return () =>
    Promise.all(
      [SPARES_KEY, ["devices"], ["bindings"]].map((queryKey) =>
        queryClient.invalidateQueries({ queryKey }),
      ),
    );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0">{children}</dd>
    </>
  );
}

export function ReplacementDialog({
  originalId,
  operatorId,
  initial,
  autoCheck,
  onStored,
  onClose,
}: {
  originalId: string;
  operatorId: string;
  initial: StoredReplacement | null;
  autoCheck: boolean;
  onStored: (value: StoredReplacement | null) => void;
  onClose: () => void;
}) {
  const { api } = useSessionScope();
  const queryClient = useQueryClient();
  const invalidate = useInvalidateReplacement();
  const [phase, setPhase] = useState<Phase>(
    initial
      ? { kind: autoCheck ? "sending" : "unknown", request: initial }
      : { kind: "compose" },
  );
  const [selected, setSelected] = useState<string | null>(null);
  const [isolated, setIsolated] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);

  const devices = useQuery({
    queryKey: ["devices", "all"],
    queryFn: async ({ signal }) =>
      unwrap<Device[]>(await api.listDevices(undefined, { signal })),
    refetchInterval: LIST_POLL_MS,
  });
  const bindings = useQuery({
    queryKey: ["bindings"],
    queryFn: async () => unwrap<BindingResponse[]>(await api.listBindings()),
    refetchInterval: LIST_POLL_MS,
  });
  const seats = useQuery({
    queryKey: ["seats"],
    queryFn: async () => unwrap<SeatResponse[]>(await api.listSeats()),
    refetchInterval: LIST_POLL_MS,
  });
  const accounts = useQuery({
    queryKey: ["accounts"],
    queryFn: async () => unwrap<Account[]>(await api.listAccounts()),
    refetchInterval: LIST_POLL_MS,
  });
  const spareList = useSpares();
  const environments = useEnvironments();

  const deviceById = new Map(devices.data?.map((d) => [d.device_id, d]));
  const request = phase.kind === "compose" ? null : phase.request;
  const originalDevice = deviceById.get(
    request?.original_device_id ?? originalId,
  );
  const binding = bindings.data?.find((item) => item.device_id === originalId);
  // After the transfer the original no longer has a binding; follow the seat
  // by its code from the saved request instead.
  const seat = seats.data?.find((item) =>
    request
      ? item.seat_code === request.seat_code
      : item.seat_id === binding?.seat_id,
  );
  const team = accounts.data?.find(
    (account) => account.team?.seat_id === seat?.seat_id,
  )?.team;
  const seatCode = request?.seat_code ?? seat?.seat_code ?? null;
  const originalOffline =
    originalDevice?.convergence.connection_state !== "active";

  async function send(next: StoredReplacement) {
    setPhase({ kind: "sending", request: next });
    try {
      const response = await unwrap<ReplacementResponse>(
        await api.replaceDevice(next.original_device_id, next.body),
      );
      clearStoredReplacement(window.sessionStorage, operatorId);
      onStored(null);
      setPhase({ kind: "done", request: next, response });
    } catch (error) {
      const failure = classifyReplacementFailure(error);
      if (failure.kind === "unknown") {
        setPhase({ kind: "unknown", request: next });
      } else {
        clearStoredReplacement(window.sessionStorage, operatorId);
        onStored(null);
        setPhase({ kind: "stopped", request: next, message: failure.message });
      }
    }
    await invalidate();
  }

  useEffect(() => {
    // Check result from the page notice resends the stored request at once.
    // The microtask keeps the first state update out of the effect body.
    if (autoCheck && initial) void Promise.resolve().then(() => send(initial));
    // Runs once on mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function confirm() {
    if (!binding || !selected || !isolated) return;
    // The latest polled list decides, not the state when the dialog opened.
    const latest = queryClient
      .getQueryData<{ device_id: string; status: string }[]>(SPARES_KEY)
      ?.find((item) => item.device_id === selected);
    if (latest?.status !== "ready") {
      setLocalError(
        "The chosen spare is no longer ready. Choose another spare.",
      );
      return;
    }
    const next: StoredReplacement = {
      original_device_id: originalId,
      seat_code: seat?.seat_code ?? "",
      body: {
        previous_binding_id: binding.binding_id,
        spare_device_id: selected,
        original_isolated: true,
      },
    };
    try {
      saveStoredReplacement(window.sessionStorage, operatorId, next);
    } catch {
      setLocalError(
        "Cannot save the request in this browser tab. Nothing was sent.",
      );
      return;
    }
    setLocalError(null);
    onStored(next);
    void send(next);
  }

  function discard() {
    clearStoredReplacement(window.sessionStorage, operatorId);
    onStored(null);
    onClose();
  }

  const sending = phase.kind === "sending";
  const rows = (spareList.spares ?? [])
    .map((spare) => ({ spare, device: deviceById.get(spare.device_id) }))
    .sort(
      (a, b) =>
        Number(isSpareReady(b.spare.status)) -
        Number(isSpareReady(a.spare.status)),
    );
  const chosenReady = rows.some(
    ({ spare }) => spare.device_id === selected && isSpareReady(spare.status),
  );
  const canConfirm =
    phase.kind === "compose" &&
    chosenReady &&
    isolated &&
    binding !== undefined &&
    originalDevice !== undefined;

  return (
    <Dialog open onOpenChange={(open) => !open && !sending && onClose()}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>Replace device</DialogTitle>
          <DialogDescription>
            Move seat {seatCode ?? "—"} to a ready spare in one server
            transaction.
          </DialogDescription>
        </DialogHeader>

        <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm">
          <Fact label="Seat">
            <span className="font-mono font-semibold">{seatCode ?? "—"}</span>
          </Fact>
          <Fact label="Team">
            <TeamName team={team} />
          </Fact>
          <Fact label="Original device">
            {originalDevice ? (
              <span className="flex flex-wrap items-center gap-2">
                <code className="font-mono text-xs break-all">
                  {originalDevice.machine_hardware_id}
                </code>
                <Badge
                  variant={
                    tones[
                      connections[originalDevice.convergence.connection_state]
                        .key
                    ].badge
                  }
                >
                  {
                    connections[originalDevice.convergence.connection_state]
                      .label
                  }
                </Badge>
              </span>
            ) : (
              <span className="text-muted-foreground">Unknown</span>
            )}
          </Fact>
        </dl>

        {phase.kind === "compose" && originalOffline && originalDevice && (
          <Alert variant="warning">
            <TriangleAlert aria-hidden="true" />
            <AlertTitle>Original machine is not reporting</AlertTitle>
            <AlertDescription>
              Its contest session may still be running. Staff must confirm on
              site that it is isolated before this replacement.
            </AlertDescription>
          </Alert>
        )}

        {phase.kind === "compose" && (
          <>
            <fieldset className="space-y-2" disabled={sending}>
              <legend className="mb-2 text-sm font-semibold">Spare</legend>
              <div
                role="radiogroup"
                aria-label="Spare device"
                className="divide-y border"
              >
                {rows.map(({ spare, device }) => {
                  const ready = isSpareReady(spare.status);
                  const display = spareDisplays[spare.status];
                  const environment = environments.byId?.get(spare.device_id);
                  const environmentLabel = spareEnvironmentLabel(
                    environment,
                    environments.baseline !== null,
                  );
                  return (
                    <label
                      key={spare.device_id}
                      className="flex items-start gap-3 px-3 py-2 text-sm has-[:disabled]:cursor-not-allowed has-[:disabled]:text-muted-foreground"
                    >
                      <input
                        type="radio"
                        name="replacement-spare"
                        className="mt-1 size-4 accent-foreground"
                        disabled={!ready}
                        checked={selected === spare.device_id}
                        onChange={() => setSelected(spare.device_id)}
                      />
                      <span className="min-w-0 flex-1">
                        <span className="flex flex-wrap items-center gap-2">
                          <code className="font-mono text-xs break-all">
                            {device?.machine_hardware_id ?? spare.device_id}
                          </code>
                          <Badge variant={ready ? "success" : "muted"}>
                            {display.label}
                          </Badge>
                          {environmentLabel && (
                            <EnvironmentBadge
                              label={environmentLabel}
                              tone={environmentTone(environment)}
                            />
                          )}
                        </span>
                        {!ready && (
                          <span className="block text-xs">
                            {display.explanation}
                          </span>
                        )}
                      </span>
                    </label>
                  );
                })}
                {rows.length === 0 && (
                  <p className="px-3 py-2 text-sm text-muted-foreground">
                    {spareList.failed
                      ? "The spare list failed to load."
                      : spareList.spares
                        ? "No designated spares. Mark a device as a spare in Devices first."
                        : "Loading spares…"}
                  </p>
                )}
              </div>
              {spareList.stale && (
                <p className="text-xs text-warning-strong">
                  The spare list failed to refresh; statuses may be out of date.
                </p>
              )}
            </fieldset>

            <p className="text-sm text-muted-foreground">{COPY}</p>

            <div className="flex items-start gap-3">
              <Checkbox
                id="replacement-isolated"
                className="mt-0.5"
                checked={isolated}
                onCheckedChange={(value) => setIsolated(value === true)}
              />
              <Label
                htmlFor="replacement-isolated"
                className="text-sm text-foreground"
              >
                The original machine is isolated on site
              </Label>
            </div>
            {!binding && bindings.data && (
              <p className="text-sm text-destructive">
                The original machine has no current binding, so it cannot be
                replaced.
              </p>
            )}
            {localError && (
              <p role="alert" className="text-sm text-destructive">
                {localError}
              </p>
            )}
          </>
        )}

        {(phase.kind === "sending" || phase.kind === "unknown") && (
          <div className="space-y-3">
            {phase.kind === "unknown" ? (
              <Alert variant="warning">
                <TriangleAlert aria-hidden="true" />
                <AlertTitle>Result unknown</AlertTitle>
                <AlertDescription>
                  The request may or may not have reached the server. Check
                  result resends the identical saved request; the server answers
                  with the existing transfer if it already happened.
                </AlertDescription>
              </Alert>
            ) : (
              <p role="status" className="text-sm text-muted-foreground">
                Sending the replacement request…
              </p>
            )}
            <SavedRequest
              request={phase.request}
              spare={deviceById.get(phase.request.body.spare_device_id)}
            />
          </div>
        )}

        {phase.kind === "stopped" && (
          <Alert variant="destructive">
            <TriangleAlert aria-hidden="true" />
            <AlertTitle>Replacement not applied</AlertTitle>
            <AlertDescription>{phase.message}</AlertDescription>
          </Alert>
        )}

        {phase.kind === "done" && (
          <ReplacementResult
            request={phase.request}
            response={phase.response}
            spare={deviceById.get(phase.request.body.spare_device_id)}
            bindings={bindings.data}
          />
        )}

        <DialogFooter>
          {phase.kind === "unknown" && (
            <>
              <Button type="button" variant="outline" onClick={discard}>
                Discard
              </Button>
              <Button type="button" onClick={() => void send(phase.request)}>
                Check result
              </Button>
            </>
          )}
          {phase.kind === "compose" && (
            <>
              <Button type="button" variant="outline" onClick={onClose}>
                Cancel
              </Button>
              <Button
                type="button"
                variant="destructive"
                disabled={!canConfirm}
                onClick={confirm}
              >
                Replace device
              </Button>
            </>
          )}
          {(phase.kind === "done" || phase.kind === "stopped") && (
            <Button type="button" variant="outline" onClick={onClose}>
              Close
            </Button>
          )}
          {sending && (
            <Button type="button" loading disabled>
              Sending
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function SavedRequest({
  request,
  spare,
}: {
  request: StoredReplacement;
  spare: Device | undefined;
}) {
  return (
    <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-xs">
      <Fact label="Spare">
        <code className="font-mono break-all">
          {spare?.machine_hardware_id ?? request.body.spare_device_id}
        </code>
      </Fact>
      <Fact label="Original binding">
        <code className="font-mono break-all">
          {request.body.previous_binding_id}
        </code>
      </Fact>
    </dl>
  );
}

function ReplacementResult({
  request,
  response,
  spare,
  bindings,
}: {
  request: StoredReplacement;
  response: ReplacementResponse;
  spare: Device | undefined;
  bindings: BindingResponse[] | undefined;
}) {
  const readiness = newMachineReadiness(spare, response.replacement_binding_id);
  const listed = bindings?.find(
    (item) => item.binding_id === response.replacement_binding_id,
  );
  return (
    <div className="space-y-4">
      <section aria-label="Binding change" className="space-y-1">
        <h3 className="text-sm font-semibold">Binding change</h3>
        <p className="text-sm">
          Seat {request.seat_code} now has binding{" "}
          <code className="font-mono text-xs break-all">
            {response.replacement_binding_id}
          </code>
          {response.replayed
            ? ". The server had already recorded this transfer (replayed)."
            : "."}
        </p>
        <p className="text-xs text-muted-foreground">
          {listed
            ? "Confirmed in the latest binding list."
            : "Not yet visible in the binding list; it refreshes automatically."}{" "}
          This receipt confirms the database transfer only.
        </p>
      </section>

      <section aria-label="New machine" className="space-y-2">
        <h3 className="text-sm font-semibold">
          New machine{" "}
          <code className="font-mono text-xs font-normal">
            {spare?.machine_hardware_id ?? request.body.spare_device_id}
          </code>
        </h3>
        {readiness.kind === "reported" ? (
          <>
            <p className="text-sm font-medium">
              {readiness.readyOnWaiting
                ? "Ready on the Waiting screen"
                : "Not ready yet"}
            </p>
            <ul className="divide-y border text-sm">
              {readiness.rows.map((row) => (
                <li
                  key={row.name}
                  className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2"
                >
                  <span className="w-36 shrink-0 font-medium">{row.name}</span>
                  {row.status && <ConvergenceBadge status={row.status} />}
                  {row.detail && (
                    <span className="text-xs text-muted-foreground">
                      {row.detail}
                    </span>
                  )}
                </li>
              ))}
            </ul>
          </>
        ) : (
          <p className="text-sm text-muted-foreground">
            Waiting for the device to report. No state of the new machine is
            confirmed yet.
          </p>
        )}
      </section>

      <section aria-label="Remaining items" className="space-y-1">
        <h3 className="text-sm font-semibold">Remaining items</h3>
        <ul className="list-disc space-y-1 pl-5 text-sm">
          <li>
            The new machine stays on Waiting. Switch it to the contest desktop
            manually from{" "}
            <Link to="/targets" className="underline">
              Targets
            </Link>
            .
          </li>
          <li>The original machine is disabled and cannot regain the seat.</li>
          <li>No files were moved; the original keeps its local files.</li>
        </ul>
      </section>
    </div>
  );
}
