# Server

For the complete deployment procedure, see the Chinese [operations runbook](../../docs/operations-deployment.zh-CN.md), including CA creation, Server installation, building the Client Deb from source and operational checks.

For first installation, use the packaged [`natsume-server-setup`](../natsume-server-setup/README.md) interactively after installing the Deb. It generates or imports deployment materials, runs bootstrap as the service user and verifies startup. Later configuration and certificate changes remain manual.

The Server provides a TLS 1.3-only, HTTP/1.1-only listener with the unauthenticated `GET /api/v2/health` process-liveness route.

The single `natsume-server` binary has exactly three mandatory modes and no custom arguments or flags. All three load only `/etc/natsume-server/config.toml`; argv never carries configuration, paths, or secrets.

A reloadable stderr tracing subscriber is installed before CLI parsing or configuration loading. Configuration failures are logged as `ERROR server configuration failed config_path="/etc/natsume-server/config.toml" error=<Snafu report>`, with a specific reason: file read errors, missing required fields, TOML line/column, or a field's validation rule. Rejected values and source lines are not printed. For example, an HTTP DOMjudge origin reports that `runtime.domjudge_origin` requires HTTPS. Command failures use `ERROR server command failed config_path="/etc/natsume-server/config.toml" error=<Snafu report>`. There are no timestamps, ANSI escapes or target names. After configuration loads, the same subscriber applies `[log].level` and activates OTLP tracing when configured; stderr formatting stays unchanged.

- `natsume-server serve` opens an existing database, runs migrations and provisioning close-once recovery, requires an existing valid vault master key and initialized operator account, synchronizes the deployment's DOMjudge origin to Runtime Config, validates the TLS identity, and then binds. It never creates a database, key, or account and never prompts.
- `natsume-server bootstrap` creates or migrates the database, creates the vault master key only when absent, reads the login name and password from a TTY (password twice without echo) after stating the account's purpose and the password rules, asks again with the reason when the login name, policy or confirmation is rejected, atomically creates the single first admin and initializes Runtime Config from the deployment's DOMjudge origin, and exits without TLS preflight or a listener. Repeating it makes zero business writes and exits non-zero.
- `natsume-server reset-operator-password` opens the existing database, runs migrations, and reads the target login name and new password from a TTY (password twice without echo), with the same rules statement and re-prompting as `bootstrap`. In one transaction it replaces that operator's PHC string, advances its credential revision, and purges all of that operator's current sessions. It never creates accounts or touches the vault master key. An unknown login name exits non-zero with zero writes.

## TLS and Origin CA material

The generic Server Deb includes `natsume-server`, `/usr/bin/natsume-server-setup`, Web assets, service and `/usr/share/doc/natsume-server/config.example.toml`. Deployment supplies the complete `/etc/natsume-server/config.toml`, `/etc/natsume/trust/control-ca.crt` and `/etc/natsume/trust/local-origin-ca.crt`, all `root:root`, mode `0644`, with parent directories mode `0755`. Package scripts never generate or rewrite these files; fresh install, reinstall, removal and purge preserve deployment inputs. The systemd service skips startup while any required file is missing.

The single configuration contains `[listen]`, `[log]`, `[storage]`, `[tls]`, `[site]`, `[trust]` and `[runtime]`; see the [deployment example](../../packaging/server/config.example.toml). `[site]` holds `gateway_hostname`, `gateway_not_after` and `contest_end`; the expiry must cover contest end plus one day. `[trust]` holds `control_root` and `local_origin_root` paths. The Gateway hostname and two CA certificates must match the Client deployment.

`[runtime].domjudge_origin` is required and must be a canonical HTTPS origin, such as `https://judge.contest.example`, without credentials, a path, trailing slash, query or fragment. `bootstrap` initializes its database row in the same transaction as the first administrator; either both are committed or neither is. Schema migrations and vault key creation happen before that transaction and may remain after a failed bootstrap. Contest and device tables are populated later by imports and enrollment. Changing the origin requires updating this configuration and restarting the service; no manual database writes are needed.

