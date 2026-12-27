# Papercraft Interactive Browser Viewer

Serve this directory locally to inspect generated `.glb` models, UV templates, animation clips, and 3-view silhouette reviews in the browser:

```sh
python3 -m http.server 8080 --bind 127.0.0.1 --directory viewer/papercraft
```

Then open `http://127.0.0.1:8080/`. You can import any `spec.json` or painted texture produced by `slate-app papercraft generate`.
