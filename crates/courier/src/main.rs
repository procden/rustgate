#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;

use rustgate_courier::run;

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (what, dir) = match args.as_slice() {
        [v] if v == "version" => { println!("{}", rustgate_courier::VERSION); return 0.into() }
        #[cfg(unix)]
        [v, id] if v == "mcp" => return match rustgate_courier::mcp::run(&id.to_string_lossy()) { Ok(()) => 0.into(), Err(e) => { eprintln!("{e:#}"); 1.into() } },
        [what, dir] => (what.to_string_lossy().into_owned(), PathBuf::from(dir)),
        _ => { eprintln!("RustGate starts this program by itself, to copy files between two servers or to look for AI agents."); return 2.into() }
    };
    std::panic::set_hook(Box::new(|p| { eprintln!("{p}"); run::note(&format!("{p}")) }));
    run::note(&format!("starts: {what}"));
    let work = |served| -> anyhow::Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let end = rt.block_on(run::work_on(&dir, served));
        // A read from the standard input cannot be called off.
        rt.shutdown_background();
        end
    };
    let end = match what.as_str() {
        "run" => work(false),
        "watch" => rustgate_courier::watch::watch(&dir),
        #[cfg(unix)]
        "serve" => work(true),
        #[cfg(unix)]
        "start" => run::start(&dir),
        #[cfg(unix)]
        "allow" => run::allow(&dir),
        #[cfg(unix)]
        "forget" => run::forget(&dir),
        _ => Err(anyhow::anyhow!("unknown command")),
    };
    match end { Ok(()) => 0.into(), Err(e) => { eprintln!("{e:#}"); run::note(&format!("failed: {e:#}")); 1.into() } }
}
