import { Link, createFileRoute } from "@tanstack/react-router";
import { Section } from "@/components/common";
import { Shell } from "@/components/shell";
import { VariantFrame } from "@/lab/frame";
import { registry } from "@/lab/registry";

export const Route = createFileRoute("/lab")({
  head: () => ({ meta: [{ title: "Coffee machine lab" }] }),
  component: Lab,
});

function Lab() {
  return (
    <Shell
      title="Lab"
      subtitle="Experimental variants of the dashboard's sections, side by side."
      footer={
        <Link to="/" className="underline-offset-2 hover:text-foreground hover:underline">
          Back to the dashboard
        </Link>
      }
    >
      {Object.entries(registry).map(([topic, variants]) => (
        <Section key={topic} title={topic}>
          <div className="grid gap-3 lg:grid-cols-2">
            {variants.map((variant) => (
              <VariantFrame key={variant.meta.title} variant={variant} />
            ))}
          </div>
        </Section>
      ))}
    </Shell>
  );
}
