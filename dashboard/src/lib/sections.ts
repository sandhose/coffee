/** The sections of the main page, in order. */
export const SECTIONS = [
  { id: "now", title: "Now", nav: "Now" },
  { id: "today", title: "Today", nav: "Today" },
  { id: "timeline", title: "Timeline", nav: "Timeline" },
  { id: "daily", title: "Brews per day", nav: "Per day" },
  { id: "patterns", title: "When people drink coffee", nav: "Patterns" },
  { id: "machine", title: "Machine", nav: "Machine" },
  { id: "maintenance", title: "Maintenance", nav: "Maintenance" },
  { id: "records", title: "Records", nav: "Records" },
] as const;

export type SectionId = (typeof SECTIONS)[number]["id"];

/**
 * Usual height of each section's content on phones, tablets and wide screens,
 * for the placeholder that stands there until its data arrives.
 */
export const SECTION_HEIGHT: Record<SectionId, string> = {
  now: "h-[699px] sm:h-[455px] lg:h-[290px]",
  today: "h-[898px] sm:h-[790px] lg:h-[432px]",
  timeline: "h-[1033px] sm:h-[819px] lg:h-[785px]",
  daily: "h-[1057px] sm:h-[953px] lg:h-[683px]",
  patterns: "h-[2817px] sm:h-[2192px] lg:h-[1513px]",
  machine: "h-[2386px] sm:h-[1828px] lg:h-[1094px]",
  maintenance: "h-[867px] sm:h-[627px] lg:h-[611px]",
  records: "h-[715px] sm:h-[368px] lg:h-[352px]",
};
