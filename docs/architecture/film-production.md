# FilmStage production and shot review

## What the night chase exposed

The original silent export of `night_cliff_chase` runs for 193 frames at 24 fps. Its 960 × 340 frame gives the actor less vertical room than the project’s 16:9 composition. The shot needs to communicate a pursuit, a mistake, recognition of danger and a decision without dialogue. These are the review notes for that export. Times are approximate.

| Time | What draws attention | What the generator and player need to do |
| --- | --- | --- |
| 0–1.33 s | The runner hunches into an even cycle. The feet drift and the body slows between strides. Repeating tufts, isolated mounds and a dark path give little sense of distance. The scalp shows through the curls. | Preserve velocity through passing marks, time the stride by distance, plant feet on the height field and vary the silhouettes and density of vegetation. Build a coherent hair mass underneath individual locks. |
| 1.33–2.67 s | The backward glance reads as looking up. The eyes disagree and the wide bright mouth can read as a grin. The brows, eyelids and jaw change together. A mitten silhouette crosses the face. | Give the gaze a focus relative to the turned head. Let a quick glance lead the head, then change the lids and jaw. Keep the resting expression neutral and give fingers independent joints and a grip pose. |
| 2.67–3.60 s | The camera sweeps around the actor too fast to establish the geography. The pine reads as stacked discs and the sea stacks as metal spikes with visible rings. The rim looks stepped. The empty horizon flattens the danger. | Stage a sustained view of the obstacle, separate near and far silhouettes, cluster forms with a consistent wind direction, and use atmospheric depth, rock faces and an explicit water surface where appropriate. |
| 3.60–4.25 s | The legs hold a split while the body moves forward, then snap together at the action change near frame 103. The stop lacks weight. | The previous player multiplied absolute time by instantaneous speed and eased to a stop at each waypoint. Accumulate movement phase, blend actions, and solve stance, compression and recovery against the ground. |
| 4.25–5.10 s | Both arms float forward at a similar height. The knees remain upright and the top of the head leaves the frame. The warning and lantern overlap each other at a small scale with little visible light. | Plan a braking foot, uneven arm timing and a clear silhouette. Protect the posed head while framing. Place props against actual ground and give luminous parts a visible local light. |
| 5.10–6.45 s | The actor hinges from the waist. The dark flat bottom looks like a box. An overhead swing and reversal pull attention off the recognition beat. | Shift weight through hips and knees. Hold the view long enough to read the fall distance. Separate water from the seabed and keep the actor clear of the descending slope. |
| 6.45–8.04 s | The turn looks mechanical. The face is visible too briefly and gets cropped again at the decision. The fists are symmetrical. | Separate eyes, neck, chest and feet in time. Resolve the turn into a held, readable expression. Use a motivated cut where a continuous orbit would cross the action axis. |

## How the production path works

The embedded Rust guides in `crates/slate-agents/src/papercraft_agents.rs` and the versioned skill packages both matter. The guides supply instructions to live model calls. Changing only a skill document leaves much of the running pipeline unchanged. Rebuild Studio after editing embedded guides.

The one-lead workflow in `viewer/papercraft/tools/film-production.mjs` starts from a brief. The director considers alternatives and produces a shared frame score. The character, terrain, wardrobe, hair and individual asset jobs use that direction. A continuity review checks the actual landscape before composition. The choreographer receives asset marks, terrain, starting pose, aspect and timing. After blocking, a separate camera operator chooses coverage. The facial director receives the chosen body motion, footfalls and camera timing. Studio’s individual direction controls share these handoffs through `viewer/slate-studio/shot-direction.mjs` and `camera-operator.mjs`.

Studio must run with the same provider endpoint and model as the CLI. Supply credentials through the environment. Each model stage records its inputs by digest, selected model and elapsed time in the output directory. The server builds GLBs, the garment compiler checks patterns, FilmStage poses and shades geometry, and the encoder writes video. These are deterministic engine operations. A model does not replace those operations. Do not add output folders or credentials to source control.

```sh
export SLATE_PROVIDER_ENDPOINT=https://api.commandcode.ai/provider/v1
export SLATE_PROVIDER_MODEL=meta/muse-ember-1.1
export SLATE_BASE_URL=http://127.0.0.1:8795
out=storage/films/headland
node viewer/papercraft/tools/film-production.mjs viewer/papercraft/examples/film/headland.json "$out"
node viewer/papercraft/tools/audit_film_shot.mjs "$out/project.json"
node viewer/papercraft/tools/render_film_video.mjs --project "$out/project.json" \
  --assets-dir "$out/assets" --width 960 --height 540 --out "$out/film.webm"
```

