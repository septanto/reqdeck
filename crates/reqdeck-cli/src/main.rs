mod cli;
mod output;
mod trust;

use std::{
    io,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn main() -> ExitCode {
    let cancel = Arc::new(AtomicBool::new(false));
    // `run` reports what finished before the first Ctrl-C; a second one exits immediately.
    // Other commands keep the default behavior, which ends the process.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "run") {
        let cancel_signal = Arc::clone(&cancel);
        let _ = ctrlc::set_handler(move || {
            if cancel_signal.swap(true, Ordering::Relaxed) {
                std::process::exit(i32::from(cli::EXIT_CANCELLED));
            }
        });
    }

    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = cli::run(
        std::env::args_os(),
        reqdeck_core::state::default_storage_path(),
        cancel,
        &mut stdout,
        &mut stderr,
    );
    ExitCode::from(code)
}
