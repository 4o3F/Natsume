import { describe, expect, it } from "vitest";

import {
  BAND,
  bandHeight,
  describeChanges,
  fieldIssue,
  hasAnnouncement,
  hasControlCharacter,
  isWaitingUnchanged,
  linesPerPage,
  pageCount,
  pageRegion,
  sharesPage,
  scalarCount,
  singleParagraph,
  trimmedWaiting,
  waitingIssues,
} from "./waiting-text";

const saved = {
  contest_name: "Regional",
  announcement_zh: "请保持安静",
  announcement_en: "Please stay quiet",
};

describe("scalarCount", () => {
  it("counts CJK characters once each", () => {
    expect(scalarCount("比赛即将开始")).toBe(6);
  });

  it("counts surrogate pairs as one scalar value", () => {
    expect("🎉".length).toBe(2);
    expect(scalarCount("🎉")).toBe(1);
    expect(scalarCount("a🎉𠮷b")).toBe(4);
  });
});

describe("fieldIssue", () => {
  it("accepts text exactly at the limit and rejects one over", () => {
    expect(fieldIssue("字".repeat(500), 500)).toBeNull();
    expect(fieldIssue("字".repeat(501), 500)).toBe("too_long");
  });

  it("measures emoji by scalar value, not UTF-16 units", () => {
    expect(fieldIssue("🎉".repeat(500), 500)).toBeNull();
    expect(fieldIssue("🎉".repeat(501), 500)).toBe("too_long");
  });

  it("counts surrounding whitespace like the server", () => {
    expect(fieldIssue(` ${"a".repeat(128)}`, 128)).toBe("too_long");
  });

  it("rejects control characters before length", () => {
    expect(fieldIssue("a\nb", 500)).toBe("control");
    expect(fieldIssue("a".repeat(600) + "\u0007", 500)).toBe("control");
  });
});

describe("hasControlCharacter", () => {
  it("flags C0, DEL, C1, tab and newlines", () => {
    for (const text of ["\u0000", "\t", "\n", "\r", "\u007f", "\u0085"])
      expect(hasControlCharacter(`x${text}y`)).toBe(true);
  });

  it("allows ordinary spaces, CJK punctuation and emoji", () => {
    expect(hasControlCharacter("a b　c，🎉")).toBe(false);
  });
});

describe("waitingIssues", () => {
  it("reports each offending field independently", () => {
    expect(
      waitingIssues({
        contest_name: "x".repeat(129),
        announcement_zh: "ok",
        announcement_en: "a\tb",
      }),
    ).toEqual({ contest_name: "too_long", announcement_en: "control" });
  });

  it("is empty for valid text", () => {
    expect(waitingIssues(saved)).toEqual({});
  });
});

describe("isWaitingUnchanged", () => {
  it("ignores surrounding whitespace the server trims", () => {
    expect(
      isWaitingUnchanged(
        { ...saved, contest_name: "  Regional 　", announcement_en: " " },
        { ...saved, announcement_en: "" },
      ),
    ).toBe(true);
  });

  it("detects real changes and inner whitespace changes", () => {
    expect(
      isWaitingUnchanged({ ...saved, contest_name: "Re gional" }, saved),
    ).toBe(false);
    expect(isWaitingUnchanged({ ...saved, announcement_zh: "" }, saved)).toBe(
      false,
    );
  });
});

describe("helpers", () => {
  it("trims all three fields", () => {
    expect(
      trimmedWaiting({
        contest_name: " a ",
        announcement_zh: " b",
        announcement_en: "c ",
      }),
    ).toEqual({
      contest_name: "a",
      announcement_zh: "b",
      announcement_en: "c",
    });
  });

  it("turns line breaks into spaces", () => {
    expect(singleParagraph("one\r\ntwo\nthree")).toBe("one two three");
  });

  it("detects an active announcement ignoring whitespace-only text", () => {
    expect(hasAnnouncement(saved)).toBe(true);
    expect(
      hasAnnouncement({ ...saved, announcement_zh: " ", announcement_en: "" }),
    ).toBe(false);
  });
});

describe("describeChanges", () => {
  it("describes publish, replace, withdraw and name changes", () => {
    expect(
      describeChanges(
        { ...saved, announcement_en: "" },
        {
          contest_name: " ",
          announcement_zh: "新的公告",
          announcement_en: "Hello",
        },
      ),
    ).toEqual([
      "Contest name is cleared.",
      "Chinese announcement is replaced.",
      "English announcement is published.",
    ]);
    expect(
      describeChanges(saved, {
        ...saved,
        announcement_zh: "",
        contest_name: "B",
      }),
    ).toEqual([
      'Contest name becomes "B".',
      "Chinese announcement is withdrawn.",
    ]);
  });

  it("returns nothing when only surrounding whitespace differs", () => {
    expect(
      describeChanges(saved, { ...saved, contest_name: " Regional " }),
    ).toEqual([]);
  });
});

describe("native band paging model", () => {
  it("sizes the band by whether a paragraph exists", () => {
    expect(bandHeight(true)).toBe(248);
    expect(bandHeight(false)).toBe(72);
  });

  it("keeps whole lines per page for header and headerless layouts", () => {
    const zhLine = BAND.zhFont * BAND.lineHeight;
    expect(pageRegion(248, true)).toBe(176);
    expect(pageRegion(248, false)).toBe(228);
    expect(linesPerPage(pageRegion(248, true), zhLine)).toBe(5);
    // A region shorter than one line still shows one line per page.
    expect(linesPerPage(pageRegion(72, false), BAND.nameFont * 1.2)).toBe(1);
  });

  it("counts pages and none for empty text", () => {
    expect(pageCount(0, 5)).toBe(0);
    expect(pageCount(5, 5)).toBe(1);
    expect(pageCount(6, 5)).toBe(2);
    expect(pageCount(9, 5)).toBe(2);
  });

  it("lets two short paragraphs share one page", () => {
    expect(sharesPage(1, 1, 176)).toBe(true);
    expect(sharesPage(2, 2, 176)).toBe(true);
    // 3 zh + 3 en lines need 100.8 + 8 + 93.6 design pixels.
    expect(sharesPage(3, 3, 176)).toBe(false);
    expect(sharesPage(9, 1, 176)).toBe(false);
    expect(sharesPage(0, 2, 176)).toBe(false);
  });
});
