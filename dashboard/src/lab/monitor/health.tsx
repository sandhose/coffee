import { useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { formatWhen } from "@/components/overview/format";
import { offlineSince } from "@/lib/machine/contact";
import { formatRelative } from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { monitorQuery } from "@/server/lab/monitor";
import { formatHeap, formatLong, formatRssi } from "./format";

export const meta = {
  title: "Board health",
  blurb: "The board that listens to the machine, as its last heartbeat described it. It sends one after ten quiet minutes.",
};

function Fact({ label, value, note }: { label: string; value: ReactNode; note: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd>
        <div className="truncate text-lg font-semibold">{value}</div>
        <div className="text-xs text-muted-foreground">{note}</div>
      </dd>
    </div>
  );
}

export function Variant() {
  const { data } = useSuspenseQuery(monitorQuery());
  const now = useNow(data.now);
  const run = data.runs.at(-1);
  const offline = offlineSince(data, now);
  if (data.lastHeard === null) return <p className="text-sm text-muted-foreground">The board has not been heard from yet.</p>;
  const reading = offline === null ? "at the last heartbeat" : "before it went silent";
  return (
    <div className="space-y-4">
      <dl className="grid grid-cols-2 gap-x-4 gap-y-4 tabular-nums sm:grid-cols-3">
        <Fact
          label="Last heard"
          value={formatRelative(data.lastHeard, now)}
          note={offline === null ? formatWhen(data.lastHeard, now) : `Offline since ${formatWhen(offline, now)}`}
        />
        <Fact
          label={offline === null ? "Running for" : "Had been running for"}
          value={run?.started ? formatLong(Math.max(0, (offline ?? now) - run.started)) : "Not known"}
          note={run?.started ? `Started ${formatWhen(run.started, now)}` : "It has sent no heartbeat"}
        />
        <Fact label="Firmware" value={run?.fw ?? "Not known"} note={run?.boot != null ? `Boot ${run.boot}` : "Build that it runs"} />
        <Fact label="Free heap" value={data.heap === null ? "Not known" : formatHeap(data.heap)} note={reading} />
        <Fact label="Wi-Fi signal" value={data.rssi === null ? "Not known" : formatRssi(data.rssi)} note={`${reading}; closer to 0 is stronger`} />
      </dl>
      <div className="text-xs text-muted-foreground">
        <p className="font-medium text-foreground">What the database cannot tell</p>
        <ul className="mt-1 list-disc space-y-1 pl-4">
          <li>The lowest free heap: a dip between two heartbeats, during an encrypted request for example, leaves no trace.</li>
          <li>Why the board restarted: it does not say whether it was an update, a crash or a power cut.</li>
          <li>Heap and signal at the moment of an outage: the last sample before it can be an hour old.</li>
        </ul>
      </div>
    </div>
  );
}
