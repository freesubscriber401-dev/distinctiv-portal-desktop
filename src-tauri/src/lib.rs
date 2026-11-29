mod links;
#[cfg(target_os = "macos")]
mod macos;
mod portal;
mod user_agent;

use tauri_plugin_deep_link::DeepLinkExt;

pub fn run() {
    let mut builder = tauri::Builder::default();

    // Must be the first plugin: a second launch hands over its arguments and exits before
    // anything else starts.
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // Windows/Linux warm launch. macOS never passes links as arguments.
            #[cfg(target_os = "macos")]
            macos::bring_to_front(app);
            #[cfg(not(target_os = "macos"))]
            portal::focus(app);
            if let Some(target) = links::deep_link_in_args(&argv) {
                portal::open(app, target);
            }
        }));
    }

    let app = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                // Its click script calls back over IPC, which the remote portal is denied, so it
                // would swallow every target="_blank" click. Rust intercepts them instead.
                .open_js_links_on_click(false)
                .build(),
        )
        .manage(portal::State::default())
        .setup(|app| {
            // Installers register the scheme. This is only for `tauri dev` and portable Linux runs.
            #[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
            app.deep_link().register_all()?;

            // macOS warm launch, and a cold launch whose link arrives after setup. Not used on
            // Windows/Linux: there the single-instance plugin also raises this event, so handling
            // both would navigate twice.
            #[cfg(target_os = "macos")]
            {
                let handle = app.handle().clone();
                app.deep_link().on_open_url(move |event| {
                    macos::bring_to_front(&handle);
                    if let Some(target) = event.urls().iter().find_map(links::deep_link_target) {
                        portal::open(&handle, target);
                    }
                });
            }

            // Cold launch on every platform: start directly on the linked task.
            let launch_urls = app.deep_link().get_current()?;
            #[cfg(target_os = "macos")]
            let opened_by_link = launch_urls.as_ref().is_some_and(|urls| !urls.is_empty());
            let initial = launch_urls
                .and_then(|urls| urls.iter().find_map(links::deep_link_target))
                .or_else(|| links::deep_link_in_args(&std::env::args().collect::<Vec<_>>()));
            portal::create_window(app, initial)?;

            #[cfg(target_os = "macos")]
            {
                macos::setup(app.handle())?;
                // Tauri activated the app before the window existed.
                if opened_by_link {
                    macos::bring_to_front(app.handle());
                }
            }

            Ok(())
        })
        .on_window_event(portal::on_window_event)
        .build(tauri::generate_context!())
        .expect("failed to start Distinctiv Portal");

    app.run(|_app, _event| {
        // macOS: the Dock icon was clicked, or the app was opened again while running.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = _event {
            macos::raise(_app);
        }
    });
}
