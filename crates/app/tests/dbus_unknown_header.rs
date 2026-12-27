//! What another program may put in the header of a D-Bus message without ending
//! our connection to the bus: our change to `native/zbus`, whose own tests
//! nothing would run. The bus is made here, and sends the bytes such a message
//! arrives as.
#![cfg(target_os = "linux")]

use std::{
    io::{BufRead, BufReader, IoSlice, Read, Write},
    mem::MaybeUninit,
    os::{fd::AsFd, unix::net::UnixStream},
    time::{Duration, Instant},
};

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use zbus::{
    blocking::{Connection, MessageIterator, connection::Builder},
    message::{Flags, Type},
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

/// When the bus sends its strange message.
#[derive(PartialEq)]
enum Sent {
    BeforeTheAnswer,
    /// With a file, in one go with the end of the sign-on.
    AsTheAppSignsOn,
}

/// A bus that lets the app in, and sends it `strange` before it answers its call.
fn bus(stream: UnixStream, strange: Vec<u8>, sent: Sent) {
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
        }
    }
    let hello = next_serial(&mut from_app);
    let name = b"\x04\0\0\0:1.7\0";
    let named = reply(hello, vec![vec![8, 1, b'g', 0, 1, b's', 0]], name);
    let mut last = b"AGREE_UNIX_FD\r\n".to_vec();
    last.extend(named);
    if sent == Sent::AsTheAppSignsOn {
        last.extend(&strange);
        let file = std::fs::File::open("/dev/null").unwrap();
        let files = [file.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&files)));
        let bytes = [IoSlice::new(&last)];
        let wrote = sendmsg(&to_app, &bytes, &mut control, SendFlags::empty()).unwrap();
        assert_eq!(wrote, last.len());
    } else {
        to_app.write_all(&last).unwrap();
    }

    let call = next_serial(&mut from_app);
    if sent == Sent::BeforeTheAnswer {
        to_app.write_all(&strange).unwrap();
    }
    // The app may have hung up on that.
    let _ = to_app.write_all(&reply(call, Vec::new(), &[]));
    let _ = from_app.read_to_end(&mut Vec::new());
}

/// The app's connection to a bus that sends it `strange`.
fn connect(strange: Vec<u8>, sent: Sent) -> Connection {
    let (ours, theirs) = UnixStream::pair().unwrap();
    std::thread::spawn(move || bus(theirs, strange, sent));
    Builder::async_io_unix_stream(ours).build().unwrap()
}

fn call(app: &Connection) -> zbus::Result<zbus::Message> {
    app.call_method(Some("a.b"), "/", Some("a.b"), "Call", &())
}

/// A signal with `flags`, and with `field` among the fields of its header.
fn signal(flags: u8, field: Option<&[u8]>) -> Vec<u8> {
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
    message(SIGNAL, flags, &fields, &[])
}

/// The call is answered after such a signal, which comes through whole.
fn assert_taken(what: &str, flags: u8, field: Option<&[u8]>) {
    let app = connect(signal(flags, field), Sent::BeforeTheAnswer);
    let messages = MessageIterator::from(&app);
    if let Err(error) = call(&app) {
        panic!("{what}: {error}");
    }
    let signal = messages
        .map(Result::unwrap)
        .find(|message| message.message_type() == Type::Signal)
        .unwrap();
    let header = signal.header();
    assert_eq!(header.path().unwrap().as_str(), "/a", "{what}");
    assert_eq!(header.interface().unwrap().as_str(), "a.b", "{what}");
    assert_eq!(header.member().unwrap().as_str(), "Strange", "{what}");
    assert_eq!(header.sender().unwrap().as_str(), ":1.9", "{what}");
    let known = signal.primary_header().flags();
    assert!(known.contains(Flags::NoReplyExpected), "{what}");
    assert!(!app.is_closed(), "{what}");
}

/// The app hangs up on such a signal: the bus would still answer it.
fn assert_ends(what: &str, field: &[u8]) {
    let app = connect(signal(1, Some(field)), Sent::BeforeTheAnswer);
    assert!(call(&app).is_err(), "{what}");
    let end = Instant::now() + Duration::from_secs(10);
    while !app.is_closed() {
        assert!(Instant::now() < end, "{what}: the connection is open");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_message_with_what_we_do_not_know_leaves_the_connection_open() {
    assert_taken("nothing strange", 1, None);
    assert_taken("an unknown flag", 0x81, None);

    let fields: [(&str, &[u8]); 10] = [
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
        ("two bytes", b"\x0a\x04(yy)\0\0\x01\x01"),
        ("a structure", b"\x0a\x04(tg)\0\0\x01\0\0\0\0\0\0\0\x01s\0"),
        (
            "a dictionary",
            b"\x0a\x05a{sv}\0\x0a\0\0\0\0\0\0\0\x01\0\0\0k\0\x01y\0\x07",
        ),
    ];
    for (what, field) in fields {
        assert_taken(what, 1, Some(field));
    }
}

/// The app reads such a message's header once more, for how many files are its.
#[test]
fn a_file_that_came_early_is_taken_with_what_we_do_not_know() {
    let fields = [
        text(1, b'o', "/a"),
        text(2, b's', "a.b"),
        text(3, b's', "Strange"),
        vec![9, 1, b'u', 0, 1, 0, 0, 0],
        vec![10, 1, b'h', 0, 9, 0, 0, 0],
    ];
    let app = connect(message(SIGNAL, 1, &fields, &[]), Sent::AsTheAppSignsOn);
    call(&app).unwrap();
    assert!(!app.is_closed());
}

#[test]
fn a_message_that_is_broken_ends_the_connection() {
    // Values in values, more than the 64 containers there may be.
    let mut deep = vec![10];
    deep.extend(b"\x01v\0".repeat(64));
    deep.extend(b"\x01y\0\x01");

    let fields: [(&str, &[u8]); 7] = [
        ("no code", &[0, 1, b'y', 0, 1]),
        ("no such type", &[10, 1, b'!', 0, 1]),
        ("no type", &[10, 0, 0]),
        ("two types", b"\x0a\x02yy\0\0\0\0\x01\x01"),
        ("a known field twice", &text(3, b's', "Again")),
        ("longer than the header", b"\x0a\x01s\0\xff\xff\xff\xffhi\0"),
        ("too deep", &deep),
    ];
    for (what, field) in fields {
        assert_ends(what, field);
    }
}
