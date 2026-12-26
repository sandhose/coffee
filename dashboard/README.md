# coffee-dashboard

A read-only web page over the `coffee-log` D1 database that `backend/` fills.
It is a TanStack Start app on a Cloudflare Worker, built with the `cf` CLI
(`cloudflare.config.ts`).

## Commands

`dashboard/` and `backend/` are one pnpm workspace with its lockfile at the
repository root; `pnpm install` from either installs both.

| Command | What it does |
|---------|--------------|
| `pnpm dev` | `cf dev`: serves <http://localhost:3000> on the local D1 copy |
| `pnpm run seed` | Replaces the local D1 copy with `seed/prod.sql`, an SQL export of the production database (git-ignored), and applies the migrations of `../backend` it does not have yet |
| `pnpm test`, `pnpm run typecheck` | Unit tests, types |
| `pnpm run build` | `cf build` |
| `pnpm run deploy` | `cf deploy`; CI does this on every push to `main` |

## Where things are

The page's sections are listed in order in `src/lib/sections.ts`, which the
section nav reads. Each one has:

- `src/server/<section>.ts`: its data. `src/server/db.ts` has the isolate cache and
  `allEvents` and `allSignals`, whose cached copies of the tables queries should
  derive from: dates are computed, so a query by time scans the whole table.
- `src/queries/<section>.ts`: its server function and its `queryOptions` factory.
- `src/lib/types/<section>.ts`: the shape of its data.
- `src/components/`: its component, which reads the URL search params and calls `useQuery`.

