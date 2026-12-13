import { cn } from "@/lib/utils";
import { BAND, photoCoverage } from "./waiting-text";

/** Plain description of what the rotation does on a workstation. */
function RotationExplanation() {
  return (
    <p className="text-xs text-muted-foreground">
      The left side of the Waiting screen alternates between two pages of{" "}
      {BAND.rotationSeconds} s each: seat and team identity, then the team
      photo. All workstations switch pages together. A team without a photo
      shows the school logo instead; identity alone is shown only when neither
      exists.
    </p>
  );
}

export function PhotoCoverage({
  photoCount,
  teamCount,
}: {
  photoCount: number;
  teamCount: number;
}) {
  const coverage = photoCoverage(photoCount, teamCount);
  return (
    <p
      className="text-sm tabular-nums"
      data-testid="photo-coverage"
      role="status"
    >
      {coverage.label}
    </p>
  );
}

interface SwitchProps {
  enabled: boolean;
  onChange: (value: boolean) => void;
  photoCount: number;
  teamCount: number;
}

/** Admin control: one switch, coverage and the explanation. */
export function RotationSwitch({
  enabled,
  onChange,
  photoCount,
  teamCount,
}: SwitchProps) {
  return (
    <div className="space-y-1.5" data-testid="rotation-field">
      <div className="flex items-center justify-between gap-3">
        <label
          id="waiting-rotation-label"
          htmlFor="waiting-rotation"
          className="text-sm font-medium"
        >
          Enable team photo rotation
        </label>
        <button
          id="waiting-rotation"
          type="button"
          role="switch"
          aria-checked={enabled}
          aria-labelledby="waiting-rotation-label"
          onClick={() => onChange(!enabled)}
          className={cn(
            "inline-flex h-6 w-11 shrink-0 items-center border border-border-strong p-0.5 outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring",
            enabled ? "bg-primary" : "bg-input",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "block size-4 bg-background transition-transform",
              enabled && "translate-x-5",
            )}
          />
          <span className="sr-only">{enabled ? "On" : "Off"}</span>
        </button>
      </div>
      <PhotoCoverage photoCount={photoCount} teamCount={teamCount} />
      <RotationExplanation />
    </div>
  );
}

/** Viewer state: the same facts without a control. */
export function RotationReadOnly({
  enabled,
  photoCount,
  teamCount,
}: Omit<SwitchProps, "onChange">) {
  return (
    <div className="space-y-1" data-testid="rotation-readonly">
      <dt className="text-sm text-muted-foreground">Team photo rotation</dt>
      <dd className="space-y-1 text-sm">
        <p data-testid="rotation-state">{enabled ? "Enabled" : "Disabled"}</p>
        <PhotoCoverage photoCount={photoCount} teamCount={teamCount} />
        <RotationExplanation />
      </dd>
    </div>
  );
}
