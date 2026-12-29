use super::*;
use std::io::Cursor;

#[test]
fn round_trips_one_framed_message() {
    let mut buf = Vec::new();
    write(&mut buf, &json!({"type": "request", "command": "threads"})).unwrap();
    let mut input = Cursor::new(buf);
    let msg = read(&mut input).unwrap().unwrap();
    assert_eq!(command(&msg), "threads");
    assert!(read(&mut input).unwrap().is_none());
}

#[test]
fn missing_length_header_is_an_error() {
    let mut input = Cursor::new(b"X-Other: 1\r\n\r\n{}".to_vec());
    assert!(matches!(read(&mut input), Err(DapError::NoLength)));
}

#[test]
fn length_that_is_not_a_number_is_an_error() {
    let mut input = Cursor::new(b"Content-Length: abc\r\n\r\n{}".to_vec());
    let err = read(&mut input).unwrap_err();
    assert!(
        matches!(&err, DapError::BadLength(v, _) if v == "abc"),
        "{err}"
    );
    assert!(
        err.to_string()
            .contains("`Content-Length` is `abc` (invalid digit found in string)"),
        "{err}"
    );
}

#[test]
fn length_too_large_says_why() {
    let mut input = Cursor::new(b"Content-Length: 99999999999999999999999\r\n\r\n{}".to_vec());
    let err = read(&mut input).unwrap_err();
    assert!(
        err.to_string()
            .contains("(number too large to fit in target type)"),
        "{err}"
    );
}

#[test]
fn a_header_that_is_not_utf8_does_not_break_the_next_message() {
    let mut buf = b"X-Name: \xff\r\nContent-Length: 2\r\n\r\n{}".to_vec();
    write(&mut buf, &json!({"type": "request", "command": "threads"})).unwrap();
    let mut input = Cursor::new(buf);
    let first = read(&mut input).unwrap().unwrap();
    assert_eq!(first, json!({}));
    let second = read(&mut input).unwrap().unwrap();
    assert_eq!(command(&second), "threads");
}

#[test]
fn body_that_is_not_json_is_an_error() {
    let mut input = Cursor::new(b"Content-Length: 3\r\n\r\nno!".to_vec());
    assert!(matches!(read(&mut input), Err(DapError::NotJson(_))));
}

#[test]
fn response_echoes_request_seq_and_command() {
    let mut sender = Sender::default();
    let req = json!({"seq": 7, "type": "request", "command": "launch"});
    let res = sender.fail(&req, &DapError::NoProgram);
    assert_eq!(res["request_seq"], 7);
    assert_eq!(res["command"], "launch");
    assert_eq!(res["success"], false);
    assert_eq!(res["message"], "launch needs `program`");
}
