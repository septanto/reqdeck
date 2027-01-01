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
    let cancel_signal = Arc::clone(&cancel);
    let _ = ctrlc::set_handler(move || {
        cancel_signal.store(true, Ordering::Relaxed);
    });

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
