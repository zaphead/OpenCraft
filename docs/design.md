# Design: floating islands

This is the working design for OpenCraft, as of 29 December 2026. It replaces
the first spec's water world, which turned out too complicated and too strange
for where the game is. The aim now is to get the basics right on the islands
before any other world grows. Numbers are starting points to playtest.

## The loop

1. Wake on a big, gentle island. Gather wood, make tools, dig for stone. Keep
   your lights burning.
2. Build a furnace. Farm, keep animals, cook, build a home.
3. Find iron. Make bridges, a parachute, a balloon, and reach other islands.
4. Make steel with a bellows, and go further out where the ore is richer.

## The islands

- Home is big but not the biggest. The rest go on without end, a mix of small
  and large, and every one has a neighbour that a bridge can reach.
- Islands float anywhere from 230 blocks below home to 340 above it. Height
  goes with kind: toadstools in the depths, forest low, meadow, autumn wood,
  mesa and crystal in the middle, snow and cloud on top.
- Eight kinds: meadow, four other natural ones (Wildwood, Amberwood, Red Mesa,
  Frostpeaks) and three whimsical ones (Toadstool Isle, Crystal Spires, Cloud
  Isle). Few but good. Every kind lies next to home in every world.
- It should look like a game, not like a landscape: sheer, odd and a bit too
  big, next to ground flat enough to build on. Smooth noise only makes the
  gentle ground. Anything dramatic is a figure of its own (a table, a pillar, a
  horn, a mushroom hill, a chasm), so that it looks meant.
- No island is all one thing. Country spills over from each neighbour, and the
  islets between two are a mixture of both.
- Caves are as different from each other as the islands are, and lead somewhere:
  thin tunnels join things up, and the ways in go down to a great hall.
- The rock, ores and floatstone inside are shared. What a kind adds is mostly
  to build and decorate with, so that materials stay few and later worlds have
  room for their own.
- Rising air lifts a parachute beside every big step up that isn't too far
  across, and islets climb there too, so no island is out of reach.
- Nothing hunts you. What can go wrong is natural: falls, collapses, the dark,
  hunger and weather.
- Falling off kills you, and what you carry waits a thousand blocks below.
  Sneaking stops you at an edge, chests keep things safe at home, and a
  parachute opened in time saves you.

## The stony world

About 1,000 blocks below: rugged, dry rock. A fall there kills, but a parachute
lands. A balloon is the first way back up: slow, at the mercy of the wind, and
able to carry one person and a small load.

## Decisions

| Question | Decision |
| --- | --- |
| Which ages? | Wood, stone, iron, steel. The feel is before modern industry. |
| Machines | On hold until there is a clear idea of what they should be. |
| Copper and electricity | Later. No lodestone. |
| Light | It has to be kept up. A torch lasts about a night's length (10 minutes), a lantern four times that. They dim, go out and stay where they are, and flint and steel lights them again with one click. Only lights people put up burn down, and only while somebody is near. The glass lamp is gone until there is electricity to light it. |
| Enemies | None. |
| Getting about | Rope bridges. A parachute to go down, and rising air to lift it. A balloon to go up. Nothing that flies wherever you like. |
| Falling to the stony world | Kills. A parachute lands you alive. A bag with your things always waits where you died, and the compass shows it. |
| Vehicles | One system for all of them (`oc-core/src/ride.rs`): the server moves them, whoever sits in one goes along, and a seat is kept for whoever leaves the game in mid-air. |
| How is steel made? | Iron and coal in a coal fire that is kept hot by hand with a bellows. |
| Iron | A little at home, more further out, so there is a reason to travel. |
| Loose ground | Dirt holds a face 3 high, sand and gravel 1, stone stands and holds up what is on it. The height counts from the first firm block below. What gives way breaks into half-size pieces that spill and pile up. |
| What gets checked for support? | Only blocks players placed or disturbed. Natural ground is stable. |
| One world or two? | One continuous world. The islands sit around y 1000, the stone near y 0. |
| The clock | One clock for both. Mood comes from light and weather. |
| What does running water do? | It has a real amount: lakes drain, dammed rivers back up, thin puddles soak away. Springs feed it; they can be destroyed, not taken, and only creative places them. A bucket carries one block of it. One surface, no steps or flicker. Nobody climbs a waterfall. Waves come later. |
| How do things fall? | Visibly, taking real time. Loose ground lands in pieces, collapsing buildings break into items. |
| Walking | One-block ledges are stepped up without jumping, as a setting. |
| How do you know what to do? | You explore. The field guide keeps a page on everything you've held: what it's for, where it comes from and what it makes, so one thing leads to the next. No goals or achievements for now. |
| Texture style | Plain 16-pixel art, a few flat tones each, painted in code. Nothing copied from another game. |
| Old worlds | They survive updates. Islands you have been near stay exactly as they were, close up and from afar; ones you never came close to may change with a new version. |
| Playing together | Somebody hosts a world on their own computer, from the same app. Friends join with an invite, and a password if there is one. New players start in survival without commands. Names belong to whoever used them first. |

## Later

Machines, copper, electricity, the stony world, and one day outer space.
