//! `relay-hub`: run the server and manage paired iPhones, web sign-ins and connected coding agents.

fn main() -> std::process::ExitCode {
    relay_hub::cli::main(std::env::args_os())
}
