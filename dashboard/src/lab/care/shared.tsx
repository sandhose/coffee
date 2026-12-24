import { TipRow, fmt } from "@/components/common";
import { formatClock, formatDate } from "@/lib/time";
import type { CareKind, CareSession } from "./sessions";

export function days(n: number): string {
  return `${fmt.format(n)} ${n === 1 ? "day" : "days"}`;
}

export function kindsLabel(kinds: CareKind[]): string {
  const s = kinds.join(" and ");
  return s.charAt(0).toUpperCase() + s.slice(1);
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
      {s.overdueDays !== undefined && (
        <>
          <TipRow label="Machine asked for" value={days(s.overdueDays)} />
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
