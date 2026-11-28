# Changelog

Every notable change to Swifty Home, newest first. Versions follow
[Semantic Versioning](https://semver.org/). Within API v1, nothing is removed or
renamed; a deprecated field or route is marked here, in the OpenAPI document and
with a `Deprecation` header for at least two minor releases.

## 0.1.0 (unreleased)

The first public release. Swifty Home grew out of a private hub, glimdock-home;
this is that hub, rebuilt around plugins and made ready for any house.

### Added

- **Sharing with one person or one display.** On top of each device's level for
  everyone, the owner can give one family member, or one paired wall display, a level of
  their own, wider or narrower: under **More → Sharing** (pick a person or display at the
  top) or in each person's menu on the device's page
  (`PUT /api/v1/devices/{target}/sharing/{person}`, `GET /api/v1/sharing/people`; the
  owner's `GET /api/v1/devices` lists `sharing_by_person`). Each paired display is a person
  of its own, so a board that pairs one display per profile can give each profile
  different devices. Without a level of their own, everyone has exactly what they had.
  The policy is now always asked about a person, not a role, so the device list, the
  state, the catalog, events, Swifty's offers, rooms, scenes and every action route
  follow it alike. A level goes when the person is removed or the display revoked, and
  each change is audited as `device.sharing` with the person. Database version 9 adds
  the `person_sharing` table and nothing else. API 1.4.
- **A plugin's own action with a tap, shared in full.** An action a plugin asks the
  passkey for, and that the hub's floors would let run with a tap (not on a computer, a
  host or a router), can be set to a tap to confirm on one integration: the critical
  action `plugin.action_confirm` (`{"action": "pve-mode.switch", "confirm": "tap"}`, or
  `"passkey"` to go back), on the integration's page under **Actions of its own**. A
  person's own level can then be `full`: control, and the integration's own actions
  that need no passkey. So the owner can let one wall display switch the Proxmox host's
  mode, each time with prepare and a second tap, while every other display and every
  other passkey action stays as it was. `full` is only given person by person, and only
  for a device with such an action. The instance list shows each plugin action's
  `confirm` and `can_tap`. Database version 10 adds `action_taps` and lets
  `person_sharing` hold `full`. API 1.5.
- **White lights.** `light.white` (`kelvin` 2200 to 6500, neutral 4000 when left out)
  puts a light that shows colour back to white: Hue uses its white mode (`ct`), or no
  saturation on a light with colour only, and WiZ its `temp`. It takes the same lights as
  `light.hue` and follows the same family and display sharing. `lights.brightness` and
  `room.brightness` take an optional `kelvin` that also turns coloured lights white. A
  house scene with a `kelvin` is a white scene: every light goes back to white at its
  level, so applying it undoes any colour; Evening (2700 K), Focus (4000 K) and Movie
  (2200 K) are white unless their level was changed. A room scene saves a white light as
  white. Voice, the web app and Swifty say "warm white", "white" and "cool white" as
  2700, 4000 and 6500 K instead of a hue. Plugin API: `Op::LightWhite` and
  `Op::LightSetWhite`. Database version 8 adds `scenes.kelvin`. API 1.3.
- **Sharing, device by device.** The owner chooses what family members and wall
  displays may use, per device: hidden, see or control, under **More → Sharing** or on
  the device's page (`PUT /api/v1/devices/{target}/sharing`; the owner's
  `GET /api/v1/devices` lists `sharing` and `sharing_default`). Sockets and air
  conditioners shared with control show up on a paired display with their controls.
  Control never reaches an action that needs a passkey step-up or one a plugin added.
  Without a choice every device keeps its class's default, so nothing changes until the
  owner shares something. The site file carries it as `sharing` under `[[device]]`,
  `swifty device list` shows it, and each change is audited as `device.sharing`.
  Database version 7 adds the `device_sharing` table and nothing else. API 1.2.
- **Machines on Home.** The `glimdock` plugin takes an optional `nodes` list: each
  machine a collector reports for (its own, remote collectors, agents such as a router
  or a UPS) becomes a read-only device, read with `?node=<id>`. Home shows each with
  what runs on it, what hangs off it and its mode, and each has a page with its
  readings, energy, guests, network ports or battery. A node row's `host` ties it to
  the Proxmox host, whose page then shows that machine's own threads, memory and energy
  instead of the collector's. The hub keeps an energy cost ledger for every telemetry
  device, so each machine has its own cost.
