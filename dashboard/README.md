# coffee-dashboard

A read-only web page over the `coffee-log` D1 database that `backend/` fills.
It is a TanStack Start app on a Cloudflare Worker, built with the `cf` CLI
(`cloudflare.config.ts`).

## Commands

| Command | What it does |
|---------|--------------|
| `pnpm dev` | `cf dev`: serves <http://localhost:3000> on the local D1 copy |
| `pnpm run seed` | Replaces the local D1 copy with `seed/prod.sql`, an SQL export of the production database (git-ignored) |
| `pnpm test`, `pnpm run typecheck` | Unit tests, types |
| `pnpm run build` | `cf build` |
| `pnpm run deploy` | `cf deploy`; CI does this on every push to `main` |

## Where things are

Each section of the page (`overview`, `daily`, `timeline`, `patterns`) has:

- `src/server/<section>.ts`: its data. `src/server/db.ts` has the isolate cache and
  `allEvents` and `allSignals`, whose cached copies of the tables queries should
  derive from: dates are computed, so a query by time scans the whole table.
- `src/queries/<section>.ts`: its server function and its `queryOptions` factory.
- `src/lib/types/<section>.ts`: the shape of its data.
- `src/components/`: its component, which reads the URL search params and calls `useQuery`.

The route loader in `src/routes/index.tsx` prefetches every section for the
server render. Server functions must be `GET`: `src/server.ts` rejects every
other method.

What the data means is defined once in `src/lib/`; derive from it instead of
counting again:

- `products.ts`: cups, shots, alert bits and status names; `totals.ts`: all-time totals.
- `incomplete.ts`: missing brews, complete days, brews per workday, and the days
  that "usual" is taken from.
- `care.ts`: care sessions and reminders, loaded with `careLog`.
- `machine/away.ts`: whether the machine was on, off or out of reach, loaded with
  `machineStatus`; `machine/incidents.ts` and `machine/spans.ts`: incidents and
  stops, loaded with `machineLog`.

## Glossary

The page uses one word per quantity:

| Term | Meaning |
|------|---------|
| brew | One press of a product button, hot water included |
| cup | What a brew fills: two for the double products, one for the rest, an Espresso doppio included |
| shot | One grind of coffee, estimated: one per cup, two for a doppio, none for hot water |
| missing | Brews that the machine counted and the database never got |
| incomplete day | A day with missing brews |
| complete day | Over, not incomplete, and from 10 August 2026 on |
| brews per workday | Mean over the complete days from Monday to Friday, public holidays included. The label names the period |
| usual | What earlier complete days had, at the same time of day. For a weekday, the median of that weekday over the 12 weeks before |
| rush | 5 or more brews in a row, finishing at most 2 minutes apart |
| on | The monitor hears the machine and it is switched on; care programmes and stops are part of it |
| off | The machine shut down: it announced it, or nobody had used it for 55 minutes |
| out of reach | The monitor lost the machine in any other way, or is starting |
| needs attention | The machine's own alert status |
| incident | One supply (water, grounds drawer, drip tray or beans) that needs someone, from its alert until the alert clears |
| stop | A time the machine could not brew: incidents that overlap make one stop |
| fixed, not fixed | Whether an incident cleared before the machine went off |
| programme | One descaling or cleaning |
| session | The programmes run within a day, dated at the start of the first. Brews between sessions run from the end of one to the start of the next |
| due | The machine shows its descaling or cleaning reminder |
| loaner machine | The machine that stood in while the regular one was repaired |

Polling and cache times are in `src/lib/freshness.ts`. Wrap queries in
`cachedUntilChange` so that polls only run them again after the database changed.

## Lab

`/lab` shows experimental variants of sections side by side. To add one:

1. Create `src/lab/<topic>/<variant>.tsx`, exporting `meta` (`{ title, blurb }`)
   and a component named `Variant`.
2. Put its server function and `queryOptions` factory in `src/server/lab/<topic>.ts`,
   with a query key starting with `["lab", "<topic>", ...]`. Read it in the
   component with `useSuspenseQuery`.
3. List it under its topic in `src/lab/registry.ts`.

Each variant is mounted in its own panel, error boundary and suspense boundary.
`src/lab/example/top-products.tsx` is a complete example.
