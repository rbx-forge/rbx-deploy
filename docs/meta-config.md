# rbx meta: configuration

Every table `rbxmeta.toml` accepts. The commands are on [rbx meta](meta.md).

`[experience]` is only read without `--env`; with it, ids come from `rbxplace.toml`. `[envs.<name>]` overrides `[game]` and `[media]` for one env. Fields marked **cookie** need a [session cookie](cookie.md) to write; the rest go through Open Cloud with the API key.

```toml
[experience]                 # only without --env
universe_id = 123456789
place_id = 987654321         # the root place

[game]
name = "My Awesome Game"
description = "A really fun multiplayer game."
server_size = 50
voice_chat = false
visibility = "public"        # key; "limited" needs the cookie
studio_access_to_apis_allowed = true   # cookie
mesh_and_image_apis_allowed = true     # cookie
beta_mode = false                      # cookie

[game.private_server]
price = 100                  # omit the table to disable private servers

[game.devices]
desktop = true
mobile = true
console = false

[game.social_links.discord]
title = "Join our Discord"
url = "https://discord.gg/example"

[media]
icon = "assets/icon.png"
thumbnails = ["assets/thumb1.png", "assets/thumb2.png"]

[envs.dev]
visibility = "private"
```

## `[experience]`

| Field | Type | Description |
| --- | --- | --- |
| `universe_id` | integer | The universe |
| `place_id` | integer | The root place, where `name`, `description` and `server_size` are written |

## `[game]`

