use cf_panes::{PaneConfig,PaneHandle};
use std::{fs,time::{Duration,Instant},thread};
#[test]
fn naturally_ended_root_had_started_an_independent_job_group() {
 let tmp=tempfile::tempdir().unwrap();
 let mut cfg=PaneConfig::new("/bin/sh",tmp.path().to_str().unwrap());
 // Shell job control gives its background job a group while the shell still lives.
 cfg.args=vec!["-c".into(),r#"set -m
 (trap '' HUP; echo ready > ready; sleep 1.7; echo final > saved) </dev/null >/dev/null 2>&1 &
 while [ ! -f ready ]; do sleep 0.02; done
 "#.into()];
 let start=Instant::now();let pane=PaneHandle::spawn(cfg).unwrap();
 while pane.snapshot().alive && start.elapsed()<Duration::from_secs(6){thread::sleep(Duration::from_millis(20));}
 assert!(!pane.snapshot().alive && tmp.path().join("ready").exists());
 pane.kill();let gone=pane.wait_ended();let at=start.elapsed();
 let saved_at_return=tmp.path().join("saved").exists();
 while !tmp.path().join("saved").exists() && start.elapsed()<Duration::from_secs(4){thread::sleep(Duration::from_millis(20));}
 let saved=tmp.path().join("saved").exists();
 println!("wait_ended={gone}, return at {at:?}, save then={saved_at_return}, save subsequently={saved}, elapsed {:?}",start.elapsed());
 assert!(gone && !saved_at_return && saved);
}
