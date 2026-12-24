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