| Field | Type | Write | Description |
| --- | --- | --- | --- |
| `name` | string | key | Display name |
| `description` | string | key | Description |
| `server_size` | integer | key | Max players per server |
| `voice_chat` | bool | key | In-experience voice chat |
| `visibility` | string | key, cookie for `limited` | `"public"`, `"limited"` or `"private"`. See [Visibility and audience](#visibility-and-audience) |
| `audience` | string[] | cookie | With `limited` only: `"playtesters"`, `"friends"` (Community Members on a group experience), or both |
| `allow_copying` | bool | cookie | The "copy this place" button. Not a protection |
| `studio_access_to_apis_allowed` | bool | cookie | Studio scripts may call data stores and Open Cloud |
| `mesh_and_image_apis_allowed` | bool | cookie | "Allow Mesh / Image APIs": `EditableMesh` and `EditableImage` work in the published experience. Roblox accepts it only from an owner who is 13+ and ID verified |
| `beta_mode` | bool | cookie | Experience Beta: hidden from Home recommendations |
| `genre` | string | cookie | Legacy genre: `all`, `tutorial`, `scary`, `town_and_city`, `war`, `funny`, `fantasy`, `adventure`, `sci_fi`, `pirate`, `fps`, `rpg`, `sports`, `ninja`, `wild_west` |
| `engine_avatar_settings` | path | cookie | A `.toml` or `.json` avatar document. See [below](#gameengine_avatar_settings) |

## `[game.private_server]`

| Field | Type | Description |
| --- | --- | --- |
| `price` | integer | Robux. `0` is free, paid starts at `10`; `1` to `9` is refused. Paid needs `visibility = "public"` |

Omit the table to disable private servers.

## `[game.devices]`

`desktop`, `mobile`, `tablet`, `console`, `vr`: booleans. An omitted device is left as it is.

## `[game.social_links.<platform>]`

`title` and `url`, both required. Platforms: `facebook`, `twitter`, `youtube`, `twitch`, `discord`, `roblox_group`, `guilded`. Omitting a platform removes its link.

## `[game.server_fill]`

Cookie.

| Field | Type | Description |
| --- | --- | --- |
| `mode` | string | `"automatic"`, `"empty"` or `"custom"` |
| `reserved_slots` | integer | Slots kept free per server, with `custom` only |

## `[game.paid_access]`

Cookie. Omit the table to leave paid access alone; `mode = "free"` turns it off.

| Field | Type | Description |
| --- | --- | --- |
| `mode` | string | `"free"` or `"paid"` |
| `price` | integer | Robux, with `paid` only |

## `[game.permissions]`

Cookie, [write-only](#write-only-fields). **All four fields are required**: Roblox takes the object whole.

| Field | Description |
| --- | --- |
| `third_party_teleport` | Other experiences may teleport players in |
| `third_party_asset` | This experience may load assets it does not own |
| `third_party_purchase` | This experience may prompt other creators' products |
| `client_teleport` | Client-initiated teleports are allowed |

## `[game.avatar]`

Cookie.

| Field | Values |
| --- | --- |
| `type` | `r6`, `r15`, `player_choice` |
| `animation` | `standard`, `player_choice` |
| `collision` | `inner_box`, `outer_box` |
| `joint_positioning` | `standard`, `artist_intent` |

## `[game.avatar.min_scale]` / `[game.avatar.max_scale]`

Cookie, write-only. **All five fields are required in each**: `height`, `width`, `head`, `body_type` (0 to 1), `proportion` (0 to 1).

!!! warning "Not yet sent to Roblox"
    Roblox's model has a sixth field, `depth`, which this does not send, following Mantle's long use of the same five. Nothing here has sent this object to a live experience yet. If avatars come back squashed after a sync, look here first.

## `[game.avatar.asset_overrides]`

Cookie, write-only. **All ten slots are required**, since Roblox replaces the whole list: `face`, `head`, `torso`, `left_arm`, `right_arm`, `left_leg`, `right_leg`, `t_shirt`, `shirt`, `pants`. Each is an asset id, which forces that asset, or `"player_choice"`.

```toml
[game.avatar.asset_overrides]
face = "player_choice"
head = "player_choice"
torso = "player_choice"
left_arm = "player_choice"
right_arm = "player_choice"
left_leg = "player_choice"
right_leg = "player_choice"
t_shirt = "player_choice"
shirt = "player_choice"
pants = 12345678
```

## `game.engine_avatar_settings`

Cookie, write-only. A path, relative to `rbxmeta.toml`, to a TOML or JSON file holding Roblox's modern avatar rules. The file is parsed, hashed and sent as is: `rbx` does not model its content, because Roblox marks the field experimental and publishes no schema for it.

```toml
# avatar-settings.toml
version = 1

[AvatarRules]
AvatarType = 1

[AvatarCollisionRules]
CollisionMode = 1
SingleColliderSize = [2, 3, 1]
```

!!! warning "Nothing confirms it took effect"
    Roblox accepts any content and returns nothing to compare against, and the result does not show in the Creator Hub. Keep the document small and check in game. `schemas/rbxavatar.schema.json` catches misspelled keys in your editor (see [Editor support](reference/editor-support.md)), and is the only check in the loop.

- **It overlaps the avatar tables.** `AvatarBodyRules` covers the scales and the `Custom*Id` keys cover the asset overrides. A sync that would send both for the same setting is refused, since a contradiction later breaks Studio's avatar settings.
- **`AvatarType` uses different integers** from `[game.avatar] type`: here `0` R6, `1` R15, `2` both.
- An absent key leaves the settings alone; a file containing `{}` clears them.
- Reformatting the file is not a change: the lockfile records a hash of the canonical form.

The most complete public example is [Phoenix-CLI's `ConfigToFile.luau`](https://github.com/PhoenixEntertainment/Phoenix-CLI/blob/main/Test/ConfigToFile.luau).

## `[media]`

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `icon` | path or `false` | | Square PNG icon. `false` removes the icon; absent leaves it as it is on Roblox |
| `thumbnails` | path[] | `[]` | Up to 10 PNGs, in display order |
| `home_thumbnails` | path[] | `[]` | Up to 5 PNGs for the Home Page. See [below](#home-page-thumbnails) |
| `dir` | path | | Where `pull --accept-remote` saves downloaded media |
| `bleed` | bool | `true` | Alpha bleed before upload |
| `language_code` | string | | Write that language's translation instead of the experience's own media. See [below](#own-media-or-a-translation) |

Images are matched by content: renaming or reordering files uploads nothing.

### Own media or a translation

| | `language_code` unset | `language_code = "fr_fr"` |
| --- | --- | --- |
| Writes | the experience's own icon and thumbnails | that language's translation, shown to its players instead |
| Credential | API key, `asset:read` and `asset:write` | API key |

The experience's own icon and thumbnails are the start place's `icon` and `previews` (the `place_id` of the env). `sync` uploads each new image as an asset of the experience's owner, user or group, then sets the icon or writes the whole thumbnail list in one call. Roblox cannot delete an uploaded image: a thumbnail taken off the list stays in the owner's inventory, as it does from the Creator Hub. Players see a new image once moderation approves it.

- `place_id` must be the start place; `sync` refuses before writing anything otherwise, also when it has nothing to write, so a start place moved in the Creator Hub is caught.
- The icon is compared with the image the start place holds. Changed or removed there since the last sync, it is reported and `sync` refuses as for any field changed on Roblox; `--overwrite-newer` sets the recorded image back, without a new upload.
- `icon = false` removes the icon when the start place has one. It applies to the experience's own icon only: an env with `language_code` leaves its translation's icon as it is.
- Each upload is recorded in the lockfile before the call that attaches it, so a run that failed in between reuses the image instead of uploading it again.
- The thumbnail list on Roblox is read before anything is uploaded. Thumbnails there that the lockfile does not know are kept after the declared ones, and a total above 10 is refused, naming them.

The source language cannot be a `language_code`; `sync` refuses it. A translation for a locale the Creator Hub does not list (`en_us`, typically) cannot be removed there, yet is still served in place of the own thumbnails. Delete it with `rbx probe` and a key holding `legacy-universe:manage`:

```text
GET    https://gameinternationalization.roblox.com/v1/game-thumbnails/games/<universe>/images
DELETE /legacy-game-internationalization/v1/game-thumbnails/games/<universe>/language-codes/en_us/images/<id>
```

`sync` reports thumbnails on Roblox that the lockfile does not know (left by an interrupted sync, or added in the Creator Hub) and never deletes them. For the own set, which is written as one list, it keeps them after the declared ones.

### Home Page thumbnails

A separate set, with no language. Roblox serves one image per player through a personalization configuration and keeps statistics per image. A `sync` uploads the new images, waits for moderation, updates the active configuration (which keeps its statistics), then deletes the images it no longer lists. Uses the API key with `universe.thumbnail:read` and `universe.thumbnail:write`; Roblox marks these endpoints experimental. Images set by hand in the Creator Hub are left alone.

## Visibility and audience

| Creator Hub | `rbxmeta.toml` |
| --- | --- |
| Private | `visibility = "private"` |
| Limited, Playtesters | `visibility = "limited"`, `audience = ["playtesters"]` |
| Limited, Friends or Community Members | `visibility = "limited"`, `audience = ["friends"]` |
| Limited, both | `visibility = "limited"`, `audience = ["playtesters", "friends"]` |
| Public | `visibility = "public"` |

`audience` is required with `limited` and refused otherwise. Reading needs no credential, so `pull` gets it without a cookie.

Writing:

- **`public` and `private`** use the API key, with `legacy-universe:manage`: `sync` activates or deactivates the universe on `apis.roblox.com/legacy-develop/v1/universes/<id>/activate` (or `deactivate`). The scope has no universe target, so such a key can switch every universe its owner has. That is still far less than the cookie it replaces.
- **`limited`** keeps the cookie. Its audience is a list on the legacy configuration PATCH, which has no key route, and the switch that goes with it is sent with the same cookie.

Activate and deactivate only switch a universe on and off; they never change its audience. `activate` opens the universe to the audience already stored, so it makes it public only when that audience includes Everyone. Measured on 2026-11-30 on a universe whose audience had been narrowed to Editors in the Creator Hub: `activate` answered `504`, and the universe came back switched on but still open to Editors only. So `sync` reads the audience before switching, and uses the cookie only when the key cannot reach the target:

- **`public` while the audience lacks Everyone** (a universe made private by 0.20.1, or a limited one): with a cookie, `sync` writes Everyone first, then activates with the key. Without one, it refuses before sending anything and names the audience.
- **`private` while Playtesters are listed**: with a cookie, `sync` deactivates with the key, then writes Editors only. Without one, it still switches the universe off, then fails and names Playtesters.

The plan shows these as `visibility (key, audience via cookie)`. Without a cookie, a one-time change of Audience in the Creator Hub has the same effect: after it, the key alone is enough.

`deactivate` leaves the audience alone the same way: measured the same day, it switched a universe off and its audience read back unchanged. So who can play is read from both fields, by `pull`, `check` and `sync` alike:

| Universe | Audience | Reads as |
| --- | --- | --- |
| switched on | includes Everyone | `public` |
| switched on | Playtesters and/or Friends | `limited`, with those |
| switched on | Editors only | `private` |
| switched off | includes Playtesters | `limited`, `["playtesters"]` |
| switched off | anything else, Everyone included | `private` |

Playtesters can join a switched-off universe, and the Creator Hub stores Limited, Playtesters as one; Friends and Everyone cannot. That is why Playtesters left in the audience keep `private` from taking effect: a cookie removes them, or the Creator Hub, or declare `limited` with `audience = ["playtesters"]` if they should keep access.

Roblox has also answered `504` to an `activate` that worked, so `sync` reads the state back after every switch, whatever the call answered, and a state that does not match is an error rather than a success.

The key route rests on a measurement on a test universe ([#89](https://github.com/rbx-forge/rbx-deploy/issues/89)): with its content questionnaire filed, `activate` took it from private to public and `deactivate` took it back. Without the questionnaire, `activate` answers `403` with a message that reads like a missing scope. Open Cloud's own `PATCH /cloud/v2/universes/<id>` accepts `visibility` in its specification, but answered `200` to `PUBLIC` and changed nothing when tried on 2026-11-30, so it is not used.

## Write-only fields

Roblox returns these from no endpoint:

- `game.permissions`
- `game.avatar.min_scale`, `game.avatar.max_scale`
- `game.avatar.asset_overrides`
- `game.engine_avatar_settings`

So `pull` never adopts them, and `check` and `sync` compare them with the lockfile, not with Roblox. A change made in the Creator Hub is not reported as drift; the next `sync` that touches the field overwrites it.

## Cookie-only fields

The API key cannot write these, so a `sync` whose plan touches one needs a cookie, and checks the session before writing anything ([details](cookie.md#before-a-write)). Without a cookie, `pull` and `init` skip them and say so, and `sync` compares them with the lockfile instead of Roblox, except `visibility` and `audience`, which are read without one.

| Field | Roblox feature request for a key route |
| --- | --- |
| `game.visibility = "limited"`, `game.audience` | [Friends-only access](https://devforum.roblox.com/t/friends-only-access-cant-be-managed-in-automated-deployments/4892105) |
| `game.server_fill` | [Server fill](https://devforum.roblox.com/t/a-places-server-fill-settings-cant-be-kept-consistent-across-environments-or-managed-in-automated-deployments/4892162) |
| `game.allow_copying` | [Allow Copying](https://devforum.roblox.com/t/a-places-allow-copying-setting-cant-be-read-or-enforced-in-automated-deployments/4892136) |
| `game.studio_access_to_apis_allowed` | [Studio access to API services](https://devforum.roblox.com/t/enable-studio-access-to-api-services-cant-be-managed-per-environment-in-automated-deployments/4892091) |
| `game.mesh_and_image_apis_allowed` | |
| `game.beta_mode` | |
| `game.genre` | [Experience genre](https://devforum.roblox.com/t/experience-genre-cant-be-kept-consistent-across-environments-or-managed-in-automated-deployments/4892081) |
| `game.avatar.*`, `game.engine_avatar_settings` | [Avatar settings](https://devforum.roblox.com/t/experience-avatar-settings-cant-be-kept-consistent-across-environments-or-managed-in-automated-deployments/4892110) |
| `game.paid_access` | [Paid access](https://devforum.roblox.com/t/paid-access-settings-cant-be-kept-consistent-across-environments-or-managed-in-automated-deployments/4892088) |
| `game.permissions` | [Third-party sales and teleports](https://devforum.roblox.com/t/third-party-sales-and-teleport-permissions-cant-be-managed-in-automated-deployments/4892096) |

To feed the cookie from [Lune](https://lune-org.github.io/) instead of letting `rbx` read Studio:

```sh
echo 'local roblox = require("@lune/roblox"); io.write(roblox.getAuthCookie(true) or "")' > get-cookie.luau
export RBX_COOKIE=$(lune run get-cookie)
```

## Not supported

- Age rating
- `optInRegions` / `optOutRegions`: the only real value is China, and availability there is decided by Roblox moderation, not by a setting
- Passes, badges, products: [rbx shop](shop.md)
