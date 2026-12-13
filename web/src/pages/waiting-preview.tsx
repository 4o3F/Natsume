import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { Image } from "lucide-react";

import { SectionHeader } from "@/components/page-header";
import { Button } from "@/components/ui/button";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { cn } from "@/lib/utils";
import {
  BAND,
  bandHeight,
  linesPerPage,
  pageCount,
  PARAGRAPH_GAP,
  pageRegion,
  sharesPage,
  type WaitingText,
} from "./waiting-text";

type Ratio = "16:9" | "4:3";
type Body = "identity" | "photo";

/** Design pixels of the 1920x1080 native canvas as container-width units. */
const cq = (designPixels: number) =>
  `${(designPixels * 100) / BAND.canvasWidth}cqw`;

type LineField = "name" | "zh" | "en";

interface SegmentProps {
  testId: string;
  text: string;
  lang?: string;
  font: number;
  weight?: number;
  className?: string;
  region: number;
  /** Distance from the top of the page body, in design pixels. */
  offset?: number;
  /** Page shown, or null when another segment is on screen. */
  page: number | null;
  field: LineField;
  onLines: (field: LineField, lines: number) => void;
}

/**
 * One paragraph cut into pages of whole lines, like the native `PagedText`:
 * the window is a whole number of lines high and the text is shifted up by
 * one window per page. Wrapped lines are measured in the browser.
 */
