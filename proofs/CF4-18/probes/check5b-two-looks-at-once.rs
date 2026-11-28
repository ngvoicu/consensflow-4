fn main(){
 let p=std::path::Path::new("parallel-cwd-empty");
 std::fs::create_dir_all(p).unwrap();
 for pass in 0..4{
  std::thread::scope(|s|{
   let scans:Vec<_>=(0..3).map(|_|s.spawn(||cf_process::tree::working_in(p))).collect();
   println!("pass {pass}: {:?}",scans.into_iter().map(|r|r.join().unwrap()).collect::<Vec<_>>());
  });
 }
}
