//! `rustradar`: opens the window, or with `--screenshot FILE.png` draws one shot without a
//! window and writes it (see `--help`).

// release builds on Windows open no console window (doc 07 §11.7)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::process::ExitCode;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rustradar_app::{ArgsError, Options, USAGE, app, crash, headless};

// (the phones' shells start the library themselves)
#[cfg(any(target_os = "android", target_os = "ios"))]
fn main() {}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(crash::FLAG) {
        crash::watch();
        return ExitCode::SUCCESS;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,rustradar_app=info"))
        .target(env_logger::Target::Pipe(Box::new(crash::Tee)))
        .init();
    let options = match Options::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(ArgsError::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let result = match options.screenshot.clone() {
        Some(path) => headless::save(&options, &path).map(|shot| {
            let backend = if shot.backend { "backend started" } else { "without the backend" };
            println!("wrote {} ({}x{}) with {}, {backend}", path.display(), shot.image.width, shot.image.height, shot.adapter);
        }),
        None => {
            crash::start();
            let ran = app::run(options);
            match &ran {
                Ok(()) => crash::finished(),
                Err(e) => crash::failed(e),
            }
            ran
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
