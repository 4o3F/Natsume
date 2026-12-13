import { useRef, useState } from "react";
import {
  ArrowRightLeft,
  Ban,
  CirclePause,
  CirclePlay,
  Ellipsis,
  FolderSync,
  PackageCheck,
  PackageMinus,
  Unlink,
} from "lucide-react";

import type {
  DeviceResponse_Serialize as Device,
  SpareResponse,
} from "@/api/generated/types";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { spareBlock, spareBlockText } from "./spares";

export interface DeviceActionHandlers {
  isUnbinding: boolean;
  unbindDevice: (deviceId: string) => void;
  isUpdatingLifecycle: boolean;
  updateLifecycle: (change: {
    deviceId: string;
    state: Device["state"];
  }) => void;
  isUpdatingSpare: boolean;
  setSpare: (change: { deviceId: string; reserved: boolean }) => void;
  /** A target request is pending or being sent for this operator. */
  isResettingHome: boolean;
  resetSpareHome: (deviceId: string) => void;
  /** Opens the direct spare replacement dialog for a bound device. */
  replaceDevice: (deviceId: string) => void;
}

type Pending = "unbind" | "revoke" | "unspare" | "reset_home" | null;

/**
 * Admin actions for one device, rendered as a row overflow menu or as a
 * button row (detail sheet). Unbind and revoke always confirm first.
 */
