import { createFileRoute } from "@tanstack/react-router";
import { Moon, Sun } from "@/components/icons";
import { DailyChart } from "@/components/daily-chart";
import { Section } from "@/components/common";
import { Footnotes, Maintenance, Tiles } from "@/components/overview";
import { Patterns } from "@/components/patterns";
import { Timeline } from "@/components/timeline";
import { validateSearch } from "@/lib/search";
import { formatClock } from "@/lib/time";
import { CACHE_CONTROL } from "@/lib/freshness";
import { getDashboard } from "@/server/fns";

export const Route = createFileRoute("/")({
  validateSearch,
  loaderDeps: ({ search }) => search,
  loader: ({ deps }) => getDashboard({ data: deps }),
  headers: () => ({ "Cache-Control": CACHE_CONTROL }),
  component: Dashboard,
});

function toggleTheme() {
  const dark = !document.documentElement.classList.contains("dark");
  document.documentElement.classList.toggle("dark", dark);
  try {
    localStorage.setItem("theme", dark ? "dark" : "light");
  } catch {
    // Storage can be unavailable (private mode); the toggle still applies to this page.
  }
}

function Dashboard() {
  const { overview, daily, timeline, patterns } = Route.useLoaderData();
  return (
    <main className="mx-auto max-w-6xl space-y-8 px-4 py-6 sm:px-6 sm:py-8">
      <header className="flex items-start justify-between gap-4">
        <div>
          <h1 className="text-xl font-semibold">Coffee machine</h1>
          <p className="text-sm text-muted-foreground">
            Every brew at the coworking coffee machine. Updated {formatClock(overview.now)} Paris time.
          </p>
        </div>
        <button
          type="button"
          onClick={toggleTheme}
          aria-label="Toggle dark mode"
          title="Toggle dark mode"
          className="inline-flex size-8 shrink-0 items-center justify-center rounded-md border bg-card hover:bg-secondary"
        >
          <Sun className="hidden size-4 dark:block" />
          <Moon className="size-4 dark:hidden" />
        </button>
      </header>
      <Tiles overview={overview} />
      <Timeline data={timeline} firstDate={overview.firstDate} today={overview.today} />
      <DailyChart data={daily} />
      <Patterns data={patterns} today={overview.today} firstDate={overview.firstDate} />
      <Section title="Maintenance">
        <Maintenance overview={overview} />
      </Section>
      <footer className="border-t pt-4">
        <Footnotes overview={overview} />
      </footer>
    </main>
  );
}
