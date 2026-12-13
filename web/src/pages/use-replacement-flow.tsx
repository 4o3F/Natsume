import { useState } from "react";
import { TriangleAlert } from "lucide-react";

import { useSessionScope } from "@/auth/session-context";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ReplacementDialog } from "./replacement-dialog";
import { clearStoredReplacement, readStoredReplacement } from "./replacement";

/**
 * Entry point for the replacement dialog and unresolved-request notice.
 * Render `notice` and `dialog` in the page; call `start` from a button.
 */
export function useReplacementFlow() {
  const { identity } = useSessionScope();
  const operatorId = identity?.role === "admin" ? identity.operator_id : null;
  const [saved, setSaved] = useState(() =>
    operatorId && typeof window !== "undefined"
      ? readStoredReplacement(window.sessionStorage, operatorId)
      : ({ kind: "none" } as const),
  );
  const stored = saved.kind === "found" ? saved.value : null;
  const [open, setOpen] = useState<{
    originalId: string;
    check: boolean;
  } | null>(null);

  const dialog =
    open && operatorId ? (
      <ReplacementDialog
        key={open.originalId}
        originalId={open.originalId}
        operatorId={operatorId}
        initial={stored}
        autoCheck={open.check}
        onStored={(value) =>
          setSaved(value ? { kind: "found", value } : { kind: "none" })
        }
        onClose={() => setOpen(null)}
      />
    ) : null;

  const discard = () => {
    if (operatorId) clearStoredReplacement(window.sessionStorage, operatorId);
    setSaved({ kind: "none" });
  };
  const notice =
    operatorId && !open && saved.kind !== "none" ? (
      <Alert variant="warning">
        <TriangleAlert aria-hidden="true" />
        <AlertTitle>Unresolved device replacement</AlertTitle>
        <AlertDescription>
          <p>
            {stored
              ? `The result of the replacement for seat ${stored.seat_code || "—"} is unknown. Check result resends the identical saved request.`
              : "A saved replacement request cannot be read. New replacements are paused until it is discarded."}
          </p>
          <div className="mt-2 flex gap-2">
            {stored && (
              <Button
                type="button"
                size="sm"
                onClick={() =>
                  setOpen({
                    originalId: stored.original_device_id,
                    check: true,
                  })
                }
              >
                Check result
              </Button>
            )}
            <Button type="button" variant="outline" size="sm" onClick={discard}>
              Discard
            </Button>
          </div>
        </AlertDescription>
      </Alert>
    ) : null;

  return {
    notice,
    dialog,
    /** Opens the dialog; an unresolved saved request takes precedence. */
    start: (deviceId: string) => {
      if (saved.kind === "invalid") return;
      setOpen({
        originalId: stored?.original_device_id ?? deviceId,
        check: false,
      });
    },
  };
}
