# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.22.2] - 2026-12-09

### Fixed

- **`rbx shop` reads badges with `badge:read`.** Roblox's spec of 2026-12-08 puts the badge reads
  under `badge:read`, and Roblox now refuses them with a 403 to a key without it, a key holding
  `legacy-badge:manage` included. That stopped `shop pull`, `shop sync` and the shop drift check
  at the badge listing, even in a project that declares no badge. The listing and the free badge
  quota are sent with the key and name `badge:read` when refused; the docs named
  `legacy-badge:manage`. Add `badge:read` to the keys that read a shop. Measured on 2026-12-09 on
  a private universe.

- **`rbx shop pull` lists disabled badges.** The keyed listing now returns them, with
  `enabled = false`, so a disabled badge made by hand is adopted like an enabled one. The read of
  a locked badge by id, kept for one the listing leaves out, is sent without a key: Roblox refuses
  it to a `badge:read` narrowed to one universe, and answers it without one.

## [0.22.1] - 2026-12-07

### Fixed

- **`rbx meta` follows an asset operation that comes without a `path`.** Roblox's spec of
  2026-12-05 makes `operationId` the required field of an Assets operation and `path` optional.
  The icon and thumbnail upload read the id only from `path` and stopped with "no operation to
  follow" without it; they now fall back to `operationId`. Not seen live yet.

- **The docs name the right scope for `rbx place rollback`.** It is
  `universe-places:write`, the scope an upload already needs, not
  `asset:write`. Measured on 2026-12-07: a key holding only
  `universe-places:write` rolls a place back, and a key without it gets a 403
  naming that scope.

### Security

- `serde_json` 1.0.157, for RUSTSEC-2026-0649 (a `RawValue` deserialized from a map skipped JSON
  validation) and RUSTSEC-2026-0650 (parsing untrusted input could overflow the stack).

## [0.22.0] - 2026-12-02

### Upgrading

`rbx meta pull --accept-remote` and the `meta/live` row of `rbx check` read
the experience's icon through the Assets API: their key needs `asset:read`,
which `rbx meta sync` already needed for own media. Without it, `pull` skips
the icon with a note and `rbx check` lists it as not compared.

### Added

- **`icon = false` removes the experience's icon.** `rbx meta sync` takes the
  icon off the start place when it has one. Absent still means the icon is
  not managed. An env with `language_code` leaves its translation's icon as
  it is. `rbx meta pull --accept-remote` writes `icon = false` when Roblox
  has no icon and the config named a file, so the next `sync` does not put
  it back.
- **A new image in moderation is said.** `sync` notes an uploaded icon or
  thumbnail that Roblox is still reviewing: players see it once approved.

### Fixed

- **An icon changed on Roblox is no longer missed.** `rbx meta sync` compared
  the icon with the lockfile only, so an icon replaced or removed in the
  Creator Hub left the plan empty. It now reads the image the start place
  holds (`asset:read`, which own media already needs), refuses to write over
  a change made there, and with `--overwrite-newer` sets the recorded image
  back without uploading it again. `rbx check` reports it in `meta/live`.
- **A start place moved in the Creator Hub is caught.** The check that own
  media goes to the start place ran only when there was something to upload,
  so with unchanged files `sync` said in sync while the new start place had
  none of the media. It now runs whenever own media is declared.
- **`rbx meta pull --accept-remote` downloads a changed icon again.** It
  recorded the universe id as the icon's image id, because the public
  thumbnail service names the universe as `targetId`. An icon already
  downloaded was then never downloaded again. The id now comes from the
  Assets API, so `pull --accept-remote` needs `asset:read` on its key.
- **`rbx meta sync` no longer uploads again what `pull --accept-remote`
  just downloaded.** `pull` left the lockfile's media unmarked, so `sync`
  read it as an old translation's, planned around it and uploaded the icon
  and thumbnails from scratch. `pull` now marks it with the set it read:
  the experience's own, or the `language_code` translation.
- **`rbx meta pull --accept-remote` no longer records a placeholder.** With
  no thumbnail, Roblox's public service answers a generated image whose id
  is the place, which `pull` recorded as a thumbnail and `sync` would have
  written into the experience's thumbnail list. With no icon, it downloaded
  the default image as the icon. Both are now read as nothing there.

## [0.21.1] - 2026-11-30

### Fixed

- **`RBX_COOKIE=` (or `--cookie ""`) is no cookie.** Built on rbx-core 0.5.2: an empty or blank value is never sent as a `.ROBLOSECURITY=` header with no value, and it still keeps a signed-in Studio out, as documented. `rbx import` read it for its place listing without that check. A command that needs a cookie (`rbx meta sync` writing cookie-only fields, `rbx init`) now says the value is empty instead of suggesting to sign in to Studio.

## [0.21.0] - 2026-11-30

### Upgrading

`rbx meta sync` needs new scopes on its API key:

- `legacy-universe:manage` for `visibility = "public"` and `"private"`. It
  has no universe target: a key holding it can switch every universe its
  owner has.
- `asset:read` and `asset:write` for the experience's own icon and
  thumbnails, which no longer use the cookie.

Two refusals to expect:

- A universe made private by 0.20.1 is switched off with only Editors in its
  audience. Going public again needs a cookie, with which `sync` writes the
  audience, or one change of Audience to Everyone in the Creator Hub.
- Own media (`media.icon`, `media.thumbnails` without `language_code`) on an
  env whose `place_id` is not the universe's start place is refused before
  anything is written.

### Added

- **A session cookie that Roblox rotates during a run is followed.** Roblox
  may answer a request with a new `.ROBLOSECURITY` value (`Set-Cookie`), and
  the old one can then be refused. Built on rbx-core 0.5.0, `rbx meta`,
  `rbx init` and `rbx import` send the new value for the rest of the run, and
  the first rotation prints one warning on stderr: a cookie from `--cookie` or
  `RBX_COOKIE` will expire and has to be replaced, and if one read from
  Roblox Studio starts failing, sign in to Studio again. A new value is taken
  only from the answer to a request that carried the cookie, and a
  `Set-Cookie` that deletes it is ignored. The value is never printed, logged
  or written anywhere, Studio's credential store included.

### Changed

