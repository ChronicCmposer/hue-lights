use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = match std::env::args_os()
        .skip(1)
        .map(|argument| argument.into_string())
        .collect::<Result<Vec<String>, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            let _ = writeln!(io::stderr(), "hue-harness: arguments must be valid UTF-8");
            return ExitCode::from(2);
        }
    };
    let code = hue_harness_host::run_main(&args);
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    ExitCode::from(code)
}
