//! Tenon desktop application.
//!
//! Usage: `tenon [FILE] [--theme light|dark] [--edit-sketch NAME] [--run COMMAND]... [--tab NAME] [--screenshot OUT.png] [--size WIDTHxHEIGHT] [--control [PORT]] [--version]`
//!
//! FILE is a part (`.tenon`), an assembly (`.tenonasm`) or a drawing (`.tenondrw`). `--run` runs a
//! ribbon command (e.g. `model.extrude`) after it opens; `--edit-sketch` opens one of the part's
//! sketches for editing first, and `--tab` shows a ribbon tab (e.g. `Inspect`) last.
//!
//! `--screenshot` renders the window (after the model has regenerated), saves it as PNG and exits,
//! so agents and CI can check the UI without screen capture. It never stops to ask about unsaved
//! changes.
//!
//! `--control` opens the control port (on the loopback address; on PORT, or on any that is free):
//! an agent can then run commands in this window, which shows each as it is done
//! (`tenon-cli mcp --attach`, docs/mcp.md). It is off unless asked for.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use tenon_kernel::Kernel;
use tenon_ui::{Services, ThemeName, Workbench};

/// Frames, and seconds, to wait for regeneration before taking a screenshot anyway: both, since
/// frames go by in no time where nothing holds them back, and a part may take seconds to build
/// and lay flat.
const SCREENSHOT_MAX_FRAMES: u32 = 600;
const SCREENSHOT_MAX_SECONDS: f64 = 30.0;

/// What `tenon --help` says.
const USAGE: &str = "\
tenon: Tenon, parametric 3D CAD

  tenon [FILE] [OPTIONS]

  FILE                  a part (.tenon), an assembly (.tenonasm) or a drawing (.tenondrw)
  --theme light|dark    the window's theme
  --edit-sketch NAME    open one of the part's sketches for editing first
  --run COMMAND         run a ribbon command after it opens (e.g. model.extrude); may be repeated
  --tab NAME            show a ribbon tab last (e.g. Inspect)
  --screenshot OUT.png  save the window as a picture (after the model has regenerated), and exit
  --size WIDTHxHEIGHT   the window's size
  --control [PORT]      open the control port, for agents (docs/mcp.md)
  --version, -V         the version
  --help, -h            this
";

struct App {
    wb: Workbench,
    /// The window's size when `--size` asked for one: kept settings must not win over it.
    size_asked: Option<[f32; 2]>,
    screenshot: Option<PathBuf>,
    frames: u32,
    requested: bool,
    /// The control port, when it is open: taken back from where it was announced on the way out.
    control: Option<u16>,
}

/// Settings kept between sessions (eframe storage): the theme, and Application Options.
const THEME_KEY: &str = "tenon.theme";
const SETTINGS_KEY: &str = "tenon.settings";

fn parse_theme(s: &str) -> Option<ThemeName> {
    match s {
        "light" => Some(ThemeName::Light),
        "dark" => Some(ThemeName::Dark),
        _ => None,
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // Screenshot runs never change the user's settings.
        if self.screenshot.is_none() {
            storage.set_string(THEME_KEY, if self.wb.theme() == ThemeName::Light { "light".into() } else { "dark".into() });
            storage.set_string(SETTINGS_KEY, self.wb.settings().to_text());
        }
    }

    // Where a dialog was left is one of the user's settings too: a screenshot run does not
    // keep its own (see `main` for the other half: it does not start from theirs either).
    fn persist_egui_memory(&self) -> bool {
        self.screenshot.is_none()
    }

    // Closing properly: the copies kept against a crash are not needed (DEC-033).
    fn on_exit(&mut self) {
        self.wb.shutdown();
        if let Some(port) = self.control {
            tenon_ui::control::withdraw(port);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some([w, h]) = self.size_asked.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
        }
        // The window's close button asks before unsaved changes are lost; screenshot runs never ask.
        if self.screenshot.is_none() && ctx.input(|i| i.viewport().close_requested()) && !self.wb.close_requested() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.wb.ui(ui, frame.wgpu_render_state());
        if self.wb.exit_requested() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let Some(path) = self.screenshot.clone() else {
            return;
        };
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            match save_png(&path, &img) {
                Ok(()) => println!("wrote {}", path.display()),
                Err(e) => eprintln!("error: cannot write {}: {e}", path.display()),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // Let layout settle and the model regenerate, then ask for the next frame's pixels.
        self.frames += 1;
        // Half a second lets window fade-ins and view glides finish.
        let ready = self.frames >= 3 && self.wb.is_settled() && ctx.input(|i| i.time) >= 0.5;
        let overdue = self.frames >= SCREENSHOT_MAX_FRAMES && ctx.input(|i| i.time) >= SCREENSHOT_MAX_SECONDS;
        if (ready || overdue) && !self.requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            self.requested = true;
        }
        ctx.request_repaint();
    }
}

