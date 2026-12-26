# Media attachments

## Decision

Keep attachment metadata in PostgreSQL and files in private
storage. Process local uploads once. Fetch remote files on demand and cap
their cache separately. A post with a million followers still needs one
local copy of each rendition.

## What we store

Use the local filesystem outside the web root on a single host. Multiple
hosts need shared storage, either a shared filesystem or a private
S3-compatible bucket. Use the same operations in both deployments to write
a new object, read a byte range and delete a key. Clients receive Fedis URLs.

| Data | Contents and retention |
| --- | --- |
| `media` | Local `bigint` identity, owner account, uploader membership for drafts, type, state and current version |
| `post_media` and revisions | Ordered attachment references, descriptions and focal points for each version of a post |
| Private input | Until processing succeeds, fails permanently or the upload expires |
| Local files | [Back up](operations.md#what-makes-a-usable-backup) the normalized full-size file and any custom thumbnail alongside the database. Generated previews can be rebuilt. |
| Remote files | Evictable copies. Keep source metadata with the post so a miss can be retried. |

Store the object key, type, dimensions, duration where applicable and byte
count per rendition. Generate keys on the server. Never reuse a key, even
on retry. Keep temporary space, durable local files and remote cache usage
separately accounted for. Reserve capacity for local uploads.

On Unix, give `media::Store` a dedicated service-owned directory (0700)
outside every web root. Use a bounded blocking worker. Each write creates
an exclusive private file under a random key prefixed by `s` (staging),
`d` (durable) or `c` (cache). Only record the returned key after the file
and directory sync. A scan counts logical bytes including orphaned attempts.
Concurrent changes make this an estimate for reconciliation. Reserve quota
separately before transfer. Removing a membership clears the draft uploader
without deleting files or transferring access to a later membership.

### Shared bucket

Set `FEDIS_MEDIA_S3_CONFIG` on every server and worker to the path of a
service-only JSON file (0600). Leave `FEDIS_MEDIA_ROOT` unset. Setting both
fails startup. Supply five string fields, `endpoint` (a canonical HTTPS
origin like `https://objects.example.org`, without a trailing slash),
`bucket` (lowercase letters, digits and hyphens), `region`, `access_key`
and `secret_key`. Keep credentials outside web roots and logs. Grant only
list, get, put and delete on a dedicated private, unversioned bucket.
Block all public access and disable independent lifecycle deletions.
Clients still read through the authorized Fedis handler.

Use a path-style service supporting SigV4, conditional PUT with
`If-None-Match: *`, range GET and ListObjectsV2. Use libcurl with SigV4
support. Each request has a ten-second timeout. PUT buffers up to 17 MiB
per object before signing (allow for a second copy in libcurl). Reads
spool to an anonymous local temporary file, so keep temporary storage
private and provision space for concurrent readers. Ambiguous writes
leave cleanup to the usual orphan pass, which checks up to 64 objects
per page by LastModified. Run `bash tests/shared-bucket.sh` with Docker,
OpenSSL and curl to exercise a disposable loopback MinIO service.
Plain HTTP on loopback is enabled only in unit test builds.

## From upload to post

1. Require a user token with `write:media` or `write` and an active
   [membership](accounts.md#individual-permissions) with upload permission.
   Reserve quota for the account and instance. Stream
   the multipart body into private staging with byte and time limits. Count
   the bytes actually received, including any custom thumbnail. Commit the
   input reference and [processing job](jobs.md#claiming-and-finishing-work)
   together. Release database connections during file transfers.
2. Run parsers and codecs in a restricted process with access only to the
   job's files, no network and no credentials. [Validate the contents](https://cheatsheetseries.owasp.org/cheatsheets/File_Upload_Cheat_Sheet.html)
   against allowed formats. Bound decoded pixels, frames, duration, memory,
   CPU time, elapsed time and temporary bytes. Limit concurrent video work
   separately so short image jobs can still run.
3. Apply orientation, strip embedded metadata including location, and
   generate a validated full-size output. Keep one small preview and
   BlurHash where applicable. Accept a custom thumbnail for audio or video
   through the same checks. Never serve raw input. Benchmark safe remuxing
   of compatible video before enabling it to save encoding work.
4. Write completed files under unique keys for this attempt. In a short
   transaction check the job ID, generation, unexpired lease and current
   media version. Only a live version can publish its keys. Finish the job
   in that transaction. Transition from `processing` to `ready` only when all
   required files exist. Mark permanent failures as `failed`. A late worker
   cannot overwrite another attempt.
5. To publish, lock the post and the requested media rows in ID order.
   Recheck permissions, ownership, readiness and that each new upload is
   still free. Only the uploading membership may attach its draft. Commit
   attachment references with the [post](posts.md#edits-media-and-polls).
   Changing alt text or order requires no new encoding.

### Initial v2 upload limits

On Unix, set `FEDIS_MEDIA_ROOT` to the private store directory before
starting `serve`. Without either storage setting, uploads return 503. Each server
accepts four concurrent transfers with a 60-second deadline. File and
optional thumbnail share 8 MiB. The entire multipart body may use another
64 KiB for framing and fields. Descriptions allow 1,500 Unicode scalar
values and focus is a pair of finite coordinates in [-1, 1].

Before reading the body, reserve the full 8 MiB against 64 MiB per account
and 1 GiB per instance. Count all referenced local file bytes plus live
reservations. A successful transfer replaces the reservation with actual
bytes and queues `media` work keyed by draft ID. Failed transfers cancel
the reservation before deleting staged files. If the commit outcome is
unknown, keep any files whose reservation cannot be cancelled. Abandoned
reservations expire after two minutes and are reclaimed on the next
reservation. The worker reconciles abandoned files as described below.

### Still image processing

On x86-64 Linux, call `media::images::normalize` with the trusted Fedis
binary and one staged input. Each Fedis process admits two attempts at
once. A fresh child with an empty environment installs a seccomp allowlist
before reading stdin. It can read only the job pipe and write only the
result pipe. It checks that opening a file and creating a socket both fail.
There is no unsandboxed fallback. Limit each child to 256 MiB of address
space, eight CPU seconds, twelve elapsed seconds and no temporary files.

Accept a single still JPEG or PNG up to 8 MiB, 8,192 pixels per axis and
4,194,304 pixels total. Apply EXIF orientation, preserve full dimensions
after it and fit a preview within 800 × 800 without enlarging.

| Rendition | Format |
| --- | --- |
| Full file of a JPEG | JPEG at quality 90 |
| Full file of a PNG | PNG with RGBA8 pixels, without loss |
| Opaque preview | JPEG at quality 75 |
| Preview with transparent pixels | PNG with RGBA8 pixels |

Decode the generated files in isolation. PNG must return the same pixels and
JPEG the same size and similar colors. The parent never decodes them. It checks
framing and dimensions, for PNG also chunk types. A JPEG must match the output
of our encoder byte for byte up to its scan, apart from the size, and the scan
must run to the end without another marker. Metadata, comments and trailing data
therefore fail. Require successful exit before returning both files (19 MiB
total including framing). Treat invalid input separately from capacity,
sandbox and process failures. Use the same private
store for `serve` and `worker`. Only configured x86-64 Linux
processes claim image work.

Migration 0134 stores the type of each new file and announces it to peers.
Files from before keep their type, address and ETag, including
PNG previews of 400 pixels. Upgrade workers and HTTP servers together.

After writing both files, migration 0068 checks the leased job, live draft,
version and source key in the completion transaction. A changed input
reschedules the job. Storage and processor availability failures retry
after 30 seconds. Invalid images and normalized files exceeding the local
quota fail permanently. A committed result releases staged inputs. The worker also reconciles
files after crashes or uncertain commits.
Still images use generated previews.

### Local profile images

On x86-64 Linux, multipart `PATCH /api/v1/accounts/update_credentials`
accepts one `avatar` and one `header` with filenames. Each can contain up
to 8 MiB of still JPEG or PNG. Allow 32 KiB total for framing and text.
The server shares four upload slots with attachments and allows 60
seconds to read the body. It requires both `write:accounts` and
`write:media` (or `write`), plus `edit_profile` and `upload_media`.
Check permissions before decoding and again under lock at publication.

Keep originals in bounded memory. Reserve one upload slot against the
attachment quota, normalize each image in isolation and store only its full
file. Recheck actual combined usage against both quotas before commit.
Migration 0116 assigns each replacement a fresh account-owned media ID.
The `profile_slot` column excludes current images from draft expiry.
Clearing the uploader prevents draft edits or attachment to posts.
Profile text, fields and image URLs change together. Replaced IDs stop
serving immediately and follow normal retirement and backup holds.
Failed attempts delete written files only after successful reservation
cancellation. Orphan reconciliation handles uncertain outcomes.

`DELETE /api/v1/profile/avatar` and `DELETE /api/v1/profile/header` take an image off
the profile, as in Mastodon v5.0.4, and return the credential account. They need `write` or
`write:accounts` and `edit_profile`, but no storage. Without an image nothing changes.
Migration 0157 checks the grant and the permission under the same locks as an update.

### Audio processing

Migration 0069 replaces `publish_image` with `publish_media`. Upgrade
workers and HTTP servers together. Publication also rechecks the thumbnail
key. The same sandbox accepts RIFF/WAVE PCM with a 16-byte format chunk,
16-bit mono or stereo samples and a rate of 8,000–48,000 Hz. Limit audio
to 60 seconds by frame count and 8 MiB including the header. Check block
alignment and byte rate. Write a new WAV with just format and sample data.
The parent validates the fixed header and rounds duration up to milliseconds.
Poll responses report `meta.original.duration` in seconds.

For audio, process an optional JPEG or PNG in a fresh image child and
retain only its normalized preview. A bad thumbnail fails the entire draft.
Without one, omit small dimensions and return a null preview URL.
With upload storage configured, instance discovery publishes
`configuration.media_attachments` including the shared upload byte cap,
image pixel and axis limits, supported MIME types and the Fedis extension
`audio_duration_limit` in seconds. With a store,
`configuration.statuses.max_media_attachments` is four. Without one it
is zero, discovery omits `media_attachments` under `configuration`, and
creation and edits reject nonempty media ID lists. Omitting the list on
edit still preserves previously attached files.

### Video and animation processing

Migration 0070 adds a video kind to publication. Each process has one
separate video slot. Contention retries without waiting on the image
slots. Use the same sandbox and time limits. Cap input and normalized
full output individually at 8 MiB, with up to 60 frames, 25 frames per
second, 10 seconds, 8,192 pixels per axis and 262,144 pixels per frame.
Discovery includes `video_frame_limit` and `video_duration_limit` (seconds).

- For `video`, rebuild a progressive YUV4MPEG2 stream (`video/x-yuv4mpeg`)
  from even-sized, limited-range 8-bit 4:2:0 frames. Require ordered
  width, height, rate, progressive scan, square or unspecified aspect
  ratio and C420jpeg or C420 tags. Drop extension tags. Use BT.601 for
  the preview. This initial raw format supports short silent clips.
- For `gifv`, decode and re-encode animated GIF (`image/gif`) with at
  least two full-canvas frames, no user input and at least 40 ms per
  frame. Loop indefinitely and measure one cycle. Drop comments and
  application metadata.

Reprocess the output and compare bytes, first frame and duration before
returning a [preview](#still-image-processing) and full file. The parent checks framing, output
signature, dimensions and duration before publication. A normalized custom
thumbnail can replace the preview. Polling includes width, height and
duration. MP4, audio tracks, partial GIF frames and browser playback
compatibility remain open.

Poll with the uploading membership's current upload permission and
`write:media` or `write`. Ready responses use versioned paths
`/media/{id}/{version}/full` and `/media/{id}/{version}/preview`.
The same paths appear in published statuses and retained revisions.

## Mastodon client contract

Follow the [media API](https://docs.joinmastodon.org/methods/media/) and test
against the pinned [v2](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v2/media_controller.rb#L3-L22)
and [v1](https://github.com/mastodon/mastodon/blob/v5.0.4/app/controllers/api/v1/media_controller.rb#L3-L56) controllers.

| Request | Expected result |
| --- | --- |
| `POST /api/v2/media` | Accept `file`, `thumbnail`, `description` and `focus`. Return `200` when ready or `202` with `url: null` while processing. Supply a preview when available. |
| `POST /api/v1/media` | Wait for processing on the same worker path for older clients. |
| `GET /api/v1/media/:id` | Poll an owned draft. Return `206` while processing, `200` when ready and `422` after processing failure. |
| `PUT /api/v1/media/:id` | Update a draft's description, focus or thumbnail. Keep edits to published attachments in post history. |
| `DELETE /api/v1/media/:id` | Retire an owned draft. Reject removal of an attached file with `422`. |

Fedis waits up to four seconds after a v1 upload commits, without holding
a database connection between polls. It returns 200 on readiness, 422 on
failure, or the same 202 draft as v2 when the deadline expires. PUT accepts
JSON or form metadata and multipart updates. Multipart requests reserve
upload capacity. While processing, a new thumbnail advances the input
version for the existing job. On ready audio and video, the same sandbox
validates a replacement before the preview changes. Concurrent thumbnail
changes can return 409. Metadata edits preserve the file version.
Publication sets `media.post_id` while holding the media lock. Attached
files leave draft reads and edits and reject DELETE. Retirement retains
file references until the worker collects them.

Serialize [MediaAttachment](https://docs.joinmastodon.org/entities/MediaAttachment/)
with a string ID and the [v5.0.4 fields](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/rest/media_attachment_serializer.rb#L8-L50).
Map the verified format to `image`, `gifv`, `audio` or `video`. Treat unverified
remote types as hints and support `unknown`. For ActivityPub, send a
`Document` with the file URL, media type, alt text in `name` and available
dimensions, duration, `focalPoint` and `blurhash`.

Publish the actual [instance limits](https://docs.joinmastodon.org/entities/Instance/)
from the same configuration used for validation. Test the reference
[size and format boundaries](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/media_attachment.rb#L43-L68)
and [attachment rules](https://github.com/mastodon/mastodon/blob/v5.0.4/app/services/post_status_service.rb#L197-L212).
The reference allows [up to four](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/status.rb#L62)
attachments. Audio and video each require a single attachment. Test `gifv`
separately. Reject a local post combining attachments and a poll.

## Who can fetch a file

Apply the [post audience](posts.md#who-can-read-a-post) to previews and full
files, including `HEAD`, conditional requests and [byte ranges](https://www.rfc-editor.org/rfc/rfc9110.html#section-14).
Check before scheduling a fetch and again before serving a result. Return
`404` for missing or unauthorized files. Keep access tokens out of URLs.
Serve only allowed output types with the verified `Content-Type` and
[`X-Content-Type-Options: nosniff`](https://cheatsheetseries.owasp.org/cheatsheets/HTTP_Headers_Cheat_Sheet.html).
Support a single byte range for seeking and bound the work per request.

- **Drafts.** Require the uploading membership and current upload permission.
  Use `Cache-Control: private, no-store` even for previews.
- **Public and unlisted posts.** Both allow anonymous reads. A browser may
  keep these files for five minutes. Only media available to everyone may ever
  use a shared HTTP cache. That needs versioned URLs and a purge on removal.
  Previously delivered copies can persist.
- **Followers, limited and direct posts.** Serve through Fedis with
  [`Cache-Control: private, no-store`](https://www.rfc-editor.org/rfc/rfc9111.html#section-5.2.2.5).
  Require a local session or scoped token for an eligible account, or a
  [signed request](federation.md#request-signatures-and-remote-fetches) from
  an eligible remote actor. An instance signature alone is insufficient.
  Never redirect to a [transferable storage URL](https://docs.aws.amazon.com/AmazonS3/latest/userguide/using-presigned-url.html).
  Suppress original remote URLs in restricted client responses.

For local files, Fedis checks the live grant before opening the object and
again before returning headers. Use a bearer token with the upload scopes
above for drafts or `read` or `read:statuses` for posts. Remote callers
sign the exact request with their own actor key. An anonymous client
receives 404 for protected media even if it retrieved the status with a
token.

Files of public and unlisted posts, local profile images and the
[pictures](#pictures) of remote accounts and links carry
`Cache-Control: private, max-age=300` and an ETag. Drafts, files of all other
posts and every error carry `no-store`. `media_read` and `remote_file`
decide this in the same snapshot as access. A copy in a browser can outlive an
edit, a deletion, a block or a domain rule by five minutes. Every request
that reaches Fedis is checked first, so a matching ETag cannot turn a 404 into
a 304. Proxies must not store any of these responses until shared cache
invalidation is available.

GET and HEAD support `If-Match` and `If-None-Match` with a per-rendition
ETag. GET accepts a single byte range, including open ends and suffixes,
and a matching strong ETag in `If-Range`. An unsupported or unsatisfiable
range returns 416 after authorization. HEAD ignores Range. Downloads
stream in 64 KiB chunks with a 60-second producer deadline.

### Room for reads

Reads have their own places apart from the four [upload slots](#initial-v2-upload-limits).
A page asks for all its images at once, so a read waits for its turn in order
of arrival instead of failing. Each server process applies these limits.

| Limit | Value |
| --- | --- |
| Files being opened or sent | 16 |
| Wait for one of these places | 5 seconds, by at most 128 reads |
| Time before a reader counts as slow | 2 seconds |
| Slow readers | 128 MiB of started files, each counted in full mebibytes |
| Time to send one file | 60 seconds |
| Time until the headers | 15 seconds for local files, 35 for remote ones |

A slow reader gives its place to the next image and continues in the second
budget. If that is used up, its connection is cut. The declared length shows
the client that the body is incomplete. The two-second limit is below the
five-second wait, so stuck downloads delay a page but cannot block it. With
a [shared bucket](#shared-bucket) both budgets also bound the temporary files.
Beyond these limits a read returns 503.

Uploads and remote files share two decoders for images and one for video.
Everyone waits up to five seconds for a turn, again in order of arrival.

**Security difference.** Mastodon v5.0.4 [downloads remote media](https://github.com/mastodon/mastodon/blob/v5.0.4/app/models/concerns/remotable.rb#L10-L28)
without [selecting a signing actor](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/request.rb#L174-L189).
A recipient can receive the post but see no attachment. Clients that fetch
protected URLs anonymously have the same limitation. Keep the access check
even when the peer cannot supply proof. Test this explicitly before claiming
compatibility.

## Remote cache

Migration 0074 emits ordered Documents on local Notes, including an
`icon` for an available preview. The isolated Mastodon v5.0.4 reader
retained the full URL and description on a followers-only post. In
the reverse direction Fedis retained the URL, MIME hint and description
from Mastodon's Create. These checks cover metadata only.

For accepted remote Notes, inspect the first four attachment entries.
Keep Document HTTPS paths, optional Image icon URLs, MIME hints, alt
text and valid focal points in private `remote_documents` rows keyed
by post and revision. Treat updates as complete replacements. Deleting
the post clears all these rows. URL screening here only checks syntax.
Revalidate every source through the restricted transport before use.
Migration 0075 exposes local URLs on visible statuses and history under
`/media/r{post}-{position}/{revision}/{full|preview}`. The attachment
type stays `unknown` in status JSON. The HTTP file response uses the
verified MIME type. A preview can be unavailable, for example on audio
without an icon. Remote file service requires x86-64 Linux, the private
media root and federation configured with `FEDIS_ACTOR_KEY`.

Save validated attachment metadata when accepting a post. Let an authorized
request for a file trigger the download. Never accept an arbitrary URL from
a client. Apply domain blocks and the [outbound request policy](federation.md#request-signatures-and-remote-fetches)
to every fetch. Never forward a viewer's credentials. Public and unlisted
reads use unsigned GETs. For protected reads,
require an eligible local bearer token and sign as its actor only at
the verified author origin. Reject cross-origin protected sources. Never send
their identity to a third-party media host. Use the same isolated processing
path as for uploads.

Both kinds of fetch reject redirects. Apply the existing transport's
1 MiB wire and decoded limits before sending bytes to the upload sandbox.
The sender can refuse a signed read or remove the file. A missing or
invalid response returns 404 and backs off for 30 seconds. Temporary errors
return 503 with a two-second retry delay.

A [Mastodon activity](https://github.com/mastodon/mastodon/blob/v5.0.4/app/serializers/activitypub/note_serializer.rb#L263-L306)
can carry a separate thumbnail in `icon`. A REST `preview_url` on the sender
does not imply that this thumbnail crossed the federation boundary.

- If `icon` is usable, fetch the small file for a preview. Fetch the full
  file only when requested.
- Otherwise, use one source for both requests. Derive a preview from the
  full file on first demand. Keep both within the cache budget to avoid
  immediately downloading the same file twice.

A pending `remote_cache` row serves as one fetch job per attachment
revision, source and signing actor. It uses a 45-second single-use lease.
Up to 128 readers per process wait for missing files, at most 35 seconds
each, and release connections between checks. They first queue per origin,
because each origin gets one connection at a time, and then for one of four
workers. An origin that does not answer keeps one worker, not all of them.
The fetch continues if its reader leaves, since others wait for the
same lease. A claimant that loses access gives the lease up. Recheck access
on claim, before each outbound request, after processing and before serving
any cached bytes. A timeout returns 503.

Reserve up to 19 MiB per pending job against a separate 128 MiB cache, and
3 MiB if only a preview can result. A claim waits while pending jobs fill the
cache. Limit it to 1,024 entries. Claims evict expired entries and then the
earliest expiring copies under pressure. Successful results expire after
one day. Eviction unlinks only cache keys. If it takes a file whose reader
still waits for a place, the read starts over, at most three times. The worker
reconciles orphans after cancellation, uncertain commits or failed unlinks.

### Pictures

Migration 0133 keeps remote avatars, headers and link pictures in the same
cache as normalized previews of at most 800 pixels. The origin may send up to
2 MiB. `picture_file` keys an entry by its address, so accounts with the
same default picture share one copy. Fedis checks the account or post before
and after the lookup, and the domain rules for author and address on every
use. A picture that changes under the same address can stay for a day.
Without a media store each view fetches the picture again, in the same queue.

### Weight of a page

`cargo test --locked --lib page_of_images -- --ignored` reads 20 avatars and
20 photos of remote posts at once while four uploads hold their slots. The
photos of 640 × 480 pixels carry synthetic noise. Results of an unoptimized
build on x86-64 Linux with local storage and PostgreSQL 19:

| Page | Origin requests | Decodes | Bytes to the client | Time |
| --- | ---: | ---: | ---: | ---: |
| Cold | 40 | 40 | 1.0 MiB | 6.3 s |
| Warm | 0 | 0 | 1.0 MiB | 0.06 s |
| Checked again with ETags | 0 | 0 | 0 | not measured |
| Warm, behind 20 stuck downloads of 16 MiB | 0 | 0 | 1.0 MiB | 1.5 s |

Twenty photographs of 1600 × 1200 pixels, 6.1 MiB as JPEG at quality 85,
gave these renditions in the sandbox. PNG at 400 pixels was the format until
migration 0134.

| Rendition of 20 photos | Total | Median |
| --- | ---: | ---: |
| JPEG preview at 800 pixels, quality 75 | 1.41 MiB | 58 KiB |
| Full JPEG, quality 90 | 7.8 MiB | 327 KiB |
| PNG preview at 400 pixels, before | 3.95 MiB | 201 KiB |
| Full PNG, before | 50.8 MiB | 2,270 KiB |

A preview has twice the width of a phone in CSS pixels. Quality 80 would
weigh 1.65 MiB and 960 pixels 1.93 MiB. Previews without an `icon` come from the
full file, so both stay in the cache. Two pages of 20 photos take 18.4 MiB of its
128 MiB, against 110 MiB before.
`cargo test --locked --lib two_pages_of_photos -- --ignored` repeats this with
synthetic noise.

The format of a full file follows the upload, because a comparison of the
encoder at quality 90 gave different results for photos and for the rest.

| Source | Largest error of a channel | Pixels with an error above 16 |
| --- | ---: | ---: |
| 3 photographs | 34 | up to 0.04% |
| 4 drawings | 45 | up to 1.23% |
| 2 screenshots with text | 47 | up to 0.27% |

Enlarged four times, photographs look the same. Drawings and text show faint
noise along colored edges. A PNG therefore stays exact and heavy. Pages of
large PNG photos can still push each other out of the cache.

Never redirect a client to the peer as a fallback. The first viewer
waits for processing and the origin can observe the time of a cache miss.

For example, assume 10,000 incoming files of 2 MiB each, 1,000 distinct
previews requested and 100 of those opened at full size. With an empty
cache and no eviction, the **calculated incoming payload** is as follows.

| Download strategy | Bytes transferred |
| --- | ---: |
| Fetch every full file on arrival | 20,000 MiB |
| On demand, generate all requested previews locally | 2,000 MiB |
| On demand, each requested preview available separately at 32 KiB | 231.25 MiB |

These are illustrative inputs. Measure actual preview availability, cache
hit rate, bytes downloaded, processing time and first-view latency on both
[deployment sizes](README.md#deployment-and-scale).

## Deletion and recovery

- Start with a [24-hour lifetime](https://github.com/mastodon/mastodon/blob/v5.0.4/app/lib/vacuum/media_attachments_vacuum.rb#L3-L45)
  for unclaimed uploads. Publishing, scheduling and cleanup must lock the
  same media row and recheck its state. Protect scheduled posts, retained
  revisions and [moderation holds](moderation.md#from-report-to-decision)
  from orphan cleanup.
- On deletion, revoke access in the database immediately. Retire obsolete
  versions and queue unreferenced keys for deletion in the same transaction.
  Retry physical deletion idempotently. Reconcile abandoned staging files
  and unpublished worker outputs after checking for live jobs and references.
- Evict remote copies in batches by age and total bytes. Retain the source
  record while its post exists. A miss can fail if the sender has removed
  the file. Cache pressure must never delete a durable local upload.

### Filesystem cleanup

Use a dedicated root for each database. Only run workers against the
matching primary and storage. Stop all writers and workers during a restore.
Migration 0076 makes retired rows the cleanup queue. Deleting a post also
clears its attachment history and retires its media in the same transaction.
Removing an attachment in an edit preserves all earlier revision references.

Each configured x86-64 Linux worker checks every ten seconds when a slot is
free. It expires up to 32 drafts, removes up to 32 unused file references
and releases up to 64 detached durable keys. Pending media jobs, including
scheduled retries, protect the draft and its inputs. Expiry waits for them.
An explicit DELETE still revokes access immediately. Replaced durable previews
enter `detached_media` under the same media lock.

Before a backup, set `media.backup_hold` on the selected rows as the
maintenance owner. Serialize backup runs. Acquire holds before taking the
database snapshot, check that the required keys are still present and keep
the pins until independent copies have been verified. For a full instance
snapshot quiesce writes while pinning and capturing the recovery point.
Use `media.evidence_hold` independently for retained evidence. Both flags
protect normalized files, including detached previews, without granting
read access. Inventory held keys in both `media_files` and `detached_media`.
Raw inputs and remote cache files are transient. A hold arriving after
cleanup commits cannot recover a released key.

After commit, unlinking an already absent key succeeds. To recover interrupted
deletions and abandoned writes, each pass also examines up to 64 directory
entries or bucket objects. Only reconcile regular objects older than 24 hours. Recheck all
references and defer local orphan removal while any upload reservation
or media lease exists, and cache orphan removal during pending fetches.
Under sustained activity orphan recovery may need a quiet interval.

## PostgreSQL 19 experiment

Run [`bash docs/experiments/media.sh`](experiments/media.sh) with Docker.
The fixture uses synthetic access decisions and object keys.

- In each of three runs, eight sessions made 1,000 requests for the same
  uncached source before completion. One pending fetch remained.
- Revoking access hid a cached key. Expired and superseded workers could
  not publish results. Retiring a source also blocked a valid worker.
- Across 1,500 pairs of competing attachment and cleanup operations, every
  upload was either attached or queued for deletion. None was both.

Next, run the API and signed and unsigned reads against Mastodon v5.0.4.
Test a revoked follower requesting a cached preview and a video byte range.
Measure codec memory on large inputs and interrupt a worker between writing
files and committing their keys on each storage backend.
