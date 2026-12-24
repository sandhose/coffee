import { noop } from "@tanstack/react-query";
import { Link, createFileRoute } from "@tanstack/react-router";
import { DailyChart } from "@/components/daily-chart";
import { Footnotes, Freshness, Maintenance, Tiles } from "@/components/overview";
import { Patterns } from "@/components/patterns";
import { Shell } from "@/components/shell";
import { Timeline } from "@/components/timeline";
import { validateSearch } from "@/lib/search";
import { dailyQuery } from "@/queries/daily";
import { overviewQuery } from "@/queries/overview";
import { patternsQuery } from "@/queries/patterns";
import { timelineQuery } from "@/queries/timeline";

export const Route = createFileRoute("/")({
  validateSearch,
  loaderDeps: ({ search }) => search,
  loader: async ({ context: { queryClient }, deps, cause }) => {
    // Once the page is shown its components fetch what a control changes;
    // waiting here would hold back the navigation and the busy state with it.
    if (cause === "stay") return;
    // A failed section reports its own error, so none of them fails the page.
    await Promise.all([
      queryClient.query(overviewQuery()).catch(noop),
      queryClient.query(dailyQuery(deps)).catch(noop),
      queryClient.query(timelineQuery(deps)).catch(noop),
      queryClient.query(patternsQuery(deps)).catch(noop),
    ]);
  },
  component: Dashboard,
});

function Dashboard() {
  return (
    <Shell
      title="Coffee machine"
      subtitle={
        <>
          Every brew at the coworking coffee machine. <Freshness />
        </>
      }
      footer={
        <>
          <Footnotes />
          <p className="mt-3">
            <Link to="/lab" className="underline-offset-2 hover:text-foreground hover:underline">
              Lab
            </Link>
          </p>
        </>
      }
    >
      <Tiles />
      <Timeline />
      <DailyChart />
      <Patterns />
      <Maintenance />
    </Shell>
  );
}
