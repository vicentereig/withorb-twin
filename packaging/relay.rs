//! Explicit container ingress only. No configurable forwarding destinations.
use std::io::{self, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::{thread, time::Duration};

fn forward(mut incoming: TcpStream) -> io::Result<()> {
    let mut service =
        TcpStream::connect_timeout(&"127.0.0.1:8080".parse().unwrap(), Duration::from_secs(3))?;
    for stream in [&incoming, &service] {
        stream.set_read_timeout(Some(Duration::from_secs(15)))?;
        stream.set_write_timeout(Some(Duration::from_secs(15)))?;
    }
    let mut upstream = service.try_clone()?;
    let mut client = incoming.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut client, &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    });
    io::copy(&mut service, &mut incoming)?;
    incoming.flush()?;
    incoming.shutdown(Shutdown::Write)
}

fn main() -> io::Result<()> {
    let ingress = TcpListener::bind("0.0.0.0:8081")?;
    for connection in ingress.incoming() {
        let stream = connection?;
        thread::spawn(move || {
            let _ = forward(stream);
        });
    }
    Ok(())
}
