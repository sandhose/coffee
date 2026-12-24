import { registry } from "./registry";
import type { LabVariant } from "./variant";

export interface Topic {
  /** The `topic` URL parameter. */
  slug: string;
  title: string;
  variants: LabVariant[];
}

/** URL names of the topics whose title is too long for one. */
const SLUGS: Record<string, string> = {
  "Today against a usual day": "pace",
  "Every brew of a day or week": "density",
  Maintenance: "care",
  "Rushes and queues": "rush",
  "Supplies and interruptions": "supplies",
};

export const topics: Topic[] = Object.entries(registry).map(([title, variants]) => ({
  slug: SLUGS[title] ?? title.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
  title,
  variants,
}));

/** The topic named in the URL, or the first one. */
export function topicOf(slug: string | undefined): Topic {
  return topics.find((t) => t.slug === slug) ?? topics[0]!;
}
