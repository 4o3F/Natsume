import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { TriangleAlert } from "lucide-react";

import { ApiError, unwrap } from "@/api/errors";
import { useSessionScope } from "@/auth/session-context";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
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
  formatLayoutCsv,
  layoutHeaders,
  parseLayoutDraft,
  type Layout,
  type LayoutContext,
  type LayoutSection,
  type LayoutTexts,
} from "./layout";
import { LAYOUT_KEY } from "./use-layout";

const sections: { key: LayoutSection; label: string }[] = [
  { key: "areas", label: "Areas" },
  { key: "positions", label: "Positions" },
  { key: "groups", label: "Device groups" },
];

const sectionLabels = Object.fromEntries(
  sections.map((s) => [s.key, s.label]),
) as Record<LayoutSection, string>;

/** Admin editor: three CSV texts replace the whole layout in one request. */
export function LayoutEditor({
  layout,
  context,
  onClose,
}: {
  layout: Layout;
  context: LayoutContext;
  onClose: () => void;
}) {
  const { api } = useSessionScope();
  const queryClient = useQueryClient();
  const [texts, setTexts] = useState<LayoutTexts>(() =>
    formatLayoutCsv(layout, context),
  );
  const [sending, setSending] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const draft = useMemo(
    () => parseLayoutDraft(texts, context),
    [texts, context],
  );

  async function save() {
    setSending(true);
    setFailure(null);
    try {
      await unwrap<void>(await api.setWorkstationLayout(draft.layout));
      await queryClient.invalidateQueries({ queryKey: LAYOUT_KEY });
      onClose();
    } catch (error) {
      setFailure(
        error instanceof ApiError
          ? `${error.code}: ${error.title}`
          : "The layout could not be saved. Check the connection and try again.",
      );
    } finally {
      setSending(false);
    }
  }

  const { summary } = draft;
  return (
    <Dialog open onOpenChange={(open) => !open && !sending && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-3xl">
        <DialogHeader>
          <DialogTitle>Edit layout</DialogTitle>
          <DialogDescription>
            Edit areas, seat positions and device groups as CSV. Saving replaces
            the whole layout and does not change any workstation.
          </DialogDescription>
        </DialogHeader>

        {sections.map(({ key, label }) => (
          <div key={key} className="space-y-1">
            <Label htmlFor={`layout-${key}`}>{label}</Label>
            <p className="font-mono text-xs text-muted-foreground">
              {layoutHeaders[key].join(",")}
            </p>
            <textarea
              id={`layout-${key}`}
              aria-label={`${label} CSV`}
              spellCheck={false}
              rows={6}
              disabled={sending}
              value={texts[key]}
              onChange={(event) =>
                setTexts({ ...texts, [key]: event.target.value })
              }
              className="block w-full border border-border-strong bg-input px-3 py-2 font-mono text-xs outline-none focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            />
          </div>
        ))}

        <p role="status" className="text-sm" data-testid="layout-summary">
          {summary.areas} {summary.areas === 1 ? "area" : "areas"},{" "}
          {summary.placed} of {summary.totalSeats} seats placed,{" "}
          {summary.groups} {summary.groups === 1 ? "group" : "groups"} /{" "}
          {summary.devices} {summary.devices === 1 ? "device" : "devices"}
        </p>

        {draft.errors.length > 0 && (
          <Alert variant="destructive">
            <TriangleAlert aria-hidden="true" />
            <AlertTitle>
              {draft.errors.length}{" "}
              {draft.errors.length === 1 ? "problem" : "problems"} to fix
            </AlertTitle>
            <AlertDescription>
              <ul className="space-y-0.5">
                {draft.errors.map((error, index) => (
                  <li key={index}>
                    {sectionLabels[error.section]}, line {error.line}:{" "}
                    {error.message}
                  </li>
                ))}
              </ul>
            </AlertDescription>
          </Alert>
        )}
        {failure && (
          <Alert variant="destructive">
            <TriangleAlert aria-hidden="true" />
            <AlertTitle>Layout not saved</AlertTitle>
            <AlertDescription>
              {failure}. The draft is kept; fix it and save again.
            </AlertDescription>
          </Alert>
        )}

        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            disabled={sending}
            onClick={onClose}
          >
            Cancel
          </Button>
          <Button
            type="button"
            disabled={sending || draft.errors.length > 0}
            onClick={() => void save()}
          >
            {sending ? "Saving…" : "Save layout"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
