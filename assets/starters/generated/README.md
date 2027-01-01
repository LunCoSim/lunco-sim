# Generated starter

A small Twin whose scenes are written by a Rhai script, for Twins that are built
from data and measures. A crate falls onto a deck on the Moon.

```sh
sh build.sh    # writes scenes/ from tools/build/scenes.rhai, without a simulation
sh test.sh     # runs the two cases of twin.toml
```

- `Starter::CrateRestsOnDeck`: the crate comes to rest on the deck.
- `Starter::CrateFallsWithoutDeck` is the negative case: the same scene without a
  solid deck, where the crate must end on the ground.

## Make it yours

1. Change a measure at the top of `tools/build/scenes.rhai`, such as `DECK_TOP`,
   and run both scripts. The cases follow the measures; only the start height is
   also written in `scenarios/tests/verify_crate.rhai`.
2. Replace the functions `deck` and `crate_body` with your parts. When the script
   grows, put parts into files beside it and `import` them.
3. Keep one case that must fail when your system does not do its work.

The functions are in the LunCoSim scripting guide, chapter "Command-line tools".
