fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = hue_mcp::run(&args, |name| std::env::var(name).ok());
    std::process::exit(i32::from(code));
}
