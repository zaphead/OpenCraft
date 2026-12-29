# Design: floating islands

This is the working design for OpenCraft, as of 29 December 2026. It replaces
the first spec's water world, which turned out too complicated and too strange
for where the game is. The aim now is to get the basics right on the islands
before any other world grows. Numbers are starting points to playtest.

## The loop

1. Wake on a big, gentle island. Gather wood, make tools, dig for stone.
2. Build a furnace. Farm, keep animals, cook, build a home.
3. Find iron. Make a glider, or bridges, and reach other islands.
4. Make steel with a bellows, and go further out where the ore is richer.

## The islands

- Home is big but not the biggest. The rest go on without end, a mix of small
  and large, and every one has a neighbour that a bridge can reach.
- Nothing hunts you. What can go wrong is natural: falls, collapses, the dark,
  hunger and weather.
- Falling off is the end of everything you carry. Three things soften that:
  sneaking stops you at an edge, chests keep things safe at home, and a glider
  opened in time saves you.

## The stony world

About 1,000 blocks below: rugged, dry rock. A fall there kills, but a glider
can land. It is a place to fill in later, and a way back up is still to come.

## Decisions

| Question | Decision |
| --- | --- |
| Which ages? | Wood, stone, iron, steel. The feel is before modern industry. |
| Machines | On hold until there is a clear idea of what they should be. |
| Copper and electricity | Later. No lodestone. |
| Enemies | None. |
| Getting about | Rope bridges and a glider. |
| Falling to the stony world | Kills, and leaves no bag. A glider lands you alive. Dying any other way leaves a bag. |
| How is steel made? | Iron and coal in a coal fire that is kept hot by hand with a bellows. |
| Iron | A little at home, more further out, so there is a reason to travel. |
| Loose ground | Dirt holds a face 3 high, sand and gravel 1, stone stands. What gives way breaks into half-size pieces that spill and pile up. |
| What gets checked for support? | Only blocks players placed or disturbed. Natural ground is stable. |
| One world or two? | One continuous world. The islands sit around y 1000, the stone near y 0. |
| The clock | One clock for both. Mood comes from light and weather. |
| What does running water do? | It has a real amount: lakes drain, dammed rivers back up, thin puddles soak away. Springs feed it; they can be destroyed, not taken, and only creative places them. A bucket carries one block of it. One surface, no steps or flicker. Nobody climbs a waterfall. Waves come later. |
| How do things fall? | Visibly, taking real time. Loose ground lands in pieces, collapsing buildings break into items. |
| Walking | One-block ledges are stepped up without jumping, as a setting. |
| How do you know what to do? | One goal line at a time, from what you have made so far. No quest log. |
| Texture style | Plain 16-pixel art, a few flat tones each, painted in code. Nothing copied from another game. |
| Old worlds | No backwards compatibility while the game is taking shape. |

## Later

Machines, copper, electricity, the stony world, and one day outer space.