Reuse a directory with the same Studio database to resume completed stages. Pass an optional third argument with a path to performance notes to direct another take. Copy the previous project and take first if comparing versions. Use a fresh output directory after changing embedded server prompts or switching databases.

## Directing an existing performance

In **Choreography**, block the actors first. Add optional camera notes, then choose **Direct camera from blocking**. Select a card under **Camera setups** to jump to its first frame. Each card shows the lens, support and the operator’s reason for the shot. **Preview through camera** switches between the film gate and the editable stage. Use **Save Choreography** to persist the edit. A change to the blocking during inference invalidates the pending plan.

The `slate.camera-operator` skill runs in a fresh scene-model session through `POST /api/ai/camera-operator`. It receives the landscape, object marks, body and head directions, stop events and any existing facial timing. It chooses a sequence of setups. The compiler converts relative marks into editable world-space cues. Adjacent cues on opposite sides of each edit give a hard cut. A locked lens stays at one mark. A dolly follows the path smoothly. Handheld and running supports add deterministic motion in camera space at the chosen intensity. No shot type is mandatory. A low insert can let the actor cross and leave the frame.

For full and wide tripod shots, the compiler checks terrain between the lens and the ankle at the anchor, endpoints and stop marks. It can raise the whole setup by up to two world units. This guard cannot see individual stalks or props. Moving the setup to a clear side is often the better direction.

Each optional `actors[].stops[]` event supplies `plant_frame`, `skid_end_frame`, `catch_frame`, `settle_frame`, `lead_foot` and `intensity`. The waypoints still determine how far the actor travels. Leave distance for the skid. Plant the heel while speed is high, decelerate across the next few frames and allow the chest to pass the hips. The trailing step and delayed arms counter the fall. On suitable surfaces the shoe also leaves a pressure mark and throws loose material. Walking into an ordinary pause needs no stop event.

The retake command preserves a single-lead set without hand attachments. By default it requests fresh rehearsal, camera and facial passes. Use `--camera-only` to keep the acting or `--blocking-only` to cache rehearsal for inspection. Use a separate output directory for each version and keep the provider and model fixed.

```sh
node viewer/papercraft/tools/retake-film.mjs "$out" "$out-rehearsal" movement-notes.txt
node viewer/papercraft/tools/retake-film.mjs "$out-rehearsal" "$out-coverage" lens-notes.txt --camera-only
node viewer/papercraft/tools/audit_film_shot.mjs "$out-coverage/project.json" --frames
```

## Review before delivery

- Check the preflight results for lost eyes, crown clearance, ankle penetration and unexpected cuts. Add `--frames` for the individual measurements. Intentional inserts and establishing views are counted separately. `missedPlant` checks framing and cuts during plant through catch. `plantBankRisk` checks the two ankle sightlines against the terrain with an allowance for low vegetation. These estimates cannot see a prop hiding a face, a shoe intersecting a rock, or a bad expression.
- Inspect the actual render in motion, then step through the stop, both sides of cuts and the last held expression. Check which side the threat is on, whether the actor sees the warning before braking and whether the last thought is legible without the brief.
- Measure frame capture and encoding separately from model latency. Compare identical frame ranges, dimensions, render settings and hardware. A sparse diagnostic sweep is not a full export benchmark.

## Export controls

Use `--quality final` for delivery. This is the default. For quick reviews, `--draft` disables multisample antialiasing, uses basic shadows and renders at 75% of each dimension before scaling back to the requested size. Use `--draft-scale 1` to keep the requested pixel dimensions during draft capture.

With `--workers auto`, native graphics uses one browser. The software path uses up to four browsers for long shots, limited by available processors and memory. Each browser takes every Nth frame. The encoder queues the results in timeline order, so a slow first frame cannot move a later frame ahead of it. Set `--workers 1` to diagnose differences. Use `--profile` for per-worker timings and `--timeout` for the maximum time without progress in milliseconds, including the final encoder flush.

