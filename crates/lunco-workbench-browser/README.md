# lunco-workbench-browser

The Twin panel: one tree at a time over the files of the active Twin, the
bundled library, or what a domain adds.

The package owns the choice of the view, the Files and LunCo Library views, and
quick navigation. The rows are drawn, folded, searched and given menus by
`lunco_ui::TreePanels` in `assets/ui/twin_browser.html`; the package draws
nothing itself and does not depend on the docking shell.

## Usage

```rust,no_run
use bevy::prelude::*;
use lunco_workbench::WorkbenchPlugin;
use lunco_workbench_browser::TwinBrowserPlugin;

App::new()
    .add_plugins(WorkbenchPlugin)
    .add_plugins(TwinBrowserPlugin);
```

Hosts that want the downloadable resources of a Twin add
`lunco-workbench-datasets-ui`, which owns the dependency on their provisioning.

## Adding a view

A domain adds a `BrowserSection` to `BrowserSections`: an id, a title, its place
in the choice, the menus of its rows, and three functions.

- `changed` says whether the resources that the rows come from changed. It is
  asked each frame while the view is shown, so it only looks at change flags.
- `rows` makes all rows with their depth, the selected keys and the text around
  them. Folding and searching need nothing from the view. A view that loads what a
  branch holds only when it opens reads `RuntimeUiFolds` and gets the search text.
- `act` is told what the user did to a row.

Row keys must differ between views. Files and Modelica classes are opened through
`BrowserActions`, which the domain that owns the document takes with
`take_where`; anything else is an ordinary command.

## Commands

`SetBrowserSection` shows a view without a search and refuses an unknown one.
`RevealNavigationSource` shows Files or the library with the row of a source
selected. `BrowserView` holds both; closing the active Twin goes back to Files.

See [`docs/architecture/11-workbench.md`](../../docs/architecture/11-workbench.md)
for the ownership and composition rules.
