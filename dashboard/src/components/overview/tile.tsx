import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

export function Tile({ label, corner, className, children }: { label: string; corner?: ReactNode; className?: string; children: ReactNode }) {
  return (
    <div className={cn("flex min-w-0 flex-col rounded-xl border bg-card p-4", className)}>
      <div className="flex items-baseline justify-between gap-2 text-sm text-muted-foreground">
        <span>{label}</span>
        {corner}
      </div>
      {children}
    </div>
  );
}