export function DeviceActions({
  device,
  layout = "menu",
  isUnbinding,
  unbindDevice,
  isUpdatingLifecycle,
  updateLifecycle,
  isUpdatingSpare,
  setSpare,
  isResettingHome,
  resetSpareHome,
  replaceDevice,
  spare,
  sparesKnown,
}: DeviceActionHandlers & {
  device: Device;
  layout?: "menu" | "buttons";
  /** The device's spare designation, if any. */
  spare: SpareResponse | undefined;
  /** False while the spare list is unavailable. */
  sparesKnown: boolean;
}) {
  const [pending, setPending] = useState<Pending>(null);
  const actionsTrigger = useRef<HTMLButtonElement>(null);
  const binding = device.convergence.binding.target;
  const seat = binding?.state === "bound" ? binding.context.seat_code : null;
  const canUnbind = !isUnbinding && seat !== null;
  const canChangeLifecycle = !isUpdatingLifecycle && device.state !== "revoked";
  const nextState = device.state === "enabled" ? "disabled" : "enabled";
  const block = spareBlock(
    { state: device.state, bound: seat !== null },
    spare !== undefined,
  );
  const spareReason = !sparesKnown
    ? "The spare list is unavailable."
    : block
      ? spareBlockText[block]
      : null;
  const canMarkSpare = !isUpdatingSpare && spareReason === null;
  const canResetHome = !isResettingHome && spare?.status === "reset_required";
  const toggleLifecycle = () =>
    updateLifecycle({ deviceId: device.device_id, state: nextState });

  const dialogs = (
    <>
      <ConfirmDialog
        open={pending === "unbind"}
        returnFocusRef={actionsTrigger}
        onOpenChange={(open) => !open && setPending(null)}
        icon={<Unlink aria-hidden="true" />}
        tone="warning"
        title={seat ? `Unbind seat ${seat}?` : "Unbind this device?"}
        description={
          <>
            Device{" "}
            <code className="font-mono break-all">
              {device.machine_hardware_id}
            </code>{" "}
            (<code className="font-mono break-all">{device.device_id}</code>)
            will return to seat selection when it is enabled, connected, and
            ready for binding.
          </>
        }
        confirmLabel="Unbind"
        disabled={!canUnbind}
        onConfirm={() => unbindDevice(device.device_id)}
      />
      <ConfirmDialog
        open={pending === "revoke"}
        returnFocusRef={actionsTrigger}
        onOpenChange={(open) => !open && setPending(null)}
        icon={<Ban aria-hidden="true" />}
        title="Permanently revoke device?"
        description={
          <>
            Revocation is terminal and immediately evicts the current connection
            of{" "}
            <code className="font-mono break-all">
              {device.machine_hardware_id}
            </code>{" "}
            (<code className="font-mono break-all">{device.device_id}</code>).
            The device must re-enroll to be used again.
          </>
        }
        confirmLabel="Revoke device"
        disabled={!canChangeLifecycle}
        onConfirm={() =>
          updateLifecycle({ deviceId: device.device_id, state: "revoked" })
        }
      />
      <ConfirmDialog
        open={pending === "unspare"}
        returnFocusRef={actionsTrigger}
        onOpenChange={(open) => !open && setPending(null)}
        icon={<PackageMinus aria-hidden="true" />}
        tone="warning"
        title="Remove spare designation?"
        description={
          <>
            <code className="font-mono break-all">
              {device.machine_hardware_id}
            </code>{" "}
            will no longer be offered as a replacement. Its files are not
            changed.
          </>
        }
        confirmLabel="Remove spare"
        disabled={isUpdatingSpare}
        onConfirm={() =>
          setSpare({ deviceId: device.device_id, reserved: false })
        }
      />
      <ConfirmDialog
        open={pending === "reset_home"}
        returnFocusRef={actionsTrigger}
        onOpenChange={(open) => !open && setPending(null)}
        icon={<FolderSync aria-hidden="true" />}
        title="Reset Home on this spare?"
        description={
          <>
            Home files on{" "}
            <code className="font-mono break-all">
              {device.machine_hardware_id}
            </code>{" "}
            will be cleared and the default Home restored. The request is sent
            as a target and takes effect when the device reports back.
          </>
        }
        confirmLabel="Reset home"
        disabled={!canResetHome}
        onConfirm={() => resetSpareHome(device.device_id)}
      />
    </>
  );

  if (layout === "buttons") {
    return (
      <div className="flex flex-wrap gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={!canUnbind}
          onClick={() => setPending("unbind")}
        >
          <Unlink aria-hidden="true" />
          Unbind
        </Button>
        {seat !== null && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => replaceDevice(device.device_id)}
          >
            <ArrowRightLeft aria-hidden="true" />
            Replace device
          </Button>
        )}
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={!canChangeLifecycle}
          loading={isUpdatingLifecycle}
          onClick={toggleLifecycle}
        >
          {device.state === "enabled" ? (
            <CirclePause aria-hidden="true" />
          ) : (
            <CirclePlay aria-hidden="true" />
          )}
          {device.state === "enabled" ? "Disable" : "Enable"}
        </Button>
        {spare ? (
          <>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={isUpdatingSpare}
              onClick={() => setPending("unspare")}
            >
              <PackageMinus aria-hidden="true" />
              Remove spare
            </Button>
            {spare.status === "reset_required" && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={!canResetHome}
                onClick={() => setPending("reset_home")}
              >
                <FolderSync aria-hidden="true" />
                Reset home
              </Button>
            )}
          </>
        ) : (
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={!canMarkSpare}
            loading={isUpdatingSpare}
            onClick={() =>
              setSpare({ deviceId: device.device_id, reserved: true })
            }
          >
            <PackageCheck aria-hidden="true" />
            Mark as spare
          </Button>
        )}
        {!spare && spareReason && (
          <p className="w-full text-xs text-muted-foreground">
            Cannot mark as spare: {spareReason}
          </p>
        )}
        <Button
          type="button"
          variant="destructive-outline"
          size="sm"
          className="ml-auto"
          disabled={!canChangeLifecycle}
          onClick={() => setPending("revoke")}
        >
          <Ban aria-hidden="true" />
          Revoke
        </Button>
        {dialogs}
      </div>
    );
  }

  return (
    <>
      <DropdownMenu modal={false}>
        <DropdownMenuTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            ref={actionsTrigger}
            aria-label={`Actions for ${seat ?? device.machine_hardware_id}`}
          >
            <Ellipsis aria-hidden="true" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-48">
          <DropdownMenuLabel className="truncate font-mono">
            {seat ?? device.machine_hardware_id.slice(0, 12)}
          </DropdownMenuLabel>
          <DropdownMenuItem
            disabled={!canChangeLifecycle}
            onSelect={toggleLifecycle}
          >
            {device.state === "enabled" ? (
              <CirclePause aria-hidden="true" />
            ) : (
              <CirclePlay aria-hidden="true" />
            )}
            {device.state === "enabled" ? "Disable" : "Enable"}
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={!canUnbind}
            onSelect={() => setPending("unbind")}
          >
            <Unlink aria-hidden="true" />
            Unbind seat
          </DropdownMenuItem>
          {spare ? (
            <>
              <DropdownMenuItem
                disabled={isUpdatingSpare}
                onSelect={() => setPending("unspare")}
              >
                <PackageMinus aria-hidden="true" />
                Remove spare
              </DropdownMenuItem>
              {spare.status === "reset_required" && (
                <DropdownMenuItem
                  disabled={!canResetHome}
                  onSelect={() => setPending("reset_home")}
                >
                  <FolderSync aria-hidden="true" />
                  Reset home
                </DropdownMenuItem>
              )}
            </>
          ) : (
            <DropdownMenuItem
              disabled={!canMarkSpare}
              title={spareReason ?? undefined}
              onSelect={() =>
                setSpare({ deviceId: device.device_id, reserved: true })
              }
            >
              <PackageCheck aria-hidden="true" />
              Mark as spare
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem
            variant="destructive"
            disabled={!canChangeLifecycle}
            onSelect={() => setPending("revoke")}
          >
            <Ban aria-hidden="true" />
            Revoke…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      {dialogs}
    </>
  );
}
