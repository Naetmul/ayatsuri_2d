# Checking mesh positions

Open **Export Model** and select the runtime `.moc3` tab. When working with
an imported `.cmo3`, expand **Edit points at import** to see which meshes
have moved more than one canvas pixel from their unrigged artwork. Mirroring
and deformers can move the same artwork to a different part of the canvas.
The list describes the import and stays separate from export warnings.

## Checking an export

Every runtime export evaluates the prepared model and the decoded bytes
of the new `.moc3`. This checks the effect of encoding after export
preparation. A difference already present in the prepared model needs a
separate baseline.

Under **Reference**, choose one of the following if you have a baseline.

- **Compare .moc3…** reads a single runtime file for position comparison.
  It leaves texture and settings choices with the current project.
- **Select .model3.json…** also uses the existing bundle migration workflow,
  including its compatibility checks and texture requirements.

Use an empty output folder outside the entire reference directory for
either choice. An empty subfolder of the reference is also protected.

If the original mesh IDs have changed, use **Load ID map…** with the saved
[old-to-new map](art-mesh-ids.md). A standalone comparison checks every
rename against both files. Each source must exist in the baseline, and
each destination must exist in the export. A bundle export can also
include a verified complementary mask created after the baseline.

If a map fails to load, export stays disabled until you select a valid file
or explicitly clear the selection. Cancelling a retry preserves the error.
Clearing the map returns to the current session's history. The editor uses
only history entries still applicable to the selected baseline.

The results window opens after exporting a project with import information,
when a reference was selected, or if the conversion needs attention. Other
successful checks go to the log. A difference against a previous release
may reflect an intended edit. Only the comparison with the model immediately
before encoding isolates conversion drift. Checks are diagnostic and leave
the exported bytes unchanged. **Copy report as JSON** includes separate
`edit_points`, `conversion` and optional `reference` sections.

## Reading the measurements

- Both sides use Ayatsuri2D's runtime. Pose 0 applies the baseline defaults.
  Pose 1, when needed, uses the parameter values captured in the editor.
  Parameters match by ID. Extra controls use their own defaults unless
  supplied. The check runs no additional physics or animation steps.
- Each mesh reports its largest absolute X or Y difference over the tested
  poses, in canvas pixels. A mesh counts once when this exceeds 1 px.
  Pose and vertex indices start at zero. The signed offset is the exported
  coordinate minus the baseline coordinate in runtime axes.
- Matching requires the same canvas, vertex count and triangle indices.
  Zero-opacity meshes still carry measurable geometry. Missing meshes,
  incompatible topology, inactive poses, missing baseline parameters and
  an empty match set make the comparison incomplete. Check
  `poses_compared` for partial coverage. Added meshes and controls appear
  separately. Changed defaults are listed even when aligned poses match.
- A position match does not establish matching textures, visibility, masks,
  shading or physics. For visual fidelity, also test the intended player.

## Comparing two existing files

Run the example without opening or writing a project. Both flags are optional.

~~~text
cargo run --locked --release -p ayatsuri-editor --example compare_positions -- baseline.moc3 export.moc3 --ids map.json --poses poses.json
~~~

Without `--poses` the comparison uses the baseline defaults. To evaluate
more inputs, supply a nonempty UTF-8 JSON array of parameter overrides.
Use an empty object to include the default pose.

~~~json
[
  {},
  { "ParamAngleX": -15 },
  { "ParamAngleX": 15 }
]
~~~

Each parameter ID may occur only once per pose. You can use the same ID in
different poses. Duplicate or unknown parameters, invalid ranges, invalid
maps and incompatible canvases are errors.
The example writes JSON to standard output. Exit code 0 means all baseline
meshes were covered within tolerance. Code 1 indicates an input or evaluation
error, 2 indicates a measured difference over 1 px, and 3 indicates incomplete
coverage. When coverage is incomplete, check the measured differences too.
