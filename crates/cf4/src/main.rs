use std::io;
use std::process::ExitCode;

use cf_base::env::Env;

fn main() -> ExitCode {
    // The one read of the environment; everything below is handed what it needs.
    let env = Env::from_process();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().unwrap_or_default();
    let code = cf4::run(
        &args,
        &env,
        &cwd,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    ExitCode::from(code)
}
