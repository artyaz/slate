// Shared handoff between the stage, choreography director and facial director.
// Keep explicit shot data separate from the user's brief, including on re-directs.
export function describeSet(scene, shot) {
  const terrain = scene?.terrain;
  const set = terrain ? {
    title: terrain.title, extent: [terrain.size_x, terrain.size_z],
    base_height: terrain.base_height, features: terrain.features,
    moon_direction: terrain.atmosphere?.moon_direction,
    fog_density: terrain.atmosphere?.fog_density,
  } : 'Level floor at y=0';
  return JSON.stringify({
    set, lighting: scene?.lighting_mood, notes: shot.notes,
    coordinates: 'Y up. Waypoint Y is local clearance above terrain. Camera Y is absolute world height.',
    placements: shot.prop_placements?.map(({object_id, position, rotation_deg, scale}) =>
      ({object_id, position, rotation_deg, scale})),
    existingActing: shot.facial_tracks?.map(t => ({
      actor: t.character_id, beats: t.beats.map(b => [b.frame, b.label, b.gaze_note]),
    })),
  });
}

export function actorStart(shot, id, index) {
  return shot.choreography?.actors?.find(a => a.actor_id === id)?.waypoints?.[0]?.position
    ?? [-1.2 + index * 2.2, 0, 0.5];
}

export function actingBrief(brief, shot, actorId) {
  const plan = shot.choreography;
  const actor = plan?.actors?.find(a => a.actor_id === actorId);
  if (!actor?.waypoints?.length) return brief;
  const blocking = actor.waypoints.map(w => ({
    frame: w.frame, action: w.action, note: w.note, facing: w.facing_deg,
    headYaw: w.pose_offsets?.head_yaw_deg, headPitch: w.pose_offsets?.head_pitch_deg,
    torsoTwist: w.pose_offsets?.torso_twist_deg,
  }));
  const shots = plan.camera_cues?.filter((c,i,cues) => !i || c.note !== cues[i-1].note ||
    c.shot_size !== cues[i-1].shot_size || c.frame === cues[i-1].frame+1).map(c => [c.frame,c.shot_size,c.note]);
  return [brief, 'Synchronize to this existing blocking. Use local eye direction relative to the turned head. ' +
    'Anticipate a new focus with the eyes, settle the gaze as the head catches up, and give the audience time to read the decision.',
    ...(actor.stops?.length ? ['For each emergency stop, let discovery register in the eyes before the heel plants. ' +
      'Catch breath and interrupt the blink at impact. Delay relief until balance is safe.'] : []),
    JSON.stringify({summary: plan.staging_summary, blocking, stops:actor.stops, shots})].join('\n');
}

export function cameraBrief(aspect) {
  return (aspect || '16:9') + ' frame, 36mm film gauge. Plan coverage by the story beat. ' +
    'Keep a stable axis and look room. Use adjacent frame cues for cuts. ' +
    'Verify a reaction is visible: for world yaw θ (body + spine + head), the face points ' +
    '[sin θ,0,cos θ]. For three-quarter views, put the camera on the forward side of the face. ' +
    'A long trailing view hides eyes. Terrain safety constrains feet, not the lens. ' +
    'Track continuous motion at steady distance and lens. Include a held reaction. ' +
    'Mark shot_size as wide, full, medium, close_up or insert as appropriate.';
}
