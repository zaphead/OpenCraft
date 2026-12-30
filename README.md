# OpenCraft

A voxel sandbox in Rust: endless floating islands, a thousand blocks above a
dry, stony world. Cubic chunks, voxel editing, coloured
light with ray-traced shadows, and a client/server split built for
multiplayer from day one. Custom renderer on wgpu (Metal on macOS, Vulkan
or DirectX 12 on Windows).

## Download

- **Mac** (Apple Silicon):
  [OpenCraft.dmg](https://github.com/zaphead/OpenCraft/releases/latest/download/OpenCraft.dmg).
  Open it and drag OpenCraft into Applications.
- **Windows** (10 or 11):
  [OpenCraft.exe](https://github.com/zaphead/OpenCraft/releases/latest/download/OpenCraft.exe).
  Put it where you want it and open it. It isn't signed, so Windows may say it
  protected your PC: choose More info, then Run anyway.

The game tells you on its title screen when there's a newer version, and
updates itself if you say so. Every push to `main` makes a release; see
[docs/releasing.md](docs/releasing.md).

## Play together

On the title screen choose Multiplayer. **Host...** opens one of your worlds
to others, in a window that shows the invite to send them, who's on, and the
rules. **Enter an Invite...** joins somebody else's. A server can start when you
log in and updates itself once nobody is on. How to set one up, including
your router: [docs/server.md](docs/server.md).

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
| `--serve <name>` | host a world in a server window; with `--headless`, without a window and with commands from the terminal |
| `--join <invite>` | join a server |
| `--seed <number or text>` | seed for a newly created world |
| `--mode <survival\|creative>` | game mode for a newly created world (default survival) |
| `--exec "<command>"` | run a command once joined, repeatable (`--exec "time set midnight"`) |
| `--data-dir <path>` | settings/worlds/screenshots folder (default `~/Library/Application Support/OpenCraft`, on Windows `%LOCALAPPDATA%\OpenCraft`) |
| `--view`, `--view-vertical`, `--fov`, `--sensitivity`, `--brightness`, `--name`, `--no-vsync`, `--max-fps <n>` | override settings for this run |
| `--lighting <fast\|fancy>` | lighting preset for this run |
| `--camera <first\|shoulder\|front>` | camera to start in |
| `--screenshot <png>` | capture once ready (world meshed, or menu drawn), then exit; logs frame-time percentiles and GPU pass times |
| `--offscreen <width>x<height>` | (testing) draw a capture at this size without showing a window |
| `--look <yaw,pitch>`, `--hold-forward`, `--exec-late "<seconds>:<command>"` | (testing) start facing a direction in degrees; keep walking forward; run a command that long before the screenshot |

### Controls (defaults, rebindable in Settings → Controls)

| | |
|---|---|
| WASD, Space | move (one-block ledges are stepped up; Settings → Step Up Ledges), jump, climb ropes and ladders, tap again in the air to open a parachute (creative: double-tap Space or press F to fly) |
| Left Shift / Left Ctrl (Left Cmd on a Mac) | sprint / sneak (fly down) |
| Left / right / middle click | break (hold in survival) / place or use / pick block |
| E | inventory and 2×2 crafting (creative: every item, with a search box ready to type in; Esc closes it) |
| C | hold to look closer, anywhere |
| G | field guide; over an item, its page |
| H | shows the controls for what you're doing, and hides them again |
| Q | drop one of the held item (with Ctrl, or Cmd on a Mac: the whole stack) |
| In a balloon | Space lights the fire and puts it out, sneak sinks faster, WASD nudges it along, E opens its cargo, R gets out |
| At a cannon | the mouse aims it, the wheel sets its power by the percent (spin it to go faster), 1–9 set 10 to 90% and 0 sets 100%, WASD moves the ring a block at a time (hold to go faster), hold C or right click to zoom in, hold sneak to look round without turning it, = and - zoom the map in and out, L locks it so that nothing moves it, Space fires it and stops it again, E loads it, R gets out |
| B | looking at a cannon with a cargo bag in it: fires the bag from where you stand, and stops it again |
| On a lift | use the platform to send it down, stop it, send it up and stop it again; sneak and use it for its cargo; on the way Space goes up, sneak goes down, E opens its cargo, R gets off |
| On a skiff | WASD drives it, Space lifts off, sneak sets it down, R gets off |
| 1–9, wheel | hotbar (wheel sets speed in spectator) |
| T, / | chat, command bar |
| V | toggle spectator (noclip flight) |
| Tab | player list |
| F5 | camera: first person → over the shoulder → front |
| X | swap shoulder (over-the-shoulder camera) |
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

On a server, what you may use depends on your role: a player has `help` and
`list`, somebody trusted has everything for building and getting about, and
an owner also has `save`, `backup`, `kick <player>`, `ban <name>`,
`unban <name>`, `allow <name>` and `role <player|trusted|owner> <name>`.

For the islands: `goto <home|mill|lighthouse|orchard|falls|island|stony>`
(`island` is the nearest big one you aren't on), `goto <meadow|wildwood|
amberwood|mesa|frostpeaks|toadstool|crystal|cloud>` for the nearest of a kind,
`goto <plains|terraces|vents|gloom|crater|cracks>` for the parts of the stony
world,
`weather <clear|rain|storm>` and
`summon <cow|sheep|pig|chicken|fox|goat|snail|balloon|cannon|
electric_cannon|hover_skiff>`. At a cannon, `aim <turn> <tilt> <power>` sets it, in
degrees and percent.

The grammar is one tree in `oc-protocol/src/commands.rs`: the server parses
it and the client completes from it. A new command is one `CommandDef` in
that file plus a match arm in `oc-server/src/commands.rs`.

### Settings

Settings are stored as `settings.json` in the data folder and saved when you
leave the settings screens. Unknown or missing fields fall back to
defaults, and an unreadable file is kept as `settings.json.bad`. Brightness
goes from 0 (true darkness) to 1 (night and caves stay navigable). It
lifts the light curve in the world shader and leaves full daylight
unchanged; with eye adaptation on it also lets exposure open up further in
the dark.

**Frame Rate** cycles through:

- **Smooth** (default): vsync, and when the GPU keeps missing the display's
  refresh (more than 15% of frames over ¾ s), run at exactly half the rate
  rather than alternate between the two, which reads as judder. It tries the
  full rate again after 3 s, waiting twice as long after each failed try
  (up to a minute).
- **VSync**: the display's rate, never halved.
- **30–240 FPS**: a fixed cap, with vsync.
- **Unlimited**: vsync off.

A window that is fully covered or minimized renders at 10 fps.

### Lighting

Both settings ray-trace shadows from the sun, the moon and every torch and
lantern: where light falls is part of the game, so it looks the same for
everyone. Settings → Lighting picks one, or toggles each extra (hover an
option for what it does and costs). F3 shows the GPU time of every pass.

| Preset | What you get |
|---|---|
| Fast | every cast shadow, eye adaptation |
| Fancy | adds light rays, glow, and grass drawn twice as far off |

Sharper Shadows, which traces every pixel instead of one in four, is a
separate toggle, off in both because it costs the most.

How it stays fast:

- **Light values** are 4 bits each of sky, red, green and blue, flood-filled
  on the client only. The sky's share is the soft fill light outdoors and
  under overhangs. The coloured share only stands in for lights too far off
  to trace.
- **Torches and lanterns are direct light only**: what the flame can't see
  stays dark. A torch in the hand and one on a wall light things the same
  way. Animals, items, the player and water are lit by the
  same traced lights.
- **Undersides**: each column knows its island's lowest block as well as its
  highest. Air above the top is in full sky light; air below the bottom gets
  a steady, dimmer light from the open sky underneath. So the bottom of an
  island is softly lit by day while a sealed cave inside it stays black, and
  digging or building updates it at once.
- **Soft contrast**: shade gets a good share of the sky's light, the tone
  curve leaves dark tones alone, and colours are eased back a little. A
  light keeps its hue as it fades instead of running from yellow to red.
- **Shadows** are ray-traced against a small voxel copy of the world around
  you rather than shadow maps: a 256×128×256 occupancy texture (1 byte per
  block, updated in place as chunks change, a few chunks per frame) plus a
  brick level of 4³ cells so rays skip empty air. Leaves let light through
  partly, so sunlight dapples. Fences, stairs and other part blocks cast the
  shadow of the very boxes they are drawn with, so a new shape needs nothing
  extra. Past the grid, sun rays
  march a heightmap.
- **Point lights** come from emitters the mesher records per chunk. Lights
  of one kind in the same 2×2×2 cell merge into one light that shines from
  the box around them, so a wall of torches costs no more than a few. The
  nearest 256 within 55 blocks are culled per 8×8 screen tile in a compute
  pass, which keeps each tile's 16 brightest (a histogram by brightness, so
  the choice is stable from frame to frame). Each light traces one shadow
  ray, and only where it would noticeably brighten the pixel. From 30 to 40
  blocks away they fade into the flood-fill light, or sooner among more
  lights than can be traced.
- **Soft shadows for one ray**: neighbouring pixels aim at different points
  of the sun or flame, in a 4×4 pattern, and a second pass averages each 4×4
  neighbourhood on the same surface. Edges soften with distance, without
  noise.
- **Light combines nearly like the flood fill**: at each point the brightest
  light counts most and others add only a little, so overlapping shadows
  fade into each other, and a hundred torches don't blow out to white.
- **Better lights look better**: a torch is rough and orange, and its
  brightness (never its reach) flickers gently; a lantern reaches three blocks
  further with a steady, cleaner light.
- **Torches**: a knotty stick with a charred, twine-bound head. The flame is
  two crossed sheets that swap between four drawings, each torch out of step
  with the next. Wall torches lean out from their wall. Torches within 24
  blocks give off a little smoke and the odd spark; lanterns don't. Burning low
  they have a stub of a flame, and out they are charred sticks.
- **Half resolution**: without Sharper Shadows the light pass traces one pixel in four
  and an upsample that knows which surface each pixel is on restores edges.
- **Light shafts** march the sun's visibility at a sixth of the resolution and are
  added on top; fog thickens them. Steps keep an even spacing, so a ray that
  stops at nearby ground takes only a few. Under water they turn blue-green
  and fade with distance, and water absorbs red first, then green.

- **Night**: the moon goes through its phases over an 8-day cycle, and
  moonlight follows it: bright-ish at full moon, none at new moon. The
  night sky is near black, with more stars on darker nights. In very dim
  light colours fade toward a cool grey, as eyes see at night. The phase follows the
  day (`time query`): full on days 1, 9, 17..., new on days 5, 13, 21...;
  `time add 24000` moves on one day.
- **Light on water** (torches, and the shade of banks and trees) is traced
  for one pixel in sixteen before the water is drawn, and blended between
  those. Only where neighbours disagree about a torch, at the edge of its
  shadow, is it traced again for the pixel itself. Ripples, foam and grain
  are worked out only where they show.
- **Under water** the view stays clear close up and fades into blue-green
  with distance (fog from 6 to 64 blocks), with a gentle tint.

Content that goes with it: coal ore (coal + a stick crafts 4 torches),
floor and wall torches, and glowing crystals in azure, rose and verdant
that generate in caves.

## The islands

The design, and the decisions behind it, are in [docs/design.md](docs/design.md).
What is in the game today:

- **Home**: a big island, though not the biggest, with woods, flower meadows,
  ponds and a river that runs off the edge. A path leads from where you wake
  past an old mill to a lighthouse, and there is an orchard. There are caves
  underneath, with coal and a little iron.
- **Beyond**: islands without end, from a few blocks across to bigger than
  home. Iron gets richer further out. Rope bridges reach the near ones, rising
  air or a balloon the rest. Land shows out to 1,500 blocks, where the haze
  takes it.
- **Eight kinds of country**, each at its own height, and every kind is next to
  home. Four natural ones besides the meadow: Wildwood (old forest cut by
  gorges, low down), Amberwood (autumn woods on giant steps), Red Mesa
  (undercut tables, canyons and arches) and Frostpeaks (horns, crowns and
  ranges of snow, high up). And three odder ones: Toadstool Isle (hills shaped
  like mushrooms to walk under, giant ones to bounce on), Crystal Spires
  (pillars of marble) and, above everything, Cloud Isle (heaps and towers).
- **Shapes**: islands may have a bay, a hole through the middle or a chasm with
  bridges of rock, and each kind hangs differently underneath. Towards its
  neighbours an island takes on their country, so shores are shared.
- **Underground**: each kind is hollowed out in its own way, from root warrens
  and slot canyons to ice pipes and geodes. Most big islands have a great hall,
  often with a pool, and every way in from the surface leads down to it.
- **Rising air**: columns of it stand off the edge of low islands. Jump, open a
  parachute, steer into one and let it lift you, and from the top you drift
  down onto the island above. Chains of islets climb there too, with vines
  hanging between them.
- **Below**: a rugged, dry, stony world. Falling there kills you, but a
  parachute lands you safely, and a balloon takes you home. What you carried
  waits where you fell. This is where the
  minerals are, in six kinds of country, each with a ground, an air and a use
  of its own: open **plains** under home with iron in rusty patches,
  **terraces** with copper high in their cliffs, **vents** with sulfur and
  steam you can see from far off, the foggy **gloom** under the biggest islands
  with the richest iron, **cracks** with emberstone glowing far down, and here
  and there a **crater** where an island came down.
- **Ore shows itself**: it lies in big lumps that break the surface, and stains
  the rock around it, rusty for iron and green for copper. Home has about 300
  iron in six small patches. Ten minutes below bring more.
- **Bad air** lies at the bottom of the deep cracks. It does you no harm, but
  no flame burns in it, and it flows into whatever you dig beside or below it.
- **Resin** oozes from the broad trunks in the Amberwood. Use one to take it,
  and more has gathered about ten minutes later.
- **Four ages**: wood, stone, iron and steel, each with a pickaxe, axe, shovel
  and hoe. A furnace smelts iron. Steel is iron and coal in a coal fire kept
  hot by pumping a bellows beside the furnace, or in an electric furnace.
- **Getting about**: rope bridges lay themselves on from the end of the last
  piece, and ladders and ropes climb. Ladders stand and hang in the open, too:
  use one on the last to add another, up or down. A parachute (cloth and rope) opens at any
  height and lets you down at about 4 blocks a second, steering only a little.
  It holds you back the same whichever way you're going.
  It trails out behind you the way you're going, and swings upright as you slow.
- **The balloon** (cloth, iron, rope and a chest) carries one person and nine
  slots of cargo. A coal fire takes it up 5 blocks a second, about 100 blocks
  to a piece, so 11 pieces reach home from the stony world. It drifts with the
  wind and can be nudged. Use it to get in, sneak and use it to load it, hit it
  to take it apart. Leave the game in mid-air and it waits there with you.
- **The cannon** (steel and hardwood) is the quick way home. It fires you, or a
  cargo bag (cloth and rope) with a chest's worth in it, on powder made from
  sulfur and coal. It points where you look, and its power goes from 0 to
  100%, a piece of powder for every ten. A shot leaves at 3 blocks a second
  for every percent, 300 at most, and falls as fast as anybody does. The sight draws the whole way of the
  shot through whatever is in between, with a ring where it ends and a map of
  the land there. Red means it hits an island from below or on its side. The same settings always end in the same ring.
  Put it under a solid block and it hangs there upside down, to shoot down:
  from a beam over a hole, say, to the stony world. With a bag in it, B fires
  it from beside it, the way it's set. A bag
  opens its own parachute near the ground, where only the wind can shift it, and
  you have to open yours, on the way up or down. Lock it with L and it stays set just so, for everybody,
  until it's unlocked. It still fires.
- **The electric cannon** (a cannon, copper, wire and a battery) needs no
  powder and no fuse, and fires in bad air too. Run a wire up to its foot and
  it fills itself at 500 W. It holds 200 Wh, one shot at full power or
  a few at less, and fills in 20 seconds if the grid can keep up, or 50
  on one small battery.
- **Beacons** (copper, glass and sulfur) show in every cannon's sight, with the
  ground 32 blocks around them just as it is: trees, houses and all. The rest
  of the map is worked out from the world's seed. Look near a beacon, or rest
  the ring on it on the map, and the cannon snaps to it, with the fastest shot
  that gets there without hitting anything: flat, and with a lot of power. Brackets around it show that there's a clear shot. Pull the
  mouse away, use WASD or change the power to aim by hand again. Beacons within
  100 blocks of the cannon are left out, so one for the way back can stand
  beside it.
- **The lift** is the way to stay. A winch (steel, copper, hardwood,
  floatstone and a generator) holds up a platform on cable (iron and resin,
  16 blocks to a piece, up to 80 pieces). Use the platform on the winch, then
  the cable. It needs a clear shaft of 3 by 3 blocks, and a landing at the
  bottom if it's to stop before the ground. It carries whoever and whatever
  stands on it: people, animals, bags, even a cannon. What's in its hold lies
  along its edge. Use the platform to send it down, stop it, send it up, and
  stop it again. Use the winch to call it up and the landing to call it down.
  At full power it does 50 blocks a second, 1,000 blocks in 27 seconds; at
  half power that takes 44. With no power it stays where it is, as a floor to
  stand on, and never drops. If something is in its shaft it won't leave, and
  marks it in red.
- **The hover skiff** (hardwood, floatstone, steel, a generator and two small
  batteries) carries two. It keeps a little over a block above land and water
  and follows the ground, at up to 16 blocks a second. It can't climb by
  itself: off an edge it sinks gently, 4 blocks a second, till there's
  something under it again. A lift can carry it back up. It draws 100 W to stay
  up and 400 W at full speed. The 1 kWh it holds is good for 2,000 blocks. It
  tells how far it still gets, where its dock is, and when to turn back. Flat,
  it sinks too, so nobody falls. A **skiff dock** (iron, copper and wire) with
  a wire to it fills a skiff that is set down on it, at 200 W, in a little over
  4 minutes. A new one is empty, and taking one apart loses its charge.
- **Fire**: what you light burns down. A torch lasts 10 minutes, a pumpkin
  lantern 20 and a lantern 40, but only while somebody is within 64 blocks. It
  dims for its last tenth and then goes out where it is. Flint and steel (flint
  turns up in gravel) brings it back with one click. Lights in ruins, and what
  creative builders place, last for good.
- **The field guide** (G): a page on everything you have ever held, with what
  it's for, where it comes from, how it's made and what it makes. Click
  anything on a page to read about it in turn.
- **Farming**: till dirt with a hoe near water, and grow wheat, carrots or
  potatoes. Damp soil grows them two and a half times as fast. Crops need
  light: the sun by day, or a good lamp within a few blocks at any hour.
  Saplings grow into trees.
- **Electricity**: a generator joined to a water wheel, by a straight line of
  logs or right beside it, makes up to 100 W, by how much water runs past.
  Wheels closer than 4 blocks share their water. The old mill at home lacks
  only its generator. Wire is laid on any face and turns corners, or is hung
  between insulators up to 32 blocks apart: use wire on one, then the other.
  Whatever is joined by wire is one grid. Machines show when they work: the
  coils of a generator, the wheels of a pump, a hot generator's vent and the
  drum of a winch all turn.
- **More power**: a **windmill** (cloth, sticks and a log) turns a generator as
  a wheel does. It makes 60 W on a low island, 150 W on the highest, 225 W in
  rising air and 300 W in a storm. Its sails need 4 clear blocks all round and
  open sky, and mills closer than 9 blocks share their wind. A **solar panel**
  (glass and sky quartz) makes up to 400 W at noon, a quarter of that in heavy
  rain, about 3 kWh on a fair day. Panels side by side are joined, so one wire
  does for all of them. An **emberstone generator** (steel and
  emberstone) makes up to 3 kW. It burns only for what the others leave
  wanting, never to fill a battery, and gets 5 kWh out of a piece. Use
  emberstone on it to fill it.
- **Power falls short evenly**: everything on a grid runs at what it's given
  over what it needs. At 60% lamps are dimmer, and pumps and doors slower, all
  by the same amount. Point at any part of it to read how it's doing. A small
  battery (600 Wh, 200 W) takes what's left over and gives it back, and a big
  one (resin, steel, emberstone and small batteries) holds 6 kWh and gives
  1 kW, enough to run a lift at full speed. Batteries that touch are joined,
  over and under each other too, so a stack needs one wire. A grid
  stands still, batteries and all, while nobody is within 64 blocks of it and
  no lift on it is under way.
- **What runs on it**: lamps (10 W), automatic doors (10 W while they move;
  the leaves come out and slide along the wall),
  pumps (50 W), which send water down pipes, uphill too, but never make any,
  the electric furnace (150 W while it smelts), which at full power is as good
  as a fire kept hot, and the lift (1,000 W while it moves). Switches, timers
  (night, day or evening) and sensors go anywhere along a wire. All the
  figures are in one table, `oc-core/src/power.rs`.
- **Power tools**: a drill digs stone and earth, and a saw cuts wood, both
  faster than steel. They never wear out, but go flat after 500 blocks. Lay
  one in a tool charger (50 W) and it's full again in two hours of the game's
  time.
- **Animals**: cows, sheep, pigs and chickens live in herds, foxes in the
  woods, goats on the heights and giant snails among the toadstools. Feed two of a kind
  what they like and they have young. Shears take a sheep's wool, which makes
  the cloth for a parachute or a balloon.
- **Building**: stairs and slabs in ten materials, doors, gates, fences,
  windows, lanterns. What you place or disturb needs support, and each material
  reaches only so far before it falls. Natural ground is stable until it's
  disturbed.
- **Loose ground**: dirt stands 3 high, sand and gravel only 1, stone stays
  and holds up what's on it, however deep you dig beside or below.
  What can't stand breaks into eight half-size pieces that tumble down, shed
  dust and pile up in a slope you can walk on, dig and build over. Half a
  block's worth or more can be picked up again.
- **Weather**: fair spells, rain and storms. Wind pushes parachutes
  and balloons about.
- **Water** is an amount that goes where it can: breach a lake and it drains,
  dam a river and it backs up until it finds a way round, drop sand into a
  full tank and it runs over. Rivers and some lakes are fed by spring blocks,
  which can be destroyed but not taken, though creative builders can place
  their own. A bucket (three iron) scoops up a block's worth, drawn from all
  around where it's dipped, and pours it out again anywhere. Thin puddles
  soak away. It's drawn as
  one surface that glides from level to level and bends over edges, white only
  where it breaks. You can't swim up a waterfall.
- **The compass**: a small strip at the top of the screen. Settings → Compass
  turns it off.
- **Living**: health, food and air, and no enemies. If you die, a bag with
  your things waits where you fell.

Not there yet: a way to move where you wake without a command, and
sounds beyond the menus.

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
  it). Recipes live in `oc-core/src/recipe.rs`, with what a furnace smelts and
  what burns. Any kind of planks, and coal or charcoal, will do where a recipe
  asks for one.
- **Inventory screen**: everything stacks to 100, except what takes up a whole
  slot (tools, buckets, vehicles). The hotbar is yours to arrange, and the rest
  sorts itself: always in the order of the creative screen, with stacks as full
  as they go. It keeps the hotbar's stacks full too, and puts in the next tool
  of the same kind when one breaks. Something new you pick up takes a free
  hotbar slot. Chests and cargo sort themselves the same way, apart from slots
  with a use of their own, such as fuel. 1–9 over anything, in any screen,
  sends it to that hotbar slot; what was there goes into the inventory, or out
  into the world if that's full. Click and right-click move or split stacks,
  shift-click moves them across, double-click collects matching items, and
  dragging spreads them. The creative palette is searched by typing as soon as
  it opens. While the box has the keyboard, letter keys only type; Enter or a
  click elsewhere lets go of it, and then E closes the screen as usual. It
  starts empty each time.

## Body and cameras

- **Body**: an original, blocky explorer (goggles, teal jacket, rust scarf,
  backpack). The skin is painted in code (`body/skin.rs`) into the block
  texture array, and each part is one box drawn by a single instanced
  pipeline. Animation is procedural (`body/mod.rs`): walk cycle, swing on
  break and place, sneak crouch, a lean when sprinting, and a head that
  follows the camera, with the body turning to follow once the neck runs
  out of range. The held item is drawn in the right hand.
- **Items in 3D**: nearly everything is a small solid, in its slot as in the
  hand and on the ground. Icons are drawn as solids too (`item_art.rs`), so a
  block looks like a true cube. Ingots, food, buckets and the like are a few
  boxes each, listed in `solids.rs`; vehicles, doors and wheels are the ones
  in the world, made small. Hand tools, sticks and torches stay flat pictures
  in their slots: each is drawn by hand in `render/tool_art.rs` twice, a
  diagonal icon and an upright profile that is extruded into pixel boxes,
  with the head thicker than the handle and thinner at its edge. A torch's
  flame glows.
- **Swinging**: a tool is drawn back a little, comes down fast and goes back
  up at ease, and chips fly when it strikes. The bare arm punches. A drill or
  saw isn't swung: it's held in both hands, and its bit or chain runs while
  it's pushed ahead, shaking.
- **First person** shows your bare arm straight up from the bottom right;
  once you hold something, the arm steps aside and the item alone is drawn,
  held ready to swing: its handle rises out of the corner and its flat side
  runs forward into the view, square to your body, with the working edge
  aimed at the crosshair. It keeps to the corner. The pose is solved in view
  space for the default field of view and corrected for any other, so it
  sits at the same place on screen whatever the setting. A depth remap keeps it from clipping into walls; it bobs as you
  walk and dips when you switch items.
  A held torch lights from your hand, pulled back toward your eyes when the
  hand is inside a wall, so it never ends up shining from behind one.
- **Over the shoulder** puts the camera behind your right shoulder (X swaps
  sides) so the crosshair has a clear view past you. The crosshair aims
  where the camera looks: the hit is traced from your eyes towards the
  point under the crosshair, so you can't reach around corners. Walls pull
  the camera in, and it eases back out.
- **Front** looks back at your face, for a screenshot.
- **Shadows**: the body casts traced sun and torch shadows, and so do the
  nearest animals: up to 24 oriented boxes per frame are tested
  analytically alongside the voxel trace. In first person you still see your shadow.

## Layout

```
crates/
  oc-core      shared, engine-agnostic simulation
               coords, block registry, palette-compressed chunk storage,
               chunk codec, lighting, deterministic physics, raycast
  oc-worldgen  deterministic terrain: islands, trees and what grows
               (islands.rs), the shape of the land (islands/shape.rs), what's
               under it (caves.rs, islands/deep.rs), kinds of country
               (biome.rs), the stony world below (stony.rs) and ore
               (lodes.rs)
  oc-protocol  client/server messages, in-process transport, wire encoding
  oc-server    authoritative server: chunk jobs, streaming, edits,
               region-file persistence, autosave, animals, crops, weather,
               furnaces, water (water.rs), loose ground (rubble.rs),
               electricity (power.rs), cannons (cannon.rs), lifts (lift.rs), skiffs (skiff.rs)
  oc-net       joining over the network: encryption, keys, invites, pacing
  oc-update    finds, checks and installs new versions; makes release files
  oc-client    the `opencraft` binary: window, renderer, mesher, prediction,
               menus (menu.rs on the gui.rs widgets), console, settings,
               hosting a world (hosting.rs, server_window.rs, headless.rs),
               joining one (join.rs), other players (others.rs),
               player body and animation (body/), cameras (camera.rs),
               the sounds of menus, made in code (sound.rs)
```

The singleplayer client starts an `oc-server` in-process and talks to it over
a channel `Connection`. A hosted world is the same server, shared: `oc-net`
listens on one TCP port, sees to who may come in, and passes their messages
(`oc_protocol::wire`, postcard + length framing) on over the same kind of
channel. See [docs/server.md](docs/server.md#how-it-works).

### World

- Chunks are 32³ and unbounded in all three axes. Storage is a palette
  (1/2/4/8/16-bit) or a single uniform block; air and solid stone cost a few bytes.
- Columns (32×32) carry a heightmap of the highest light-blocking block.
  The server owns it and sends it before any chunk in the column; sky light
  derives from it.
- Lighting: 4-bit sky light plus 4-bit red, green and blue block light,
  BFS with removal and add phases across chunk borders. New chunks are lit
  on worker threads (`light::compute_internal`) and stitched to neighbours
  on the main thread.

### Server

- Runs at 20 TPS. Generation and disk loads run on a rayon pool. Chunks
  stream nearest-first as soon as jobs finish, independent of the tick.
- Inputs are validated: rate-limited to real time, edits checked for reach
  and loaded terrain.
- Saves go to region files: 8³ chunks per file, copy-on-write sectors,
  CRC-checked. Every island somebody comes near is saved whole, in the
  background, so that it stays as it is when an update changes the terrain
  generator. Land only seen from afar is regenerated from the seed. A
  `session.lock` file prevents two processes opening one world.
- What people build or dig shows from afar too: a few seconds after a change,
  a thread draws that part of the world in cells of two blocks (`looks.rs`),
  and every player is sent it once there's nothing nearer to send.

### Client

- Physics runs at a fixed 60 Hz. The client predicts locally with the same
  `oc_core::physics::step` the server uses, then reconciles against
  acknowledged inputs and replays any it has sent since.
- Block edits apply immediately and are reconciled by sequence number when
  the server's `EditAck` arrives.
- The greedy mesher (per-vertex AO plus smooth lighting) runs on worker
  threads. Each quad packs into 16 bytes (position, size, texture, flags
  and four corner lights). Vertices are pulled from GPU
  storage-buffer pages and drawn with one `multi_draw_indexed_indirect`
  per page and pass.
- Rendering uses reverse-Z with an infinite far plane and camera-relative
  coordinates (f64 world positions, so there is no precision loss far from
  the origin). Culling is per chunk (frustum) and per face direction.
- Land beyond the loaded chunks is drawn as chunks too, of cells 1, 2, 4 and
  then 8 blocks a side the further off it is. They come from the same terrain
  generator, mesher and shaders, so textures, light and shadows carry on.
  Neighbouring sizes dissolve into each other. A few background threads make
  only what's new as you travel (`far.rs`).

## Performance (M1 Pro, release)

| | |
|---|---|
| Chunk lighting | ~0.03 ms / chunk |
| Moving water | ~0.4 ms / frame for 2,000 cells at once; still water costs nothing |
| Meshing | ~0.4 ms / non-empty chunk / thread, ~2k quads |
| Full 12×4 view (3,969 chunks) from a fresh world | ~3 s |
| Main thread per frame while streaming | ≤1.5 ms for incoming chunks, ≤1.5 ms for messages (more while loading) |
| Frame rate | display-capped (120 fps ProMotion), ~0.8–1.2M quads visible |

```bash
cargo test --workspace --release                       # everything, incl. a headless client↔server test
cargo test -p oc-client --release -- --ignored --nocapture pipeline_throughput   # gen/light/mesh benchmark
```

## Extending

- **Blocks**: add a `BlockDef` in `oc-core/src/block.rs` (with hardness, tool
  and drops), an item in `oc-core/src/item.rs`, and a texture in
  `oc-client/src/render/textures.rs`. Saves store block names, so ids
  can be reordered. A new tool also needs its two drawings in
  `oc-client/src/render/tool_art.rs` (a test checks every tool has them).
- **Messages**: add variants to `ClientMsg` / `ServerMsg`. The wire roundtrip
  test covers every variant, so extend it alongside.
- **Generation**: `oc-worldgen` must stay deterministic per `(seed, chunk)`.
  Bump `GENERATOR_VERSION` when its output changes.
- **Worlds** have to survive every update, from format 3 on:
  - When what's saved changes, add one to `LEVEL_FORMAT` in
    `oc-server/src/storage/mod.rs` and a step to `convert` beside it. The world
    is copied to its `backups` folder first. Then make a sample of the new
    format with `cargo test -p oc-server write_sample_world -- --ignored`; the
    tests open the samples of every format there has been.
  - `world.bin` holds no field names, so any change to a type in it needs a
    new `SIM_VERSION` and a reader for the old one (`oc-server/src/sim.rs`).
  - A block or item that's renamed or removed needs a line in `RENAMED` in
    `oc-core/src/block.rs` or `item.rs`. Worlds with unknown ones don't open.
  - Land people have been to is saved, so a new generator only changes the
    rest: see `oc-server/src/land.rs`.