- **`rbx meta sync` sets `visibility = "public"` and `"private"` with the
  API key.** It activates or deactivates the universe on
  `apis.roblox.com/legacy-develop`, then reads the state back, since Roblox
  has answered `504` to an activate that worked. These calls only switch a
  universe on and off and never change its audience, so the cookie is used
  only when the target needs one the key cannot write: going public while
  the audience lacks Everyone (a universe 0.20.1 made private, or a limited
  one), or private while Playtesters are listed. With a cookie, `sync`
  writes the audience as 0.20.1 did and switches with the key; the plan
  says "key, audience via cookie". Without one, going public is refused
  before any call, naming the audience, and going private switches off and
  then names Playtesters; both say a cookie or one Creator Hub change fixes
  it. A 429 is reported as a rate limit, not a missing scope, and a failed
  read-back is retried. `visibility = "limited"` keeps the cookie. Open
  Cloud's own universe PATCH answers `200` to `visibility` and changes
  nothing, so it is not used.
  ([#89](https://github.com/rbx-forge/rbx-deploy/issues/89))
- **`rbx meta sync` writes the experience's own icon and thumbnails with the
  API key.** Each new image is uploaded as an asset of the experience's
  owner, then set as the start place's `icon`, or written into its
  `previews` as one list. An uploaded image cannot be deleted, so each
  upload is recorded in the lockfile before the call that attaches it, and
  a run that failed in between reuses it. The thumbnail list is read before
  anything is uploaded; thumbnails on Roblox that the lockfile does not know
  are kept after the declared ones, and a list that would exceed ten is
  refused, naming them. Own media written to a place that is not the start
  place is refused before any upload. A thumbnail taken off the list stays
  in the owner's inventory.

### Fixed

- **A switched-off universe is no longer pulled as `public`.** Who can play
  is read from whether the universe is switched on as well as from its
  audience: switched off, it reads as `private`, or `limited` to
  playtesters when they are in its audience, since they can still join it.
  `pull`, `check` and `sync` read the audience alone before, so a universe
  switched off with Everyone still listed showed as public.
- **The untracked-thumbnail report reads `imageId`.** `sync` compared the
  lockfile's image ids with the media list's own item ids, which never
  match, so it reported thumbnails it tracked as unknown.
- **`rbx import` sends a `--cookie` passed without its `.ROBLOSECURITY=`
  prefix.** Its place listing sent the value as the whole `Cookie` header,
  so a bare value, the form most people paste, reached Roblox under no name.
  The value now goes through the same normalisation as every other command:
  bare, prefixed, or a whole `Cookie` header copied from a browser, it leaves
  with one `.ROBLOSECURITY=` prefix.
- **An editor no longer offers `store_page` and `regional_pricing` as
  completions.** The `rbxshop.toml` schema lists them since 0.20.1 so that it
  can reject them, and taplo took the listing as a suggestion. They are now
  hidden from completion and still flagged when written. The `store_page`
  advice also reads right on a game pass, not only on a developer product.
- **Schema descriptions keep code blocks fenced with tildes.** A `~~~`
  fence was not recognised when description lines were joined for an
  editor's hover text, and a fence now closes only on the same character, at
  least as long.

## [0.20.1] - 2026-11-30

### Fixed

- **`rbx shop` names an ignored key in every table, not only in passes,
  products and badges.** A misspelled key under `[settings]`, `[codegen]`,
  `[experience]`, `[owner]`, `[icons]`, `[gifts]` or `[include]` (for
  example `default_trail`) parsed, set nothing and said nothing. So did a key
  directly under `[envs.<name>]`, such as `[envs.prod.pass.VIP]` for
  `passes`, whose overlay then never applied. Both now get the same warning
  as an unknown pass key, under their own table name, and never fail the
  load.
- **The `rbxshop.toml` schema rejects `store_page` and `regional_pricing`.**
  `rbx shop` refuses these keys since Roblox removed them, but the schema
  still accepted them, so an editor called a file fine that the command then
  stopped on. The schema now flags them on passes, products and their env
  overlays, with the same replacement advice as the command.
- **Schema descriptions keep code blocks and lists intact.** A fenced block
  holding a blank line, or a paragraph leading straight into a fence, had its
  lines joined in an editor's hover text, and list items ran together.

## [0.20.0] - 2026-11-30

### Added

- **`trial` on game passes in `rbxshop.toml`**, Roblox's free trials, which
  players see from 2026-12-02. It works like `managed_pricing`: unset sends
  nothing and leaves Roblox's setting alone, `true` or `false` turns trials on
  or off, an env overlay can override it, and `[settings]` takes a
  `default_trial`. Developer products have no trials. A trial is only offered
  while the pass is on sale, so `sync` and `check` warn about `trial = true` on
  a pass with `for_sale = false`, and still send it. In game code a trial
  reads as a purchase: `MarketplaceService:GetPassOwnershipAsync` tells it
  apart. `rbx shop show --json` and `rbx shop list --json` gain a `trial`
  field on passes.

### Changed

- **Certificates are checked by the operating system's verifier.** `reqwest`
  0.13 replaces reading the system trust store into rustls with
  `rustls-platform-verifier`, which hands each certificate to the OS: the
  certificate store and its policy on Windows and macOS, the system store on
  Linux. A corporate proxy's CA in the system store keeps working, and the
  checks the OS adds, such as revocation where it does them, now apply as they
  do in a browser. On Windows and macOS, a CA given only through
  `SSL_CERT_FILE` or `SSL_CERT_DIR` is no longer trusted: install it in the
  system store. The cryptography under rustls moves from ring to aws-lc-rs.

### Removed

- **Breaking: `regional_pricing` and `store_page` in `rbxshop.toml`.** Roblox
  removed `isRegionalPricingEnabled` from the pass and developer-product
  writes, and `storePageEnabled` from developer products. A config that still
  sets either key, in an item or an env overlay, is refused with an error that
  names the table and what to do: use `managed_pricing` instead of
  `regional_pricing`, and delete `store_page`. A developer product's Shop
  listing is set in Creator Hub (Monetization > Shop), which has no API, and a
  product `sync` creates starts as Not Listed. Taking a product off sale is now
  one request. The two fields leave the lockfile on its next write, and an
  existing lockfile still loads.
- **`regional_pricing` and `store_page` in `rbx shop show --json`**, and
  `store_page` in `rbx shop list --json`, without a `schema_version` bump:
  Roblox no longer provides the data, which is the one case the stability
  page lets a field go without one.

### Fixed

- **`rbx shop pull --env <name>` keeps what an env overlay says by hand.**
  A pull rewrote the overlay of a pass, product or badge from the remote
  alone, so `trial`, `managed_pricing`, `create_gift`, `icon` and `path`,
  which pull never writes, were dropped, and an overlay holding only those
  was removed without a line in the report.
- **A product Roblox refuses to take off sale says where its Shop listing
  is.** A product listed in the Shop cannot leave sale, and with
  `storePageEnabled` gone there is no API to unlist it, so `sync` now names
  Creator Hub (Monetization > Shop) instead of only Roblox's
  `InvalidIsForSale`.
- **An unknown key in a pass or product table of `rbxshop.toml` is named on
  stderr** instead of being ignored in silence, in env overlays and included
  files too, and the warning says when the key belongs to another kind
  (`trial` on a product applies to passes only). It still loads: a key from a
  newer release never fails the command. `[settings]` is no longer reported as
  an unrecognised top-level key.
- **A developer product on sale with `store_page = true` no longer reads as
  changed on every run.** Roblox stopped returning `storePageEnabled`, so it
  read as off, and `sync` sent the same update each time.

## [0.19.0] - 2026-11-16

### Added

- **`mesh_and_image_apis_allowed` in `rbxmeta.toml`**, the Creator Hub's
  "Allow Mesh / Image APIs", which `EditableMesh` and `EditableImage` need in a
  published experience. It works like `studio_access_to_apis_allowed` beside
  it: `sync` writes it with the cookie, `pull` and `init` read it, `check`
  compares it with the lockfile and, with a cookie, with Roblox, and an env can
  override it. Roblox accepts it only from an owner who is 13+ and ID verified.

## [0.18.0] - 2026-11-11

### Changed

- **`rbx shop sync` asks before any plan that creates something.** It asked
  only when an env had `confirm = true`, and never when the target came from
  `[experience]`, yet Roblox cannot delete a pass or a developer product. The
  question now comes whatever `confirm` says, and names how many resources it
  creates. `--yes` skips it. With nobody at the terminal, a run that would ask
  refuses before any write and says to pass `--yes`, rather than failing on an
  error about the terminal. A plan that only updates asks when it did before.

### Fixed

- **A download from Roblox's CDN follows a redirect to another host.**
  `rbx place download`, `rbx place promote`, `rbx meta pull` and the icon
  reads of `rbx shop pull` and `rbx shop init` send it with no key and follow
  it wherever it goes. Every other request now stops at a redirect that leaves
  the host it was sent to, so an API key never reaches another host.
- **No error prints a signed download URL.** A failed download names the
  CDN's host at most. `rbx meta pull` printed the whole URL when the CDN
  refused, and a download that never got an answer printed it in every
  command: a working download link in whatever log the error landed in. An
  answer from the delivery API with no location to download is no longer
  quoted either.

### Security

- **`quick-xml` 0.42, through `plist` 1.10.3**, for RUSTSEC-2026-0194 and
  -0195: a crafted XML document could make the parser take quadratic time or
  allocate without bound. On macOS it parses the local cookie store that Studio
  cookie detection reads, so the exposure was a slow or failed command, not a
  remote one.

## [0.17.0] - 2026-11-10

### Removed

- **Breaking: every command that does not reconcile a committed file.** `rbx`
  keeps `init`, `import`, `env`, `check`, `status`, `place`, `meta`, `config`,
  `rtbf`, `shop`, `probe` and `completions`. The others are gone, and a script
  calling one fails with `unrecognized subcommand`. Each runs in its own tool
  now, under the same subcommand names:

  | Was | Now |
  | --- | --- |
  | `rbx servers`, `analytics`, `ban`, `group`, `restart`, `data`, `memorystore`, `message`, `ads`, `secret`, `user` | `rbx-ops servers`, `rbx-ops data`, and so on |
  | `rbx apikey <subcommand>` | `rbx-apikey <subcommand>` |
  | `rbx doctor` | `rbx-apikey doctor` |
  | `rbx open` | `rbx-open` |
  | `rbx download` | `rbx-download` |

  So `rbx data get` is `rbx-ops data get`, and `rbx apikey create --all` is
  `rbx-apikey create --all`. Each installs with mise or Rokit
  (`rokit add rbx-forge/rbx-ops`).
- **`rbx check` no longer reports an `apikey/status` row.** It was always
  skipped. `rbx env rm` still edits `rbxapikey.toml` and its lockfile, so an
  env it removes does not linger there.
- **`schemas/rbxapikey.schema.json`**, which `rbx-apikey` publishes with the
  command it describes.

### Fixed

- **A refused universe or place read no longer names a scope.** `rbx meta`
  and the `meta/live` row of `rbx check` said the key needed `universe:read`
  or `universe.place:read`, which Roblox does not check on those two reads,
  so the hint sent you after a scope that was never the cause. The error now
  says which read failed and gives Roblox's answer.
- **An error row in `rbx check` and `rbx status` shows the cause.** It printed
  the outermost message only, which is often just the step that failed
  ("reading the universe"). The row now carries the whole chain on one line,
  status and Roblox's message included.
- **`rbx env rm` names a command that exists.** When it empties a key's env
  list in `rbxapikey.toml`, it told you to decide before the next apikey
  `sync`, a command no tool has. It now names `rbx-apikey update`, which
  applies the file to the key.
- **`rbx config sync`, `rbx config rollback` and `rbx rtbf sync` no longer
  resend a write that may have gone through.** The draft, the publish and the
  restore were retried like a read after a 5xx or a timeout, which could
  apply them twice. They are sent once; the error then says to check the
  revisions (`rbx config versions`), or read the draft back, before running
  the command again. A 429 and a failure to connect, which sent nothing, are
  still retried.
- **`rbx shop sync` retries a create whose connection failed**, as it retries
  a 429: nothing was sent. A timeout once connected is still reported as a
  create that may have landed.
- **A long wait before a retry says what Roblox answered:** `Rate limited by
  Roblox` after a 429, `Roblox answered 503 Service Unavailable, retrying`
  after a 5xx. Every wait called itself a rate limit.
- **`--overwrite-newer` on `rbx meta sync` and `rbx shop sync` writes its note
  to stderr.** The line saying what it replaces went to stdout, where it broke
  the `--json` document.
- **A lockfile written by a newer version says to update the tool that wrote
  it**, rather than naming `rbx`, and the warning for an unknown key in
  `rbxplace.toml` names the version of the library that ignored it.

## [0.16.0] - 2026-11-10

### Changed

- **`rbx data ordered set`, `increment` and `delete` are dry runs until
  `--apply`**, like every other write. They wrote as soon as the question was
  answered, and `--yes` alone wrote at once. A script that calls one of them
  now needs `--apply`.

### Fixed

- **A lockfile is replaced in one step.** `rbxshop.lock.toml`,
  `rbxmeta.lock.toml` and `rbxconfig.lock.toml` were written in place: a run
  killed partway, or a disk that filled, left the file empty, and an empty
  lockfile reads as nothing ever having been created. The content is now
  staged in a sibling file and renamed over the lockfile, so an interrupted
  write leaves it as it was. A staged copy left by a killed run is removed by
  the next write.
- **A file that holds a key secret is never emptied before it is written.**
  `rbxapikey.lock.toml` and a secret file were truncated, then written. They
  are now written over in place, cut to length afterwards, and given their old
  content back if a step fails, so a full disk leaves them as they were. They
  are not staged in a sibling file: that copy would hold the secret under a
  name the ignore rule for the first does not cover.
- **`rbx group rank` and `unrank` refuse an `--env` that `rbxplace.toml` does
  not have**, `all`, and a group of envs. Each fell back to the top-level
  `[owner]`, so a typo acted on another group than the one meant.
- **A write that is not idempotent is no longer sent again after a 5xx or a
  timeout**: `rbx data increment`, `rbx data ordered increment`,
  `rbx restart launch` and `rbx message`. Roblox may have applied it before
  the answer was lost, and a second one added the amount, launched the
  restart or delivered the message twice. The error says the request may have
  landed and how to check. A 429 is still retried: it is a refusal before
  anything happened.
- **`rbx apikey update --all` records each key in the lockfile as soon as
  Roblox has taken its update.** It saved once at the end, so a refusal or a
  "no" on a later key lost the record of the keys already updated, including
  where a migrated secret had moved to after its old file was deleted.
- **`rbx apikey prune` stops on a config or a lockfile it cannot read.** It
  read either as empty, which labelled every key of the project UNTRACKED and
  deleted it without its record, then overwrote the unreadable lockfile with
  an empty one. A file that is there and cannot be looked at stops it too.
- **`rbx apikey prune` and `delete --all` record each key as soon as Roblox
  has deleted it.** They saved once at the end, so a run stopped at the
  question about a secret file kept listing keys that no longer existed.
- **`rbx apikey regenerate` writes the lockfile as soon as the new secret is
  in it**, before it asks about an old secret file. It saved after that
  question, so a run stopped there, or a save that failed, lost a secret
  Roblox shows only once while the old one was already dead. A save that
  fails now prints the secret to store by hand.

## [0.15.0] - 2026-11-10

### Changed

- **`rbx meta sync` and `rbx shop sync` read Roblox before they plan.** The
  plan was the config against the lockfile, so a value edited on the Creator
  Hub was invisible to it: the two local files agreed, and `sync` answered
  "everything is in sync" over an experience that was not. The plan is now the
  config against what Roblox holds, a dry run included.
- **A value changed on Roblox is not overwritten silently.** When Roblox
  holds another value than the lockfile recorded and the config would replace
  it, `sync` shows the plan and refuses, for every env, before anything is
  written. `rbx meta pull` or `rbx shop pull` brings the value in, and the new
  `--overwrite-newer` puts the repository's back: the line `rbx config sync`
  already drew.
- **`sync --dry-run` needs a key**, since it reads Roblox, and a read key is
  enough for it. `rbx shop sync` lists the kinds it syncs on every run, where
  it listed them only before a create. `rbx meta sync` reads the universe and
  the place, and Roblox does not check `universe:read` or
  `universe.place:read` on those two reads, so a key that synced metadata
  before needs no new scope.
- **`rbx shop sync` plans every env before it writes the first**, and asks
  its one confirmation after showing the plans, only when an env has work.
  The name check that guards a create runs on the same listing, so a dry run
  is refused where the real run would be.
- **`rbx meta sync` asks about the Studio cookie only when it has something
  to do**: a declared field only the cookie reads back, or a plan that writes
  with it.

### Fixed

- **`rbx meta pull` brings in a social link or private servers removed on
  Roblox.** It left the config and the lockfile declaring them, so `check`
  agreed and `sync` sent nothing. The env's override is now removed; when
  `[game]` declares the setting for every env, the file is left as it is and
  `pull` says so. The lockfile records what Roblox holds either way.
- **A product off sale that wants the store page, and a price Roblox leaves
  out, no longer read as changed on Roblox** in `shop/live` and in `pull`:
  the lockfile's value stands for them.
- **`rbx meta pull` and `rbx shop pull` take a table written inline**, such
  as `discord = { title = "...", url = "..." }` or `VIP = { price = 499 }`.
  The write-back stopped on it with a panic. Both now write the config before
  the lockfile, so a pull that fails halfway leaves `sync` refusing as it
  should, and not putting the old values back.

## [0.14.0] - 2026-11-09

### Added

- **Every command that can work from ids does, without `rbxplace.toml`.**
  `shop` takes `--universe-id`, and `meta` `--universe-id` with `--place-id`,
  as the standalone target `[experience]` names. `place upload` and `place
  rollback` take `--universe-id` with `--place-id`. A write to a bare id
  always asks first, or needs `--yes`, since no env says whether it should,
  and its `--json` receipt has no `env`. `place fetch` shows a universe's
  places with `--universe-id` alone. `place promote` keeps naming its two
  envs, and `config` still needs `--env` for the section of `rbxconfig.toml`.

### Changed

- **`shop/live` compares an env never synced with an empty lockfile**
  instead of skipping it, so a pass, product or badge made by hand in a
  universe never synced is named.

### Fixed

- **`shop list` works without `rbxshop.toml`** when `--universe-id` or
  `--env` names the universe.
- **A refused `shop/live` or `meta/live` read names the scope it needed.**
  Roblox's 403 says "Scope not authorized" and nothing more.

## [0.13.0] - 2026-11-09

### Added

- **`rbx check` compares the metadata with Roblox, in a `meta/live` row per
  env.** It reads what `rbx meta pull` reads and compares it with the
  lockfile, so a change made on Roblox since the last `sync` or `pull` fails
  the run with exit `2`, and a change not synced yet stays `meta/lockfile`'s.
  Each run lists what it did not compare: the cookie-only fields without a
  cookie, the fields Roblox never returns, and the media. `rbx check` never
  asks for a cookie: pass one, or `--auto-cookie`.
- **`rbx check` compares the shop with Roblox too, in a `shop/live` row per
  env**, the same way: what Roblox lists against the lockfile. A price edited
  on the Creator Dashboard, an item taken off sale, deleted, or created by
  hand fails the run with exit `2`. A lockfile written before a field was
  recorded (`managed_pricing`) is not a difference, so an upgrade raises no
  false alarm.

- **`-a` is short for `--api-key`**, the way `-e` is for `--env`, on every
  command. The flag is still the place a key is least safe: prefer
  `RBX_API_KEY`, which stays out of your shell history.
- **`rbx apikey` works without `rbxplace.toml`.** A key names its targets by id
  with `universe_ids` and `place_ids` in `rbxapikey.toml`, beside or instead of
  `envs`. A place is resolved to its universe once and cached in the lockfile.

### Security

- **`rbxapikey.lock.toml` is written readable by your account only.** It holds
  the key secret by default, and was written with the default permissions of
  the directory: world-readable on a typical Unix umask, and on Windows
  inheriting whatever the folder grants, which for a repository outside your
  profile usually includes every authenticated user. The file is now created
  with mode `0600` (Unix) or with inherited access removed (Windows), before the
  secret is written. A custom `secret_file` gets the same treatment, and no
  longer ignores a failure to restrict it on Unix.
- **Release archives carry a build provenance attestation.** `SHA256SUMS` sits
  in the same release as the archives, so it cannot tell a tampered release from
  a good one. `gh attestation verify <archive> --repo rbx-forge/rbx-deploy` checks
  which workflow run and commit built an archive. The release workflow also runs
  its build with read access only, and grants write access to the publishing job
  alone.

### Changed

- **The repository is now `rbx-forge/rbx-deploy`**, and the documentation site
  `rbx-forge.github.io/rbx-deploy`. The old repository address redirects; the
  old site address does not. The command is still `rbx`: with Rokit,
  `rokit add rbx-forge/rbx-deploy --alias rbx`.
- **`rbx apikey` refuses `--env`, `--place`, `--universe-id` and `--place-id`**
  on every subcommand but `can-manage`. They were accepted and ignored, so a key
  could be created for the universe in the file while the command line named
  another.
- **`settings.default_envs` no longer applies to a key that names ids.**
- **`rbx download` and `rbx user` are hidden from `rbx --help`**, like `probe`.
  Both still run, complete in the shell and keep their docs.
- **The help of the global flags describes the flag and nothing else.** It
  named `rbxshop.toml`, group creation and `rbx apikey`, which made no sense in
  the other binaries built on the same flags.

### Fixed

- **`shop sync` sends only the fields that changed when it updates a pass or
  a product.** It sent every field, so a price edited on the Creator
  Dashboard went back to the config's value, without a word, the next time
  any other field of that item changed. A pass or product put back on sale
  still sends its price, and a product already off sale is no longer briefly
  put back on sale by an update.
- **`place upload` and `place promote` refuse a file over 150 MiB before
  sending it.** Roblox refuses one with `400 Request upload was interrupted
  before completion`, which reads like a dropped connection and invites a retry
  that fails the same way. The error now gives the file's size and the limit.
  Roblox accepts exactly 157,286,400 bytes, measured on 2026-11-09. (#127)
- **The PowerShell completion example no longer erases your profile.** It was
  `rbx completions powershell -o $PROFILE`, and `-o` replaces the file it
  writes. The script now goes in a file of its own, loaded from the profile.
- **The README said the Studio cookie was used automatically.** It is opt-in:
  asked once in a terminal, refused in CI, `--auto-cookie` to stop asking. The
  global flags table also gains `--auto-cookie` and `--place-id`.

## [0.12.0] - 2026-11-05

### Security

- **`rustls` 0.23.46, `rustls-webpki` 0.103.16, `tokio` 1.54.1**, for
  RUSTSEC-2026-0346, -0347, -0348, -0349, -0382 and -0386. The one to read is
  -0382: certificate verification could accept distrusted intermediates, on the
  connection that carries the API key and the session cookie.

### Changed

- **`rbx shop check` and `rbx check` now exit `2` on a resource no longer
  declared.** Removing a pass from `rbxshop.toml` leaves it on sale, and a warning
  in a log was all that said so. A pipeline that passed with one in its lockfile
  starts failing: clear it with `rbx shop forget`.

### Added

- **`rbx shop forget <resource> <key>`**: stop tracking a resource the config no
  longer declares. Local only, it stays on Roblox as it is, and the command prints
  its id. Refused while the key is still declared.

- **`rbx shop sync` checks the free badge quota before its first write.** A plan
  creating more badges than the universe has left, with `--badge-cost` at `0`,
  used to be refused by Roblox partway through, with the passes and some of the
  badges created and no products at all. It now stops having changed nothing. A
  non-zero `--badge-cost` gets a note and carries on, and a quota that cannot be
  read gets a warning.

### Fixed

- **`rbx config sync` no longer removes changes published since the last sync.**
  The publish replaces the whole document, and the version the lockfile recorded
  was never compared, so a sync from a branch without a colleague's entries removed
  them. It now refuses when the live version moved, after printing the diff and
  before writing, `--dry-run` included. `rbx config pull` brings the changes in,
  and `--overwrite-newer` replaces them on purpose.

- **`rbx shop sync` refuses a lockfile recorded for another universe.** Repointing
  an env used to overwrite the recorded universe and keep the old ids under it, so
  the plan read up to date and generated code handed the game ids from another
  experience. `check` and `rbx check` now exit `2` on it, which is new for a
  pipeline in that state, and `pull` rebuilds the section instead of carrying the
  old badges across.

- **`rbx shop pull` and `init --from-remote` skip a listed resource with no id**
  and say so, rather than recording it as id `0`.

- **`rbx ads` no longer sends edits to completed campaigns.** `cancel`, `pause`,
  `resume`, `budget` and `rename` selected them and Roblox refused, while the dry
  run promised the change. They are now left out and counted, and `list` shows
  `NOT_SERVING (COMPLETED)` so a finished campaign stops reading like a stuck one.

- **A refused activation now names the content questionnaire.** Roblox answers 403
  "not authorized" when it has not been filed, which reads like a permissions
  problem. Measured: filing it was what let the same call through.

- **`rbx apikey delete` no longer forgets a key it failed to delete.** Any failure
  from Roblox still removed the lockfile entry and offered to delete the secret,
  then printed `✓ deleted`, so a key could stay live with no local trace of it. The
  usual cause was being signed in to another account, which Roblox answers with a
  404. It now refuses before asking, naming both accounts, keeps everything on any
  failure and exits non-zero. A 404 for the account that owns the key is still
  cleaned up, and says so. `prune` gets the same for keys this project tracks.

- **A rate limit now waits as long as Roblox says it lasts.** Only `retry-after`
  was read, and it can be far off: a route measured with `Retry-After: 5` reopened
  after 52 seconds, as its `x-ratelimit-reset` said, so a command spent its retries
  inside the window and failed. A 429 now waits for the longer of the two, with a
  line on stderr when that is a while. A window over two minutes stops at once and
  says how long it is.

- **`rbx init create-universe` and `create-place` record what they made before
  trying to name it.** A name refused by moderation used to stop the run before
  `rbxplace.toml` was written, leaving something on the account that nothing
  pointed at, and that cannot be deleted. It is now recorded first, and the error
  says it exists and names the rename command.

- **`rbx shop sync` no longer records id `0`** when the reply to a create carries
  no id, and an unreadable reply says the resource exists. Both stop the run and
  point at `rbx shop pull`.

## [0.11.0] - 2026-10-09

### Added

- **`home_thumbnails` in `rbxmeta.toml`**, for the Home Page thumbnails, up to
  five: a set apart from the experience's page thumbnails, with no language.
  Roblox serves them through a personalization configuration that picks one
  per player and keeps statistics, so `sync` uploads new images and waits for
  Roblox to process them, then **updates** the active configuration to the
  declared list, keeping its statistics, and creates one only when none is
  active. Images the configuration stops listing are deleted after it stops.
  Through the documented `thumbnail-personalization-api` and the API key, but
  Roblox marks every operation EXPERIMENTAL. See
  [Home Page thumbnails](docs/meta.md#home-page-thumbnails).

- **`rbx meta sync` warns when the icon is not square**, with its size. Roblox
  accepts any shape and fits it into a square, so a 16:9 image becomes an icon
  whose bottom half is empty, and nothing after the upload says so.

## [0.10.1] - 2026-10-09

### Changed

- **`rbx meta` writes the experience's own icon and thumbnails**, the ones the
  Creator Hub's thumbnails page shows and players see. Until now it could only
  write a *translation*: every write went through Roblox's localization API,
  `language_code` defaulted to `"en_us"`, and Roblox refuses the source
  language there. So a sync reported thumbnails uploaded while the thumbnails
  page stayed empty, the images filed as an English (US) translation. The own
  set goes through the Creator Hub's routes (`publish.roblox.com` to upload,
  `develop.roblox.com` to order and delete), which need the cookie and are not
  in Roblox's OpenAPI document.

  A translation is not invisible, as it looks from the Creator Hub: it is
  served to players in that locale in place of the own media. Measured on the
  project this was found on, the public thumbnails service returned twelve
  `en_us` duplicates instead of its three thumbnails. And a locale the Creator
  Hub does not offer, `en_us` included, has no page there to remove it from;
  the docs give the endpoint that does.

  `language_code` now defaults to unset, meaning the own set; set, it still
  writes that language's translation, and naming the source language is
  refused before anything is sent. The lockfile records which set its ids
  belong to (`written_for`), and ids from another set, or from a lockfile
  written before this, are planned around and named rather than deleted or
  reordered through the wrong routes. `sync` also reports thumbnails Roblox
  holds in the target set that the lockfile does not know of. `pull` reads the
  same set `sync` writes; before, it read the own set while `sync` wrote a
  translation. See [Media](docs/meta.md#media-the-experiences-own-or-a-translation).

- **`rbx group rank` and `unrank` are a dry run without `--apply`**, the
  contract every other live command keeps and the README states for all of
  them. 0.10.0 wrote after a confirmation alone. Without `--apply` they now
  resolve the user, the role and the membership, print what would change, and
  send nothing. A member already holding the role, or not holding it for
  `unrank`, is reported and left alone even with `--apply`, rather than sent a
  call Roblox would accept and ignore.

## [0.10.0] - 2026-10-09

### Added

- **`rbx group`**, for a group's roles and who holds them. `rbx group roles`
  lists every role with its rank, member count and id, and `--json` passes
  each role through as Roblox sent it, `permissions` included, for a generator
  to consume. `rbx group rank <user> <role>` gives a member a role and
  `rbx group unrank` takes one away, through Open Cloud's `:assignRole` and
  `:unassignRole`. `rbx group member <user>` shows every role a member holds,
  and `rbx group members [role]` lists who holds one, a bounded stretch at a
  time: at most twenty pages of a hundred per run, with a `--cursor` to carry
  on, so a group of a million members costs the same per run as one of a
  hundred. The role is matched against every role a member holds, not only the
  highest. With a Roblox session, `members <role>` reads the Creator Hub's own
  per-role listing instead, which returns the role's holders and nobody else;
  without one, it reads the Open Cloud membership list, which has no role
  filter.

  The user is named the way `rbx ban` names one (an id, a username, `name:`,
  `@`, or a profile link), and the role by id or by name. A name two roles
  share is refused with both ids rather than resolved to whichever came first.
  `rank` adds a role and leaves the member's others in place, so a multi-role
  group works. The group comes from `--group`, or from `rbxplace.toml`'s
  `[owner]` when that is a group, so the command needs no file at all.

  Roles stay read-only: Open Cloud has no endpoint to create, rename or delete
  one. Every group endpoint is marked BETA by Roblox. See
  [rbx group](docs/ops/group.md).

- **`rbx user`**, a username to a user id or an id to a username, several at
  once, with no API key. `--id` and `--name` print the bare value one per line
  in the order given, so it composes with what takes an id inside something
  else, which only the game knows the shape of:
  `rbx data get --datastore PlayerData "User_$(rbx user builderman --id)"`.
  An unknown name or id is an error naming it, never a missing line. See
  [rbx user](docs/user.md).

### Changed

- **`rbx env gen-module` is `rbx env codegen`**, the name `rbx shop codegen`
  already had for the same job. No alias: the old spelling is gone. The banner
  of the generated module names the command, so the first `--check` after
  upgrading reports that one line as drift; regenerate once and commit. The
  `rbx check` row is `env/codegen` accordingly.

### Fixed

- **`rbx meta sync` uploaded the same thumbnails again on every run.** Roblox
  answers a thumbnail upload with the new id as a JSON string
  (`{"mediaAssetId": "…"}`), which was read as a number. The reply failed to
  parse, the failure was swallowed, and each upload went into
  `rbxmeta.lock.toml` with no `image_id`. The next sync could match none of
  them, dropped the entries as stale, and uploaded every image again, while
  Roblox kept each copy. The id is now read in either form, and an upload whose
  reply carries no id is an error that says the image is already on Roblox,
  rather than a success recorded with nothing to find it by.

  A project hit by this has untracked copies on Roblox that no sync will
  delete, since a sync only deletes images it has an id for. They are in the
  translated set for the configured `language_code`, under Localization in the
  Creator Hub, which is where to remove them.

- **The docs presented `language_code` as a plain upload locale.** It picks
  which language's *translated* icon and thumbnails `rbx meta` writes, through
  Roblox's localization API. A set for any language but the source one is shown
  only to players in that language and is filed under Localization, so a sync
  that reported thumbnails uploaded could leave the main thumbnails page empty.
  [Media](docs/meta.md#media-the-experiences-own-or-a-translation) says so now,
  along with the two things `rbx meta` cannot write: the source language's
  thumbnails, which no documented endpoint sets, and the Home Page thumbnails.

## [0.9.0] - 2026-10-09

### Added

- **`rootPlaceId` in the module `rbx env gen-module` writes**, so game code
  reads the start place of the env it runs in instead of searching `placeIds`
  for a name. It comes from a new optional `root` field in `rbxplace.toml`,
  one per env rather than a flag per place, which cannot mark zero places or
  two. Without it the start place is `main`, the key `rbx import` and
  `rbx init create-universe` already give it, so most files never carry the
  field. An env with neither has no `rootPlaceId`, rather than a guessed one.

  Generation stays offline. `rbx init` and `rbx import` write `root` from
  Roblox when the start place is recorded under another key, `rbx env list
  --json` reports it, and a new `env/root` row in `rbx check --env <name>`
  compares it against Roblox. A `root` naming no place of its env is refused
  when the file loads. `--place` now defaults to the start place, which is
  `main` for every file written before this field existed.

- **`rbx open --play`**, which joins the place in the Roblox client instead of
  opening it in Studio. Everything that names the place is unchanged, so the
  id nobody remembers stays in `rbxplace.toml`: `rbx open prod main --play`.
  Refused with `--new` and with a `.rbxl` on disk, neither of which names a
  published place.

  It sends `roblox://experiences/start?placeId=<id>`, the deep link the client
  resolves itself. The `roblox-player:1+launchmode:play+...` the website sends
  carries `gameinfo:<ticket>`, an authentication ticket issued per account;
  without one, that URI starts the client at its home screen and joins
  nothing. Which is also the flag's limit: no link carries an identity, so the
  place is joined as whoever is signed into the Roblox app.

- **`visibility = "limited"` in `rbxmeta.toml`, with the new `audience` key**,
  for Creator Hub's three-way Audience setting: `audience = ["playtesters"]`,
  `["friends"]` (Community Members on a group-owned experience), or both.
  `audience` is required with `limited` and refused beside `public` or
  `private` in the same layer, so a key that would do nothing is an error
  rather than silence. See [Visibility and audience](docs/meta.md#visibility-and-audience).

- **`managed_pricing` on a pass or a product in `rbxshop.toml`**, for the
  opt-in that superseded regional pricing on Roblox's side and bundles it with
  price optimization. It has no default, which makes it the one boolean here
  that can be genuinely absent: unset sends no pricing field and leaves
  whatever Roblox has, which is not the same as `false`. Roblox turns managed
  pricing on by itself for passes, so a `false` default would have undone that
  on every run. Setting it beside `regional_pricing` is refused, because
  Roblox accepts one of the two per write. See [Pricing](docs/shop.md#pricing).

- **`[settings]` in `rbxshop.toml`, with `default_managed_pricing`**, which
  every pass and product inherits unless it sets its own. Three layers, each
  beating the one before it: the table, the item's key, then its
  `[envs.<name>]` overlay. Derived `create_gift` twins inherit it like
  anything else. One real config here carries 73 products, and the key would
  otherwise be repeated on each of them to say one thing.

### Removed

- **The per-tool `RBX<TOOL>_COOKIE` variable that outlived the merge into one
  binary.** When the suite was a set of standalone binaries each read its own;
  folding them into `rbx <subcommand>` unified them to `RBX_COOKIE`, and one
  survivor was kept on the argument that removing a variable which works would
  break whoever had set it. Nobody had. It cost a branch in the chain that
  resolves a full-account credential, and an exception in the check that
  forbids naming retired variables, which is now a rule with no exceptions.

  If you did set it, rename it to `RBX_COOKIE`. Everything else about
  [docs/cookie.md](docs/cookie.md) is unchanged.

- **`rbx data delete` and `rbx data restore`, the pre-suffix aliases.** 0.7.0
  renamed them `delete-key` and `restore-key` so the level would be in the name
  beside `delete-store` and `restore-store`, then kept the old spellings as
  aliases. Those spellings were the ambiguity the rename existed to remove, on
  the one pair of subcommands here where reading the wrong level destroys the
  wrong thing. Use `delete-key` and `restore-key`.

### Changed

- **The `GameIds` dispatcher `rbx shop codegen` writes annotates its `env`
  local**: `local env: EnvName? = UNIVERSE_TO_ENV[game.GameId]`. Luau inferred
  the same type from the table above it, so nothing type-checks differently;
  what changes is that a reader sees a miss is possible before reaching the
  `if not env` guard. Regenerating rewrites that one line.

- `rbx download`'s docs no longer call the default `--source public` backend
  "legacy". The word described Roblox's older `assetdelivery.roblox.com` host,
  not a deprecation here: that backend is the default because it reaches more
  assets than Open Cloud does, and neither is on the way out.

- `rbx meta pull` prints its summary in the spelling of `rbxmeta.toml`
  (`"limited"`, `["playtesters"]`, `"r15"`) instead of the Rust names
  (`Limited`, `{Playtesters}`, `R15`).

- **`rbx shop sync` no longer sends `isRegionalPricingEnabled` unless the
  config asked for it.** An implicit `regional_pricing = false` used to write
  the deprecated field as false on every sync. Roblox enables managed pricing
  by itself on passes, so that was a tool quietly turning off something nobody
  asked to turn off, in every project that never mentioned pricing. A config
  that sets `regional_pricing = true` still sends exactly what it did.

- `regional_pricing` is no longer written out when false. A config fresh from
  `init` carried it beside no `managed_pricing` at all, which reads as pricing
  turned off rather than as nothing stated.

- `rbx shop list --json` reports `managed_pricing` and `pricing_features`, both
  as Roblox returns them. The remote's own answer to "did my config land" was
  being dropped at deserialization, so nothing could tell. `pricing_features`
  is reported verbatim because which automation managed pricing turns on is
  Roblox's call and is not writable anywhere in the API.

### Fixed

- **`rbx meta pull` and `init` wrote `visibility = "private"` over a limited
  experience.** They read Open Cloud's `Universe.visibility`, which still has
  only `PUBLIC` and `PRIVATE` and reports Limited ⟩ Playtesters as `PRIVATE`.
  They now read the `audiences` list from `develop.roblox.com`, which needs no
  credential, so the setting is read even without a cookie.

- **`rbx apikey create` returned `500 Internal Server Error: Exception was
  thrown by handler` for any key declaring a group scope.** Two documents
  describe scopes and they disagreed. `openapi.json` describes endpoints, so a
  scope's target was inferred from the routes naming it, and the group routes
  are annotated as creator resources: the catalog recorded `group` as
  creator-targeted and the request carried `targetParts: ["G<groupId>"]` for a
  scope that accepts none. The service threw rather than refusing it.

  Targets and operations now come from the key service's own list, which is
  what validates a creation. Seventeen entries were wrong, not one: eleven
  scopes claimed `creator` and take no target, `user.user-notification` is
  universe-targeted, `universe-datastores.control` is `universe` rather than
  `universe-datastore`, `universe.subscription-product.subscription` takes
  none, `group-forum` also accepts `write`, `memory-store` also accepts `get`,
  and `studio-evaluations` was missing. `asset` stays creator-targeted, which
  is asserted in both directions so a regeneration cannot quietly undo it.
  A daily workflow now watches that list. See
  [Where a scope's target comes from](docs/apikey.md#where-a-scopes-target-comes-from).

- **Three messages named the operation and hid the reason.** `introspect
  failed: introspecting the key`, the same on the post-create verification,
  and `could not verify on Roblox:` with nothing after it. `{}` on an
  `anyhow::Error` renders only the outermost frame, and the client wraps those
  two calls in exactly that context. `introspect` also stated the JWT had
  expired as the explanation rather than as a guess, for a key one minute old.

- A 5xx from `rbx apikey create` now prints the scope entries it sent. The
  service names neither the scope nor the field when it throws, and the
  request is the one thing this side knows for certain.

## [0.8.0]

### Added

- **`rbx env set`.** `rbxplace.toml` could be read almost completely and
  written almost not at all: `rbx env` had four verbs, three that read and one
  that deletes. Five settings now have a writer, and the choice of *which five*
  is the whole design.

  Every other file in this suite can be rebuilt from Roblox: `shop init
  --from-remote`, `meta init --from-remote`, `config pull`. These five cannot,
  because Roblox has never heard of them. `[codegen] output`, `[groups]` and
  the per-env `codegen` / `confirm` are local policy: which module to generate,
  which envs a name fans out over, which env is dangerous enough to ask about
  first. `[owner]` joins them for the case nothing covered: a group made on the
  website, where `create-universe` only ever *reads* that block and
  `create-group --record` has no group to create.

  ```sh
  rbx env set owner --type group --id 1234567890
  rbx env set codegen-output generated/shared/Environments.luau
  rbx env set group shops dev,staging,prod
  rbx env set codegen false --env ci
  rbx env set confirm true  --env prod
  ```

  Ids are deliberately not settable. `rbx init` writes `universe_id` and
  `places.*` when it creates the thing they name, and a flag that lets you type
  one by hand is a flag that lets you point prod at a test universe.

  **Setting a value the file already has writes nothing**, so a bootstrap
  script re-run after a failure halfway through is a no-op rather than a diff.
  Changing a value that differs asks first, and off a terminal names `--yes`
  instead of failing inside the prompt library. Adding one that was absent
  never asks: `confirm true` on an env that never mentioned it is an addition,
  not the replacement of a `false` nobody typed.

  **A change that would make the file unloadable is refused before it is
  written.** The candidate document goes through the same loader every other
  command uses, so `set group shops dev,qa` in a file with no `[qa]` fails with
  that loader's own message, listing the envs that do exist, and leaves the
  file untouched. Writing a `[groups]` entry is the case that matters: it makes
  the whole file unreadable for every command, including this one.

- **`rbx init create-group --record`.** The group id was the one id in the
  bootstrap that nothing captured. `create-universe` and `create-place` have
  always written what they made into `rbxplace.toml`; `create-group` printed
  its id and left you to paste it. With `--record` it writes the `[owner]`
  block instead, and because `create-universe` already resolves its owner from
  that block, the next command needs no `--group` at all. A bootstrap script
  stops carrying ids between commands:

  ```sh
  rbx init create-group    --name "My Studio" --icon icon.png --record -y
  rbx init create-universe --name "[TEST] My Game" --env test -y
  ```

  Opt-in, where the other two record by default and opt out with
  `--no-record`. The asymmetry is deliberate: those two only ever extend a file
  that already exists, while this one has to be able to create it, and creating
  a file in whatever directory the command was run from is not something to do
  unasked.

  It refuses when the file already declares a top-level `[owner]`, and it
  checks **before** contacting Roblox. Creating a group costs 100 Robux and
  cannot be undone, so a run that would be refused has to be refused while
  nothing has been spent. That is also what makes a bootstrap script
  re-runnable after a failure halfway through: the second run stops at the
  group instead of buying another one. A file that exists but does not parse
  stops the run for the same reason, rather than being read as "no owner" and
  appended to.

- **`rbx config rollback` runs unattended.** It took neither `--yes` nor
  `--message`, and its own comment said why: "interactive by construction ...
  there is no unattended path for the guard to serve." That reasoning holds for
  the picker and not for the rest of the command, and it left the one command a
  pipeline reaches for *after* a bad publish as the only one it could not call.

  `--message`, `--no-message` and `--yes` now mean on `rollback` what they mean
  on `sync`, `--yes` answering the publish message as well as the confirmation.

  ```sh
  rbx config rollback --env prod <revision_id> --message "revert #123" --yes
  ```

  Off a terminal, a run with no revision id fails asking for one and naming
  `rbx config versions`, instead of failing inside the picker with a message
  about a terminal. It fails **before** listing the revisions: a run with
  nowhere to display them should not spend a request fetching them.

### Fixed

- **A refused `rollback` could leave a draft staged.** The publish message was
  resolved after the revision had been restored, and restoring stages a draft,
  replacing whatever was staged there. So a rollback that then stopped for want
  of a message left the universe holding a draft nobody asked for, from a
  command that reported failure. Everything that can refuse the run now refuses
  it while the universe is untouched.

## [0.7.0]

### Added

- **`rbx data delete-store` and `rbx data restore-store`.** A data store comes
  into being from the first write to a name nobody created, so this tool could
  make one by accident and could not remove one at all: the only way back was
  the Creator Hub. Surfaced by the coverage check below, which found both
  endpoints documented and never called.

  `delete-store` asks for the store's name **typed back** rather than for a
  `y`. The mistake worth catching is not running the command, it is running it
  on the wrong store, and a name that arrived from a shell history answers `y`
  exactly as readily as one read off `data stores`. It also names its store
  positionally and ignores `--datastore`, which a shell alias may be supplying.

  Both need `universe-datastores.control:delete`. That is not a typo: Roblox
  files `:undelete` under the delete scope rather than giving it one of its
  own, so a key that can remove a store can always put it back, and there is no
  narrower grant for only the undo. Read off the spec rather than assumed,
  after the scope this first claimed turned out not to exist.

  How long a deleted store stays restorable is **not** documented by Roblox, so
  nothing here claims a window the way the thirty days for an entry is claimed.
  `data stores --show-deleted` is how to check.

- **A test that asks which documented endpoints we never call.** The spec drift
  check answers whether everything this workspace calls still exists. It cannot
  answer the reverse, because an endpoint nobody calls contributes nothing to a
  scan of call sites, so the vendored spec can document a capability for months
  and nothing says so. `Cloud_ListDataStores` sat there unimplemented until
  somebody asked in conversation; it shipped as `rbx data stores` in 0.6.0 and
  nothing in CI had ever mentioned it.

  Scope is derived rather than curated: an endpoint is reported only when the
  workspace already calls something on the same resource, so the several
  hundred documented endpoints in areas this tool has no business in stay
  silent without needing a line each. The first run over 697 documented paths
  reported eleven.

  Four of those turned out to be **called already**, through URLs built by
  appending to a helper, which the extractor cannot resolve. They are listed
  with their call sites, and the list is a record of calls the sibling drift
  check does not protect either: if Roblox renames one of those paths, nothing
  notices. Two were a real gap, filed as #57. The rest are declined with
  reasons.

- **A test that catches a flag documented nowhere.** The dual of the docs drift
  check: that one hands every `rbx ...` line in the pages to clap and catches
  prose describing a CLI that no longer exists, and it is blind to the reverse
  by construction, because it only reads what the pages already say.

  The reverse is the one that rots quietly. A stale page is caught the first
  time somebody follows it; an undocumented flag is never caught, because
  nobody looks for a thing they were not told about.

  It walks the clap tree and asks that each long flag appear literally in the
  page `mkdocs.yml` sends a reader to, with an allowlist carrying a reason per
  entry. First run found two: `rbx rtbf --config`, now documented, and
  `rbx ban --users-url`, a hidden test seam listed with the reason it stays
  unwritten.

- **`rbx download` names a carousel preview video `.m3u8`.** `GamePreviewVideo`
  (AssetTypeId 86) used to land as `.bin`. It is not a video file: the asset is
  an HLS master playlist, `#EXTM3U` followed by five vp9/opus renditions from
  1280x720 at 60fps down to 160x96 at 5fps, and it labels itself with
  `RBX-VIDEOTYPE="GamePreviewVideo"`. Measured on a live public asset rather
  than inferred, which matters here because the obvious guess by analogy with
  `Video = 62` is `mp4`, and that would have named a 1.1 KB text manifest after
  the thing it points at.

  `AdsVideo` (81) and `StorePreviewVideo` (85) are almost certainly the same
  shape and are deliberately left as `.bin`. Nobody has downloaded one.

- **`created` on the `upload` and `promote` write documents**, and an
  `(unchanged)` marker on the human form. Boolean, absent when the run could
  not answer. See below for what it is answering.

### Fixed

- **An upload that changed nothing reported a version as if it had written
  one.** Roblox creates no version for a file a place already holds: it answers
  with the number the place is already at. The command printed that number and
  `Upload complete.`, in output identical to a real write, so a `--file`
  pointing at a stale artifact or a build step that failed quietly looked
  exactly like a successful deploy.

  Measured rather than assumed, against a test place: the same file uploaded
  twice answered the same number both times and left the version list untouched;
  one byte changed, in the reserved bytes of the binary header that the format
  ignores, produced a new version two minutes later. So the deduplication is on
  the bytes sent and no cooldown is involved.

  Each upload now reads the place's current version first and compares. That
  read is best effort: a key that may upload and may not list versions leaves
  the question unanswered, `created` absent and the output as it was, because a
  diagnostic must never be the reason a write fails. `promote` sends its bytes
  through the same endpoint and gets the same treatment; `rollback` does not,
  its endpoint has not been measured.

- **`rbx apikey regenerate` announced `Old secrets invalid as of <time>` after a
  run that rotated nothing.** The line printed unconditionally after the loop
  while each key's failure was swallowed, so a run refused for a missing cookie
  still said the old secrets were gone. That is the line a reader acts on,
  because it is the one saying the value in their CI is dead.

  It now prints only when something was actually rotated, and names the count
  when only some of the keys were. Relatedly, the command exited zero after
  failing to rotate anything; any key that did not come through now makes it
  exit non-zero.

  The two questions are tracked separately, because a rotation Roblox performed
  and this tool then failed to store answers yes to "is the old secret dead" and
  no to "did this work".

### Changed

- **`rbx data delete` and `restore` are now `delete-key` and `restore-key`.**
  The level is in the name on both sides, so neither reads as the default:
  `delete Player_156` and `delete-store PlayerData` would be one glance apart
  in a shell history, and only one of them is recoverable by re-running the
  game. The old spellings stay as aliases, so nothing that already calls them
  breaks.

- **Scope entries naming the same type and target are merged before being
  sent.** `universe:read` and `universe:write` on two lines of `rbxapikey.toml`
  went out as two entries; Roblox stores them as one holding both operations,
  confirmed by reading a key back through `apikey introspect` (eight entries
  sent, seven stored). The payload now has the shape the API answers in, so the
  key created is comparable to the config that asked for it. No key gains or
  loses a permission from this.

## [0.6.0]

### Added

- **`--json` on `set`, `reset`, `restore` and `delete`.** These four said what
  they did in prose on stdout, so anything driving them had two ways to know
  and both were poor: parse that sentence, or read the exit code and learn
  only that it worked. The document carries the action, whether it was applied
  or was a dry run, whether the entry existed, where the backup went, and the
  revision the entry is at now, which is the one fact a caller wants afterwards
  because it is what `data revisions --revision` takes.

  This overturns a decision the crate had pinned with a test: `--json` was
  confined to the subcommands that never prompt, because `OutputFormat::Json`
  refuses to prompt and a write asks through `confirm_always`. That reasoning
  was right, so the flag now **requires `--yes`**, and clap refuses the pair
  without it. The guarantee stays where it was, at parse time, rather than
  moving into a check at run time that somebody has to remember.

  `copy`, `increment` and `snapshot` still carry no document.

- **`rbx data delete`**: removes an entry the way `RemoveAsync` does, which
  until now had no equivalent here. `set` and `reset` were the only ways to
  change an entry from outside the game, and neither leaves the experience in
  the state a removed key does.

  It is the gentler of the two despite the name. A read then answers nothing,
  so a game that builds a fresh profile when it finds none builds one from its
  own template instead of from a JSON copy that has to be kept in step. And
  the value survives: soft-deleted, listed under `--show-deleted`, readable
  through `data revisions` for thirty days, where an overwrite destroys it on
  landing.

  The local copy is written first regardless, since thirty days is a deadline.
  A key that is not there is reported rather than treated as a failure, and
  nothing is sent.

  A live session holding the profile writes it back when it ends, so this is
  for a key nobody is currently playing. The `--help` and the docs both say
  so, because the failure it produces looks like the command doing nothing.

- **`rbx data stores`**: lists the data stores in an experience. Every other
  `data` subcommand takes `--datastore <name>`, and nothing told you what the
  names were, so the one question you have before all the others was the one
  question the tool could not answer. `Cloud_ListDataStores` was already in the
  bundled spec and already covered by the `universe-datastores.control:list`
  scope the `data` key carries; only the wiring was missing.

  Experience-wide, so it takes neither `--datastore` nor `--scope`, and it
  paginates on `pageToken` up to `--limit`. `--show-deleted` includes stores
  soft-deleted and not yet purged, and marks them in both output formats.

  Expect names nobody chose. A store exists from its first write rather than
  from the first `GetDataStore`, and a game running in Studio writes wherever
  its own wrapper points, so a `-studio` twin of the live store and a wrapper
  library's bookkeeping store both show up next to the data you meant to find.

### Fixed

- **`rbx place versions` and `rbx place download` refused `--place-id` without
  `--env`.** Both commands declared `--env` as required, so clap turned the
  invocation away before anything looked at the id. `--place-id` is documented
  as skipping `rbxplace.toml` and reaching the reads, its own help says it wins
  over `--env` when both are given, and the resolver behind it already answered
  from the id alone: only the parse rule disagreed.

  `--env` is now required *unless* `--place-id` is present, on those two reads
  only. The writes still refuse an id on its own, which is deliberate and
  unchanged: `confirm = true` is declared on an env, and a write with no env
  would walk past a guard somebody set.

  One consequence for consumers: `place versions --json` **omits** `env` under
  a bare `--place-id`, rather than inventing one. That is the rule `place
  places --json` already follows under a bare `--universe-id`, and no document
  that carried the field before loses it, since the combination that omits it
  could not be parsed until now.

  Found by a new test that hands every `rbx …` line in `docs/` to clap without
  running it. The pages described the behaviour that was designed and the CLI
  had the other one.

- **`rbx apikey create` reported false scope drift on any target Roblox does
  not return under `universeIds`** (#37). The post-create check announced
  that a scope had not been stored on its universe *and* that the same scope
  had appeared unasked on `*`, the two warnings mirroring each other, for a
  key Roblox had stored exactly as requested.

  The target is not always in one field. `universe-datastores.objects` and
  `.versions` come back under `universeDatastores: [{universeId}]`, and a
  creator-targeted scope such as `asset` under `groupIds`, while
  `universe-datastores.control` uses `universeIds` like everything else. That
  is why one key could contain both the bug and its counter-example. The
  reader took only `universeIds`, and a scope whose target it did not find
  fell through to the `*` that means "no target at all", which is what
  produced the second warning.

  Cosmetic in effect and not in consequence: the check exists to catch a key
  that cannot do its job, and a warning that cries wolf on a correct key is
  how a real one gets ignored.

  A target under a field this build does not know is now **reported** rather
  than read as a wildcard, so a fourth shape shows up as "this build cannot
  read the answer" instead of as confident, wrong drift. That includes a data
  store named inside the target, which a key scoped to one store is sent
  with: no capture shows how it comes back, and quietly dropping it would
  verify a narrow key against a wide request and call it a match. Ids are
  read whether they arrive as strings or numbers, since that is the same
  target written differently rather than a shape nobody understands.

## [0.5.0]

### Added

- **`rbx config --repository <name>`, and a `repository` field in
  `rbxconfig.toml`.** The Configs API takes the repository as a path parameter
  and its `Repository` enum holds eight values; this tool had it as
  `const REPOSITORY: &str = "InExperienceConfig"`. So the whole
  draft/publish/revisions/restore lifecycle was already repository-agnostic
  underneath a parameter modelled as a constant.

  `InExperienceConfig` and `DataStoresConfig` are the only two with a
  documented entry schema, and the other six are forward declarations of
  products that are not out yet. That is why there is no bespoke command per
  repository: a generic flag works the day Roblox documents
  `LeaderboardsConfig`, with no release of this tool. `rbx config` carries the
  transport and takes no view on what any repository's entries mean.

  A flag contradicting the file is **refused**, naming both and the file that
  holds one of them, because a `sync` into a repository the file does not
  describe overwrites a live config wholesale and this command cannot undo it.
  Every existing invocation is unchanged: no flag and no field is still
  `InExperienceConfig`.

- **`rbx rtbf`**: the failure this prevents is a deletion template that
  matches nothing. Roblox accepts one, stores it, reports it as configured,
  and deletes nothing, so a right-to-be-forgotten request goes unfulfilled and
  nothing says so until somebody asks why. Roblox's own advice is to compare
  the patterns against your live Luau by hand in the Creator Hub and then to
  confirm within 30 days that the data went, which is an admission that
  nothing verifies it for you.

  `rbxrtbf.toml` declares which data store keys and stores hold a user's data,
  reconciled against the `DataStoresConfig` repository of the Configs API:
  `init`, `show`, `check`, `sync`, `pull` and `verify`. No lockfile, for the
  reason `rbx config` has none: the published set is readable in full, so the
  remote state is a fetch.

  `{UserId}` is case-sensitive, and `{userId}` is the mistake Roblox's own
  best-practices list puts first: it is stored happily and matches nothing.
  That, a pattern carrying no token at all, and a near-miss token in a `scope`
  are all refused locally, before a publish makes them authoritative. So is a
  file that declares nothing while naming a root table this release does not
  read: `[[keys]]` for `[[key]]` parses to an empty declaration, and `sync`
  publishing that would replace every template the universe had.
  `rbx rtbf verify` then goes further and lists the stores the universe really
  has, so a template naming one you renamed last year is caught before a legal
  request depends on it.

  `rbx config --repository DataStoresConfig` reaches the same place and will
  keep working. What it cannot do is check any of the above, because its entry
  model holds an opaque value, and this command exists for exactly those
  checks. `rbx check` picks `rbxrtbf.toml` up as two rows, the local one
  running under `--offline`.

  `show` and `verify` carry `--json`, keeping the contract the rest of the
  suite does: one document, a `schema_version`, ids as strings, an optional
  field absent rather than null. `verify`'s is the one nothing else produces,
  so a CI step branches on `.ok` rather than grepping a listing for a red
  cross, and its `verdict` has three values rather than being a boolean:
  `unverifiable` is a limit of Open Cloud, not a broken template, and folding
  it into a failure would break a build over an ordered store nothing can
  list. `check` has none, deliberately: no per-tool check in this suite does,
  because `rbx check --json` is the machine-readable drift document and two
  shapes for one question is how a consumer reads the wrong one.

- **`rbx restart launch --attribute k=v` and `--payload <json>`**: the free
  dictionary servers scheduled to close receive as the third argument of
  `game.ServerRestartScheduled(restartTime, source, attributes)`. Until now that
  table was always empty for anything this tool restarted, so a game could be
  told it was about to be restarted and nothing about why. `--attribute` is
  repeatable and sends strings; `--payload` takes the whole object as JSON, for
  a number, a boolean or nesting. The two are mutually exclusive.

  Both are parsed and bounds-checked before the first request, so a malformed
  body fails locally rather than as a 400 from inside a deploy, and never after
  the confirmation prompt. Roblox's limits are enforced here: it must be a JSON
  object, and at most 500 bytes serialised.

  Settling this needed no live probe, only the vendored spec: the devforum
  announcement and the Universes reference describe **two different endpoints**.
  `rbx restart launch` calls `Restarts_LaunchRestart`, which accepts
  `attributes` and a bleed-off of 1 to 240 minutes;
  `Cloud_RestartUniverseServers` accepts no `attributes` and caps the bleed-off
  at 60. Both are right about their own endpoint, and the 240 this tool checks
  was already correct.

- **`[groups]` in `rbxplace.toml`**: named subsets of your envs, usable anywhere
  `--env` is.

  ```toml
  [groups]
  nonprod = ["dev", "staging", "qa"]
  ```

  `rbx shop sync --env nonprod` runs what `--env all` would run, over those
  three envs instead of every env. Until now the only grouping was `all`, which
  reaches production, so "every env except the live one" meant three invocations
  or nothing.

  **A group is an alias and nothing more.** It is expanded to its members before
  anything else happens, so no lockfile, no overlay and no generated module ever
  sees the name: every lockfile in the suite keys on `(env name, universe_id)`,
  and a group has no universe of its own to record. `[envs.nonprod]` in
  `rbxmeta.toml` is deliberately not a thing, and will not become one: an
  overlay shared by several envs is what the base table is for, with the
  exception written as the one env that diverges.

  A group is refused wherever `--env all` is, and now says so usefully:
  `` `--env nonprod` is a group of 3 envs (dev, staging, qa); this command acts
  on one universe. Name one of them.`` Four sites used to spell that refusal out
  separately, two of them differing only in punctuation, and `all` was compared
  as a bare string in nine places across six crates. It is one type now,
  `EnvSelector`, which is what let a group be refused everywhere without a tenth
  site being forgotten.

  Refused at load, so a bad group fails the file for every command rather than
  halfway through a deploy: a member that is not a declared env, a group naming
  another group (they are flat), a group sharing a name with an env, a reserved
  name, an empty group, and one env named twice.

  `[groups]` had to be claimed in **three** parsers, not one: `rbx place` and
  `rbx config` each keep a narrower parse of `rbxplace.toml` with a flattened
  catch-all, so a top-level table neither claims is read as an env and fails the
  whole file on a missing `universe_id`. That is why `[owner]` and `[codegen]`
  are claimed there too. `rbx place` also keeps the table across
  `place fetch --write` rather than deleting somebody's groups on the way
  through.

- **`rbx place upload --env all`, and `--env <group>` with it.** `place` was one
  of the last two commands with no fan-out, so shipping one build to three envs
  meant three invocations and three chances to forget one. `all` walks the
  file's envs alphabetically, a group walks its members in declared order, and
  `--place` / `--all-places` are resolved inside each env.

  The four decisions are the ones `rbx shop sync` already made, because a
  fan-out that answers them differently is a second model to learn. Everything
  is resolved before the first byte goes out, so a `--place` name one env does
  not declare fails the run rather than failing it after two envs are written.
  The `.rbxl` is read once and the buffer shared, so `--env all` costs one read
  of a multi-megabyte file. The confirmation is asked once for the whole run,
  gated on whether *any* target env sets `confirm = true`, and it names every
  env: per env it would be reached mid-walk, after writes had landed elsewhere,
  which is too late for a "no" to mean anything. The `env: <name>` header
  appears only when there is more than one target, so a single-env run's output
  is byte for byte what it was.

  Under `--json`, a plural `--env` emits a new envelope holding one receipt per
  env; a single env emits exactly the `WriteDocument` it always has.
  `WriteDocument` is untouched, deliberately: `promote` and `rollback` share it
  and every consumer reads its `env` and `universe_id` as scalars. Fields are in
  `docs/place.md`.

  `download` and `promote` refuse a plural selector rather than ignoring it: N
  downloads would land on the one path `--out` names, and promote names its two
  envs itself with `--from` and `--to`. `rollback`, `versions`, `places` and
  `fetch` refuse one too, through a single guard rather than five, because they
  resolve their env through a config model that knows nothing about groups and
  would have answered `Environment 'nonprod' not found`: the one thing that is
  not wrong.

- **`rbx meta check`, `sync` and `pull` take `--env all`, and `--env <group>`
  with it.** `meta` was the other command with no fan-out, so holding three
  envs' metadata in step meant nine invocations and a mental note about which
  one was skipped.

  `check` fails on drift in *any* env rather than in the last one it looked at,
  which is the question a CI step is asking. `sync` plans every env before it
  sends anything: planning is offline, so the whole run's pending changes are on
  screen before the one prompt, and a config error in the last env stops the run
  before the first one is touched. `pull` reads every env first and writes
  `rbxmeta.toml` once at the end.

  Each env's lockfile entry is derived from the snapshot **that env's own read**
  produced, before any later env had a turn. That is the only correct instant,
  and it is equivalent to a sequential `pull --env dev` then
  `pull --env prod`. Reading the config back after the whole loop would hand one
  env a value another env's remote supplied: the differential promotes a field
  to the base `[game]` the first time an env has one, so a post-loop read
  records `prod`'s private-server price as `dev`'s *confirmed remote state*,
  `check --env dev` then reports agreement, and `sync --env dev` sends nothing
  forever over a universe that has no private servers.

### Fixed

- **`rbx apikey create` failed for any key declared without a `description`.**
  Roblox refuses a key whose name or description carries a brand
  (`Response.InvalidNameOrDescription`), and the auto-generated description read
  `Managed by rbxapikey (...)`, which contains `rbx`. So the failure sat on the
  path the documentation recommends: the field is optional. The fallback no
  longer names the tool, and a test keeps the brand out, because the failure is
  invisible in review and only appears against the live API.

  The refusal itself names neither of the two fields it covers, which is what
  made this cost a session to find. It is now answered with both values that
  were sent, so which one carries a brand is visible at a glance. Nothing is
  refused locally, and the rule is why: `testenv/rbxapikey.example.toml` already
  recorded it as `rbx` or `roblox` glued to an API or commerce term, which is a
  judgement rather than a substring. Every approximation of it rejects text
  Roblox accepts, and nobody debugs a check that fires wrongly.

- **`rbx check --env <typo>` reported drift on an env that does not exist.**
  A named env was taken at its word without ever reading `rbxplace.toml`, so
  `--env prd` answered `! shop/lockfile [prd] 1 to create, 0 to update: run
  \`rbx shop sync\``: a confident, actionable-looking row about nothing, naming
  a `sync` that could not work. In CI that is indistinguishable from real drift.
  The name is now checked against the file and refused with the available envs
  listed, the same wording every other command uses.

  Only when the file loads. A project with no `rbxplace.toml` is one `check`
  still has useful things to say about, and a file that does not parse is one
  failing row from `tools::env` beside every other tool's findings rather than
  an abort that collapses the whole run to a raw TOML message.

- **`rbx config sync` no longer discards a draft somebody staged in the
  Creator Hub.** Roblox documents `previousDraftHash` on `draft:overwrite` as
  optimistic concurrency: the request fails when the hash does not match the
  server's current draft. `overwrite_draft` took the parameter and
  `sync_and_publish` passed `None`, so the check was threaded through the code
  and hardcoded off. A staged draft was overwritten in silence, and it was gone
  before its author could learn it had existed.

  The draft is now read first, its hash travels back with the write, and what
  was replaced is named on the way past. Not a refusal: pipelines legitimately
  overwrite, and a hard stop would break them. The extra request is the point
  of the change rather than a cost of it.

- **The documented Configs limits are checked before the publish, not by
  Roblox.** 100 entries per repository and 256 characters per key. The 101st
  key failed as a 400 from inside a deploy, naming neither the key nor the
  limit. `sync --dry-run` enforces them too, because a dry run reporting a
  clean plan for a publish that cannot happen is the wrong answer. Key length
  counts characters rather than bytes, since the guide says "256 characters"
  and a byte count would refuse 200 accented characters Roblox accepts.

- **A config publish no longer clears the repository's conditional rules.**
  The Configs API's `draft:overwrite` treats an omitted `conditionalRules` as
  an instruction: "when omitted on overwrite, all published conditional rules
  are cleared". This tool never sent the property, so the first `rbx config
  sync` against a repository carrying conditional rules deleted every one of
  them, silently, with nothing about it in the replaced-draft report the
  command prints. An entry still referencing a deleted conditional then made
  the request fail with an opaque 4xx, which reads as a bad payload rather
  than as a rule that is gone.

  The rules are now restated from the draft when it stages any, and from the
  published configuration when it does not. That layering is the API's own,
  stated on the `PATCH` side of the same field, and the second half is what
  matters in practice: a first sync usually meets a repository with published
  rules and no draft at all, so echoing the draft alone would have left the
  loss exactly where it was. Rules travel as opaque JSON, because on overwrite
  a property this tool cannot name is a rule it would delete.

- **`rbx config rollback` addresses the documented path.** It built
  `.../revisions/{id}:restore`, a custom-method form that appears nowhere
  under `creator-configs` in Roblox's OpenAPI document, which describes
  `POST .../revisions/{revisionId}/restore`. The only `:restore` in the whole
  document belongs to the Assets API. The test asserted the tool's own
  spelling straight back at it, which is why a wrong URL stayed green.

## [0.4.0]

### Added

- **`rbx secret`**: the universe secrets store `HttpService:GetSecret` reads
  from: `list`, `set`, `delete`, and `public-key`. Until now the only way to
  put a credential in front of a running experience was the Creator Dashboard,
  by hand, one universe at a time, which is how staging ends up still holding
  last quarter's key.

  Writes are encrypted **before they are sent**, because Roblox does not accept
  a secret in the clear even over TLS: the value is sealed with a LibSodium
  sealed box against the universe's own public key, so the ciphertext cannot be
  opened by anything, including the process that produced it. That is what
  makes `printenv API_TOKEN | rbx secret set api_token --stdin --domain
  api.example.com --apply` safe to run from CI.

  There is deliberately no `rbx secret get`. Roblox never sends stored content
  back, a listing carries metadata only, and no document this command emits has
  a field a secret value could go in.

  `set` requires `--domain <pattern>` or `--no-domain` on every write, with no
  default for either. A secret with no domain cannot be attached to an outgoing
  request at all (right for a signing key, silent breakage for an API token)
  and since a `set` replaces the whole secret, an unstated domain would be a
  cleared one.

## [0.3.0]

### Added

- **`rbx open <file.rbxl>`**: open a place file from disk, by extension
  (`.rbxl` / `.rbxlx`) or explicitly with `--file`. An env is still an env: a
  folder holding a file named after one does not change what the name means.
- **`rbx open` works under WSL.** It used to call `xdg-open`, which cannot
  reach a Studio that lives on the Windows side, so the command did nothing at
  all there. WSL is now detected and the target crosses to the Windows host.
  The gap was pointed out by ROpen 1.3.2, which fixed the same one in Luau; the
  implementation here is independent.
- **`rbx open --new`**: open a new, empty place, the way Studio's own "New
  Experience" button does. `--new` lists Roblox's templates and asks; `--baseplate`
  takes the stock one without a picker or a network call; `--template <place-id>`
  names one outright. Nothing is created on Roblox: Studio fetches the template's
  content and then unbinds the session from it, so the first save to Roblox is
  what creates the experience. `rbx init create-universe` remains the way to create one
  outright.

### Fixed

- **`rbx ban list` honours `--limit`.** It stopped fetching once it held
  `--limit` rows but never trimmed to them, so with the page size nailed to
  100, `--limit 5` answered with up to 100 rows under a JSON document claiming
  `limit: 5, count: 100, limit_reached: true`: three fields contradicting each
  other, and the ones a script reads. The walk also refused to end on an empty
  page that still carried a token, which could spin.
- **`h2` 0.4.16**, for RUSTSEC-2026-0258: unbounded queuing of empty DATA
  frames. `rbx` is a client, so reaching it takes a hostile host, but a
  permanently red advisory check is a check nobody reads.

### Changed

- **The vendored Roblox OpenAPI document and scope catalog** are refreshed to
  the 2026-08-20 upstream commit.
- **Every CI job declares `timeout-minutes`.** Without it GitHub allows 360
  minutes, so one hung job cost six hours of runner time.

## [0.2.0]

### Added

- **`rbx env rm <name>`**: take an env out of every file that mentions it:
  the block in `rbxplace.toml`, every overlay and lockfile section keyed by it,
  and the generated per-env module. Not called `destroy`, because Roblox does
  not let a tool keep that promise: a game pass cannot be deleted, only taken
  off sale.
- **`rbx data ordered`**: the leaderboard resource, with `list`, `get`, `set`,
  `increment` and `delete`. Ordering and `--min` / `--max` filtering happen on
  Roblox rather than after the fact.
- **Avatar rules, third-party permissions, paid access and genre** in
  `rbxmeta.toml`: `game.avatar` (type, animation, collision, joint
  positioning, min and max scales, asset overrides),
  `game.permissions`, `game.paid_access` and `game.genre`. Plus
  `game.engine_avatar_settings`, an opaque passthrough for the modern avatar
  document, and `schemas/rbxavatar.schema.json` to check that document in an
  editor.
- **`rbx shop` refuses to create a resource whose name Roblox already has.**
  The guard against a lockfile that was never committed: without it a second
  `sync` mints a duplicate game pass, which cannot then be deleted.
- **Disabled and not-for-sale resources are annotated** in the generated shop
  module rather than emitted as though they were live.
- **A static `x86_64-unknown-linux-musl` binary** in every release, for the
  distributions the glibc build refuses to start on. The release fails rather
  than publishes if that artifact comes out dynamically linked.
- **A supply-chain workflow** running `cargo-deny` (advisories, bans, licenses,
  sources) on pull requests and weekly, so an advisory published against a
  version already in `Cargo.lock` is not waited on until somebody edits a
  manifest.
- **An MSRV job pinned to 1.88**, which is what makes `rust-version` in the
  manifest a checked claim rather than a comment.

### Changed

- **TLS is now rustls.** `reqwest`'s default `native-tls` links `openssl-sys`
  dynamically on Linux, so the published binary needed the exact `libssl.so.3`
  the runner had, on top of its glibc. The system trust store is still read, so
  a corporate proxy's CA keeps working.
- **Every `cargo` invocation in CI and release passes `--locked`**, so the
  dependency graph the tests exercise and `cargo-deny` audits is the graph the
  released binary is built from.
- **`rbx open --universe-id` resolves the place** instead of being accepted and
  ignored.

### Fixed

- **`rbxmeta.toml` swallowed unknown keys in silence.** A config full of new
  keys got "everything is in sync". Unrecognised keys are now reported with
  their full path. Two internally-tagged tables remain a documented blind spot,
  pinned by a test.
- **The universe config read was broken by an asymmetry in Roblox's own API**:
  the v1 read answers with enum *names* (`"MorphToR15"`) while the v2 write
  takes integers. Both spellings are accepted now.
- **`meta pull` could overwrite the lockfile with confident nulls** for fields
  no read returns. What a read cannot confirm is now carried over from the
  previous lockfile by construction rather than by remembering to.
- **`servers list` and the memorystore commands changed page size mid-walk**,
  which Roblox's own page-token rule forbids, and ignored `--limit`:
  `--limit 150` returned 200 rows.
- **`meta sync` would write the avatar settings twice, in two shapes.**
  `engineAvatarSettings` restates the legacy avatar fields rather than
  extending them, and neither side can be read back, so the contradiction only
  surfaced when Studio next opened the place. Sending both is now refused.
- **`env rm` skipped three of the files it promised to clear**, including
  `rbxapikey.toml`, where a leftover env name makes the next `rbx apikey` run
  fail outright.
- **Windows builds overflowed the 1 MB main-thread stack**, so a debug binary
  could not print `--version`.
- **Scopes named in the documentation were invented.** `universe.image:read` is
  not a scope type and `legacy-universe.badge:read` has no `read` operation, so
  a key declared from the docs was refused. A test now checks every scope the
  prose names against the catalog.
- **A `?` in a resource name crashed `shop pull` on Windows.** The filename
  sanitiser moved to `rbx_core::fs_name` where every writer reaches it.
- **`apikey create` names the account it is about to mint a key on**, which is
  not always the one the reader pictured.

## [0.1.0]

First release.

`rbx` is one binary covering two kinds of work against Roblox Open Cloud, which
share an environment model and nothing else. One `rbxplace.toml` maps env names
to universes and places, and every command resolves `--env` through it.

### Declarative

State you write into a TOML file and commit, reconciled against Roblox.
Diffable, reviewable, safe on every push.

- **`init`**: create a group, a universe, places, and record their ids.
- **`import`**: adopt a universe that already exists: every config and
  lockfile written from what is live, in one pass, so that `check` is green
  immediately after with nothing in between.
- **`env`**: read `rbxplace.toml`, print one id for a script, generate a Luau,
  Lua, JSON or TypeScript module so game code branches on env instead of
  hardcoding ids.
- **`apikey`**: declare Open Cloud keys and scopes in `rbxapikey.toml`, create
  and rotate them, and see every key the account holds rather than only the
  ones this project made. `readonly = true` refuses a write scope at load.
- **`doctor`**: prove the loaded key works with one real read.
- **`check`** / **`status`**: every configured tool's check in one pass, one
  exit code for CI; the same engine rendered for a person.
- **`place`**: upload, download, promote between envs, roll back.
- **`meta`**: universe and place metadata, including the fields Open Cloud
  does not expose.
- **`config`**: the live in-experience config, with revisions and rollback.
- **`shop`**: game passes, badges and developer products, with typed Luau
  codegen and a `--check` that proves the committed module was not hand-edited.

### Operational

State that only exists while the game is running, which no TOML file can
describe. Dry run by default, `--apply` to write, `--env all` refused.

- **`servers`**: servers up now, how the stopped ones ended, and what a
  crashed one logged.
- **`analytics`**: players, retention, revenue per payer; CSV for charting
  elsewhere.
- **`ban`**: inspect and change player restrictions.
- **`restart`**: forecast how many players a rolling restart would disconnect,
  then launch it.
- **`data`**: read, overwrite, copy and recover one data store entry, with a
  local backup written before every write.
- **`memorystore`**: cache values servers read through `MemoryStoreService`.
- **`message`**: push a MessagingService message to every running server.
- **`ads`**: launch and steer ad campaigns.
- **`probe`**: a raw authenticated request to any Open Cloud path.

### Local

- **`open`**: launch Studio at a place, by name or by id.
- **`download`**: fetch an asset by id.
- **`completions`**: shell completions that read your `rbxplace.toml` at TAB
  time, so a new env completes without regenerating anything.

### Credentials

Open Cloud API keys everywhere Roblox offers the endpoint. The
`.ROBLOSECURITY` cookie only where it does not, never as a fallback for a
rejected key, and never on a command that acts on live players. Studio
auto-detection is opt-in, announces itself, and is refused outright where there
is nobody to ask. Cookie-authenticated writes name the account they will act
as. The cookie is never written to disk. See `docs/cookie.md`.

### Machine-readable output

`--json` on the reads writes one document to stdout and nothing else, with
documented field names and a `schema_version`. Ids are strings, prices are
numbers, and an optional field is absent rather than null.

[Unreleased]: https://github.com/rbx-forge/rbx-deploy/compare/v0.22.2...HEAD
[0.22.2]: https://github.com/rbx-forge/rbx-deploy/compare/v0.22.1...v0.22.2
[0.22.1]: https://github.com/rbx-forge/rbx-deploy/compare/v0.22.0...v0.22.1
[0.22.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.21.1...v0.22.0
[0.21.1]: https://github.com/rbx-forge/rbx-deploy/compare/v0.21.0...v0.21.1
[0.21.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.20.1...v0.21.0
[0.20.1]: https://github.com/rbx-forge/rbx-deploy/compare/v0.20.0...v0.20.1
[0.20.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/rbx-forge/rbx-deploy/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/rbx-forge/rbx-deploy/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/rbx-forge/rbx-deploy/releases/tag/v0.2.0
[0.1.0]: https://github.com/rbx-forge/rbx-deploy/releases/tag/v0.1.0
