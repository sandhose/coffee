import { useSuspenseQuery } from "@tanstack/react-query";
import { LegendItem } from "@/components/columns";
import { Swatch, TipRow, fmt, fmt1, useTip } from "@/components/common";
import { Legend, percent, tipProps } from "@/components/volume";
import { seriesColor } from "@/lib/products";
import { volumeProductsQuery } from "@/server/lab/volume";
import { MIN_MONTH_CUPS, type CupSizes, type MonthSizes } from "@/lib/product-volumes";

export const meta = {
  title: "Cup sizes",
  blurb: "How much goes into one cup of each product, a pair counting as two halves. On the right, the median and the middle half of each month: a line that moves means the button was changed or is often adjusted.",
};

const STEP = 10;
const TO_ML = 240;
const BINS = TO_ML / STEP;
const TICKS = [0, 60, 120, 180, 240];

const monthFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "short" });
const monthName = (date: string) => monthFmt.format(new Date(`${date}T00:00:00Z`));

type TipApi = ReturnType<typeof useTip>;

export function Variant() {
  const { data } = useSuspenseQuery(volumeProductsQuery());
  const tip = useTip();
  if (!data.cupSizes.length) return <p className="text-sm text-muted-foreground">No volume recorded yet.</p>;
  return (
    <div ref={tip.ref} className="relative space-y-4">
      {data.cupSizes.map((product) => (
        <Product key={product.code} product={product} tip={tip} />
      ))}
      <Legend>
        <LegendItem mark={<span aria-hidden className="inline-block h-3 w-0 border-l-2 border-foreground" />}>Most common size</LegendItem>
        <LegendItem mark={<Swatch color="var(--foreground)" />}>Median of a month</LegendItem>
        <LegendItem mark={<span aria-hidden className="inline-block size-3 rounded-[2px] bg-muted-foreground/50" />}>Middle half</LegendItem>
        <span>Months with under {MIN_MONTH_CUPS} cups are left out</span>
      </Legend>
      {tip.node}
    </div>
  );
}

function Product({ product, tip }: { product: CupSizes; tip: TipApi }) {
  const color = seriesColor(product.code);
  const bins = Array.from({ length: BINS + 1 }, () => ({ cups: 0, sizes: [] as [number, number][] }));
  for (const [ml, cups] of product.sizes) {
    const bin = bins[Math.min(BINS, Math.floor(ml / STEP))]!;
    bin.cups += cups;
    bin.sizes.push([ml, cups]);
  }
  const tallest = Math.max(...bins.map((b) => b.cups));
  const atCommon = product.sizes.find(([ml]) => ml === product.common)![1];
  const x = (ml: number) => `${(ml / (TO_ML + STEP)) * 100}%`;
  /** The middle of the bin that starts at `ml`. */
  const middle = (ml: number) => x(Math.floor(ml / STEP) * STEP + STEP / 2);
  return (
    <div>
      <div className="flex flex-wrap items-baseline justify-between gap-x-3 text-xs">
        <span className="flex items-center gap-1.5 font-medium">
          <Swatch color={color} />
          {product.name}
        </span>
        <span className="tabular-nums text-muted-foreground">
          mostly <span className="font-medium text-foreground">{fmt1.format(product.common)} ml</span> ({percent(atCommon / product.cups)} of {fmt.format(product.cups)} cups), median {fmt1.format(product.median)} ml
        </span>
      </div>
      <div className="mt-1 grid grid-cols-[minmax(0,3fr)_minmax(0,2fr)] gap-4">
        <div>
          <div className="relative h-14 border-b" style={{ borderColor: "var(--baseline)" }}>
            {bins.map(
              ({ cups, sizes }, i) =>
                cups > 0 && (
                  <span
                    key={i}
                    tabIndex={0}
                    className="absolute inset-y-0 flex items-end hover:bg-muted"
                    style={{ left: x(i * STEP), width: x(STEP) }}
                    {...tipProps(
                      tip,
                      <>
                        <div className="mb-1 font-medium">{i === BINS ? `${TO_ML} ml or more` : `${i * STEP}–${(i + 1) * STEP - 1} ml`}</div>
                        <TipRow label="Cups" value={`${fmt.format(cups)} (${fmt1.format((cups / product.cups) * 100)}%)`} />
                        {[...sizes].sort((a, b) => b[1] - a[1]).slice(0, 3).map(([ml, n]) => (
                          <TipRow key={ml} label={`at ${fmt1.format(ml)} ml`} value={fmt.format(n)} />
                        ))}
                      </>,
                      `${i * STEP} ml: ${cups} cups`,
                    )}
                  >
                    <span className="mx-px w-full rounded-t-[2px]" style={{ height: `max(2px, ${(cups / tallest) * 100}%)`, background: color }} />
                  </span>
                ),
            )}
            <span aria-hidden className="pointer-events-none absolute -bottom-1 h-2 -translate-x-1/2 border-l-2 border-foreground" style={{ left: middle(product.common) }} />
          </div>
          <div aria-hidden className="relative h-4 text-[11px] tabular-nums text-muted-foreground">
            {TICKS.map((t) => (
              <span key={t} className={t === 0 ? "absolute" : "absolute -translate-x-1/2"} style={{ left: t === 0 ? 0 : middle(t) }}>
                {t === TO_ML ? `${t}+` : t === 0 ? "0 ml" : t}
              </span>
            ))}
          </div>
        </div>
        <Months months={product.months} common={product.common} tip={tip} />
      </div>
    </div>
  );
}

