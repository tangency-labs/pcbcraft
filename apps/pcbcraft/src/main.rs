//! PCBCraft on the desktop.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{ffi::OsString, path::PathBuf};

use pcbcraft_app::{PcbApp, TrackpadDetection, desktop_window_chrome, diagnostics::Level};

const USAGE: &str = "Usage: pcbcraft [--log-level LEVEL] [--log-file LEVEL] [--live-mcp-connection-file FILE] [PROJECT]";

#[derive(Debug, Default, PartialEq, Eq)]
struct Startup {
    project: Option<PathBuf>,
    connection_file: Option<PathBuf>,
    stderr: Option<Level>,
    file: Option<Level>,
}

/// Preserve native paths and accept each launch option once, on either side of the project.
fn startup_options<I: IntoIterator<Item = OsString>>(args: I) -> Result<Startup, &'static str> {
    let mut args = args.into_iter().skip(1);
    let mut startup = Startup::default();
    while let Some(arg) = args.next() {
        if arg == "--live-mcp-connection-file" && startup.connection_file.is_none() {
            let path = args.next().filter(|path| !path.is_empty() && !path.to_string_lossy().starts_with('-')).ok_or(USAGE)?;
            startup.connection_file = Some(path.into());
        } else if arg == "--log-level" || arg == "--log-file" {
            let dest = if arg == "--log-level" { &mut startup.stderr } else { &mut startup.file };
            if dest.is_some() {
                return Err(USAGE);
            }
            *dest = Some(Level::parse(args.next().as_deref().and_then(|s| s.to_str()).ok_or(USAGE)?).ok_or(USAGE)?);
        } else if arg.to_string_lossy().starts_with('-') || startup.project.is_some() {
            return Err(USAGE);
        } else {
            startup.project = Some(arg.into());
        }
    }
    Ok(startup)
}

/// Swapchain surface settings for the desktop window.
///
/// Windows and Linux keep `LOW_LATENCY` (`desired_maximum_frame_latency = 1`, eframe's own default),
/// so panning, zooming and dragging follow the pointer a frame sooner. On macOS, Metal's `CAMetalLayer`
/// maps `desired_maximum_frame_latency = 1` to `maximumDrawableCount = 2` (double buffering instead of
/// Apple's default three drawables): in full-screen direct-to-display scanout on Apple Silicon, and in
/// windowed mode when GPU work approaches a 120 Hz frame budget, `nextDrawable()` blocks until vblank
/// and ProMotion displays drop to 60 or 40 FPS. `HIGH_THROUGHPUT` (`desired_maximum_frame_latency = 2`,
/// three drawables) keeps Metal aligned with Apple's default and `egui-wgpu`'s iOS rule.
fn surface_config(macos: bool) -> eframe::egui_wgpu::SurfaceConfig {
    if macos { eframe::egui_wgpu::SurfaceConfig::HIGH_THROUGHPUT } else { eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY }
}

/// The name eframe has always stored settings under. Settings stay in this folder now that the
/// window carries the desktop [`pcbcraft_app::APP_ID`], which eframe would otherwise use.
const STORAGE_NAME: &str = "PCBCraft";

/// Configure the desktop window size, app ID, icon, app-owned title bar and renderer surface.
///
/// The app ID matches the Linux desktop entry so task managers show its icon. Settings keep
/// loading from the existing `STORAGE_NAME` folder; with no known data folder, eframe falls back
/// to its own choice.
fn native_options() -> eframe::NativeOptions {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title(pcbcraft_app::APP_TITLE)
        .with_app_id(pcbcraft_app::APP_ID)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size(pcbcraft_app::MAIN_WINDOW_MIN_SIZE);
    if let Some(icon) = pcbcraft_app::app_icon() {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions {
        viewport: desktop_window_chrome(viewport),
        persistence_path: eframe::storage_dir(STORAGE_NAME).map(|dir| dir.join("app.ron")),
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration::default().with_surface_config(surface_config(cfg!(target_os = "macos"))),
        ..Default::default()
    }
}

/// Dispatch the bundled CLI before diagnostics, window setup or project parsing.
fn main() -> std::process::ExitCode {
    use std::process::Termination;
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--cli")) {
        return pcbcraft_cli::run(args.collect());
    }
    desktop().report()
}

