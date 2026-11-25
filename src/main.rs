mod completion;
mod controls;
mod docx;
mod editor;
mod epub;
mod formats;
mod input;
mod pdf;
mod raster;
mod reader;
mod render_queue;
mod settings;
mod state;
mod text;

use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, px, size};
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let no_history = args.iter().any(|a| a == "--no-history");
    args.retain(|a| a != "--no-history");

    if args.len() == 1 && (args[0] == "--version" || args[0] == "-V") {
        println!("tv {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!(
            "ThingViewer (tv) — a minimal document reader\n\nUsage: tv [--no-history] [FILE]\n\nNo file resumes the last document. :open selects a supported document.\nhjkl pan · H/L viewport pan · J/K next/previous page\nr/R rotate · :darkmode-toggle · :recent · :help · :quit\n\nHistory: $XDG_STATE_HOME/thing-viewer/state.sqlite3 (default ~/.local/state).\n/ or ctrl-f search · n/N matches · drag + y copy · o contents\n:continuous-toggle · :highlight · :note TEXT · :notes\n:set NAME VALUE · :pin · :forget · :clear-history · :relocate OLD NEW"
        );
        println!("\nSupported formats: {}", formats::description());
        return ExitCode::SUCCESS;
    }

    if args.len() > 1
        || args
            .first()
            .is_some_and(|arg| arg.to_string_lossy().starts_with('-'))
    {
        eprintln!("tv: expected one document path; see --help");
        return ExitCode::FAILURE;
    }
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("tv: no graphical display; run inside a Wayland or X11 desktop session");
        return ExitCode::FAILURE;
    }
    let path = args.first().map(PathBuf::from);
    let settings = settings::Settings::load().unwrap_or_else(|error| {
        eprintln!("tv: {error:#}; using default settings");
        settings::Settings::default()
    });
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1050.), px(800.)), cx);
        let result = cx.open_window(
            WindowOptions {
                titlebar: None,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| reader::Reader::new(path, settings, no_history, window, cx),
        );
        match result {
            Ok(handle) => {
                let reader = handle.update(cx, |reader, window, cx| {
                    window.focus(&reader.focus);
                    cx.entity()
                });
                if let Ok(reader) = reader {
                    cx.on_window_closed(move |cx| {
                        if cx.windows().is_empty() {
                            let flushed = reader.update(cx, |reader, _| reader.flush_state());
                            cx.spawn(async move |cx| {
                                if let Ok(Err(error)) = flushed.recv_async().await {
                                    eprintln!("tv: cannot save reading position: {error}");
                                }
                                let _ = cx.update(|cx| cx.quit());
                            })
                            .detach();
                        }
                    })
                    .detach();
                }
            }
            Err(error) => {
                eprintln!("tv: cannot open window: {error:#}");
                cx.quit();
            }
        }
        cx.activate(true);
    });
    ExitCode::SUCCESS
}
