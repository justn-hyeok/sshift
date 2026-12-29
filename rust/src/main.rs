mod agents;
mod cli;
mod doctor;
mod prediction;
mod security;
mod transport;

fn main() {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--version" || flag == "-V") {
        println!("sshift {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let result = if args.first().map(String::as_str) == Some("herdr")
        && args.get(1).map(String::as_str) != Some("--")
    {
        args.remove(0);
        transport::herdr::run(args)
    } else {
        cli::run(args)
    };
    std::process::exit(result.unwrap_or_else(|error| {
        eprintln!("sshift: {error}");
        1
    }));
}
