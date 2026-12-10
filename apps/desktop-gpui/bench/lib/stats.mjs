/** Linear-interpolated percentile of an unsorted numeric array; `q` in [0, 100]. */
export const percentile = (values, q) => {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = (q / 100) * (sorted.length - 1);
  const low = Math.floor(rank);
  const high = Math.ceil(rank);
  return sorted[low] + (sorted[high] - sorted[low]) * (rank - low);
};

const round = (value, digits = 2) =>
  value === null ? null : Math.round(value * 10 ** digits) / 10 ** digits;

export const summarize = (values, digits = 2) => ({
  n: values.length,
  p50: round(percentile(values, 50), digits),
  p95: round(percentile(values, 95), digits),
  p99: round(percentile(values, 99), digits),
  max: round(values.length ? Math.max(...values) : null, digits),
  mean: round(values.length ? values.reduce((a, b) => a + b, 0) / values.length : null, digits),
});
