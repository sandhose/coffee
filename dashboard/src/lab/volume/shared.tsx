import { cn } from "@/lib/utils";

/** A segmented control for state that stays inside a variant. */
export function Choice<K extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: K;
  options: { key: K; label: string }[];
  onChange: (key: K) => void;
}) {
  return (
    <div role="group" aria-label={label} className="inline-flex rounded-md border bg-card p-0.5 text-sm">
      {options.map((o) => (
        <button
          key={o.key}
          type="button"
          aria-pressed={o.key === value}
          onClick={() => onChange(o.key)}
          className={cn(
            "rounded-[5px] px-2.5 py-1 text-muted-foreground transition-colors hover:text-foreground",
            o.key === value && "bg-secondary font-medium text-foreground",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
