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
  now: "h-[663px] sm:h-[419px] lg:h-[272px]",
  today: "h-[898px] sm:h-[790px] lg:h-[432px]",
  timeline: "h-[1033px] sm:h-[819px] lg:h-[785px]",
  daily: "h-[953px] sm:h-[877px] lg:h-[667px]",
  patterns: "h-[2253px] sm:h-[1770px] lg:h-[1103px]",
  machine: "h-[1848px] sm:h-[1414px] lg:h-[1030px]",
  maintenance: "h-[867px] sm:h-[627px] lg:h-[611px]",
  records: "h-[481px] sm:h-[243px]",
};
