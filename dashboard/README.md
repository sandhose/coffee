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

What the data means is defined once in `src/lib/`: `products.ts` (cups, shots,
alert bits), `incomplete.ts` (days with missing brews, workday means), `care.ts`
(descale and clean sessions) and `machine/` (when the machine was on, off or
waiting for someone).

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
