//! What another program may put in the header of a D-Bus message without ending
//! our connection to the bus: our change to `native/zbus`, whose own tests
//! nothing would run. The bus is made here, and sends the bytes such a message
//! arrives as.
#![cfg(target_os = "linux")]

use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
};

use zbus::{
    blocking::{MessageIterator, connection::Builder},
    message::Type,
};

const RETURN: u8 = 2;
const SIGNAL: u8 = 4;

fn align(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(8), 0);
}

fn text(code: u8, kind: u8, text: &str) -> Vec<u8> {
    let mut field = vec![code, 1, kind, 0];
    field.extend((text.len() as u32).to_le_bytes());
    field.extend(text.as_bytes());
    field.push(0);
    field
}

fn message(kind: u8, flags: u8, fields: &[Vec<u8>], body: &[u8]) -> Vec<u8> {
    let mut header = Vec::new();
    for field in fields {
        align(&mut header);
        header.extend(field);
    }
    let mut message = vec![b'l', kind, flags, 1];
    for number in [body.len(), 1, header.len()] {
        message.extend((number as u32).to_le_bytes());
    }
    message.extend(header);
    align(&mut message);
    message.extend(body);
    message
}

/// The serial of the next message of the app.
fn next_serial(stream: &mut impl Read) -> [u8; 4] {
    let mut start = [0; 16];
    stream.read_exact(&mut start).unwrap();
    let number = |at: usize| u32::from_le_bytes(start[at..at + 4].try_into().unwrap()) as usize;
    let mut rest = vec![0; number(12).next_multiple_of(8) + number(4)];
    stream.read_exact(&mut rest).unwrap();
    start[8..12].try_into().unwrap()
}

fn reply(serial: [u8; 4], mut more: Vec<Vec<u8>>, body: &[u8]) -> Vec<u8> {
    let mut answers = vec![5, 1, b'u', 0];
    answers.extend(serial);
    more.push(answers);
    more.push(text(7, b's', "org.freedesktop.DBus"));
    message(RETURN, 1, &more, body)
}

/// A bus that lets the app in, and sends it `strange` before it answers its call.
fn bus(stream: UnixStream, strange: Vec<u8>) {
    let mut from_app = BufReader::new(stream.try_clone().unwrap());
    let mut to_app = stream;
    let mut line = String::new();
    while !line.ends_with("BEGIN\r\n") {
        line.clear();
        from_app.read_line(&mut line).unwrap();
        if line.contains("AUTH") {
            to_app
                .write_all(b"OK 0123456789abcdef0123456789abcdef\r\n")
                .unwrap();
        } else if line.contains("NEGOTIATE_UNIX_FD") {
            to_app.write_all(b"AGREE_UNIX_FD\r\n").unwrap();
        }
    }
    let hello = next_serial(&mut from_app);
    let name = b"\x04\0\0\0:1.7\0";
    let named = reply(hello, vec![vec![8, 1, b'g', 0, 1, b's', 0]], name);
    to_app.write_all(&named).unwrap();

    let call = next_serial(&mut from_app);
    to_app.write_all(&strange).unwrap();
    // The app may have hung up on that.
    let _ = to_app.write_all(&reply(call, Vec::new(), &[]));
    let _ = from_app.read_to_end(&mut Vec::new());
}

/// Whether a call is still answered after a signal with `flags`, and with
/// `field` among the fields of its header, and the signal came through whole.
fn stays(flags: u8, field: Option<&[u8]>) -> bool {
    let mut fields = vec![
        text(1, b'o', "/a"),
        text(2, b's', "a.b"),
        text(3, b's', "Strange"),
        text(7, b's', ":1.9"),
    ];
    if let Some(field) = field {
        fields.insert(2, field.to_vec());
        fields.push(field.to_vec());
    }
    let (ours, theirs) = UnixStream::pair().unwrap();
    let signal = message(SIGNAL, flags, &fields, &[]);
    std::thread::spawn(move || bus(theirs, signal));

    let app = Builder::async_io_unix_stream(ours).build().unwrap();
    let messages = MessageIterator::from(&app);
    let called = app.call_method(Some("a.b"), "/", Some("a.b"), "Call", &());
    if called.is_err() {
        return false;
    }
    let signal = messages
        .map(Result::unwrap)
        .find(|message| message.message_type() == Type::Signal)
        .unwrap();
    let header = signal.header();
    assert_eq!(header.path().unwrap().as_str(), "/a");
    assert_eq!(header.interface().unwrap().as_str(), "a.b");
    assert_eq!(header.member().unwrap().as_str(), "Strange");
    assert_eq!(header.sender().unwrap().as_str(), ":1.9");
    true
}

#[test]
fn a_message_with_what_we_do_not_know_leaves_the_connection_open() {
    assert!(stays(1, None), "nothing strange");
    assert!(stays(0x81, None), "an unknown flag");

    let fields: [(&str, &[u8]); 9] = [
        ("a number", &[10, 1, b'u', 0, 1, 0, 0, 0]),
        ("the last code", &[255, 1, b'y', 0, 1]),
        ("a text", b"\x0a\x01s\0\x02\0\0\0hi\0"),
        // Read as a value, this one has to have come with the message.
        ("a file that never came", &[10, 1, b'h', 0, 9, 0, 0, 0]),
        (
            "such a file in a value",
            &[10, 1, b'v', 0, 1, b'h', 0, 0, 9, 0, 0, 0],
        ),
        ("bytes", b"\x0a\x02ay\0\0\0\0\x03\0\0\0\x01\x02\x03"),
        // The elements would start at the next multiple of 8.
        ("no numbers", b"\x0a\x02at\0\0\0\0\0\0\0\0\0\0\0\0"),
        ("a structure", b"\x0a\x04(tg)\0\0\x01\0\0\0\0\0\0\0\x01s\0"),
        (
            "a dictionary",
            b"\x0a\x05a{sv}\0\x0a\0\0\0\0\0\0\0\x01\0\0\0k\0\x01y\0\x07",
        ),
    ];
    for (what, field) in fields {
        assert!(stays(1, Some(field)), "{what}");
    }
}

#[test]
fn a_message_that_is_broken_ends_the_connection() {
    // Values in values, more than the 64 containers there may be.
    let mut deep = vec![10];
    deep.extend(b"\x01v\0".repeat(64));
    deep.extend(b"\x01y\0\x01");

    let fields: [(&str, &[u8]); 5] = [
        ("no code", &[0, 1, b'y', 0, 1]),
        ("no such type", &[10, 1, b'!', 0, 1]),
        ("no type", &[10, 0, 0]),
        ("longer than the header", b"\x0a\x01s\0\xff\xff\xff\xffhi\0"),
        ("too deep", &deep),
    ];
    for (what, field) in fields {
        assert!(!stays(1, Some(field)), "{what}");
    }
}
