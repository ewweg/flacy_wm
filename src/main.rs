use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use flacy::{
    config::{Config, default_path},
    ipc,
    runtime::{SETTINGS, Settings},
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "flacy",
    version,
    about = "Infinite Wayland desktop — Rust / Smithay"
)]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[arg(long, global = true)]
    name: Option<String>,
    #[command(subcommand)]
    command: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Start in a window inside the current desktop, or directly on a TTY.
    Run {
        #[arg(long, value_enum, default_value = "nested")]
        backend: Backend,
        #[arg(long)]
        command: Option<String>,
        /// Give this instance a separate input context for background automation.
        #[arg(long)]
        isolated: bool,
        #[arg(long)]
        mod_key: Option<String>,
        #[arg(long, requires = "isolated")]
        macro_script: Option<String>,
    },
    /// Send a command. Examples: ctl zoom 0.5, ctl attach right, ctl windows.
    Ctl {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        args: Vec<String>,
    },
    /// Apply a visual preset without restarting clients.
    Theme { preset: String },
    /// Save the chosen compositor output as PNG.
    Screenshot { path: PathBuf },
    /// Validate the configuration.
    Check,
    /// Write the example configuration. Existing files are preserved.
    Init,
}

#[derive(Clone, Copy, ValueEnum)]
enum Backend {
    Nested,
    Tty,
    Headless,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .compact()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "flacy=info,smithay=warn".into()),
        )
        .init();
    let cli = Cli::parse();
    match cli.command.unwrap_or(Action::Run {
        backend: Backend::Nested,
        command: None,
        isolated: false,
        mod_key: None,
        macro_script: None,
    }) {
        Action::Ctl { args } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&ipc::send(
                    &resolve_socket(cli.socket, cli.name.as_deref())?,
                    args
                )?)?
            );
        }
        Action::Theme { preset } => {
            ipc::send(
                &resolve_socket(cli.socket, cli.name.as_deref())?,
                vec!["theme".into(), preset],
            )?;
            println!("Visual applied");
        }
        Action::Screenshot { path } => {
            let socket = resolve_socket(cli.socket, cli.name.as_deref())?;
            let status = ipc::send(&socket, vec!["status".into()])?;
            let display = status["wayland_display"]
                .as_str()
                .context("compositor has no display")?;
            let runtime = std::path::Path::new(status["ipc"].as_str().unwrap_or(""))
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .or_else(|| socket.parent())
                .context("compositor runtime directory unavailable")?;
            let display = status["wayland_socket"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_else(|| runtime.join(display));
            let status = std::process::Command::new("grim")
                .env_remove("WAYLAND_SOCKET")
                .env("WAYLAND_DISPLAY", display)
                .arg(&path)
                .status()?;
            ensure!(status.success(), "screen capture failed");
            println!("{}", path.display());
        }
        Action::Check => {
            Config::load(cli.config.as_deref())?;
            println!("Configuration valid");
        }
        Action::Init => {
            let path = cli.config.unwrap_or_else(default_path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .with_context(|| format!("create {}", path.display()))?;
            file.write_all(include_bytes!("../config/default.toml"))?;
            println!("{}", path.display());
        }
        Action::Run {
            backend,
            command,
            isolated,
            mod_key,
            macro_script,
        } => {
            if let Some(path) = &cli.config {
                ensure!(
                    path.exists(),
                    "configuration {} does not exist",
                    path.display()
                );
            }
            let mut config = Config::load(cli.config.as_deref())?;
            if let Some(key) = &mod_key {
                config.input.modifier = key.clone();
            }
            config.validate()?;
            let name = cli.name.unwrap_or_else(|| "main".into());
            ipc::socket_path(&name)?;
            SETTINGS
                .set(Settings {
                    config: cli.config,
                    socket: cli.socket.map(std::path::absolute).transpose()?,
                    name,
                    startup: command,
                    isolated: isolated || matches!(backend, Backend::Headless),
                    mod_key,
                    macro_script,
                    native_session: matches!(backend, Backend::Tty),
                })
                .unwrap();
            match backend {
                Backend::Nested => {
                    #[cfg(feature = "winit")]
                    flacy::winit::run_winit()?;
                    #[cfg(not(feature = "winit"))]
                    anyhow::bail!("nested backend is unavailable: build with the winit feature");
                }
                Backend::Tty => {
                    #[cfg(feature = "udev")]
                    flacy::udev::run_udev()?;
                    #[cfg(not(feature = "udev"))]
                    anyhow::bail!("TTY backend is unavailable: build with the udev feature");
                }
                Backend::Headless => flacy::headless::run()?,
            }
        }
    }
    Ok(())
}

fn resolve_socket(explicit: Option<PathBuf>, name: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    if let Some(name) = name {
        return ipc::socket_path(name);
    }
    if let Some(path) = std::env::var_os("FLACY_SOCKET") {
        return Ok(path.into());
    }
    ipc::socket_path("main")
}
