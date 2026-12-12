import { useId } from "react";

import type { DeviceResponse_Serialize as Device } from "@/api/generated/types";

import { targetOperations, type TargetOperation } from "./target-operations";
import { classifyImpact, deviceLabel } from "./target-review";

function count(value: number) {
  return `${value} ${value === 1 ? "device" : "devices"}`;
}

/**
 * Impact summary inside a confirmation dialog. Counts come from the last
 * received reports; the Server decides the final device list at submission.
 */
export function TargetImpactPreview({
  operation,
  scope,
  devices,
  spareNote,
}: {
  operation: TargetOperation;
  scope: string;
  devices: Device[];
  /** Fleet-wide scope only: how many enabled spares the scope includes. */
  spareNote?: string;
}) {
  const impact = classifyImpact(devices, operation);
  const poweroff = operation === "poweroff";
  return (
    <div className="space-y-3 rounded-lg border bg-muted/40 p-4 text-sm">
      <dl className="space-y-2">
        <Row name="Operation">{targetOperations[operation]}</Row>
        <Row name="Scope">{scope}</Row>
        <Row name="Estimated affected">{count(impact.affected.length)}</Row>
        <Row name="Offline">{count(impact.offline.length)}</Row>
        {spareNote && <Row name="Spares">{spareNote}</Row>}
      </dl>
      <p className="text-muted-foreground">
        {poweroff
          ? "Offline devices are excluded and will not shut down later."
          : "Offline devices keep this target and may execute it after they reconnect."}{" "}
        The estimate uses the last received reports; the Server determines the
        final list at submission.
      </p>
      <DeviceList
        title="On the contest desktop"
        empty="No device is reported on the contest desktop."
        devices={impact.onContest}
      />
      <DeviceList
        title="Unknown state"
        empty="Every previewed device has a current report."
        devices={impact.unknown}
        note="Offline or awaiting a fresh report; no current state is known."
      />
    </div>
  );
}

function Row({ name, children }: { name: string; children: string }) {
  return (
    <div className="flex items-center justify-between gap-4">
      <dt className="text-muted-foreground">{name}</dt>
      <dd className="font-medium">{children}</dd>
    </div>
  );
}

function DeviceList({
  title,
  empty,
  note,
  devices,
}: {
  title: string;
  empty: string;
  note?: string;
  devices: Device[];
}) {
  const id = useId();
  return (
    <details className="border-t pt-3" open={false}>
      <summary className="cursor-pointer font-medium">
        {title}: {count(devices.length)}
      </summary>
      <div className="mt-2 space-y-2">
        {devices.length === 0 ? (
          <p className="text-muted-foreground">{empty}</p>
        ) : (
          <>
            {note && <p className="text-muted-foreground">{note}</p>}
            {/* Scrollable lists stay keyboard reachable via tabIndex. */}
            <ul
              tabIndex={0}
              aria-labelledby={id}
              className="flex max-h-32 flex-wrap gap-1.5 overflow-y-auto"
            >
              {devices.map((device) => (
                <li
                  key={device.device_id}
                  className="border bg-card px-1.5 py-0.5 font-mono text-xs"
                  title={device.device_id}
                >
                  {deviceLabel(device)}
                </li>
              ))}
            </ul>
            <span id={id} className="sr-only">
              {title} devices
            </span>
          </>
        )}
      </div>
    </details>
  );
}
