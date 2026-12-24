import { noop } from "@tanstack/react-query";
import { Link, createFileRoute } from "@tanstack/react-router";
import { deferred } from "@/components/deferred";
import { Footnotes, Freshness, Tiles } from "@/components/overview";
import { SectionNav } from "@/components/section-nav";
import { Shell } from "@/components/shell";
import { Timeline } from "@/components/timeline";
import { Today } from "@/components/today";
import { validateSearch } from "@/lib/search";
import { contactQuery } from "@/queries/contact";
import { overviewQuery } from "@/queries/overview";
import { paceQuery } from "@/queries/pace";
import { rushNowQuery } from "@/queries/rush";
import { timelineQuery } from "@/queries/timeline";

export const Route = createFileRoute("/")({
  validateSearch,
  loaderDeps: ({ search }) => search,
  loader: async ({ context: { queryClient }, deps, cause }) => {
    // Once the page is shown its components fetch what a control changes;
    // waiting here would hold back the navigation and the busy state with it.
    if (cause === "stay") return;
    // Only what the first screens show; the other sections load on their own.
    // A failed section reports its own error, so none of them fails the page.
    await Promise.all([
      queryClient.query(overviewQuery()).catch(noop),
      queryClient.query(contactQuery()).catch(noop),
      queryClient.query(rushNowQuery()).catch(noop),
      queryClient.query(paceQuery()).catch(noop),
      queryClient.query(timelineQuery(deps)).catch(noop),
    ]);
  },
  component: Dashboard,
});

const DailyChart = deferred("daily", async () => (await import("@/components/daily-chart")).DailyChart);
const Patterns = deferred("patterns", async () => (await import("@/components/patterns")).Patterns);
const Machine = deferred("machine", async () => (await import("@/components/machine")).Machine);
const Maintenance = deferred("maintenance", async () => (await import("@/components/maintenance")).Maintenance);
const Records = deferred("records", async () => (await import("@/components/records")).Records);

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
      <SectionNav />
      <Tiles />
      <Today />
      <Timeline />
      <DailyChart />
      <Patterns />
      <Machine />
      <Maintenance />
      <Records />
    </Shell>
  );
}
