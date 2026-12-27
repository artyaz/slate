# Designing the read before painting

The working hypothesis is that shape selection is a bigger bottleneck than paint fidelity. A perfect material cannot change the outside edge of a sleeve or move an elbow pivot. The compact model prompt and the independent review loop give the generator two chances to catch this.

## What to decide

**Anatomy is a constraint on the gesture.** The outer edge may come from skin, a garment or a prop. The hinge can sit inside any of them. Trace the load from the contact point to the acting mass, then check whether the outline communicates that action. Compare the same gesture from the front, at 45 degrees and in profile. Animation Mentor's [discussion of staging and construction](https://www.animationmentor.com/blog/solid-drawing-the-12-basic-principles-of--animation/) connects the line of action, support and asymmetric poses. The [D’source character design course](https://www.dsource.in/course/character-design-animation/attributes-and-proportions) explores how changing proportions changes a character's read.

**A useful exaggeration needs a consequence.** If the head grows, reconsider the neck overlap and the amount of room for the rising hands. If the hands grow, move the elbow or turn the chest so the gesture can clear it. A useful test is whether the pose remains recognizable when the surface color disappears. The suggested range in the guide is a starting point for this paper style. Different characters should reach different outcomes.

**Simplification depends on the shot.** Remove a surface in Review. If the shape reads equally well without it, ask whether the piece moves, supports another element, or carries a critical expression. A projecting thumb that makes a pointing gesture legible can earn its place even if it changes almost no pixels. If a form needs a continuous tangent, change a cross-section. If it only transmits motion, use a joint. If the difference is confined to the surface, use paint.

**Separate rigid motion and deformation.** [Khronos node animation](https://github.khronos.org/glTF-Tutorials/gltfTutorial/gltfTutorial_007_Animations.html) moves a hierarchy. [Morph targets](https://github.khronos.org/glTF-Tutorials/gltfTutorial/gltfTutorial_017_SimpleMorphTarget.html) change a surface with weighted offsets. The [Blender shape-key guide](https://docs.blender.org/manual/en/5.2/animation/shape_keys/introduction.html) explains why facial action often needs both. The viewer exposes a small set of bend and compression controls. A control on the parent needs to carry the whole eye if the pupil must follow it.

**Paint is shared surface information.** A pattern crossing a UV seam or repeated on every face can undermine a clean silhouette. [Blender's seam guide](https://docs.blender.org/manual/en/4.0/modeling/meshes/uv/unwrapping/seams.html) describes the tradeoff. Use material descriptions for repeated islands, unique islands for localized motifs and separate controls for moving landmarks. Full JSON is an optional supplement to the grouped paint instructions.

## How to compare the next two proposals

Keep the brief, viewpoint and intended emotion fixed. Change the distribution of mass or the gesture. Compare without paint first. Ask someone to name the action, the support and the focal point at a glance. At the strongest beat, check whether a prop merges with a limb or the face disappears behind the gesture. Prefer the clearer design even if it uses fewer surfaces. Only then compare the atlas and paint. This is a proposed evaluation method, not evidence that a specific generator will get proportions right.

Review uses orthographic projections of the current pose. Coverage loss measures outer area only. It cannot infer intent, judge internal detail, prove physical contact, or detect all collisions. Head counts and eye sizes depend on role labels, pose and projected bounds. Treat them as questions for the designer.
