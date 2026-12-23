use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn main() {
    assert_eq!(
        std::env::args().skip(1).collect::<Vec<_>>(),
        ["status", "--json", "--peers=false"]
    );
    let mut stream = TcpStream::connect(env!("GSS_OWNERSHIP_ADDRESS")).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(9)))
        .unwrap();
    stream.write_all(b"R").unwrap();
    let mut release = [0];
    stream.read_exact(&mut release).unwrap();
    assert_eq!(release, [b'F']);
    std::process::exit(9);
}