/// With only `--help` or `-h`, print usage to stdout and return success before logging or opening a window.
/// Otherwise read the command line and open the desktop window. A usage error prints to stderr and exits
/// with status 2 before any window opens. Otherwise the app starts with the integrated title bar
/// and the animated launch splash, then opens a project named on the command line. A launch with
/// a live MCP connection file skips the splash and starts that connection.
fn desktop() -> eframe::Result {
    // Usage errors exit before the window is created, so a mistyped command line never opens one.
    let args = std::env::args_os().collect::<Vec<_>>();
    if args.len() == 2 && (args[1] == "--help" || args[1] == "-h") {
        println!(
            "{USAGE}\n  --log-level LEVEL  stderr (default warn)\n  --log-file LEVEL   Local rotating log (default off)\nLevels: off, error, warn, info, debug, trace"
        );
        return Ok(());
    }
    let mut startup = match startup_options(args) {
        Ok(project) => project,
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    };
    let _diagnostics = pcbcraft_app::diagnostics::start(eframe::storage_dir(STORAGE_NAME), startup.stderr, startup.file);
    // Keep the lease through eframe's final storage flush, not just App::drop.
    let lease = pcbcraft_app::GitCacheLease::acquire();
    let app_lease = lease.clone();
    // Without this, a precision touchpad's two-finger scroll arrives as wheel notches rather
    // than the precise, per-pixel units it reports on macOS. winit reads this when the event
    // loop is built, so it must run before `run_native` builds it.
    #[cfg(target_os = "windows")]
    winit::platform::windows::set_touchpad_wheels(true);
    eframe::run_native(
        STORAGE_NAME,
        native_options(),
        Box::new(move |cc| {
            use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

            let backend = match cc.display_handle().map(|h| h.as_raw()) {
                Ok(RawDisplayHandle::Wayland(_)) => "wayland",
                Ok(RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_)) => "x11",
                Ok(RawDisplayHandle::Windows(_)) => "windows",
                Ok(RawDisplayHandle::AppKit(_)) => "appkit",
                _ => "unknown",
            };
            pcbcraft_app::diagnostics::display(backend);
            // Configure the heap-owned app in place: by-value builder chains retain
            // additional full-sized temporaries on Windows' 1 MiB debug startup stack.
            let mut app = Box::new(PcbApp::new(cc));
            app.set_git_cache_lease(app_lease);
            app.set_integrated_titlebar(true);
            // winit reports every X11 scroll in line units with an unknown source, so a trackpad
            // can never be told apart from a wheel there. On Wayland a high-resolution wheel sends
            // precise units between two notches, so only a started gesture marks a trackpad.
            match backend {
                "x11" => app.set_trackpad_detection(TrackpadDetection::Unavailable),
                "wayland" => app.set_trackpad_detection(TrackpadDetection::ByGesture),
                _ => {}
            }
            // A launch driven by an MCP client starts straight at the window it will control.
            app.set_launch_splash(startup.connection_file.is_none());
            if let Some(path) = startup.project.take() {
                app.set_startup_project(path);
            }
            if let Some(path) = startup.connection_file.take() {
                app.set_startup_live_mcp(path);
            }
            Ok(app)
        }),
    )
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    /// No argument keeps the unchanged startup at Home.
    #[test]
    fn no_argument_keeps_the_home_startup() {
        assert_eq!(startup_options(args(&["pcbcraft"])), Ok(Startup::default()));
    }

    /// One project path asks for the startup open.
    #[test]
    fn one_path_requests_the_startup_open() {
        assert_eq!(
            startup_options(args(&["pcbcraft", "boards/uc2/project.json"])).map(|startup| startup.project),
            Ok(Some(PathBuf::from("boards/uc2/project.json")))
        );
    }

    /// Windows separators, drive-relative paths, UNC paths, spaces and Unicode stay one
    /// positional argument. Parsing must not reinterpret a drive or slash as an option.
    #[test]
    fn native_path_spellings_are_preserved() {
        for path in [
            r"C:\boards\my board\project.json",
            r"C:board.pc",
            r"\boards\board.pc",
            r"\\server\share\board.pc",
            r"\\?\C:\boards\board.pc",
            "boards/電路 α.pc",
        ] {
            assert_eq!(startup_options(args(&["pcbcraft", path])).map(|startup| startup.project), Ok(Some(PathBuf::from(path))));
        }
    }

    /// Native Windows arguments can contain unpaired UTF-16 code units; option detection
    /// may use lossy text, but the accepted path must retain the original OS string.
    #[cfg(windows)]
    #[test]
    fn windows_paths_preserve_unpaired_utf16() {
        use std::os::windows::ffi::OsStringExt;
        let path = OsString::from_wide(&[b'C' as u16, b':' as u16, b'\\' as u16, 0xd800, b'.' as u16, b'p' as u16, b'c' as u16]);
        assert_eq!(startup_options([OsString::from("pcbcraft"), path.clone()]).map(|startup| startup.project), Ok(Some(PathBuf::from(path))));
    }

    /// A second positional argument is refused with one usage line.
    #[test]
    fn a_second_path_is_a_usage_error() {
        let error = startup_options(args(&["pcbcraft", "boards/uc2", "extra"]));
        assert_eq!(error, Err(USAGE));
    }

    /// Independent stderr and file thresholds preserve both project and connection paths.
    #[test]
    fn logging_options_are_independent_and_preserve_paths() -> Result<(), &'static str> {
        for name in ["off", "error", "warn", "info", "debug", "trace"] {
            let parsed =
                startup_options(args(&["pcbcraft", "--log-file", name, "test.pc", "--log-level", "WARN", "--live-mcp-connection-file", "conn"]))?;
            assert_eq!(parsed.file, Level::parse(name));
            assert_eq!(parsed.stderr, Level::parse("warn"));
            assert_eq!(parsed.project, Some("test.pc".into()));
            assert_eq!(parsed.connection_file, Some("conn".into()));
        }
        for flag in ["--log-file", "--log-level"] {
            for invalid in [&["pcbcraft", flag][..], &["pcbcraft", flag, "bad"], &["pcbcraft", flag, "info", flag, "trace"]] {
                assert_eq!(startup_options(args(invalid)), Err(USAGE));
            }
        }
        Ok(())
    }

    /// Unrecognized flags still fail before opening a window.
    #[test]
    fn options_are_usage_errors() {
        for option in ["--unknown", "-"] {
            let error = startup_options(args(&["pcbcraft", option]));
            assert_eq!(error, Err(USAGE), "option {option:?}");
        }
    }
    #[test]
    fn a_connection_file_is_an_explicit_one_time_startup_option() {
        let flag = "--live-mcp-connection-file";
        let file = "temporary folder/connection.json";
        for flags in [["pcbcraft", flag, file, "project.pc"], ["pcbcraft", "project.pc", flag, file]] {
            assert_eq!(
                startup_options(args(&flags)),
                Ok(Startup { project: Some("project.pc".into()), connection_file: Some(file.into()), ..Startup::default() })
            );
        }
        assert_eq!(
            startup_options(args(&["pcbcraft", flag, file])),
            Ok(Startup { project: None, connection_file: Some(file.into()), ..Startup::default() })
        );
        for invalid in [&["pcbcraft", flag][..], &["pcbcraft", flag, ""], &["pcbcraft", flag, "--help"], &["pcbcraft", flag, file, flag, file]] {
            assert_eq!(startup_options(args(invalid)), Err(USAGE));
        }
    }
}

