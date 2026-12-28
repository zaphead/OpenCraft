# OpenCraft

A voxel sandbox engine in Rust: infinite cubic-chunk worlds, voxel editing,
flood-fill lighting, and a client/server split built for multiplayer from day
one. Custom renderer on wgpu (Metal on macOS).

## Run

```bash
cargo run --release              # title screen
cargo run --release -- --new     # straight into a fresh world
cargo run --release -- --continue  # straight into the last world you played
```

Useful flags (`--help` for all):

| Flag | |
|---|---|
| `--new` | skip the menus: create a uniquely named world and jump in |
| `--continue` | skip the menus: open the most recently played world (or create one) |
| `--world <name>` | open or create `worlds/<name>` |
| `--world-dir <path>` | open or create a world in an explicit folder |
| `--seed <number or text>` | seed for a newly created world |
| `--mode <survival\|creative>` | game mode for a newly created world (default survival) |
| `--exec "<command>"` | run a command once joined, repeatable (`--exec "time set midnight"`) |
| `--data-dir <path>` | settings/worlds/screenshots folder (default `~/Library/Application Support/OpenCraft`) |
| `--view`, `--view-vertical`, `--fov`, `--sensitivity`, `--brightness`, `--name`, `--no-vsync` | override settings for this run |
| `--screenshot <png>` | capture once ready (world meshed, or menu drawn), then exit |

### Controls (defaults, rebindable in Settings → Controls)

| | |
|---|---|
| WASD, Space | move, jump (creative: double-tap Space or press F to fly) |
| Left Shift / Left Ctrl | sprint / sneak (fly down) |
| Left / right / middle click | break (hold in survival) / place or use / pick block |
| E | inventory and 2×2 crafting (creative: item palette) |
| Q | drop one of the held item (Ctrl+Q: the whole stack) |
| 1–9, wheel | hotbar (wheel sets speed in spectator) |
| T, / | chat, command bar |
| V | toggle spectator (noclip flight) |
| Tab | player list |
| F1 / F2 / F3 / F11 | hide HUD / screenshot / debug overlay / fullscreen |
| Esc | close console or menu, else open the game menu |

### Commands

Type `/` to open the command bar. Suggestions appear as you type: Tab
completes and cycles (Shift+Tab goes back), ↑/↓ pick a suggestion or walk
history, and clicking a suggestion applies it. Coordinates accept `~`
(relative). When you're looking at a block, coordinate suggestions offer
its position.

`help [command]`, `tp <x y z | player>`, `spawn`, `setspawn`,
`time set <day|noon|sunset|night|midnight|ticks>`, `time add <ticks>`,
`time query`, `gamemode <survival|creative|spectator>` (`gm`), `spectator`,
`give <item> [count]`, `clear`,
`setblock <x y z> <block>`, `fill <x1 y1 z1> <x2 y2 z2> <block>`, `seed`,
`say <message>`, `list`, `save`.

The grammar is one tree in `oc-protocol/src/commands.rs`: the server parses
it and the client completes from it. A new command is one `CommandDef` in
that file plus a match arm in `oc-server/src/commands.rs`.

### Settings

Settings are stored as `settings.json` in the data folder and saved when you
leave the settings screens. Unknown or missing fields fall back to
defaults, and an unreadable file is kept as `settings.json.bad`. Brightness
goes from 0 (true darkness) to 1 (night and caves stay navigable). It
lifts the light curve in the world shader and leaves full daylight
unchanged.

## Gameplay

- **Modes**: survival (default for new worlds), creative (instant breaking,
  flight, infinite item palette) and spectator (noclip, no interaction).
- **Mining**: each block has a hardness and a preferred tool (pickaxe, axe,
  shovel). Hold to break; a crack overlay shows progress and chips fly.
  Stone-like blocks need a pickaxe to drop anything. The server checks
  the timing, so a fast client can't skip it.
- **Items**: broken blocks drop floating items that you pick up by walking
  over them. They merge, persist in the save, and despawn after 5 minutes.
