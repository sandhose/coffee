import { Link, createFileRoute } from "@tanstack/react-router";
import { Section } from "@/components/common";
import { Shell } from "@/components/shell";
import { VariantFrame } from "@/lab/frame";
import { topicOf, topics } from "@/lab/topics";
import { cn } from "@/lib/utils";

interface LabSearch {
  topic?: string;
  /** The period of the density variants. */
  density?: string;
}

export const Route = createFileRoute("/lab")({
  validateSearch: ({ topic, density }: Record<string, unknown>): LabSearch => ({
    ...(typeof topic === "string" && { topic }),
    ...(typeof density === "string" && { density }),
  }),
  head: () => ({ meta: [{ title: "Coffee machine lab" }] }),
  component: Lab,
});

function Lab() {
  const { slug, title, variants } = topicOf(Route.useSearch().topic);
  return (
    <Shell
      title="Lab"
      subtitle="Other ways to show each part of the dashboard, side by side."
      footer={
        <Link to="/" className="underline-offset-2 hover:text-foreground hover:underline">
          Back to the dashboard
        </Link>
      }
    >
      <nav aria-label="Topics" className="flex flex-wrap gap-1.5 text-sm">
        {topics.map((t) => (
          <Link
            key={t.slug}
            to="/lab"
            search={{ topic: t.slug }}
            aria-current={t.slug === slug ? "page" : undefined}
            className={cn(
              "inline-flex items-center gap-1.5 rounded-md border bg-card px-2.5 py-1 text-muted-foreground transition-colors hover:text-foreground",
              t.slug === slug && "border-foreground/40 bg-secondary font-medium text-foreground",
            )}
          >
            {t.title} <span className="text-xs tabular-nums text-muted-foreground">{t.variants.length}</span>
          </Link>
        ))}
      </nav>
      <Section title={title}>
        <div className="grid gap-3 lg:grid-cols-2">
          {variants.map((variant) => (
            <VariantFrame key={`${slug} ${variant.meta.title}`} variant={variant} />
          ))}
        </div>
      </Section>
    </Shell>
  );
}
