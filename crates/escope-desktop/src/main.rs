#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod brand;
mod fonts;
mod i18n;
mod icons;
mod png_save;
mod theme;
mod worker;

// Launchers may opt into automatic refresh for an explicit local simulator.
// A normal positional endpoint (especially a serial port) stays manual.
fn local_target(endpoint: &str) -> bool {
    endpoint
        .strip_prefix("tcp://")
        .and_then(|addr| addr.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| addr.ip().is_loopback() && addr.port() != 0)
}

fn main() -> eframe::Result {
    let argument = std::env::args().nth(1);
    match argument.as_deref() {
        Some("--version" | "-V") => {
            println!("EmbedScope Inspector {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help" | "-h") => {
            println!("EmbedScope Inspector {}\nUsage: escope-desktop [ENDPOINT]\n       escope-desktop --live tcp://127.0.0.1:PORT\n\n--live connects to a loopback simulator and enables refresh, not input.\nConnect to a serial path or tcp://host:port.\nOptions: --version, --help", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        _ => {}
    }
    let smoke = argument.as_deref() == Some("--smoke-test");
    let live = argument.as_deref() == Some("--live");
    let endpoint = if live {
        let mut args = std::env::args().skip(2);
        let addr = args.next().unwrap_or_default();
        if !local_target(&addr) || args.next().is_some() {
            eprintln!("--live requires one loopback endpoint: tcp://127.0.0.1:PORT");
            std::process::exit(2);
        }
        addr
    } else {
        argument
            .filter(|_| !smoke)
            .unwrap_or_else(|| "tcp://127.0.0.1:9337".into())
    };
    eframe::run_native(
        "EmbedScope Inspector",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_app_id("io.github.umbrella22.embedscope.inspector")
                .with_icon(brand::window_icon())
                .with_inner_size([1380.0, 900.0])
                .with_min_inner_size([900.0, 620.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            let mut inspector = app::Inspector::new(cc, endpoint);
            if live {
                inspector.start_live();
            }
            if smoke {
                Ok(Box::new(SmokeInspector {
                    inspector,
                    frames: 0,
                }))
            } else {
                Ok(Box::new(inspector))
            }
        }),
    )
}

// Distribution acceptance runs the real UI for several frames, then closes it.
// Normal launches use Inspector directly, including its persistence lifecycle.
struct SmokeInspector {
    inspector: app::Inspector,
    frames: u8,
}

impl eframe::App for SmokeInspector {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        self.inspector.ui(ui, frame);
        self.frames += 1;
        if self.frames >= 3 {
            println!("embedscope-inspector-smoke-ok");
            ui.ctx()
                .send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        } else {
            ui.ctx().request_repaint();
        }
    }
}

#[test]
fn live_mode_never_opens_a_serial_or_remote_target() {
    assert!(local_target("tcp://127.0.0.1:9337"));
    for addr in [
        "/dev/ttyUSB0",
        "tcp://192.0.2.1:9000",
        "tcp://127.0.0.1:0",
        "tcp://127.0.0.1:33/x",
        "tcp://localhost:42",
    ] {
        assert!(!local_target(addr));
    }
}
