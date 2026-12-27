---
name: papercraft-model
description: Turn one subject brief into reviewed, importable papercraft-gen JSON with cartoon proportions, expressive rigs and UV paint directions. Also use for papercraft design critique, texture planning and GLB export.
---

## One request, one result

Read [the shared workflow and format](references/model.md). The viewer embeds this same guide. For a creation request, take the subject through design selection, construction, critique, revision and validation in one invocation. Handle creative choices internally unless the user asks to choose. Use the guide's conditional delegation for independent design and, only if needed, a second review. Complete the work yourself when delegation is unavailable. Never require the user to copy another prompt or coordinate agents.

Default to one complete importable JSON object. If a file is requested, save it to the requested or a fresh path and link it. Preserve explicit constraints and any existing work. A critique, tool change or discussion of a reference does not authorize creating, retargeting or modifying a figure.

## Verification and other deliverables

- **Creation**. Apply section 6 to the final draft. When working in a papercraft-gen checkout with permission to run local checks, validate the new specification in a fresh temporary directory with the CLI commands below. Correct errors before delivery. Use available projections to assess the pose and revise when needed. Distinguish structural checks from visual inspection. Never overwrite the active viewer assets to perform a check.
- **Concept or critique only**. Give the requested alternatives or a prioritized diagnosis with a predicted visual effect and a test for each change. Stop at that scope. If projections are available, compare the outline at rest and at the strongest beat. In the viewer, Review can hide one surface without moving its children. Treat estimates as cues for investigation.
- **Paint brief**. Preserve island assignments when reusing art. Group part descriptions, orientation and palette by island. Flag incompatible markings and duplicated facial features. Include full JSON only if requested. Do not send anything to an external provider on the user's behalf without authorization.
- **Preview or export**. Use a separate output directory. Run `cargo run --release -- template <spec> <dir>`, then `cargo run --release -- paper <spec> <dir>/paper.png`, then `cargo run --release -- pack <spec> <dir>/uv_map.json <dir>/paper.png <dir>/model.glb`. Substitute the matching painted PNG in the last command when supplied. Check hierarchy, animation channels and render before reporting them as verified.

The browser keeps imports in memory. Preserve unsaved work before leaving. The generator supports articulated rigid pieces and local morphs. Do not promise continuous skinned anatomy, collision solving, inverse kinematics or anatomical muscle simulation.