| Section | Data |
|---------|------|
| Now | `overview`, `contact` for the monitor, and `rush` for how busy the machine is |
| Today | `pace` |
| Timeline | `timeline` |
| Per day | `daily`, `calendar` |
| Patterns | `patterns` |
| Machine | `supplies`; its state comes from `overview` and `contact`, like the Machine tile |
| Maintenance | `overview` (also the machine's own percentages), `care` |
| Records | `rush` |

The route loader in `src/routes/index.tsx` prefetches Now, Today and Timeline for
the server render. The sections after them are `deferred`: their code and data
load when the reader gets near, and until then a placeholder of about the same
height (`SECTION_HEIGHT`) stands in. They only poll while near (`useNear`). Server functions must be `GET`:
`src/server.ts` rejects every other method.

Per day, the calendar and Patterns add up brews, cups or litres, as the `measure`
URL parameter says (`MeasureSwitch`). On the server, `asMeasure` restates each
brew's `n` in that measure, so the aggregations are the same for all three.
What a panel says about missing brews and recipes always counts brews.

The timeline draws a day or a week in several ways, all in
`src/components/timeline/views/` and listed in its `index.tsx` with the default
of each zoom. The `view` URL parameter names one; it stays in the URL when the
zoom has no such drawing, which then shows its default. A view is a component
that takes `ViewProps` (`contract.ts`): the period with the machine's statuses
and stops, the events that the filter lets through, the hours of the axis, the
current time, and `link`, which ties marks to table rows. It fetches nothing.
Draw events as `Mark`s in a `MarkGroup` or a `Track` (`track.tsx`): they bring
the tooltip, row highlighting, click-to-row and arrow keys. Size with percentages
and container queries, never by measuring, so that the server's page does not
move; `swarm-track.tsx` lays its dots out for several widths and lets CSS pick.

To link to a day from anywhere, use `TimelineLink` or `useTimelineJump`.

What the data means is defined once in `src/lib/`; derive from it instead of
counting again:

- `products.ts`: cups, shots, alert bits and status names; `totals.ts`: all-time totals.
- `volume.ts`: recorded and estimated volumes, and the measures. The estimates come
  from `productMedians`; `server/volume.ts` has the volumes that sections share.
- `snapshots.ts`: what the machine counted between two of its snapshots, against
  the stored brews: missing brews by product, and rinses. Loaded with
  `countedByMachine`.
- `incomplete.ts`: missing brews (`missingBrews`), from the snapshots where there are
  any and else guessed from jumps of the counter; complete days, brews per workday, and the days
  that "usual" is taken from.
- `care.ts`: care sessions and reminders, loaded with `careLog`.
- `wear.ts`: how much of each service interval the machine says is used up, and
  when that makes it due. Loaded with `wearReadings`; the medians of `care.ts`
  stand in until there is a reading.
- `machine/away.ts`: whether the machine was on, off or out of reach, loaded with
  `machineStatus`; `machine/firmware.ts`: which of the monitor's runs say
  `machine_off` themselves, so that the rules that guess it from what happened
  before only read the others; `machine/contact.ts`: whether the monitor was offline;
  `machine/monitor.ts`: the monitor's own runs and outages;
  `machine/incidents.ts` and `machine/spans.ts`: incidents and
  stops, loaded with `machineLog`.
- `hours.ts`: the hours a time-of-day axis spans. Working hours are a readability
  default: a chart widens to fit what it shows, or offers all hours.

## Glossary

The page uses one word per quantity:

| Term | Meaning |
|------|---------|
| brew | One press of a product button, hot water included |
| cup | What a brew fills: two for the double products, one for the rest, an Espresso doppio included |
| shot | One grind of coffee, estimated: one per cup, two for a doppio, none for hot water |
| volume, poured | What a brew poured, both cups of a double included. Summed in litres, hot water included |
| recorded | Volume that came with the brew. One above what its product can pour counts as none |
| estimated | Volume of a brew without a recorded one: the median of its product over all brews. Drawn hatched, or named next to the total |
| measure | What a chart adds up: brews, cups, or litres (recorded and estimated) |
| snapshot | The machine's own lifetime counters at one moment, taken at every midnight |
| counted | Brews by the machine's own counters, between two snapshots |
| missing | Brews that the machine counted and the database never got. They are in no total: only their product and an interval are known |
| rinse | A coffee rinse the machine ran by itself or on request, by its own counter. Its water is in no volume |
| incomplete day | A day with missing brews |
| complete day | Over, not incomplete, and from 10 August 2026 on |
| brews per workday | Also cups or litres per workday. Mean over the complete days from Monday to Friday, public holidays included. The label names the period |
| usual | What earlier complete days had, at the same time of day. For a weekday, the median of that weekday over the 12 weeks before |
| rush | 5 or more brews in a row, finishing at most 2 minutes apart |
| on | The monitor hears the machine and it is switched on; care programmes and stops are part of it |
| off | The machine shut down, as the monitor reported. Its older firmware did not say so: there, the machine announced it, or nobody had used it for 55 minutes |
| out of reach | The monitor lost the machine in any other way, or is starting |
| monitor | The board that listens to the machine and sends what it hears |
| offline | The monitor was not heard for over 25 minutes, or was down between two contacts. Without heartbeats its silence means nothing |
| needs attention | The machine's own alert status |
| incident | One supply (water, grounds drawer, drip tray or beans) that needs someone, from its alert until the alert clears |
| stop | A time the machine could not brew: incidents that overlap make one stop |
| fixed, not fixed | Whether an incident cleared before the machine went off |
| programme | One descaling or cleaning |
| session | The programmes run within a day, dated at the start of the first. Brews between sessions run from the end of one to the start of the next |
| used up | Share of the interval to the next descaling or cleaning, by the machine's own count. 100 % is due |
| reading | One such percentage, sent when it changes and when the monitor starts |
| due | The machine shows its descaling or cleaning reminder |
| loaner machine | The machine that stood in while the regular one was repaired |

Polling and cache times are in `src/lib/freshness.ts`. Wrap queries in
`cachedUntilChange` so that polls only run them again after the database changed.
A heartbeat only counts as a change when it ends an outage or is the first of
its run: `contact` is read on its own.

## Lab

`/lab?topic=<topic>` shows the variants of one topic side by side. To add one:

1. Create `src/lab/<topic>/<variant>.tsx`, exporting `meta` (`{ title, blurb }`)
   and a component named `Variant`.
2. Put its server function and `queryOptions` factory in `src/server/lab/<topic>.ts`,
   with a query key starting with `["lab", "<topic>", ...]`. Read it in the
   component with `useSuspenseQuery`.
3. List it under its topic in `src/lab/registry.ts`. The URL name of a topic comes
   from its title, or from `src/lab/topics.ts`.

Each variant is mounted in its own panel, error boundary and suspense boundary.
`src/lab/example/top-products.tsx` is a complete example.

To move a variant to the main page, turn it into a component that takes its data
as props, move it and its query to the folders above, and leave a lab entry that
renders it with `promoted` set to its section in `meta`. The "Every brew" topic
reads the timeline's own query, and its promoted entries draw the timeline's views. The
"Monitor" topic is about the board itself: its runs, outages, heap and Wi-Fi signal.
