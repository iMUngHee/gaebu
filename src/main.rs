#![forbid(unsafe_code)]

fn main() {
    std::process::exit(gaebu::cli::run(std::env::args_os()));
}
