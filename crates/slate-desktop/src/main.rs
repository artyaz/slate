//! Entry point for `slate-studio` — Native macOS Metal GPUI Desktop Studio for Slate.

#![forbid(unsafe_code)]

use gpui::{
    point, prelude::*, px, size, App, Bounds, Menu, MenuItem, SystemMenuType, TitlebarOptions,
    WindowBounds, WindowOptions,
};
use gpui_platform::application;
use slate_desktop::backend::StudioBackend;
use slate_desktop::studio_app::{
    bind_studio_keys, ExportVideo, NextComment, OpenModelsModal, OpenNewFilmModal,
    OpenNewSceneModal, OpenProjectsModal, PrevComment, QuitApp, RenderSequence, ReviseFromComments,
    SlateStudio, StepNextFrame, StepPrevFrame, TogglePlay,
};
use slate_desktop::text_input::bind_text_input_keys;
use std::path::PathBuf;

fn parse_storage_arg() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--storage" && i + 1 < args.len() {
            return Some(PathBuf::from(&args[i + 1]));
        }
        i += 1;
    }
    None
}

fn main() {
    let storage_override = parse_storage_arg();
    let backend = match StudioBackend::boot(storage_override) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: failed to boot Slate Studio backend: {e}");
            std::process::exit(1);
        }
    };

    application().run(move |cx: &mut App| {
        bind_text_input_keys(cx);
        bind_studio_keys(cx);

        cx.on_action(|_: &QuitApp, cx: &mut App| {
            cx.quit();
        });

        cx.set_menus([
            Menu::new("Slate Studio").items([
                MenuItem::action("Models & Endpoints…", OpenModelsModal),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit Slate Studio", QuitApp),
            ]),
            Menu::new("File").items([
                MenuItem::action("New Film Project…", OpenNewFilmModal),
                MenuItem::action("Switch Project…", OpenProjectsModal),
                MenuItem::separator(),
                MenuItem::action("Export Video (MP4)…", ExportVideo),
            ]),
            Menu::new("Scene").items([
                MenuItem::action("New Scene…", OpenNewSceneModal),
                MenuItem::action("Revise Scene from Comments", ReviseFromComments),
                MenuItem::separator(),
                MenuItem::action("Pre-Render Sequence on Metal", RenderSequence),
            ]),
            Menu::new("Playback").items([
                MenuItem::action("Play / Pause", TogglePlay),
                MenuItem::action("Step Back 1 Frame", StepPrevFrame),
                MenuItem::action("Step Forward 1 Frame", StepNextFrame),
                MenuItem::separator(),
                MenuItem::action("Previous Comment", PrevComment),
                MenuItem::action("Next Comment", NextComment),
            ]),
        ]);

        let bounds = Bounds::centered(None, size(px(1380.0), px(880.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Slate Studio".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.0), px(15.0))),
            }),
            ..Default::default()
        };

        let backend_clone = backend.clone();
        cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| SlateStudio::new(backend_clone, cx));
            let focus = view.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            view
        })
        .detach_and_log_err(cx);

        cx.activate(true);
    });
}
