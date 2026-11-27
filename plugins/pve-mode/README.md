# Proxmox mode plugin

`swifty-plugin-pve-mode` reads and switches the mode of a Proxmox host that has two
layouts: **Default**, its usual VMs, and **AI**, where those VMs stop and an AI runtime
gets the host. The switch itself is done by a small **mode adapter** beside the hub; this
plugin only talks to it.

## The device

| | |
| --- | --- |
| Local id | `pve-mode` (also its target hint) |
| Class | `other` |
| Capabilities | the custom action `pve-mode.switch` |
| State | `{ "kind": "custom", "fields": { "mode": "AI" \| "Default" \| "Incomplete", "phase": "...", "runtime_ready": bool } }` |

`pve-mode.switch` takes one parameter, `mode` (`Default` or `AI`). It is critical: it
needs a passkey step-up, and it is confirmed only when the adapter reports the mode
asked for. A switch may restart the VM the hub runs on; the app then keeps reading the
mode until it matches.

## The adapter contract

The adapter listens on `http://127.0.0.1:8795` and checks `Authorization: Bearer <token>`:

| Request | Answer |
| --- | --- |
| `GET /status` | `200` with `{ "mode": "ai" \| "default" \| ..., "phase": "...", "runtime_ready": bool }` |
| `POST /switch/ai`, `POST /switch/default` | `202` once the switch has started |

## Setup

One form: the adapter's token, 64 hexadecimal characters, stored in the secret slot
`token`. The plugin has no other configuration.
