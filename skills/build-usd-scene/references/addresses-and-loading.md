# Addresses and loading

Read this when a scene or reference is refused, or before you change code that opens
scenes. Contract:
[55 — scene addressing](../../../docs/architecture/55-scene-addressing-and-roots.md).

- **Which address:** `lunco://scenes/…` for shipped scenes,
  `twin://<source-identity>/…` for an open Twin. Take the Twin address from the scene
  inventory and pass it unchanged. Without a UUID it follows the display name, so a rename
  changes it.
- **A file on disk** opens with `OpenFile` (native path or `file:` URI). Opening a USD file
  inside the running Twin opens the document only; it does not change the scene.
- **`#`, `%`, spaces and Unicode are literal** in file names. Do not put `file://` in front
  of a path; use `lunco-storage::file_path_to_uri` and `file_uri_to_path`.
- **An asset path resolves beside the layer that wrote it**, not beside the root scene. In a
  Twin, `@terrain/site@` looks beside its layer, then in the manifest. `./` and `../` are
  strictly relative to the layer. A terrain source is a folder.
- **A scene without `defaultPrim`** is refused when you give no `root_prim`.
- **Names are not addresses.** Never build an address from a Twin's title.
- In a browser an opened file has no path: two picks of one name are two documents, and
  Save As downloads the file.

After a change in the opening code, check `OpenFile`, `LoadScene`, `ResetSceneRuntime` and
`RestartScene` on the same document, with a file name that has URI characters, on Windows
too. `scenes/tests/terrain_document_authoring.usdc` covers document edits of a binary scene.