- **Crafting**: 2×2 in the inventory, 3×3 at a crafting table (right-click
  it). Recipes live in `oc-core/src/recipe.rs`: log → 4 planks, 2 planks
  → 4 sticks, 2×2 planks → crafting table, and wooden and stone pickaxe,
  axe and shovel.
- **Inventory screen**: click and right-click to move or split stacks;
  shift-click for quick transfer; double-click to collect matching items;
  drag to spread; 1–9 over a slot to swap with the hotbar.

## Layout

```
crates/
  oc-core      shared, engine-agnostic simulation
               coords, block registry, palette-compressed chunk storage,
               chunk codec, lighting, deterministic physics, raycast
  oc-worldgen  deterministic terrain: continents, mountains, caves, trees
  oc-protocol  client/server messages, in-process transport, wire encoding
  oc-server    authoritative server: chunk jobs, streaming, edits,
               region-file persistence, autosave
  oc-client    the `opencraft` binary: window, renderer, mesher, prediction,
               menus (menu.rs on the gui.rs widgets), console, settings
```

The singleplayer client starts an `oc-server` in-process and talks to it over
a channel `Connection`. Every message already has a wire encoding
(`oc_protocol::wire`, postcard + length framing), so a network transport
is a new `Connection` impl, not a redesign.

### World

- Chunks are 32³ and unbounded in all three axes. Storage is a palette
  (1/2/4/8/16-bit) or a single uniform block; air and solid stone cost a few bytes.
- Columns (32×32) carry a heightmap of the highest light-blocking block.
  The server owns it and sends it before any chunk in the column; sky light
  derives from it.
- Lighting: 4-bit sky and block light, BFS with removal and add phases
  across chunk borders. New chunks are lit on worker threads
  (`light::compute_internal`) and stitched to neighbours on the main thread.

### Server

- Runs at 20 TPS. Generation and disk loads run on a rayon pool. Chunks
  stream nearest-first as soon as jobs finish, independent of the tick.
- Inputs are validated: rate-limited to real time, edits checked for reach
  and loaded terrain.
- Saves go to region files: 8³ chunks per file, copy-on-write sectors,
  CRC-checked. Only edited chunks are written; untouched terrain is
  regenerated from the seed. A `session.lock` file prevents two
  processes opening one world.

### Client

- Physics runs at a fixed 60 Hz. The client predicts locally with the same
  `oc_core::physics::step` the server uses, then reconciles against
  acknowledged inputs and replays any it has sent since.
- Block edits apply immediately and are reconciled by sequence number when
  the server's `EditAck` arrives.
- The greedy mesher (per-vertex AO plus smooth lighting) runs on worker
  threads. Each quad packs into 12 bytes. Vertices are pulled from GPU
  storage-buffer pages and drawn with one `multi_draw_indexed_indirect`
  per page and pass.
- Rendering uses reverse-Z with an infinite far plane and camera-relative
  coordinates (f64 world positions, so there is no precision loss far from
  the origin). Culling is per chunk (frustum) and per face direction.

## Performance (M1 Pro, release)

| | |
|---|---|
| Terrain generation | ~0.4 ms / chunk / thread |
| Chunk lighting | ~0.03 ms / chunk |
| Meshing | ~0.4 ms / non-empty chunk / thread, ~2k quads |
| Full 12×4 view (3,969 chunks) from a fresh world | ~1.5–2 s, including window and GPU init |
| Frame rate | display-capped (120 fps ProMotion), ~0.8–1.2M quads visible |

```bash
cargo test --workspace --release                       # everything, incl. a headless client↔server test
cargo test -p oc-client --release -- --ignored --nocapture pipeline_throughput   # gen/light/mesh benchmark
```

## Extending

- **Blocks**: add a `BlockDef` in `oc-core/src/block.rs` (with hardness, tool
  and drops), an item in `oc-core/src/item.rs`, and a texture in
  `oc-client/src/render/textures.rs`. Saves store block names, so ids
  can be reordered.
- **Messages**: add variants to `ClientMsg` / `ServerMsg`. The wire roundtrip
  test covers every variant, so extend it alongside.
- **Generation**: `oc-worldgen` must stay deterministic per `(seed, chunk)`.
  Bump `GENERATOR_VERSION` when its output changes.
