export function renderRange(project, args) {
  for (const movie of project.movies || []) for (const act of movie.acts || [])
    for (const scene of act.scenes || []) for (const shot of scene.shots || []) {
      if (args.shot && args.shot !== shot.id) continue;
      const {width,height,step,start,end = null} = args;
      const last = end ?? shot.duration_frames - 1;
      const fps = args.fps ?? movie.fps ?? project.fps ?? 24;
      if (![width,height,step,start,last].every(Number.isSafeInteger) || width < 2 || height < 2 ||
          step < 1 || start < 0 || last < start || last >= shot.duration_frames ||
          !(Number.isFinite(fps) && fps > 0)) throw Error('Invalid video size, rate or frame range');
      return {last, count:Math.floor((last-start)/step)+1, fps:fps/step};
    }
  throw Error('Requested shot does not exist');
}
