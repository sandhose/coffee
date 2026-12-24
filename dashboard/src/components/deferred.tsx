import { CatchBoundary } from "@tanstack/react-router";
import { Suspense, lazy, useEffect, useRef, useState, type ComponentType } from "react";
import { SECTIONS, type SectionId } from "@/lib/sections";
import { QueryFallback, Section } from "./common";

/** Distance from the window at which a section starts to load. */
const MARGIN_PX = 800;

function Placeholder({ id, failed = false }: { id: SectionId; failed?: boolean }) {
  return (
    <Section id={id} title={SECTIONS.find((s) => s.id === id)!.title} description={null}>
      {/* A chunk that failed to load is most often gone after a deployment, and only a new page knows the new ones. */}
      <QueryFallback section={id} query={{ isError: failed, refetch: () => window.location.reload() }} />
    </Section>
  );
}

/** A section whose code and data load when the reader gets near it. */
export function deferred(id: SectionId, load: () => Promise<ComponentType>) {
  const Content = lazy(async () => ({ default: await load() }));
  return function DeferredSection() {
    const root = useRef<HTMLDivElement>(null);
    const [near, setNear] = useState(false);
    useEffect(() => {
      if (near || !root.current) return;
      const observer = new IntersectionObserver((entries) => entries.some((e) => e.isIntersecting) && setNear(true), {
        rootMargin: `${MARGIN_PX}px 0px`,
      });
      observer.observe(root.current);
      return () => observer.disconnect();
    }, [near]);
    if (!near) {
      return (
        <div ref={root}>
          <Placeholder id={id} />
        </div>
      );
    }
    return (
      <CatchBoundary getResetKey={() => id} errorComponent={() => <Placeholder id={id} failed />}>
        <Suspense fallback={<Placeholder id={id} />}>
          <Content />
        </Suspense>
      </CatchBoundary>
    );
  };
}
