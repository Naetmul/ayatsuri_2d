# Art Mesh IDs

Open **Modeling → Art Mesh IDs…** in a model session. Search by the current ID
or display name and type the new runtime IDs, or load a UTF-8 JSON map.
Use **Verify and apply** to compare the candidate before creating one undo
step. This preserves display names and the order of meshes. Changing an ID
can affect other apps that look up that mesh by its old ID.

## Mapping file

~~~json
{
  "version": 1,
  "meshes": [
    { "from": "ArtMesh7", "to": "RibbonLeft" },
    { "from": "ArtMesh8", "to": "RibbonRight" }
  ]
}
~~~

Each destination has up to 63 ASCII letters, digits and underscores, including at
least one letter or digit. Source and destination IDs are case sensitive.
Missing IDs, collisions, swaps and reuse of another source key fail validation.
**Save ID map…** writes a new file with the cumulative changes from the source
project, including any valid pending edits. The source mapping persists in
the native .aom project. A saved .cmo3 copy has its new IDs, so keep the map
beside it for use with an older reference. To reverse a complete migration
when both sets of IDs match the current syntax, swap each row's `from` and `to`
fields and load that map on the changed model. Undo can restore the exact
original spelling of legacy IDs, including spaces. Keep the original project
when migrating such IDs.

## What follows a rename

- Mesh references on art paths, original shapes, controller attachment points,
  locked meshes, wire colours, solo selections, groups and per-page reset shapes
  follow the edit, undo and redo.
- New layers, pasted meshes and generated masks avoid IDs reserved by
  earlier renames, including source IDs used to look up interpolation data.
- Mesh indices, masks, glue endpoints, GUIDs and independent IDs keep their
  identity. The .cmo3 copy updates drawable IDs and matching ID notes.
  The existing source fingerprint and structural checks still apply.
- The editor looks up cached interpolation samples under the source IDs when
  preparing the runtime model. A reference export still checks triangle indices,
  UVs, canvas size and the published textures. Opening an .aom does not
  require its source file. Its first reference export reads the saved .cmo3
  path and verifies the size and fingerprint before recovering the original
  interpolation samples, physics, folder IDs and texture fingerprints.
  Keep that local .cmo3 in place. Edited pages still require an exact match.
- Reference bundles update ArtMesh groups, hit areas and ArtMesh UserData.
  Project groups take precedence for each target and name. Missing ArtMesh
  groups are carried over even when the project defines parameter groups.
  Both a loaded map and the live session can match an earlier bundle missing
  a generated complementary mask if its partner and geometry are verified.
  **Copy VTube Studio settings and icon** also reads the matching .vtube.json
  beside the selected .model3.json. It converts group entries, pinning
  exclusions, drop behaviour, lighting, colours and hotkey colour presets.
  The model file name follows the output name. Expression hotkeys follow the
  exported expression files, including renamed or numbered output paths.
  Export stops before writing if an assigned expression would be missing or
  ambiguous. Other settings, including the model identifier, are retained.
  Personal settings should stay private.

## Saving and checking

1. With an imported .cmo3, choose **File → Export Model → cmo3** and give
   the copy a new path. Leave rebuild unchecked to keep the source artwork.
2. For a published bundle, select its .model3.json on the moc3 tab. The open
   session already knows the changes. If you reopened a renamed .cmo3 and
   selected its older reference, load the forward map in the export window.
3. Select an empty directory outside the reference folder. Include the
   expressions and physics the model uses. VTube Studio settings are opt-in.
   Check other applications and custom plugins separately. Arbitrary files,
   unrelated IDs and external links are outside this conversion.

Ordinary exports to a folder with an existing model still ask for confirmation.
The editor stages the new files before replacing the listed files. On failure
it tries to restore the previous bundle and reports the backup location if
restoration cannot finish. Reference exports always require a separate, empty
folder.

The edit checks geometry, draw order, opacity, colours and clipping at ten poses,
including physics steps. With preview textures it also checks three small CPU
renders. Use the optional headless example for a Cubism 5.0 reference export.
It checks undo and redo and requires the direct export and the export from
the reopened copy to produce identical planned files. Both outputs must be new.

~~~text
cargo run --release -p ayatsuri-editor --example mesh_ids -- source.cmo3 map.json reference/Model.model3.json copy.cmo3 new_bundle --vtube
~~~

Omit the final flag to leave out the VTube Studio settings. The example
keeps the reference base name and exports expressions and physics.
