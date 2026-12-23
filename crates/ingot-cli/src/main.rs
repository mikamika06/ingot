fn main() -> std::process::ExitCode {
    ingot_cli::run(std::env::args().skip(1).collect())
}
