import { useSuspenseQuery } from "@tanstack/react-query";
import { VolumeByProduct } from "@/components/patterns/volume-by-product";
import { volumeProductsQuery } from "@/server/lab/volume";

export const meta = {
  title: "Volume by product",
  blurb: "Each product's share of the brews next to its share of the litres. A bar that passes its ring means a bigger pour than average.",
  promoted: "patterns" as const,
};

export function Variant() {
  return <VolumeByProduct products={useSuspenseQuery(volumeProductsQuery()).data.products} />;
}
