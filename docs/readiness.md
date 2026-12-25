# Fedis release readiness

**Hold both deployment profiles.** At the [M9-18 baseline](https://github.com/deicod/fedis/commit/5b1e1a8f160d8aebb4a322e29d1d0a07822d60bf),
the [deployment workload](README.md#deployment-and-scale) lacked a
many-destination run. The [loopback burst](#m9-19-remote-burst) below
adds that sample. The [recovery objectives](operations.md#recovery-objectives)
need representative infrastructure. This report summarizes historical
runs at the revisions in each linked result. It authorizes no release.
Repeat [critical comparisons](compatibility.md#comparing-results) on the
candidate before advertising any capability.

## Capacity and recovery by profile

[Two local feed runs at `ce64cb4`](roadmap.md#m6-13-feed-burst) used one
writer, 18 private posts, 1,024 local follows, 32 home requests and four
WebSockets including two delayed readers. The table gives runs 1 and 2.
RSS excludes PostgreSQL. Drain covers only the home and expand queues.

| Profile approximation | Home p95 (ms) | Slow socket p95 (ms) | Peak RSS (MiB) | Drain (ms) |
| --- | ---: | ---: | ---: | ---: |
| Small, combined | 49 / 36 | 706 / 851 | 19.3 / 19.6 | 535 / 647 |
| Large, split on one host | 66 / 42 | 924 / 956 | 37.1 / 37.2 | 679 / 707 |

Both [layouts](roadmap.md#m6-13-feed-burst) used one four-slot worker.
Split doubled the pool budget and had higher live p95 in both runs.
All 18 notification jobs remained pending.

### M9-19 remote burst

Run the [fixture](../tests/serve/remote.rs) twice on Linux with Docker,
the postgres:19 image, jq, readable `/proc` and loopback port 8080 free.
The [test process](../src/outbound/tests.rs) keeps the loopback route and
temporary certificate trust out of release binaries.

```sh
export FEDIS_TEST_LIB=$(cargo test --release --locked --lib --no-run --message-format=json |
    jq -r 'select(.executable != null) | .executable')
cargo test --release --locked --test serve feed_load::remote::burst -- --ignored --nocapture
```

Measured release tests against server code at `6bfeb27` with rustc
1.100.1, Linux 7.3.9, Core i9-14900K (24 cores, 32 threads) and 124 GiB
RAM. Each layout used a fresh PostgreSQL 19.0 container (two CPUs,
1 GiB, tmpfs). Combined shared one process and eight connections between
HTTP and the worker. Split used two processes with eight connections
each. Both ran one worker with two delivery slots and two general slots.

One writer sent 18 sequential private posts of 262–263 ASCII characters.
One local follower requested 64 home pages with a 40 ms pause after each.
Each post also went to 12 remote followers on distinct HTTPS origins.
The fixture routed all connections to a loopback listener. Eleven origins
returned 202 immediately and one waited 150 ms before each response.
Healthy delay covers 198 observations from the start of the corresponding
publish request to receipt of the full activity body. Home latency includes
a fresh HTTP connection and parsing. Rates cover the write burst only.

| Layout and run | Posts/s | Home p50 / p95 (ms) | Healthy p50 / p95 (s) | Idle / peak RSS (MiB) | Drain (s) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Combined 1 | 85.1 | 37.5 / 43.5 | 4.18 / 5.28 | 27.3 / 29.6 | 6.58 |
| Split 1 | 106.4 | 35.3 / 37.1 | 4.22 / 5.31 | 50.5 / 54.8 | 6.61 |
| Combined 2 | 85.9 | 36.7 / 43.6 | 4.24 / 5.33 | 27.1 / 29.5 | 6.63 |
| Split 2 | 82.7 | 35.7 / 37.7 | 2.98 / 4.09 | 50.4 / 55.0 | 5.38 |

RSS sums the role processes, excluding PostgreSQL and the load generator
with its sink. Sampled once after three idle seconds with a warm actor
key, then about every 10 ms through drain and the last read. Drain runs
from the final publish response to the first observed empty job table.
Both layouts drained before the 30 s deadline with zero outstanding jobs,
HTTP errors or retries. All 216 deliveries per layout per run were marked sent
on attempt one and matched distinct post and host pairs. The final home
page contained all 18 posts in order. These single-host samples exclude
public DNS and WAN latency and cannot establish sustained capacity.

### Recovery evidence

**Small host.** The earlier [discovery baseline](roadmap.md#m1-resource-baseline)
at `8648a11` recorded 4.9 and 5.2 MiB peak idle Fedis RSS and 27,140 and
27,271 requests/s at 32 loopback clients with zero errors. Recheck idle
cost with current roles. The [provisional targets](operations.md#recovery-objectives)
allow 15 minutes of loss and four hours to reopen. The PostgreSQL 19.0
[backup drill](operations.md#recovery-set-drill) restored through
`0/04000390` on one Docker host. Missing WAL stopped replay and a missing
key or held object blocked verification. The [replacement VM drill](operations.md#small-host-replacement-drill)
lost one application rename over a 0.20–0.22 s window and reopened
locally in 1.11–1.17 s. Missing revocation history prevented reopening.
These VMs share physical hardware and use a tiny synthetic dataset.

**Large instance.** The [target](operations.md#recovery-objectives) is zero
lost acknowledged writes and 15 minutes to recover a primary. The
[PostgreSQL 19.0 outage](tasks/m9.md#m9-16) lost none through `0/050BC6A0`,
took 2.57 s from fencing to first completion and another 2.37 s to drain
eight jobs. [Standby loss blocked acknowledgement](operations.md#primary-outage-drill).
Two [primary VM losses](operations.md#primary-vm-loss) preserved all
acknowledged fixture changes. Safe local reads resumed in 1.333–1.350 s
and writes in 1.405–1.421 s. Physical failure domains remain untested.

**Both profiles.** The [release drill](tasks/m9.md#m9-14) preserved revoked
membership through overlapping writers and rejected mismatched histories.
Binary rollback required a worker compatible with the expanded schema.
The [rollback drill](tasks/m9.md#m9-17) kept two incomplete histories paused.
Verified records allowed removal of stale access and suppression of the
obsolete Create. All three restores recorded zero sends under SQL probes.
[Audit replay](tasks/m9.md#m9-12) detected a gap and preserved six events
across restore. Independent immutable storage remains untested. Keep
traffic fenced whenever [later history is unbounded](operations.md#reopening-after-a-rollback).

## Security evidence

The linked PostgreSQL 19 results name the passing tests and their limits.

- [WebSocket subscriptions](tasks/m6.md#m6-11) disconnected on revocation.
  [Media reads](tasks/m7.md#m7-16) covered ranges, revocation and deletion.
  Requiring proof can [leave anonymous peers without files](compatibility.md#intentional-security-differences).
- [Outbound reports](tasks/m9.md#m9-05) distinguish queueing from acceptance
  and [limit evidence by destination](compatibility.md#intentional-security-differences).
  [Inbound Flags](tasks/m9.md#m9-06) rechecked policy and deduplicated
  signed direct reports. Collections and restricted evidence were excluded.
- [Appeals](tasks/m9.md#m9-09) used separate local proof. Production mail
  and automatic evidence expiry remain open. [Domain tests](tasks/m9.md#m9-10)
  covered delivery and cache cleanup. [Stronger parent restrictions](compatibility.md#intentional-security-differences)
  prevail. [Shared limits](tasks/m9.md#m9-11) covered address-only mentions,
  with provisional windows and approximate counts.

## Client and peer boundaries

The [reference](README.md#reference-release) is Mastodon v5.0.4. Its API
level 12 is not a Fedis support claim. [C01–C08](compatibility.md#first-compatibility-matrix)
record partial metadata, different app enrollment, matched revocation
after enrollment and matched private lookup, edit history and access loss
with [partial responses](compatibility.md#partial-response-support-in-c05c08).

- [Browser probe 1](compatibility.md#c09-browser-authorization) used
  Playwright 1.66.1 and Chromium 159.0.8154.112 with simulated Fedis
  authentication. S256 worked on both. Only Fedis rejected omitted PKCE
  [by design](compatibility.md#intentional-security-differences).
- [Search](compatibility.md#m8-06-status-search) matched for `Häuser`.
  Fedis missed both `Hauser` hits and returned only B for `東京` where
  the reference returned B then A.
- [Push fixtures](compatibility.md#m8-15-notification-client-fixtures)
  intentionally omit credentials. Web v5.0.4 registration returned 404
  and the simulated worker fell back to generic text. iOS `6891b7d`
  registered but required a missing token to decode. Android `4f503d6`
  received 422. Forcing standard mode now retains `followed` in the
  [M9-22 fixture](tasks/m9.md#m9-22). Unmodified registration still
  fails in that fixture. [Device checks](tasks/m9.md#m9-23) remain open.
- [Private exchange](compatibility.md#m5-21-live-peer-exchange) matched
  Create replay, Update and Delete in both directions and layouts. The
  unrelated reader saw 404 at each probe. [Reaction cycles](compatibility.md#m7-05a-reaction-cycles)
  and [ballots](compatibility.md#m7-08a-ballot-exchange) passed both ways.
  [Quote approval and revocation](compatibility.md#m7-06-quote-authorization)
  covered Fedis as requester and [requests from Mastodon](compatibility.md#m12-05a-quote-approval)
  the other direction. The [ordinary worker](compatibility.md#m9-24-private-create-dispatch)
  left a private Create unclaimed at the 90 s deadline. [Inbox dispatch](tasks/m9.md#m9-24a)
  remains open.
