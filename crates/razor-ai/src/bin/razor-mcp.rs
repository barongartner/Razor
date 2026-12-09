//! Standalone MCP stdio bridge: `razor-mcp --port P --token T`. Razor.exe does the same thing
//! as `Razor.exe mcp --port P --token T`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = if args.first().map(|a| a == "mcp").unwrap_or(false) { args[1..].to_vec() } else { args };
    match razor_ai::bridge::parse_args(args) {
        Some((port, token)) => {
            if let Err(e) = razor_ai::bridge::run_stdio_bridge(port, &token) {
                eprintln!("razor-mcp: {e}");
                std::process::exit(1);
            }
        }
        None => {
            eprintln!("usage: razor-mcp --port <port> --token <token>");
            std::process::exit(2);
        }
    }
}
