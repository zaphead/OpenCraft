# Design: two places

This is the working design for OpenCraft. It condenses the first game spec
(28 December 2026, not final) and records the decisions made since. Numbers
are starting points to playtest, not promises.

## The loop

Make a hostile place livable, then use it to improve home.

1. Wake on the **meadow**, a safe floating island with no electricity.
2. Jump about 1,000 blocks into the **water world**. Falling is one way.
3. Survive a sea whose level never stays put, repair the machines there and
   open the old drain.
4. Bring power home up the lift. Both places then work as one.

## The meadow

- A floating island about 700 across: solid for the first 250 blocks from the
  centre, then 100 blocks of cracks, gaps and loose floating pieces.
- Hills, forest, lakes, rivers that spill over the edge. Almost no danger.
- Hard floating rock veins hold it up. No copper or lodestone, so nothing
  electric can be made from what grows here.

## The water world

- Tide: 3 blocks up and down on a steady rhythm. Storm: 8 blocks, with
  warning. Great flood: 15, only when the drain opens.
- Three kinds of base: stilts, floating, and walled with pumps.
- Failure is a setback. Only overloaded or flooded parts break, their blocks
  stay nearby, and chests float.
- Every item needed to progress can be made there.

## Machines

Every part is one crafting step from raw materials and works by what it
physically does. Nothing is matched against a set shape. Power = flow x drop.

## Decisions

| Question | Decision |
| --- | --- |
| What is power for? | Left open-ended for now; more uses come later. |
| Loose ground | Dry dirt holds a face 3 high, sand and gravel slide, stone stands. |
| One world or two? | One continuous world. The meadow sits at y 1000, the sea at y 0. |
| The sea | A level, not blocks. Only dry pockets below it are tracked. |
| What gets checked for support? | Only blocks players placed or disturbed. Natural ground is stable. |
| Sunlight | Each place has its own height map, so the island doesn't black out the sea. |
| Waterfall power | The drop a wheel can use is capped, or the main fall would beat every dam. |
| The clock | One clock for both places. Mood comes from light and weather. |
| The old lift cable | A unique relic. It also carries the power line up. |
| The flooded pump room | Starts with a hand crank, so it needs no power to begin. |
| How steep is the meadow? | At least 85% of it climbs no more than one block at a time; crags gather in a few places. |
| Old worlds | Keep the classic generator. New worlds use the two places. When the places' layout changes, `GENERATOR_VERSION` goes up and the world list marks older ones. |
| What does running water do? | Up to 7 blocks out from a source, thinner as it goes; it dries up when cut off. Rivers settle back where they were. |
| How do things fall? | Visibly, taking real time, and they land as blocks. Only collapsing buildings break into items. |
| Walking | One-block ledges are stepped up without jumping, as a setting. |
| How do you know what to do? | One goal line at a time, from what has been done: explore, dive, mend the pump, power the winch, open the drain. No quest log. |
| Finding the way below | The causeway points from the tower to the drain, and lanterns mark both. |
| Ropes | Holding jump grips them, in water too, until you reach the top. |
| Texture style | Plain 16-pixel art, a few flat tones each, painted in code. Nothing copied from another game. |

## Not in this version

The outer meadow, wind, heat, bad air, and the Straits, Trench and Flats.