fn save_png(path: &Path, img: &egui::ColorImage) -> Result<(), String> {
    let [w, h] = img.size;
    let (w, h) = (u32::try_from(w).map_err(|e| e.to_string())?, u32::try_from(h).map_err(|e| e.to_string())?);
    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
    image::save_buffer(path, &bytes, w, h, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())
}

fn parse_size(s: &str) -> Option<[f32; 2]> {
    let (w, h) = s.split_once('x')?;
    let (w, h): (f32, f32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w.is_finite() && h.is_finite() && (320.0..=8192.0).contains(&w) && (240.0..=8192.0).contains(&h)).then_some([w, h])
}

/// The drawing templates that come with Tenon: beside the program (Windows), beside the
/// folder it is in (Linux's `bin`, macOS's `Tenon.app`), or in a checkout's assets.
fn templates_dir() -> Option<PathBuf> {
    templates_near(&std::env::current_exe().ok()?)
}

/// The templates for a program at `exe`, as [`templates_dir`] finds them.
fn templates_near(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .take(5)
        .flat_map(|dir| [dir.join("templates"), dir.join("assets").join("templates")])
        .find(|dir| dir.join("templates.json").is_file())
}

/// A name a save dialog gave without an extension (some platforms leave off the chosen filter's)
/// takes the first that is offered.
fn or_first_extension(path: PathBuf, exts: &[&str]) -> PathBuf {
    match exts.first() {
        Some(ext) if path.extension().is_none() => path.with_extension(ext),
        _ => path,
    }
}

/// Native file dialogs.
fn services() -> Services {
    fn label(ext: &str) -> &str {
        match ext {
            "tenon" => "Tenon part",
            "tenonasm" => "Tenon assembly",
            "tenondrw" => "Tenon drawing",
            "step" => "STEP",
            "stl" => "STL",
            "3mf" => "3MF",
            "pdf" => "PDF",
            "svg" => "SVG",
            "dxf" => "DXF",
            "csv" => "CSV",
            "json" => "Title block template (JSON)",
            other => other,
        }
    }
    Services {
        // Parts, assemblies and drawings all open from File > Open.
        pick_open: Some(Box::new(|| {
            rfd::FileDialog::new()
                .add_filter("Tenon files", &["tenon", "tenonasm", "tenondrw"])
                .add_filter(label("tenon"), &["tenon"])
                .add_filter(label("tenonasm"), &["tenonasm"])
                .add_filter(label("tenondrw"), &["tenondrw"])
                .pick_file()
        })),
        // (A drawing is chosen as a template: the dialog opens on the templates that come with
        // Tenon.)
        pick_open_ext: Some(Box::new(|ext: &str| {
            let dialog = rfd::FileDialog::new().add_filter(label(ext), &[ext]);
            match templates_dir().filter(|_| ext == "tenondrw") {
                Some(dir) => dialog.set_directory(dir),
                None => dialog,
            }
            .pick_file()
        })),
        pick_save: Some(Box::new(|name: &str, ext: &str| {
            let path = rfd::FileDialog::new().set_file_name(name).add_filter(label(ext), &[ext]).save_file()?;
            // Some platforms return the name without the chosen filter's extension.
            Some(if path.extension().is_none() { path.with_extension(ext) } else { path })
        })),
        // (A file that can be of several kinds: one filter for each.)
        pick_save_of: Some(Box::new(|name: &str, exts: &[&str]| {
            let dialog = rfd::FileDialog::new().set_file_name(name);
            let path = exts.iter().fold(dialog, |dialog, ext| dialog.add_filter(label(ext), &[*ext])).save_file()?;
            Some(or_first_extension(path, exts))
        })),
        pick_program: Some(Box::new(|| {
            let dialog = rfd::FileDialog::new();
            if cfg!(windows) { dialog.add_filter("Programs", &["exe"]) } else { dialog }.pick_file()
        })),
    }
}

