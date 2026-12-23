#![forbid(unsafe_code)]

/// Unix's usual main-thread stack. Windows gives 1 MiB, and in a debug build
/// clap's command definitions alone take more.
const STACK: usize = 8 * 1024 * 1024;

fn main() -> std::io::Result<()> {
    let command = std::thread::Builder::new()
        .name("main".into())
        .stack_size(STACK)
        .spawn(|| gaebu::cli::run(std::env::args_os()))?;
    // A panic has already printed its message; 101 is the code it exits with.
    std::process::exit(command.join().unwrap_or(101));
}
