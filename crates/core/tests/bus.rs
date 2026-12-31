//! Связь с рабочим столом Linux не должна обрываться из-за сообщения, в котором есть что-то
//! незнакомое. До версии 5.19.1 библиотека zbus так и делала: RUSTSEC-2026-0724.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::Duration;

use zbus::blocking::{MessageIterator, connection::Builder};

/// Поле заголовка: код, тип значения и само значение, уже выровненное.
type Field<'a> = (u8, &'a str, &'a [u8]);

fn text(text: &str) -> Vec<u8> {
    let mut bytes = (text.len() as u32).to_le_bytes().to_vec();
    bytes.extend(text.as_bytes());
    bytes.push(0);
    bytes
}

fn signal(kind: u8, flags: u8, name: &str, extra: &[Field]) -> Vec<u8> {
    let (path, interface, member) = (text("/"), text("app.p2call.Test"), text(name));
    let mut all: Vec<Field> = extra.to_vec();
    all.extend([(1, "o", &path[..]), (2, "s", &interface[..]), (3, "s", &member[..])]);
    message(kind, flags, &all, &[])
}

fn message(kind: u8, flags: u8, all: &[Field], body: &[u8]) -> Vec<u8> {
    let mut fields = vec![];
    for (code, signature, value) in all {
        fields.resize(fields.len().next_multiple_of(8), 0);
        fields.extend([*code, signature.len() as u8]);
        fields.extend(signature.as_bytes());
        fields.push(0);
        fields.extend(*value);
    }
    let mut bytes = vec![b'l', kind, flags, 1];
    bytes.extend((body.len() as u32).to_le_bytes());
    bytes.extend(7u32.to_le_bytes());
    bytes.extend((fields.len() as u32).to_le_bytes());
    bytes.extend(fields);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes.extend(body);
    bytes
}

/// Впускает и здоровается, как настоящая шина.
fn welcome(peer: UnixStream) -> UnixStream {
    let mut lines = BufReader::new(peer.try_clone().unwrap());
    let mut answer = peer;
    let mut zero = [1];
    lines.read_exact(&mut zero).unwrap();
    loop {
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        match line.split_whitespace().next() {
            Some("AUTH") => answer.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n").unwrap(),
            Some("NEGOTIATE_UNIX_FD") => answer.write_all(b"AGREE_UNIX_FD\r\n").unwrap(),
            Some("BEGIN") => break,
            _ => panic!("неожиданно: {line}"),
        }
    }
    let mut start = [0; 16];
    lines.read_exact(&mut start).unwrap();
    let size = u32::from_le_bytes(start[12..].try_into().unwrap()) as usize;
    lines.read_exact(&mut vec![0; size.next_multiple_of(8)]).unwrap();
    let fields: [Field; 2] = [(5, "u", &start[8..12]), (8, "g", b"\x01s\0")];
    answer.write_all(&message(2, 1, &fields, &text(":1.1"))).unwrap();
    answer
}

#[test]
fn unknown_things_do_not_cut_the_desktop_off() {
    let name = format!("p2call-test-{}", std::process::id());
    let listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
    // Вложенные друг в друга значения: глубже, чем разбирает сама библиотека.
    let mut deep = b"\x01v\0".repeat(40);
    deep.extend([1, b'y', 0, 5]);
    let list = [&8u32.to_le_bytes()[..], &[1, 0, 0, 0, 2, 0, 0, 0]].concat();
    let pair = [&[0][..], &[9, 0, 0, 0], &[3, 0, 0, 0], b"abc\0"].concat();
    let sent = [
        signal(4, 0, "Number", &[(10, "u", &1u32.to_le_bytes())]),
        // Файл, которого в сообщении нет.
        signal(4, 0, "File", &[(200, "h", &5u32.to_le_bytes())]),
        signal(4, 0, "Deep", &[(77, "v", &deep)]),
        signal(4, 0, "List", &[(11, "ai", &[&[0; 3][..], &list].concat()), (12, "y", &[1])]),
        signal(4, 0, "Pair", &[(255, "(us)", &pair)]),
        signal(4, 0x80, "Flag", &[]),
        signal(9, 0, "Kind", &[]),
        signal(4, 0, "Last", &[]),
    ]
    .concat();
    let peer = std::thread::spawn(move || {
        let mut peer = welcome(listener.accept().unwrap().0);
        std::thread::sleep(Duration::from_millis(200));
        peer.write_all(&sent).unwrap();
        peer
    });
    let address = format!("unix:abstract={name}");
    let bus = Builder::address(address.as_str()).unwrap().build().unwrap();
    let mut names = vec![];
    for message in MessageIterator::from(&bus) {
        let message = message.expect("связь оборвалась");
        names.push(message.header().member().unwrap().to_string());
        if names.last().unwrap() == "Last" {
            break;
        }
    }
    assert_eq!(names, ["Number", "File", "Deep", "List", "Pair", "Flag", "Last"]);
    drop(peer.join().unwrap());
}
