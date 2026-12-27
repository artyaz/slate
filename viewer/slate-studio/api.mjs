// Thin async REST client for Slate's Laravel Rust Web Studio API (`/api/*`).

async function request(path, options = {}) {
  const headers = { ...(options.headers || {}) };
  if (options.json !== undefined) {
    headers['Content-Type'] = 'application/json';
    options.body = JSON.stringify(options.json);
    delete options.json;
  }
  const resp = await fetch(path, { ...options, headers });
  const text = await resp.text();
  let data = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = { raw: text };
  }
  if (!resp.ok) {
    throw new Error(data?.error || `HTTP ${resp.status} ${resp.statusText}`);
  }
  return data;
}

export const api = {
  health: () => request('/api/health'),
  getAiConfig: () => request('/api/ai/config'),
  saveAiConfig: (payload) => request('/api/ai/config', { method: 'PUT', json: payload }),
  listSkills: () => request('/api/ai/skills'),

  listProjects: () => request('/api/projects'),
  createProject: (payload) => request('/api/projects', { method: 'POST', json: payload }),
  getProject: (projectId) => request(`/api/projects/${encodeURIComponent(projectId)}`),

  createMovie: (projectId, payload) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/movies`, { method: 'POST', json: payload }),
  saveMovie: (projectId, movieId, movie) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/movies/${encodeURIComponent(movieId)}`, {
      method: 'PUT',
      json: movie,
    }),

  randomizeCharacter: (seed) =>
    request('/api/characters/randomize', { method: 'POST', json: seed !== undefined ? { seed } : {} }),
  shuffleCharacter: (character, section, seed) =>
    request('/api/characters/shuffle', { method: 'POST', json: { character, section, seed } }),
  createCharacter: (projectId, payload) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/characters`, { method: 'POST', json: payload }),
  updateCharacter: (projectId, charId, payload) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/characters/${encodeURIComponent(charId)}`, {
      method: 'PUT',
      json: payload,
    }),
  deleteCharacter: (projectId, charId) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/characters/${encodeURIComponent(charId)}`, {
      method: 'DELETE',
    }),
  saveCharacterSnapshot: (projectId, charId, angle, png_base64) =>
    request(
      `/api/projects/${encodeURIComponent(projectId)}/characters/${encodeURIComponent(charId)}/snapshots`,
      { method: 'POST', json: { angle, png_base64 } }
    ),

  createObject: (projectId, payload) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects`, { method: 'POST', json: payload }),
  updateObject: (projectId, objId, payload) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects/${encodeURIComponent(objId)}`, {
      method: 'PUT',
      json: payload,
    }),
  deleteObject: (projectId, objId) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects/${encodeURIComponent(objId)}`, {
      method: 'DELETE',
    }),
  getPaintBrief: (projectId, objId) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects/${encodeURIComponent(objId)}/paint-brief`),
  uploadObjectTexture: (projectId, objId, pngBase64) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects/${encodeURIComponent(objId)}/texture`, {
      method: 'POST',
      json: { png_base64: pngBase64 },
    }),
  generateObjectTexture: (projectId, objId, extra_prompt) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects/${encodeURIComponent(objId)}/generate-texture`, {
      method: 'POST',
      json: { extra_prompt },
    }),
  resetObjectTexture: (projectId, objId) =>
    request(`/api/projects/${encodeURIComponent(projectId)}/objects/${encodeURIComponent(objId)}/reset-texture`, {
      method: 'POST',
      json: {},
    }),

  aiCharacterDesign: (payload) => request('/api/ai/character-design', { method: 'POST', json: payload }),
  aiFacialActing: (payload) => request('/api/ai/facial-acting', { method: 'POST', json: payload }),
  aiCameraOperator: (payload) => request('/api/ai/camera-operator', { method: 'POST', json: payload }),
  aiChoreography: (payload) => request('/api/ai/choreography', { method: 'POST', json: payload }),
  aiObjectGenerate: (payload) => request('/api/ai/object-generate', { method: 'POST', json: payload }),
  aiSceneCompose: (payload) => request('/api/ai/scene-compose', { method: 'POST', json: payload }),
  aiTerrainDesign: (payload) => request('/api/ai/terrain-design', { method: 'POST', json: payload }),
};