function PagedSegment({
  testId,
  text,
  lang,
  font,
  weight,
  className,
  region,
  offset = 0,
  page,
  field,
  onLines,
}: SegmentProps) {
  const body = useRef<HTMLParagraphElement>(null);
  const line = font * BAND.lineHeight;
  const perPage = linesPerPage(region, line);
  useLayoutEffect(() => {
    const element = body.current;
    if (!element) return;
    const measure = () => {
      const pixels = parseFloat(getComputedStyle(element).fontSize);
      onLines(
        field,
        text
          ? Math.round(
              element.getBoundingClientRect().height / pixels / BAND.lineHeight,
            )
          : 0,
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [text, field, onLines]);
  return (
    <div
      data-testid={testId}
      aria-hidden={page === null}
      className={cn("overflow-hidden", page === null && "invisible")}
      style={{
        position: "absolute",
        left: 0,
        top: cq(offset),
        width: cq(BAND.textWidth),
        height: cq(perPage * line),
      }}
    >
      <p
        ref={body}
        lang={lang}
        className={cn("[overflow-wrap:anywhere]", className)}
        style={{
          fontSize: cq(font),
          fontWeight: weight,
          lineHeight: BAND.lineHeight,
          transform: `translateY(${cq(-(page ?? 0) * perPage * line)})`,
        }}
      >
        {text}
      </p>
    </div>
  );
}

/**
 * Scaled-down mock of the native Waiting screen in Web design tokens. The
 * announcement band follows the native paging model: long text is shown one
 * page at a time instead of being scrolled or elided.
 */
export function WaitingPreview({ text }: { text: WaitingText }) {
  const [ratio, setRatio] = useState<Ratio>("16:9");
  const [body, setBody] = useState<Body>("identity");
  const rotation = text.photo_rotation_enabled;
  const showPhoto = rotation && body === "photo";
  const [pageState, setPageState] = useState({ key: "", page: 0 });
  const [lines, setLines] = useState({ name: 0, zh: 0, en: 0 });
  const name = text.contest_name.trim();
  const zh = text.announcement_zh.trim();
  const en = text.announcement_en.trim();
  // A different text starts again at the first page, as on the workstation.
  const contentKey = [name, zh, en].join("\u0000");
  const page = pageState.key === contentKey ? pageState.page : 0;
  const setPage = (value: number) =>
    setPageState({ key: contentKey, page: value });
  const hasParagraph = zh !== "" || en !== "";
  const hasBand = name !== "" || hasParagraph;

  const nameHeader = name !== "" && lines.name <= 1;
  const height = bandHeight(hasParagraph);
  const region = pageRegion(height, nameHeader);
  const perPage = (font: number) =>
    linesPerPage(region, font * BAND.lineHeight);
  const namePages = nameHeader
    ? 0
    : pageCount(lines.name, perPage(BAND.nameFont));
  const zhPages = pageCount(lines.zh, perPage(BAND.zhFont));
  const enPages = pageCount(lines.en, perPage(BAND.enFont));
  const together = sharesPage(lines.zh, lines.en, region);
  const total = namePages + (together ? 1 : zhPages + enPages);
  const current = Math.min(page, Math.max(0, total - 1));
  const nameIndex = current < namePages ? current : null;
  const afterName = current - namePages;
  const zhIndex =
    afterName >= 0 && (together || afterName < zhPages) ? afterName : null;
  const enIndex = together
    ? zhIndex === null
      ? null
      : 0
    : afterName >= zhPages
      ? afterName - zhPages
      : null;
  const enOffset = together
    ? lines.zh * BAND.zhFont * BAND.lineHeight + PARAGRAPH_GAP
    : 0;

  const report = useCallback(
    (field: LineField, value: number) =>
      setLines((l) => (l[field] === value ? l : { ...l, [field]: value })),
    [],
  );

  const bodyTop = nameHeader ? BAND.bodyTopWithHeader : BAND.bodyTop;
  return (
    <section className="min-w-0 space-y-3" aria-label="Waiting screen preview">
      <SectionHeader
        title="Preview"
        description="Approximate preview; the workstation renders natively."
        actions={
          <ToggleGroup
            type="single"
            value={ratio}
            onValueChange={(value) => value && setRatio(value as Ratio)}
            aria-label="Preview aspect ratio"
          >
            <ToggleGroupItem value="16:9" aria-label="16:9 frame">
              16:9
            </ToggleGroupItem>
            <ToggleGroupItem value="4:3" aria-label="4:3 frame">
              4:3
            </ToggleGroupItem>
          </ToggleGroup>
        }
      />
      <div
        role="group"
        aria-label={`Waiting screen frame ${ratio}`}
        data-ratio={ratio}
        className={cn(
          "flex w-full max-w-2xl items-center overflow-hidden border border-border-strong bg-card [container-type:inline-size]",
          ratio === "16:9" ? "aspect-video" : "aspect-[4/3]",
        )}
      >
        <div
          className="relative w-full shrink-0"
          style={{ aspectRatio: `${BAND.canvasWidth} / ${BAND.canvasHeight}` }}
        >
          {showPhoto ? (
            <div
              className="absolute flex flex-col items-center justify-center border border-dashed border-border-strong bg-muted text-muted-foreground"
              data-testid="preview-photo"
              style={{
                left: cq(BAND.left),
                top: cq(96),
                width: cq(BAND.contentWidth),
                height: cq(560),
                gap: cq(16),
                fontSize: cq(32),
              }}
            >
              <Image
                aria-hidden="true"
                style={{ width: cq(120), height: cq(120) }}
              />
              <span>Team photo or school logo (placeholder)</span>
            </div>
          ) : (
            <div
              className="absolute flex flex-col"
              style={{
                left: cq(BAND.left),
                top: cq(96),
                width: cq(BAND.contentWidth),
                gap: cq(24),
              }}
            >
              <span
                className="font-semibold"
                style={{ fontSize: cq(150) }}
                data-testid="preview-seat"
              >
                A-01
              </span>
              <span
                className="text-muted-foreground"
                style={{ fontSize: cq(28) }}
              >
                Team and binding information appears here.
              </span>
            </div>
          )}
          {hasBand ? (
            <div
              className="absolute border-t border-border"
              data-testid="preview-announcement"
              style={{
                left: cq(BAND.left),
                top: cq(BAND.bottom - height),
                width: cq(BAND.contentWidth),
                height: cq(height),
              }}
            >
              {nameHeader && (
                <p
                  className="absolute font-semibold whitespace-nowrap"
                  data-testid="preview-name"
                  style={{
                    top: cq(16),
                    left: 0,
                    fontSize: cq(BAND.nameFont),
                    lineHeight: cq(44),
                  }}
                >
                  {name}
                </p>
              )}
              <div
                className="absolute"
                style={{ top: cq(bodyTop), left: 0, width: "100%" }}
              >
                <PagedSegment
                  testId={nameHeader ? "preview-name-measure" : "preview-name"}
                  text={nameHeader ? "" : name}
                  font={BAND.nameFont}
                  weight={600}
                  region={region}
                  page={nameIndex}
                  field="name"
                  onLines={report}
                />
                <PagedSegment
                  testId="preview-zh"
                  text={zh}
                  lang="zh-Hans"
                  font={BAND.zhFont}
                  region={region}
                  page={zhIndex}
                  field="zh"
                  onLines={report}
                />
                <PagedSegment
                  testId="preview-en"
                  text={en}
                  lang="en"
                  font={BAND.enFont}
                  className="text-muted-foreground"
                  region={region}
                  offset={enOffset}
                  page={enIndex}
                  field="en"
                  onLines={report}
                />
              </div>
              {total > 1 && (
                <span
                  className="absolute text-right font-semibold text-muted-foreground"
                  data-testid="preview-indicator"
                  style={{
                    top: cq(16),
                    right: 0,
                    fontSize: cq(24),
                    lineHeight: cq(44),
                  }}
                >
                  {current + 1}/{total}
                </span>
              )}
            </div>
          ) : null}
        </div>
      </div>
      {rotation && (
        <div
          className="flex flex-wrap items-center gap-2 text-sm"
          data-testid="preview-rotation"
        >
          <ToggleGroup
            type="single"
            value={body}
            onValueChange={(value) => value && setBody(value as Body)}
            aria-label="Preview rotation page"
          >
            <ToggleGroupItem value="identity">Page 1: identity</ToggleGroupItem>
            <ToggleGroupItem value="photo">Page 2: team photo</ToggleGroupItem>
          </ToggleGroup>
          <span className="text-muted-foreground">
            The left side alternates every {BAND.rotationSeconds} s. Page 2
            shows the team photo, or the school logo when the team has none. The
            photo shown here is a placeholder.
          </span>
        </div>
      )}
      {total > 1 ? (
        <div
          className="flex flex-wrap items-center gap-2 text-sm"
          data-testid="preview-pages"
        >
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={current === 0}
            onClick={() => setPage(current - 1)}
          >
            Previous page
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={current >= total - 1}
            onClick={() => setPage(current + 1)}
          >
            Next page
          </Button>
          <span role="status">
            Page {current + 1} of {total}. The workstation shows each page for{" "}
            {BAND.pageSeconds} s, then starts over, so the whole text is
            reachable.
          </span>
        </div>
      ) : hasBand ? (
        <p className="text-sm text-muted-foreground">
          The text fits on one page; the workstation shows it without paging.
        </p>
      ) : (
        <p className="text-sm text-muted-foreground">
          No announcement — Waiting shows only the seat and team information.
        </p>
      )}
    </section>
  );
}
