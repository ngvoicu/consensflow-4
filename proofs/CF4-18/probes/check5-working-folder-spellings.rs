use std::path::Path;
fn main() {
    for spelling in std::env::args().skip(1) {
        let path=Path::new(&spelling);
        let canon=path.canonicalize();
        if canon.is_ok(){println!("{spelling:?} canonical={canon:?} scan={:?}",cf_process::tree::working_in(path));}
    }
}
