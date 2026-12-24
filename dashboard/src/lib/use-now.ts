import { useEffect, useState } from "react";

const TICK_MS = 10_000;

/**
 * Unix seconds, ticking on the client. Rendering starts from the server's
 * clock so that hydration matches, and never goes behind it.
 */
export function useNow(serverNow: number): number {
  const [now, setNow] = useState(serverNow);
  useEffect(() => {
    const tick = () => setNow(Math.floor(Date.now() / 1000));
    tick();
    const id = setInterval(tick, TICK_MS);
    return () => clearInterval(id);
  }, []);
  return Math.max(now, serverNow);
}
