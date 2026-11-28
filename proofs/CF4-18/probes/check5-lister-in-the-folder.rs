fn main() {
    let cwd = std::env::current_dir().unwrap();
    println!("Host-equivalent PID {}, cwd {:?}",std::process::id(),cwd);
    for _ in 0..3 {
        println!("scan {:?}",cf_process::tree::working_in(&cwd));
    }
}