/** Every product's months share one scale, so that a move of 10 ml looks the same everywhere. */
const TREND_TO_ML = 200;

function Months({ months, common, tip }: { months: MonthSizes[]; common: number; tip: TipApi }) {
  if (!months.length) return <p className="text-xs text-muted-foreground">No month with {MIN_MONTH_CUPS} cups yet.</p>;
  const y = (ml: number) => Math.min(100, (ml / TREND_TO_ML) * 100);
  const cx = (i: number) => ((i + 0.5) / months.length) * 100;
  return (
    <div>
      <div className="relative h-14 border-b" style={{ borderColor: "var(--baseline)" }}>
        <span aria-hidden className="absolute inset-x-0 border-t border-dashed border-[var(--baseline)]" style={{ bottom: `${y(common)}%` }} />
        <svg aria-hidden className="absolute inset-0 size-full" viewBox="0 0 100 100" preserveAspectRatio="none">
          <polyline points={months.map((m, i) => `${cx(i)},${100 - y(m.perCup[1])}`).join(" ")} fill="none" stroke="var(--foreground)" strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
        </svg>
        {months.map((m, i) => (
          <span
            key={m.month}
            tabIndex={0}
            className="absolute inset-y-0 hover:bg-muted/60"
            style={{ left: `${(i / months.length) * 100}%`, width: `${100 / months.length}%` }}
            {...tipProps(
              tip,
              <>
                <div className="mb-1 font-medium">{monthName(m.month)}</div>
                <TipRow label="Median" value={`${fmt1.format(m.perCup[1])} ml`} />
                <TipRow label="Middle half" value={`${fmt1.format(m.perCup[0])}–${fmt1.format(m.perCup[2])} ml`} />
                <TipRow label="Mean" value={`${fmt1.format(m.mean)} ml`} />
                <TipRow label={`At ${fmt1.format(common)} ml`} value={percent(m.common)} />
                <TipRow label="Cups" value={fmt.format(m.cups)} />
              </>,
              `${monthName(m.month)}: median ${fmt1.format(m.perCup[1])} ml`,
            )}
          >
            <span
              className="absolute left-1/2 w-3 -translate-x-1/2 rounded-[2px] bg-muted-foreground/50"
              style={{ bottom: `${y(m.perCup[0])}%`, height: `max(2px, ${y(m.perCup[2]) - y(m.perCup[0])}%)` }}
            />
            <span className="absolute left-1/2 size-1.5 -translate-x-1/2 translate-y-1/2 rounded-full bg-foreground ring-2 ring-card" style={{ bottom: `${y(m.perCup[1])}%` }} />
          </span>
        ))}
      </div>
      <div aria-hidden className="flex h-4 text-[11px] text-muted-foreground">
        {months.map((m) => (
          <span key={m.month} className="flex-1 text-center">
            {monthName(m.month)}
          </span>
        ))}
      </div>
    </div>
  );
}
