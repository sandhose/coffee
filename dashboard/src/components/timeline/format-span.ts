/** "80 s", "12 min", "2 h 5 min". */
export function formatSpan(seconds: number): string {
  if (seconds < 90) return `${seconds} s`;
  const m = Math.round(seconds / 60);
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60} min`;
}
