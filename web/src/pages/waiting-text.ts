import type { WorkstationWaiting } from "@/api/generated/types";

/** Text fields an administrator edits. The revision travels separately. */
export type WaitingField =
  "contest_name" | "announcement_zh" | "announcement_en";
export type WaitingText = Pick<WorkstationWaiting, WaitingField> & {
  photo_rotation_enabled: boolean;
};

/** Limits in Unicode scalar values, mirroring the server validation. */
export const WAITING_LIMITS: Record<WaitingField, number> = {
  contest_name: 128,
  announcement_zh: 500,
  announcement_en: 500,
};

export type WaitingIssue = "control" | "too_long";

/** Unicode scalar values, so an emoji surrogate pair counts once. */
export function scalarCount(text: string): number {
  return Array.from(text).length;
}

/** Rust `char::is_control`: Unicode general category Cc, newlines and tabs included. */
export function hasControlCharacter(text: string): boolean {
  return /\p{Cc}/u.test(text);
}

/**
 * The server validates the untrimmed text, then trims it, so the count
 * includes surrounding whitespace.
 */
export function fieldIssue(text: string, limit: number): WaitingIssue | null {
  if (hasControlCharacter(text)) return "control";
  return scalarCount(text) > limit ? "too_long" : null;
}

export function waitingIssues(
  draft: WaitingText,
): Partial<Record<WaitingField, WaitingIssue>> {
  const issues: Partial<Record<WaitingField, WaitingIssue>> = {};
  for (const field of Object.keys(WAITING_LIMITS) as WaitingField[]) {
    const issue = fieldIssue(draft[field], WAITING_LIMITS[field]);
    if (issue) issues[field] = issue;
  }
  return issues;
}

/** The text exactly as the server stores it: surrounding whitespace removed. */
export function trimmedWaiting(draft: WaitingText): WaitingText {
  return {
    contest_name: draft.contest_name.trim(),
    announcement_zh: draft.announcement_zh.trim(),
    announcement_en: draft.announcement_en.trim(),
    photo_rotation_enabled: draft.photo_rotation_enabled,
  };
}

/** True when saving the draft would not change the stored content. */
export function isWaitingUnchanged(
  draft: WaitingText,
  saved: WaitingText,
): boolean {
  const next = trimmedWaiting(draft);
  const current = trimmedWaiting(saved);
  return (
    next.contest_name === current.contest_name &&
    next.announcement_zh === current.announcement_zh &&
    next.announcement_en === current.announcement_en &&
    next.photo_rotation_enabled === current.photo_rotation_enabled
  );
}

/** Announcements are single paragraphs: line breaks are control characters. */
export function singleParagraph(text: string): string {
  return text.replace(/[\r\n]+/g, " ");
}

export function hasAnnouncement(text: WaitingText): boolean {
  return (
    text.announcement_zh.trim() !== "" || text.announcement_en.trim() !== ""
  );
}

const ANNOUNCEMENTS = [
  ["announcement_zh", "Chinese announcement"],
  ["announcement_en", "English announcement"],
] as const;

/** Plain-language summary of what saving `next` over `saved` changes. */
export function describeChanges(
  saved: WaitingText,
  next: WaitingText,
): string[] {
  const before = trimmedWaiting(saved);
  const after = trimmedWaiting(next);
  const lines: string[] = [];
  if (before.contest_name !== after.contest_name)
    lines.push(
      after.contest_name
        ? `Contest name becomes "${after.contest_name}".`
        : "Contest name is cleared.",
    );
  for (const [field, label] of ANNOUNCEMENTS) {
    if (before[field] === after[field]) continue;
    if (!after[field]) lines.push(`${label} is withdrawn.`);
    else if (!before[field]) lines.push(`${label} is published.`);
    else lines.push(`${label} is replaced.`);
  }
  if (before.photo_rotation_enabled !== after.photo_rotation_enabled)
    lines.push(
      after.photo_rotation_enabled
        ? "Team photo rotation is turned on."
        : "Team photo rotation is turned off.",
    );
  return lines;
}

export interface PhotoCoverage {
  /** Whole-number percentage, or null when the roster has no teams. */
  percent: number | null;
  label: string;
}

/** Team photo coverage; never divides by zero teams. */
export function photoCoverage(
  photoCount: number,
  teamCount: number,
): PhotoCoverage {
  if (teamCount <= 0) return { percent: null, label: "No teams in roster" };
  const percent = Math.min(100, Math.round((photoCount * 100) / teamCount));
  return {
    percent,
    label: `${photoCount} / ${teamCount} teams have photos (${percent}%)`,
  };
}

/**
 * Native announcement band model (`AnnouncementBand` in `session_agent.slint`),
 * in design pixels of the 1920x1080 canvas. The preview approximates it in CSS.
 */
export const BAND = {
  canvasWidth: 1920,
  canvasHeight: 1080,
  /** Band size: with a paragraph, or with only a contest name. */
  bodyHeight: 248,
  nameOnlyHeight: 72,
  /** Left edge and distance of the band bottom from the canvas top. */
  left: 120,
  bottom: 1056,
  /** Text column; the right column holds the "n/N" page indicator. */
  textWidth: 1560,
  contentWidth: 1680,
  /** Where the page body starts: below a one-line name header, or at the top. */
  bodyTopWithHeader: 68,
  bodyTop: 16,
  bodyBottomPadding: 4,
  /** Font sizes of the contest name, the Chinese and the English paragraph. */
  nameFont: 32,
  zhFont: 28,
  enFont: 26,
  /** Approximate native line height as a multiple of the font size. */
  lineHeight: 1.2,
  /** Seconds each page stays on screen before the next one. */
  pageSeconds: 9,
  /** Seconds each page (identity, then team photo) shows when rotation is on. */
  rotationSeconds: 15,
} as const;

export function bandHeight(hasParagraph: boolean): number {
  return hasParagraph ? BAND.bodyHeight : BAND.nameOnlyHeight;
}

/** Height available to one page inside the band. */
export function pageRegion(height: number, nameHeader: boolean): number {
  const top = nameHeader ? BAND.bodyTopWithHeader : BAND.bodyTop;
  return height - top - BAND.bodyBottomPadding;
}

/** Whole text lines per page, so a page boundary never cuts a line. */
export function linesPerPage(region: number, lineHeight: number): number {
  return Math.max(1, Math.floor(region / lineHeight));
}

/** Pages needed for `lines` wrapped lines; zero for empty text. */
export function pageCount(lines: number, perPage: number): number {
  return lines <= 0 ? 0 : Math.ceil(lines / Math.max(1, perPage));
}

/** Gap between two paragraphs that share one page. */
export const PARAGRAPH_GAP = 8;

/** Two paragraphs share one page when each fits one page and both fit together. */
export function sharesPage(
  zhLines: number,
  enLines: number,
  region: number,
): boolean {
  if (zhLines <= 0 || enLines <= 0) return false;
  const zh = zhLines * BAND.zhFont * BAND.lineHeight;
  const en = enLines * BAND.enFont * BAND.lineHeight;
  const single = (lines: number, font: number) =>
    lines <= linesPerPage(region, font * BAND.lineHeight);
  return (
    single(zhLines, BAND.zhFont) &&
    single(enLines, BAND.enFont) &&
    zh + PARAGRAPH_GAP + en <= region
  );
}