The video exporter and still renderer share `webgl-backend.mjs`. In automatic mode, Chromium can use a GPU on a host with a readable render device. Headless Linux without a usable render node selects Mesa lavapipe if installed, then SwiftShader if Mesa is absent. Set `SLATE_WEBGL` to `native`, `mesa` or `swiftshader` to test a specific backend. The selection describes the requested driver. Check the actual WebGL renderer when diagnosing a fallback. The tools require Chromium and ffmpeg with MJPEG input and VP9 WebM output. Set `CHROME_BIN` and `FFMPEG_BIN` if needed.

Frame numbers start at zero. The final frame of a 192-frame shot is 191. End bounds are inclusive. A step of eight in a 24 fps movie captures a 3 fps review copy. Use step one to judge motion. Video frames stream to the encoder as they arrive. Use `--keep-frames` to retain JPEGs beside the output. The previous WebM remains intact until the new file encodes successfully.

## Revising a take

If the performance is approved and the lens or set dressing is at fault, use the camera and layout review command. It sends the camera cues, measured viewing angles, terrain, cast path and object marks to the same model. It accepts moves only for static objects without a pickup or other interaction. Placement and duplicate static keys move together. The new take is written separately and can be rendered offline.

```sh
node viewer/papercraft/tools/review-film.mjs "$out" "$out-next" coverage-notes.txt
node viewer/papercraft/tools/render_film_video.mjs --project "$out-next/project.json" \
  --assets-dir "$out-next/assets" --width 960 --height 540 --out "$out-next/film.webm"
```

For example, the first headland take kept the projected eye joints on screen in every frame, yet the camera looked at the back of the head for 117 of 192 frames. The second take reduced that to 26 but a tree crossed the reaction and the camera looked into the near grass. A ray from the lens to the head detected the trunk in the rendered scene. The third take moved the tree, showed the profile at the brake and looked over the shoulder to the sea. The continuous camera move now accounts for bank height along the path. Intentional rear views can be useful when the audience needs to see what the actor sees.

Treat the viewing angle counts as diagnostics. The audit calls a head direction within 65 degrees of the camera frontal or three-quarter. It flags a rear view at 100 degrees or more. It checks a 0.13-unit ankle penetration tolerance. During capture the renderer also warns about opaque prop geometry on the ray to the center of the head. Partial branch crossings, terrain and exact foot silhouettes still need visual inspection.

## Initial headland run through take 3

The final take contains 192 frames at 24 fps, 960 × 540, with no audio. The 14 recorded model stages, including the camera review, used Command Code `meta/muse-ember-1.1`. The saved project passed Studio validation with three placed assets, 20 camera cues and 31 facial beats. The final preflight counted 132 frontal or three-quarter views, 29 rear views and 31 intermediate profiles. There were no eye or crown projection violations and no ankle penetrations beyond the audit threshold. The final capture reported no prop intersections on the central head ray.

On the four-core ARM host, the original ten-frame capture test at 640 × 360 took 67.4 seconds. The integrated Mesa path took 15.15 seconds on the same range with the shader cache warmed, plus about half a second to finish encoding. The first 960 × 540 export took 168.62 seconds including encoding. The parallel exporter completed the same 192 frames in 131.77 seconds, including VP9 encoding, with four Mesa workers on this host. This reduced wall time by 21.9%. All 192 JPEGs matched byte for byte before encoding. The two WebM files use different VP9 settings. Hardware acceleration and faster-than-playback rendering have not been demonstrated. The original 14-minute timing came from the user and used a different frame shape.

The review of the final WebM still shows a stark camera-side change on the braking step at 4.33 seconds. The warning pictogram is hard to see edge-on. The cliff face and distant hills have little surface detail, the hair clumps and trees read as stylized geometry, and the arms can look held through parts of the sprint. The eye direction and jaw read more clearly than the subtle cheek motion. These remain useful targets for art and rig development.

## Headland rehearsal and coverage review

The follow-up kept the original character, costume, terrain and three props from the headland production. The new rehearsal and facial pass each used Command Code `meta/muse-ember-1.1`. The same model operated the camera twice. Both requests included direction from the visual review. The second request specified the desired side of the action, examples of useful lens positions and the important moments to cover. The model chose the delivered setup boundaries and marks.

