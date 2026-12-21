-- wrk reports latency in microseconds, including its histogram correction.
function done(summary, latency, requests)
    local e = summary.errors
    local errors = e.connect + e.read + e.write + e.status + e.timeout
    print(string.format("req/s=%.1f errors=%d p50/p95/p99(ms)=%.3f/%.3f/%.3f",
        summary.requests * 1e6 / summary.duration, errors,
        latency:percentile(50) / 1000, latency:percentile(95) / 1000,
        latency:percentile(99) / 1000))
end