#[cfg(test)]
mod surface_tests {
    /// macOS Metal uses three drawables (frame latency 2) so full-screen direct-to-display on
    /// ProMotion displays does not stall `nextDrawable()` down to 60 or 40 FPS; other platforms
    /// keep `LOW_LATENCY` (frame latency 1).
    #[test]
    fn surface_config_uses_three_drawables_on_macos() {
        let macos = super::surface_config(true);
        assert_eq!(macos.desired_maximum_frame_latency, Some(2));
        assert_eq!(macos.present_mode, eframe::wgpu::PresentMode::AutoVsync);

        let other = super::surface_config(false);
        assert_eq!(other.desired_maximum_frame_latency, Some(1));
        assert_eq!(other.present_mode, eframe::wgpu::PresentMode::AutoVsync);
    }

    /// The window the launcher opens uses this platform's [`super::surface_config`].
    #[test]
    fn native_options_use_the_platform_surface_config() {
        let expected = super::surface_config(cfg!(target_os = "macos"));
        assert_eq!(super::native_options().wgpu_options.surface, expected);
    }
}

#[cfg(test)]
mod window_identity_tests {
    /// The main window carries the desktop entry's app ID and the PCBcraft icon, while settings
    /// stay in the folder eframe used before the app ID was set.
    #[test]
    fn native_options_set_the_desktop_app_id_icon_and_settings_path() {
        let options = super::native_options();
        assert_eq!(options.viewport.app_id.as_deref(), Some("io.tangencylabs.pcbcraft"));
        assert!(options.viewport.icon.is_some_and(|icon| icon.width == 256 && icon.height == 256));
        assert_eq!(options.persistence_path, eframe::storage_dir(super::STORAGE_NAME).map(|dir| dir.join("app.ron")));
    }
}