The first rehearsal put a good shoe pass over the moment of recognition. In the following locked shot, a bank and tall grass hid the skid. The ankle joints projected inside the picture, so the original framing test passed. The new terrain test caught the bank on all 12 frames from plant through catch. Checking the trajectory before fixing the tripod would have raised that original setup by 0.95 units. The second operator pass found a clear angle from the other end of the bank. The new guard leaves that setup unchanged.

The automated production and retake commands now run the same joint and terrain checks before accepting coverage. When a face or crown is lost, a cut hides a plant or a bank blocks the shoes, the operator gets one opportunity to revise the edit on the same model. It receives the previous setups and the affected frame ranges. The planner compares missed plant frames first, then face framing. A tie keeps the original edit. Renaming a missed reaction as an insert does not count as recovering it. Studio’s interactive button leaves the decision to request another version with the user.

| Screen time | Coverage | What to look for |
| --- | --- | --- |
| 0.00–0.71 s | Fixed 21 mm insert | The shoe grows rapidly as it passes the low lens. A short exit gives the cut a direction. |
| 0.71–1.58 s | 35 mm dolly | The runner turns over his shoulder while his legs keep moving down the path. |
| 1.58–2.92 s | 26 mm front run | The operator retreats with a small step-driven roll. The eyes drop and the jaw opens as the runner sees the danger. |
| 2.92–4.42 s | Fixed 28 mm full view | The right heel plants at frame 73, slides until 80, and the trailing foot catches at 84. The hips drop, the arms separate and the upper body pitches toward the lip. Balance returns by 98. |
| 4.42–6.92 s | High 21 mm over the shoulder | The water appears below. The head begins the change of direction before the body turns back. |
| 6.92–8.00 s | Closing portrait | The runner turns toward the unseen threat, blinks and sets his jaw. |

On the second angle pass the contact and recovery occur at playback speed. The plant-to-catch interval is 11 frames, about 0.46 seconds at 24 fps. The lens holds through the whole recovery. The root moves about 0.86 world units during the seven-frame skid. The sprint uses a partly curled hand with the thumb up. The fingers spread during loss of balance, and the two wrists follow the shoulders at different times. The new posing, lighting, shoreline and facial changes run on the shared 3D stage. No motion was added to the encoded video.

## Final engine pass and remaining limitations

The selected camera and acting keys were replayed unchanged for the last two engine passes. Review of the earlier frames showed spread palms during the sprint, a straight wall crossing the water, sharp isolated curls, a bright tooth line during a lip press and a weak contact shadow under the shoe. The current character factory shapes the curl clusters and contracts the painted brow toward the bridge of the nose. The hand rig curls the fingers through the sprint and guards the raised knee. The terrain now meets the sea below the waterline. FilmStage shades the ground directly under each heel and forefoot, including a raised toe on a sloped path.

The delivered film has 192 frames at 24 fps, 1280 × 720, with no audio. All 18 creative stage records name `meta/muse-ember-1.1`. The extra project creation record represents a local database operation. Studio saved and reloaded the 24 camera cues, four stop marks and 36 facial beats. The audit found five cuts and 17 frames of deliberate shoe coverage. It found no lost eye or crown projections outside those inserts, no missed plant frames, no bank warnings during braking and no ankle penetration beyond 0.13 units. These are specific checks on one performance.

The final capture stopped after frame 167. Re-rendering frames 164–191 with the same source files gave byte-identical overlap on all four shared JPEGs. A single VP9 encode of the complete sequence played through in Chromium with 192 frames, zero drops and zero corrupt frames. The final review included the cut at frame 166 and the blink through the last held frame. Real-time rendering was outside the scope of this pass.

### What still reads as procedural

- At about one second the upward chin tilt can make the glance look aimed above the pursuer. The facial controls support local gaze, but the scene has no explicit offscreen target for both eyes to follow through the turn.
- During the skid the leading heel is visible. Foreground grass still crosses part of the trailing shoe. The audience sees the back of the warning board, so the lantern carries most of the warning. Prop orientation and grass silhouettes need a view-dependent review beyond the joint checks.
- Around 4.5–5.5 seconds the view down to the water holds almost still. The water has surface movement but little evidence of waves hitting rock. The straight cliff lip and sparse distant forms still make the depth difficult to judge.
- In the closing portrait the brows and blink read clearly. The cheeks and jaw have a limited range of soft movement, the curls form fairly regular clusters, and the jacket moves closely with the torso. More subtle facial deformation, uneven grooming and cloth follow-through would help sell the final breath.