fn main() -> eframe::Result {
    let mut screenshot = None;
    let mut project = None;
    let mut theme = None;
    let mut run: Vec<String> = Vec::new();
    let (mut edit_sketch, mut tab): (Option<String>, Option<String>) = (None, None);
    let mut size = [1440.0, 900.0];
    let mut size_asked = None;
    let mut control: Option<u16> = None;
    let mut args = std::env::args().skip(1).peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" | "-V" => {
                println!("tenon {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                // (Not `print!`: what reads it may have gone, and that is no fault.)
                let _ = std::io::Write::write_all(&mut std::io::stdout(), USAGE.as_bytes());
                return Ok(());
            }
            "--screenshot" => screenshot = args.next().map(PathBuf::from),
            "--edit-sketch" => edit_sketch = args.next(),
            "--tab" => tab = args.next(),
            // (A number after it is the port; without one, any port that is free.)
            "--control" => control = Some(args.next_if(|a| a.parse::<u16>().is_ok()).and_then(|a| a.parse().ok()).unwrap_or(0)),
            "--run" => match args.next() {
                Some(id) => run.push(id),
                None => eprintln!("warning: --run expects a command id, e.g. model.extrude"),
            },
            "--theme" => match args.next().as_deref().and_then(parse_theme) {
                Some(t) => theme = Some(t),
                None => eprintln!("warning: --theme expects light or dark"),
            },
            "--size" => match args.next().as_deref().and_then(parse_size) {
                Some(s) => (size, size_asked) = (s, Some(s)),
                None => eprintln!("warning: --size expects WIDTHxHEIGHT, e.g. 1440x900; using the default"),
            },
            other if !other.starts_with('-') && project.is_none() => project = Some(PathBuf::from(other)),
            other => eprintln!("warning: ignoring unknown argument `{other}`"),
        }
    }
    // A fault of Tenon's own is written to a report beside its settings, and told of at the
    // next start (DEC-101).
    let crashes = eframe::storage_dir("Tenon").map(|d| d.join("crashes"));
    if let Some(dir) = &crashes {
        tenon_ui::crash::install(dir.clone());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Tenon")
            .with_icon(std::sync::Arc::new(tenon_ui::theme::app_icon()))
            .with_inner_size(size)
            .with_min_inner_size([900.0, 560.0]),
        persist_window: screenshot.is_none(),
        ..Default::default()
    };
    // (A screenshot run is for a program, which reads its error on the terminal.)
    let shooting = screenshot.is_some();
    let started = eframe::run_native(
        "Tenon",
        options,
        Box::new(move |cc| {
            // A screenshot shows the app as it starts, not where this user last left a dialog.
            if screenshot.is_some() {
                cc.egui_ctx.memory_mut(|m| {
                    m.reset_areas();
                    m.data.clear();
                });
            }
            tenon_ui::theme::apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let waker: Box<dyn Fn() + Send> = Box::new(move || ctx.request_repaint());
            let mut wb = Workbench::new(|| Box::new(tenon_kernel_occt::OcctKernel::new()) as Box<dyn Kernel>, Some(waker), services());
            let saved = cc.storage.and_then(|s| s.get_string(THEME_KEY)).and_then(|s| parse_theme(&s));
            if let Some(t) = theme.or(saved) {
                wb.set_theme(t);
            }
            // Application Options as they were left, and last time's fault, if there was one.
            // (A screenshot shows the app as it starts, and tells of nothing.)
            if screenshot.is_none() {
                if let Some(kept) = cc.storage.and_then(|s| s.get_string(SETTINGS_KEY)) {
                    wb.apply_settings(&tenon_ui::Settings::from_text(&kept));
                }
                if let Some(dir) = &crashes {
                    wb.enable_crash_reports(dir);
                }
            }
            // Unsaved work is kept against a crash beside the app's settings, and work a Tenon
            // that crashed left there is offered back. Screenshot runs neither keep nor offer.
            if screenshot.is_none()
                && let Some(base) = eframe::storage_dir("Tenon").map(|d| d.join("recovery"))
                && let Err(e) = wb.enable_recovery(&base)
            {
                // (A release build on Windows has no console: where the user will see it.)
                wb.report_error(format!("Unsaved work cannot be kept against a crash: {e}"));
            }
            // What parts looked like when last rebuilt is kept in the user's cache folder, to
            // show them at once when they are opened again. (Not in a screenshot run, which
            // must be the same picture whatever was done on the machine before.)
            if screenshot.is_none() {
                wb.keep_scenes_in_cache();
            }
            // The control port: off unless asked for, and never in a screenshot run.
            let mut announced = None;
            if let (Some(port), None) = (control, &screenshot) {
                let ctx = cc.egui_ctx.clone();
                match wb.listen(port, Some(std::sync::Arc::new(move || ctx.request_repaint()))) {
                    Ok((port, token)) => {
                        // The token is kept out of what is printed (a terminal's scrollback and a
                        // launcher's log are read more widely than the user's settings): it is in
                        // the file, and said here only when there is no file to say it in.
                        println!("tenon control port: 127.0.0.1:{port}");
                        match tenon_ui::control::announce(port, &token) {
                            Ok(file) => println!("announced, with its token, in {}", file.display()),
                            Err(e) => eprintln!("warning: {e}; the token is {token}"),
                        }
                        announced = Some(port);
                    }
                    Err(e) => {
                        eprintln!("error: --control: cannot listen on 127.0.0.1:{port}: {e}");
                        wb.report_error(format!("The control port could not be opened: {e}"));
                    }
                }
            }
            if let Some(p) = project
                && let Err(e) = wb.open(&p)
            {
                eprintln!("error: {e}");
                wb.report_error(e);
            }
            if let Some(name) = &edit_sketch
                && let Err(e) = wb.edit_sketch_named(name)
            {
                eprintln!("error: --edit-sketch: {e}");
                wb.report_error(e);
            }
            for id in &run {
                if let Err(e) = wb.run_ui(id) {
                    eprintln!("error: {id}: {e}");
                    wb.report_error(e);
                }
            }
            if let Some(name) = &tab
                && let Err(e) = wb.show_tab(name)
            {
                eprintln!("error: --tab: {e}");
                wb.report_error(e);
            }
            Ok(Box::new(App { wb, size_asked, screenshot, frames: 0, requested: false, control: announced }))
        }),
    );
    // A window that could not be made says why, in a window of the system's own: on Windows the
    // release build has no terminal to say it in.
    if let Err(e) = &started
        && !shooting
    {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Tenon could not start")
            .set_description(format!(
                "Tenon could not open its window: {e}\n\nIt needs a graphics driver with Vulkan, Metal, DirectX 12 or OpenGL 3.3. Updating the graphics driver usually helps."
            ))
            .show();
    }
    started
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_templates_that_come_with_tenon_are_found_from_the_program() {
        // A checkout's, for the program cargo builds in target/<profile>. (Not from this test's own
        // place: where cargo puts a test program changes from one version to the next.)
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let dir = super::templates_near(&root.join("target").join("debug").join("tenon")).expect("the templates");
        assert!(dir.join("ansi-b.tenondrw").is_file() && dir.join("iso-a3.tenondrw").is_file(), "{}", dir.display());
        // And each archive's: beside the program on Windows, beside bin on Linux, beside Tenon.app
        // on macOS, as xtask dist lays them out.
        let top = std::env::temp_dir().join(format!("tenon-templates-{}", std::process::id()));
        std::fs::create_dir_all(top.join("templates")).unwrap();
        std::fs::write(top.join("templates").join("templates.json"), "[]").unwrap();
        for exe in [top.join("tenon.exe"), top.join("bin").join("tenon"), top.join("Tenon.app").join("Contents").join("MacOS").join("tenon")] {
            assert_eq!(super::templates_near(&exe), Some(top.join("templates")), "{}", exe.display());
        }
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_name_saved_without_an_extension_takes_the_first_offered() {
        use std::path::PathBuf;
        let exts = ["stl", "3mf"];
        assert_eq!(super::or_first_extension(PathBuf::from("a shape"), &exts), PathBuf::from("a shape.stl"));
        assert_eq!(super::or_first_extension(PathBuf::from("a shape.3mf"), &exts), PathBuf::from("a shape.3mf"));
        assert_eq!(super::or_first_extension(PathBuf::from("a shape"), &[]), PathBuf::from("a shape"));
    }

    #[test]
    fn a_window_size_is_two_numbers_within_reason() {
        assert_eq!(super::parse_size("1440x900"), Some([1440.0, 900.0]));
        assert_eq!(super::parse_size("10x10"), None);
        assert_eq!(super::parse_size("wide"), None);
    }
}
