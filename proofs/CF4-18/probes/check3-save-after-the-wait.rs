use cf_panes::{PaneConfig,PaneHandle};
use std::{fs,time::{Duration, Instant},thread};
#[test]
fn async_save_started_by_term_handler_completes_after_wait_ended() {
    let tmp=tempfile::tempdir().unwrap();
    let script = tmp.path().join("save.py");
    fs::write(&script, r#"
import pathlib,signal,subprocess,sys,time
signal.signal(signal.SIGHUP,signal.SIG_IGN)
def close(*args):
    subprocess.Popen([sys.executable,'-c',"import time,pathlib; time.sleep(2.5); pathlib.Path('saved').write_text('final save')"], stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    sys.exit(0)
signal.signal(signal.SIGTERM,close)
pathlib.Path('ready').touch()
while True: signal.pause()
"#).unwrap();
    let mut cfg = PaneConfig::new("/usr/bin/python3",tmp.path().to_str().unwrap());cfg.args=vec![script.to_str().unwrap().into()];
    let pane=PaneHandle::spawn(cfg).unwrap();
    let wait_file=|name: &str| {
        let start=Instant::now();
        while !tmp.path().join(name).exists() && start.elapsed()<Duration::from_secs(10) { thread::sleep(Duration::from_millis(30)); }
        assert!(tmp.path().join(name).exists(),"{name}");
    };
    wait_file("ready");
    let start=Instant::now();
    pane.kill();pane.wait_ended();
    let waited=start.elapsed(); let saved_on_return=tmp.path().join("saved").exists();
    wait_file("saved");
    println!("wait_ended returned at {waited:?}, save was present={saved_on_return}, save observed at {:?}",start.elapsed());
    assert!(!saved_on_return);
}
