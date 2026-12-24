import { TipRow, fmt } from "@/components/common";
import { kindsLabel, type CareSession } from "@/lib/care";
import { formatClock, formatDate } from "@/lib/time";

export function days(n: number): string {
  return `${fmt.format(n)} ${n === 1 ? "day" : "days"}`;
}

export function SessionTip({ session: s }: { session: CareSession }) {
  return (
    <>
      <div className="font-medium">
        {formatDate(s.date)}, {formatClock(s.ts)}
      </div>
      <div className="mb-1 text-muted-foreground">{kindsLabel(s.kinds)}</div>
      {s.daysSincePrevious === null ? (
        <div>First recorded session</div>
      ) : (
        <>
          <TipRow label="Days since previous" value={s.daysSincePrevious} />
          <TipRow label="Brews since previous" value={fmt.format(s.brewsSincePrevious!)} />
        </>
      )}
      {s.daysWhileDue !== undefined && (
        <>
          <TipRow label="Machine asked for" value={days(s.daysWhileDue)} />
          <TipRow label="Brews while asking" value={fmt.format(s.brewsWhileDue!)} />
        </>
      )}
    </>
  );
}

export function Key({ children, swatch }: { children: React.ReactNode; swatch: React.ReactNode }) {
  return (
    <span className="flex items-center gap-1.5">
      {swatch}
      {children}
    </span>
  );
}
