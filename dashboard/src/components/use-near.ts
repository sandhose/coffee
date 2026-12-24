import { createContext, useContext } from "react";

export const NearContext = createContext(true);

/** Whether the section is in or near the window; the `enabled` option of its queries, so that it only polls then. */
export function useNear(): boolean {
  return useContext(NearContext);
}
