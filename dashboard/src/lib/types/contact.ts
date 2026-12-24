/** What is known of the last time the monitor spoke to the backend. */
export interface MonitorContact {
  now: number;
  /** Null when it never did. */
  lastHeard: number | null;
  /** It reports even when it has nothing new, so that a long silence means something. */
  heartbeats: boolean;
}

/** A time the monitor could not be heard, between two contacts. */
export interface Outage {
  from: number;
  to: number;
}