Before starting `natsume-server serve`, provision Origin CA issuing material alongside the Server TLS leaf/key pair through the deployer-controlled PKI workflow defined in the [target architecture](../../docs/architecture.md#53-pki).

The two Origin CA files have fixed names under the Server private keys directory:

- `/var/lib/natsume-server/keys/origin-ca.der` is one X.509 certificate encoded as DER.
- `/var/lib/natsume-server/keys/origin-ca-key.pk8` is its matching private key encoded as unencrypted PKCS#8 DER.

The private keys directory must be owned by `natsume-server:natsume-server` with mode `0700`; both files must have the same ownership and mode `0600`. `serve` validates both encodings, their public-key match and CA basicConstraints before binding. An Origin CA keyUsage extension, when present, must permit `keyCertSign`. The CA certificate must also be the exact certificate provisioned on the Server and injected into the Client image as `/etc/natsume/trust/local-origin-ca.crt` (PEM there): startup decodes that public certificate to DER and requires byte-for-byte equality with `origin-ca.der`. Missing, malformed, mismatched, or overly broad private material fails closed. `bootstrap`, reset, package install, and package upgrade never create or rewrite these files.

The first-install setup tool additionally requires Origin CA P-256, explicit CA keyUsage, validity coverage through `gateway_not_after`, and a directly trusted Server leaf chain covering every advertised IP SAN and suitable for serverAuth. These stricter policies are checked only by setup; `serve` does not perform them or a probe signature. Runtime hardening remains follow-up work.

The server embeds and runs its Diesel migrations at runtime; deployed packages and production hosts do not require Diesel CLI. Developers and CI use exactly `diesel_cli 2.3.12` only for `deno task schema:check`, which rebuilds the committed private `diesel/{business,journal}/schema.rs` artifacts from separate temporary databases and checks their clean diffs. CI installs it with `cargo install diesel_cli --version 2.3.12 --locked --no-default-features --features sqlite-bundled`.

For the manual first-install workflow, install the package and complete the fixed non-secret configuration, then open an interactive TTY and run:

```console
sudo -u natsume-server -- /usr/bin/natsume-server bootstrap
```

Enter the login name and the same password twice at the prompts, then start the `natsume-server.service`. Do not run bootstrap as root or from automation. The package `postinstall` must not run it because install-time secret handling and a packaging-script TTY prompt are forbidden. The service always invokes `natsume-server serve`.

For offline operator credential recovery, open an interactive TTY and run:

```console
sudo -u natsume-server -- /usr/bin/natsume-server reset-operator-password
```

Enter the target login name and the same new password twice. Reset advances the credential revision even for an unchanged password, fencing pending sign-ins verified against older credentials. Run only as the service user from a TTY, never as root, from automation or in package `postinstall`.

## HTTP request bodies

Photo client enrollment JSON has a separate 8 KiB extraction limit; Photo administrator routes retain the Panel limit described below.

The Panel API does not set per-route body-size overrides. JSON and Bytes extraction use Axum's default 2 MiB limit. JSON extraction failures retain the API's 400 error mapping; oversized XLSX uploads return 413. Format-specific constraints remain owned by their components, independently of the HTTP extractor limit. See the [HTTP boundary rules](../../docs/architecture.md#153-desired-state-operator-api).

Import admits one heavy operation at a time before buffering the workbook, shared by preview creation and commit. Busy requests return 503 with `Retry-After: 1`, without reading or queueing their bodies. Lightweight import queries remain available. Capacity remains reserved until queued/running blocking work and its transaction finish, even if the caller is cancelled. Parsed cell text is separately bounded to 64 MiB, counting repeated shared-string references before copying.

The current `axum::serve` entry point does not install a Hyper timer, so the default HTTP/1 request-header timeout is not active. There is also no API-wide processing deadline or independent body-read timer; slow uploads can retain Import capacity until the request ends. See [resource-protection verification](docs/resource-limits.md) for tests, opt-in measurements and acceptance limitations.

## Photo initialization

Photo Client goes online only for first-time initialization. Administrators use the existing Operator session; clients use a separate Photo-only bearer credential. The Windows [Client adapter and initialization command](../natsume-photo-client/README.md#启动与操作) use these APIs. Web UI and result ZIP ingestion are not implemented. The authoritative lifecycle is [architecture section 23.4](../../docs/architecture.md#234-离线工作区与队伍优先拍摄组).

All paths below are relative to `/api/v2`; JSON rejects unknown fields. Admin routes require an admin Operator cookie. Client routes never accept that cookie as Photo authorization.

Photo administrator mutations use the shared operational journal: source creation, pairing-code issuance/replacement, and source-state updates record `OperatorRequest` with the authenticated actor, request correlation, typed source ID, route, HTTP status and API error metadata. GETs and Photo Client enrollment/download/completion routes are outside Operator audit scope. Pairing codes, bearer credentials, public keys and request/response bodies are not journal details. This best-effort history does not participate in Photo transactions. Photo tables remain in the business database; the journal uses its separate database and migration tree.

| Method and path | Authorization | Request / result |
| --- | --- | --- |
| `POST /photo/sources` | Admin | `{name}` → 201 source |
| `GET /photo/sources` | Admin | 200 sources, without secrets or signing keys |
| `POST /photo/sources/{source_id}/pairing-code` | Admin | `{replace_pending_enrollment?: boolean}` → 200 code and expiry |
| `POST /photo/sources/{source_id}/state` | Admin | `{state: "enabled" / "disabled" / "revoked"}` → 204 |
| `POST /photo/enrollment/pair` | One-time code | `{code, signing_public_key, client_version}` → 201 source ID, enrollment ID, token, expiry |
| `POST /photo/enrollment/confirm` | Photo bearer | `{enrollment_id, signing_public_key}` → 200 source |
| `GET /photo/client/initialization` | Confirmed Photo bearer | 200 immutable JSON; quoted SHA-256 in `ETag` |
| `GET /photo/client/resources/{sha256}` | Confirmed Photo bearer | 200 PNG from this source's snapshot |
| `POST /photo/client/initialization/complete` | Photo bearer | `{initialization_id, manifest_sha256, request_id}` → 204 |

Source responses contain `source_id`, `name`, `state`, `enrollment_confirmed` and `initialization_completed`. IDs are canonical lowercase UUID strings. A signing public key is 32-byte Ed25519 encoded as 64 lowercase hexadecimal characters; weak keys are rejected. `client_version` is SemVer. Clients must persist their signing key before pairing and persist the enrollment credential before confirming. No private key is sent to Server.

Codes expire after ten minutes and are consumed atomically. Tokens expire after one hour. Server stores only hashes of codes and tokens. Reissuing a code after any binding requires explicit `replace_pending_enrollment: true` and is allowed only for enabled sources whose initialization has not completed. Replacement atomically invalidates the old enrollment, public key and token and removes the uncompleted snapshot record; the next binding downloads a new immutable snapshot. Completed sources cannot be reset. Unreferenced cache files are retained for maintenance. Disabled sources can be enabled again; revoked sources cannot. Expired confirmed enrollments that never completed can recover through this explicit administrator replacement; the Client must initialize a new workspace path using the new code. Existing failed staging directories are retained, and old Client journals are not automatically rebound. Pairing admits at most five requests per peer IP and sixty globally in a rolling minute, per Server process; it requires the TLS listener's peer-address extension.

Initialization returns `{format_version: 1, source_id, dataset_id, initialization_id, teams, school_logos}`. Every team contains exactly `account_id`, `account`, `organization_id`, `school_name_zh`, `school_name_en`, `team_name_zh`, `team_name_en`. No seat, password or credential revision is read into the projection. Each logo contains `organization_id`, `sha256`, `content_type: "image/png"`, `size_bytes`; map teams to logos using `organization_id`. Missing or ambiguous logos are omitted. Matched invalid logos abort initialization. PNG conversion preserves dimensions. The Client does not configure a default presentation image; the presentation remains empty when no photo is available.

The first successful download freezes both JSON and logo bytes for that enrollment; retries and Server restarts use the saved snapshot. An explicit administrator replacement of an uncompleted enrollment removes its snapshot reference and permits a new snapshot. Limits are 2,000 teams, 4 MiB JSON, 16 MiB per normalized PNG and 256 MiB unique PNG data per snapshot, in addition to Contest's source-image limits. At most one snapshot is prepared and two resource responses are held per process; busy requests return 503. Resource files are synced before database publication, and downloads validate size and hash. Incomplete unpublished directories are retained for operator maintenance; this feature does not add a cache sweeper or HTTP body-read deadline.

After durably saving all local data, Client completes with the initialization ID, SHA-256 of the **exact received JSON bytes** and a durably saved UUID request ID. Completion closes all downloads. Repeating the exact completion receipt remains safe after token expiry; a different request ID conflicts. Disabled/revoked sources still fail authentication. All Photo responses use `Cache-Control: no-store`. Invalid inputs return 400, missing/wrong/expired credentials 401, unconfirmed downloads 403, unknown resources 404, lifecycle conflicts 409, resource limits 413 and pairing admission limits 429.

The additive migration creates `photo_server_metadata`, `photo_sources` and `photo_initializations`; it changes no existing team, account, seat or printing tables. Binary cache files live under optional absolute `[storage].photo_initializations`, defaulting to the database path with its extension replaced by `.photo`. The service user needs write access there. Back up the database and cache together. Existing deployments need no new mandatory configuration field.

Photo routes share one `Arc<PhotoComponent>`. The component owns initialization, result acceptance and delivery, its database transactions, and the shared Contest/lifecycle dependencies. Acceptance reads the current Contest roster in the same transaction that changes Photo; exports collect their snapshot before file IO. No crate-root Photo forwarding coordinators are used. HTTP uses one Photo error-adapter entry point, preserving domain-specific error classifications internally.

### Photo result storage foundation

Optional absolute `[storage].photo_results` selects a separate result-storage root. By default, the database extension is replaced by `.photo-results` (for example, `/var/lib/natsume-server/natsume.photo-results`). It must not overlap the initialization directory. Startup creates and validates private, service-owned `0700` directories: `uploads/`, `staging/`, `objects/`, and `exports/`. Symlink roots/subdirectories and directories accessible to other users are rejected; startup does not change existing permissions or delete existing files.

The result migration creates only `photo_import_jobs` and `photo_submissions`. Pictures stay in immutable disk objects; submissions contain their format/length and current assignment, with a partial unique index allowing at most one active photo per target. There is no foreign key into existing accounts or teams, so removed identities can remain pending without blocking roster changes. Existing roster tables are unchanged.

### Photo result upload

Administrators can `POST /api/v2/photo/imports` with an `application/zip` raw body and query `GET /api/v2/photo/imports/{import_id}` using their Operator session. Uploads use a fixed 64 KiB copy buffer, enforce the actual 8 GiB limit without requiring Content-Length, and persist only the final upload size. Idle reads time out after 30 seconds and an upload has a 15-minute deadline. Files are created exclusively with mode `0600` beneath the retained private directory handle. A 202 response reports `processing` only after file/directory sync and the database transition; it does not report signature validation or business acceptance.

One nonterminal upload/validation job is admitted at a time; capacity rejection returns 503 with Retry-After. Broken/empty inputs clean up their owned partial file and record failure. The durable nonterminal job retains admission through actual blocking work, HTTP completion remains tracked after caller cancellation, and Server shutdown interrupts stalled input before waiting for cleanup. Upload audit records use distinct Photo import route and target identities.

The Photo validation worker belongs to the existing background-task lifecycle. Startup marks interrupted partial uploads and resumes complete processing packages; a private directory lease prevents a second worker. Validation bounds ZIP/ZIP64 metadata before constructing the archive, rejects extra paths and unsafe entries, verifies the signature against the source's completed initialization, and streams each image through byte-count, SHA-256, format, dimension and full-decode checks. Limits are 2,001 entries, 4 MiB of metadata, 8 GiB of unpacked data and 80 million pixels / 320 MiB decoded allocation per image. Only one image is decoded at a time. The ZIP library allocates its directory during construction and exposes no entry-count or metadata-allocation limit: EOCD/ZIP64 preflight bounds that allocation first. A separate constructor-only read budget also bounds fallback to earlier ZIP directories after malformed metadata; neither check replaces entry/content validation.

Verified immutable objects are published beneath `objects/` and the task becomes `ready`, after rechecking source authorization in the final database transaction. Repeated identical manifests share objects; reusing a manifest ID with different canonical content fails. `ready` is validation only: no submission or current-team photo is accepted yet. Invalid packages fail and release admission; shutdown leaves interrupted validation resumable. Infrastructure failures stop the worker rather than silently admitting more work. Published orphan objects and staging directories left by a process crash are retained for later maintenance, not automatically swept.

Result jobs use five states: `uploading`, `processing`, `ready`, `committed`, `failed`. Complete input remains `processing` while queued or validating; startup retries it. Interrupted uploads become `failed` with reason `interrupted`. Upload admission is one atomic nonterminal-job check and insert before reading the body. The result-directory lock protects against multiple worker processes. Only final byte/image counts are persisted; upload progress is not written every MiB.

### Photo result acceptance

Admin Operator sessions can use `GET /api/v2/photo/imports/{import_id}/preview`, `POST /api/v2/photo/imports/{import_id}/commit` (no body required), and `POST /api/v2/photo/imports/{import_id}/decisions`. Preview is read-only and remains available after source disablement or revocation. Validation verifies the signature against trusted initialization data once; publication, commit and decisions separately recheck current source authorization inside their write transaction. Preview batches submissions and current assignments into two queries rather than querying per entry. It returns `committed` and entries with original identities, image hashes, submission state/revision, the original team's current photo, and `active_account_id` when the submission is currently associated with a team. Before commit, a new entry has revision zero and its state is the proposed outcome. Responses are current projections; they are not frozen receipts.

Commit rechecks source authorization, completed initialization, stable result identities and the current Contest roster within one shared database transaction. The first photo for a matching identity becomes `active`; a different photo becomes `pending_review` without replacing the current photo; an identical image from a new submission becomes `superseded` without advancing the current revision. Removed or changed identities become `needs_association`. Valid entries in a mixed package are still accepted. Repeating commit or importing the same result in another manifest does not create another submission or advance revisions. Reusing a source-scoped submission/result ID for different content returns 409 and rolls back the entire transaction.

A decision contains `submission_id`, `expected_submission_revision`, and `action`. The `action` value is `{"action":"reject"}` for rejection, or `{"action":"activate","account_id":"...","expected_current":null}` for activation for an empty target, or `expected_current: {source_id, submission_id}` for replacement. The Server derives the target account from its current roster. Only submissions needing review/association can be decided. Replacement supersedes the old submission and activates the new one in one transaction, advancing the submission revision. There is no separate binding revision or binding ABA guarantee. Original signed identity fields remain unchanged. The stored signed manifest preserves immutable package provenance; submission columns are its queryable acceptance projection with independent assignment/state/revision. New uncommitted input is checked against existing submission/result identities; accepted previews read the saved projection without repeating full identity comparisons or signature verification. Mutations have distinct audit routes and never log request bodies.

`GET /api/v2/photo/submissions` lists only pending/unassociated submissions, including their original import ID for decisions. It defaults to 50 entries, accepts `limit` from 1 to 100, and returns `next: {after_source_id, after_submission_id}` when another page exists. Supply both cursor fields together. One typed query combines stored pending states and active assignments absent from the current roster, applies the cursor, orders by source/submission identity, and takes the requested page. No additional index or two-page merge is claimed; SQLite chooses the plan for this combined predicate. Pages are current views, not a frozen cross-request snapshot.

Assignments follow stable `account_id`: changing the username keeps the photo and changes its export name; deleting and recreating an account with a new ID never inherits the old photo. Invalid active assignments and invalid pending originals appear as `needs_association` without modifying acceptance facts on reads. Explicit reassociation changes only `assigned_account_id` and that submission's state/revision.

### Current photos and summary ZIP delivery

Admin Operator sessions can query `GET /api/v2/photo/photos` (a JSON array of all current valid photo records, without pagination), retrieve `GET /api/v2/photo/photos/{account_id}/image`, and download `POST /api/v2/photo/exports`. Current-photo reads and exports match the assigned stable account ID against the current Contest roster. Invalid identities and unapproved candidates are excluded. Source revocation prevents new acceptance/decisions but does not silently remove an already accepted photo.

Current-photo queries filter against the current roster; pending queries apply that filtering before pagination. A single indexed roster view is built for each use case, and no per-row association query or empty-page scanning is required.

Exports select a database snapshot (at most 2,000 active associations), then close the transaction and open immutable object handles before constructing the ZIP. Names are the current external account plus `.jpg`/`.png`. Path/control characters, Windows reserved names, trailing spaces/dots, overlong names and case-insensitive collisions reject the entire export; no names are rewritten. Encoded images are copied with a 64 KiB buffer and actual length/SHA-256 verification. STORE ZIP output and payloads are bounded to the existing 8 GiB package budget, with metadata reserve. Missing or corrupt files fail before a successful ZIP response. Exporting no current photos returns an empty ZIP.

There is one export slot and two individual image slots, held by preparation IO and then the asynchronous file reader. A cancelled body retains its slot and lifecycle admission in a tracked cleanup task until any in-flight Tokio file read finishes. Capacity rejection returns 503/Retry-After. Preparation and download each have a 15-minute deadline and observe Server shutdown. Downloads use `ReaderStream` with a 64 KiB read buffer and propagate backpressure; no separate blocking producer or chunk channel is used. The ZIP lives in an anonymous inode under private `exports/` using Linux O_TMPFILE: it needs filesystem support and temporary disk capacity; no named output survives descriptor closure or process exit. Up to 2,000 object handles may be held during preparation, so the service's descriptor limit must accommodate them. An export remains its selected snapshot if later photos change during download.

Admin `POST /api/v2/photo/exports/pyrite` downloads `pyrite-assets.zip` for a Pyrite Contest Data Path (CDP). The archive contains `teams/<account>.jpg`, `affiliations/INST-<organization_id padded to at least three digits>.png`, a minimal `config.toml` setting `logo_extension = "png"` and `team_photo_extension = "jpg"` under `[presentation]`, and `roster.json`. Both image directories exist even when empty. JPEG photos are copied byte-for-byte; PNG photos are converted at their original dimensions to JPEG quality 95 with transparency composited onto white. Stored originals are unchanged. School logos use one Contest-owned directory index and image-processing slot per export: validated PNG files retain their exact bytes; other supported formats are converted once per school. One blocking worker prepares the archive, and tracing records the total preparation time, image counts and output bytes. The archive is disk-backed and shares the existing Photo export capacity and download lifecycle.

`roster.json` has `format_version: 1` and a `teams` array containing `id` (current external account), `organization_id` (`INST-xxx`), `school_name_zh`, `school_name_en`, `team_name_zh`, `team_name_en`, `photo_path`, and `logo_path`. All current Photo roster teams are included; unavailable photos and missing/ambiguous logos have null paths. Unreadable/corrupt images and unsafe or case-colliding account filenames fail the export. No account passwords, signing material, or local storage paths are exported.

Pyrite currently reads school/team names from DOMjudge's `event-feed.ndjson`, not from `roster.json`; this JSON is supplemental data for checking and other consumers. Natsume does not generate the event feed. Place a complete DOMjudge event feed beside the extracted `teams/` and `affiliations/` directories, and verify its team IDs equal the exported accounts and organization IDs equal `INST-xxx`. If the CDP already has a `config.toml`, merge only these two extension settings rather than replacing its existing presentation settings. A materials archive alone is not a complete runnable CDP.

The Web acceptance UI is not included. Native Client-to-Server HTTPS acceptance has been exercised during development; field and long-running acceptance remain separate.

## DOMjudge print admission

The Print component registers source-scoped requests and validates final PDFs. It syncs immutable `<sha256>.pdf` files into `[storage].print_documents` before committing their metadata, FIFO sequence and first admission snapshot in SQLite. No PDF bytes are written in the admission transaction. The `00000000000007_print` migration creates metadata-only document records, and startup verifies every referenced file before serving. The [Print notes](docs/print-admission.md) describe structural PDF validation, failure recovery and coordinated database/document backups; the [architecture contract](../../docs/architecture.md#2321-i1-受理协议与独立交付) defines fields, transitions and failure semantics.

Administrators create and list dedicated sources at `/api/v2/print/sources` and revoke one at `/api/v2/print/sources/{source_id}`. Creation returns a token only once; store it in the restricted file on the DOMjudge host, never in the package, command arguments or logs. The Web `/print` page shows the global admitted queue to administrators and viewers through `GET /api/v2/print/queue`. Administrators can requeue an exhausted document from its details after confirming the risk of duplicate printing; viewers remain read-only. The independently packaged [DOMjudge wrapper](../../packaging/print-domjudge/README.md) uses that source token over strictly verified HTTPS and maps `[username]` exactly to the existing roster account. It needs no shared directory or Server package on the DOMjudge host.

Only `PUT /api/v2/print/requests/{request_id}/document` has an 8 MiB body-limit override; other routes keep the default 2 MiB limit. There is no added Server body-read deadline. The wrapper separately limits UTF-8 source to 256 KiB, compilation to two seconds and total synchronous execution to five seconds. Documents are retained without automatic cleanup. The 8 MiB limit covers compressed upload bytes only; parsing has no independent memory isolation.

After `deno task prepare print-domjudge`, run the native Cargo commands in the [opt-in Print tests](../../packaging/print-domjudge/README.md#opt-in-tests), including the explicit real HTTPS/Typst integration test. The integration test uses private fixtures, the actual Server TLS listener/router and wrapper library, not host configuration or a deployed DOMjudge/PHP process. It checks same-ID replay, intentional distinct-ID submission, a simulated lost success response after commit, a hidden registration conflict against an old ready request, independent database reopen, trust rejection and revocation.

## Complete roster import

Preparation accepts the fixed [Teams XLSX template](src/component/import/examples/template.xlsx). The [import format guide](docs/roster.md#excel-模板) defines all nine columns, school merging, text-only cells and size limits. XLSX parsing and input types belong to the internal Import component. Every upload contains the complete roster; omitted accounts, teams, schools and seats appear as removals.

Administrators download the template with `GET /api/v2/imports/template`, send raw XLSX bytes to `POST /api/v2/imports`, and review the non-secret diff. Commit resends the workbook to `POST /api/v2/imports/{import_id}/actions/commit` with `x-natsume-preview-token`. Both uploads use `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`. HTTP uploads are limited to 2 MiB by Axum's Bytes extractor. Import separately enforces an internal 8 MiB workbook format limit. A pending preview expires after 30 minutes; the File and token stay in browser memory only. Reloading requires discard and a new upload.

Import owns `organizations` and `teams` as well as the existing seats, accounts, mappings and encrypted credentials. Schools receive `INST-001`-style IDs in school-name order on first import. Later imports reuse current school IDs and allocate new ones after the persisted SQLite sequence, including after deletion. Renaming a school's matching name creates a new school and ID in the preview. No school IDs are allocated by preview alone.

Commit rereads and verifies the baseline, non-secret candidate and password-change set in one SQLite transaction. Only changed passwords rewrite the vault and advance credential revisions. An identical roster causes no business writes. Metadata updates preserve account/seat IDs, device bindings and session targets; seat swaps preserve the binding on its seat. Removing an occupied seat is blocked. Failed commits roll back the whole roster and retain the candidate for recovery.

The roster migration adds the new tables and discards obsolete pending previews; existing devices, control keys, bindings, accounts, vault records and session/home targets are preserved. Existing installations supply missing team and school metadata through the full XLSX import. Never clear the database to apply this migration.

## School logos and DOMjudge export

Configure the deployment-owned source directory in the same `config.toml`:

```toml
[storage]
# Alongside database and root_key:
organization_logos = "/var/lib/natsume-server/organization-logos"
print_documents = "/var/lib/natsume-server/print-documents"
```

This absolute path is required; a missing directory is allowed and means missing logos. The Server Deb creates the default directory shown above during installation and reinstallation, owned by `root:natsume-server` with mode `0750`, preserving existing images. Copy images as `root:natsume-server` with mode `0640`. A custom directory is deployment-owned and must grant the service user read/search access. Name each source file after the complete Chinese or English school name. There is no per-row filename or alias. Only direct children with PNG/JPEG/WebP/SVG extensions participate; actual content chooses the decoder. Symlinks are rejected. Source files stay unchanged. Matching, decoding and SVG rendering belong to the internal Contest component; Preparation Center exposes the school-logo checks.

Preparation Center shows every committed or candidate school with its INST ID, source filenames, thumbnail and available/missing/ambiguous/invalid status. Search, problem filtering and manual refresh work without a restart or re-import. Candidate IDs apply only after commit. Administrators use these API routes:

- `GET /api/v2/organizations`
- `GET /api/v2/imports/{import_id}/organizations`
- `GET /api/v2/imports/{import_id}/organizations/{organization_id}/logo`
- `GET /api/v2/exports/domjudge`

`GET /api/v2/organizations/{organization_id}/logo` is public, read-only, and only serves a school present in the committed roster. It never lists a directory or returns team credentials. Raster images retain their original bytes and actual MIME type; SVG is rendered to PNG. SHA-256 ETags support conditional requests, including weak `If-None-Match` validators. Successful images require revalidation; 404/errors and candidate images use `no-store`. Later requests see file replacements.

**Download DOMjudge ZIP** contains `groups.json`, `organizations.json`, `teams.json`, `accounts.yaml` and every available school logo as `logos/INST-xxx.png`. All data comes from one committed SQLite read transaction, including encrypted vault records. The transaction closes before decryption and image conversion. Contest owns this read/export boundary; Import remains the only roster writer. Only Administrators can download the ZIP, which contains current plaintext passwords, uses `no-store`, and is not saved on the Server or in browser storage. The browser hands the response to its normal download manager.

The export uses the modern DOMjudge JSON/YAML contract, stable school IDs and fixed account IDs. Names are `中文名(English name)` when both exist. It supplies no invented `icpc_id`. YAML serialization preserves strings such as leading-zero passwords. Available PNG/JPEG/WebP/SVG files become 64×64 PNGs. SVG is first rendered at its natural 96 DPI canvas; all logos are then resampled with Lanczos3 and premultiplied alpha, preserving aspect ratio and centered on a transparent canvas without stretching or cropping. Source files and HTTP logo delivery stay unchanged. Missing or ambiguous images are omitted without blocking import/export. A matched unreadable, corrupt or oversized file aborts the download with a school/file diagnostic.

Work is bounded to four image workers and one export worker; the in-memory ZIP is limited to 256 MiB. Source files have an 8 MiB limit and decoded images are limited to 4096 pixels per side / 4 Mi pixels total. Image IO and encoding run off the async control loop. File changes are independent of the database read snapshot. Back up both the database/vault and source logo directory.

Bound control targets include required bilingual team/school presentation from the same binding transaction. Missing profiles fail closed; import the full roster before reconnecting migrated bound devices. Client waiting downloads logos from this Server with the pinned Control CA, retains display-only data offline, and clears it on unbind. The matching Server and Client use `natsume.control.v4` with ML-DSA-65 device proofs; the Daemon and Session Agent use local protocol 6. See the packaged [Session Agent runbook](../../packaging/client/rootfs/usr/share/doc/natsume-client/session-agent-gui-startup.md) for cache ownership, display and recovery behavior.

## OpenTelemetry traces

The Server always writes its ordinary `tracing` output to stderr. OTLP/gRPC trace export is enabled only when `OTEL_EXPORTER_OTLP_ENDPOINT` or `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` is non-empty; `OTEL_SDK_DISABLED=true` disables it. Other exporter settings use the standard OpenTelemetry environment variables. The process explicitly shuts down the trace provider on normal exit. Exporter construction failures fail startup, while shutdown/export failures only write a fixed diagnostic and never replace the business command result.

Traces provide best-effort diagnostics; business audit storage and a Panel audit page are outside scope. HTTP spans extract W3C trace context, and Diesel emits redacted query spans that do not contain SQL text, bind values, database URLs, or error details.