- **Proxmox mode** (`pve-mode`): read a Proxmox host's Default or AI mode and switch it,
  through a local mode adapter, as a critical action. A switch that restarts the hub's
  own VM is followed until the host reports the mode asked for. The adapter is at
  `http://127.0.0.1:8795` unless the optional `url` names another loopback address.
- **Remove a machine.** An approved VM's page has a passkey-protected
  `machine.remove` button that takes it off the hub.

- **Wall displays.** A screen that can only make plain HTTPS requests pairs with a
  one-time code from the critical action `display.pair` and polls with a revocable
  bearer token (`POST /api/v1/auth/display/exchange`, `GET /api/v1/displays`,
  `DELETE /api/v1/displays/{id}`). It acts as a family member of its own, reaches only
  the routes that read the house and run actions, never runs a tier 3 action, and is
  audited by name. API 1.1: `meta.auth` lists `display`, and `GET /me` has `via`.
- **Plugins.** Every integration is its own crate behind one typed contract,
  `swifty-plugin-api` (plugin API 1), compiled into the binary: `wiz`, `hue`,
  `sonos`, `webos`, `tuya`, `toshiba`, `petkit`, `moonraker`, `proxmox`, `plex`,
  `camera`, `glimdock`, and `mock` for the demo home.
- **Guided setup** for every plugin, the same steps in the web app's new
  Integrations and Setup pages and in `swifty plugin add`: Hue pairing with the link
  button, LG TV pairing with the on-screen prompt, WiZ discovery, the Tuya local-key
  lookup, Proxmox token instructions and VM approval. They replace the old
  hand-edited files and helper scripts.
- **Devices by capability.** A device has a class and capabilities, and the catalog,
  policy, voice, Swifty and the app work from those. Plugins can declare custom
  actions; the hub applies tier floors to them.
- **The `swifty` command line**: `init` with an optional demo home, `doctor`,
  `go-live` and `go-dry`, `plugin list|info|add|setup|remove|secret set|new`,
  `device list`, `config check|show|export|import`, `backup`, `migrate`,
  `audit verify`, `openapi`, `version`.
- **Configuration version 2** (`swifty.toml`), a secret store for credentials, and a
  site file for the description of one house.
- **API v1** under `/api/v1`, with `GET /api/v1/meta`, an OpenAPI document, the
  `X-Swifty-Api` header and a Server-Sent Events stream at `/api/v1/events`.
- **Packaging**: static Linux binaries for x86_64 and aarch64, an install script with
  signed checksums, hardened systemd units with a nightly backup timer, a Docker
  image, and Caddy and nginx recipes.
- **A plugin developer kit**: generated reference, a template, the conformance
  suite, and a prompt for coding assistants.
- **`swifty migrate`**, which moves a glimdock-home install over in one command and
  leaves the old one untouched.
- **Threads by computer, memory by computer, energy and its cost** on the host's page.
  From a Glimdock node's snapshot, the load on each thread is grouped by the computer
  pinned to it (and the performance and efficiency threads are named), the host's memory
  is split by computer, and the energy counter shows with its cost at the owner's
  electricity tariff: one price, or a day and a night price with the night hours (and
  other hours in summer time, if the supplier moves them), each minute charged at its own
  price. The hub keeps a cost ledger per telemetry device in the database (schema 5, added
  to an existing database when the hub starts; nothing in it is changed). New routes
  `GET /api/v1/energy` and `PUT /api/v1/energy/tariff`, owner only; the new audit action
  is `energy.tariff`.

### Changed

- The web app is split into ES modules with no build step, under a stricter content
  security policy, and chooses each card and control from a device's class and
  capabilities.
- Action ids are generic: `bulb.*` became `light.*` and `sonos.*` became
  `speaker.*`. The old ids are still accepted as aliases for the life of API v1, and
  old audit rows keep them.
- State kinds `bulb`, `hue` and `plex` became `light`, `bridge` and `service`.
- The session cookie is `__Host-swifty-session`. Upgrading ends open sessions once;
  passkeys keep working.
- The speech service is `swifty-speech` (Windows service `SwiftySpeech`), with its
  own default port, 8791.

### Removed

- The unversioned `/api/*` routes. Everything is under `/api/v1/*`.
- Everything that described one particular house: device names, VM descriptions,
  fixed machine lists and hardware names left the code. They now come from the
  database and the site file.
