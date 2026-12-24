import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { MonitorContact } from "@/lib/types/contact";
import { getContact } from "@/server/contact";
import { live } from "./live";

const fetchContact = createServerFn({ method: "GET" }).handler(() => getContact(env.DB));

export function contactQuery() {
  return queryOptions({
    queryKey: ["contact"],
    queryFn: ({ signal }) => fetchContact({ signal }),
    ...live<MonitorContact>(() => true),
  });
}
