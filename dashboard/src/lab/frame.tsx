import { QueryErrorResetBoundary } from "@tanstack/react-query";
import { CatchBoundary, Link } from "@tanstack/react-router";
import { Suspense } from "react";
import { Panel, QueryFallback } from "@/components/common";
import type { LabVariant } from "./variant";

/** Mounts one variant so that its loading and its failures stay inside its panel. */
export function VariantFrame({ variant: { meta, Variant } }: { variant: LabVariant }) {
  return (
    <Panel
      title={meta.title}
      note={meta.blurb}
      corner={
        meta.promoted && (
          <Link
            to="/"
            hash={meta.promoted}
            className="whitespace-nowrap rounded-full border px-2 py-0.5 text-xs text-muted-foreground hover:bg-secondary hover:text-foreground"
          >
            On the main page
          </Link>
        )
      }
    >
      <QueryErrorResetBoundary>
        {({ reset }) => (
          <CatchBoundary
            getResetKey={() => meta.title}
            errorComponent={({ reset: remount }) => (
              <QueryFallback
                query={{
                  isError: true,
                  refetch: () => {
                    reset();
                    remount();
                  },
                }}
              />
            )}
          >
            <Suspense fallback={<QueryFallback query={{ isError: false, refetch: reset }} />}>
              <Variant />
            </Suspense>
          </CatchBoundary>
        )}
      </QueryErrorResetBoundary>
    </Panel>
  );
}
