use std::io::Write;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let default_root = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    let code = hue_lights_mcp_deploy::run_cli(
        &args,
        |name| std::env::var(name).ok(),
        default_root,
        &mut stdout,
        &mut stderr,
    );
    let _ = stdout.flush();
    let _ = stderr.flush();
    std::process::exit(i32::from(code));
}
