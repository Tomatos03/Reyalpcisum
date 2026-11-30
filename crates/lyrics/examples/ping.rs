use std::time::Instant;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as _;

fn main() {
    let (conn, n) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[n].root;
    let start = Instant::now();
    for _ in 0..500 {
        let _ = conn.query_pointer(root).unwrap().reply().unwrap();
    }
    println!("500 query_pointer round trips: {:?}", start.elapsed());
}
