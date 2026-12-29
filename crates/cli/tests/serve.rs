//! The server as a client sees it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

struct Server {
    process: Child,
    at: String,
}

impl Server {
    fn start(more: &[&str]) -> Server {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ryntar-extract"));
        c.args(["serve", "--listen", "127.0.0.1:0"]).args(more);
        let mut process = c.stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let at = line.trim().rsplit_once("http://").unwrap().1.to_string();
        Server { process, at }
    }

    /// The status, and what comes with it.
    fn ask(&self, line: &str, headers: &str, body: &[u8]) -> (u16, String) {
        let mut s = TcpStream::connect(&self.at).unwrap();
        let head = format!(
            "{line} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
            body.len()
        );
        s.write_all(head.as_bytes()).unwrap();
        // (one that is too large is refused before it is taken)
        let _ = s.write_all(body);
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all);
        let all = String::from_utf8_lossy(&all).into_owned();
        let (head, body) = all.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), body.to_string())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

const PAGE: &[u8] =
    b"<html><head><title>A &lt;title</title><meta name=author content='Ann, Bob'></head><p>one &lt; two</p></html>";

#[test]
fn text_and_metadata() {
    let s = Server::start(&[]);
    let (code, xml) = s.ask("PUT /tika", "", PAGE);
    assert_eq!(code, 200);
    assert!(
        xml.contains("<title>A &lt;title</title>") && xml.contains("<p>one &lt; two</p>"),
        "{xml}"
    );
    let (_, text) = s.ask("PUT /tika", "Accept: text/html;q=0.1, text/plain\r\n", PAGE);
    assert!(text.contains("one < two") && !text.contains("<p>"), "{text}");
    let (_, json) = s.ask("PUT /tika/text", "", PAGE);
    assert!(
        json.contains(r#""dc:title":"A <title""#) && json.contains("X-TIKA:content"),
        "{json}"
    );
    let (_, csv) = s.ask("PUT /meta", "", PAGE);
    assert!(
        csv.contains("dc:creator,\"Ann, Bob\"\n") && csv.contains("Content-Type,text/html"),
        "{csv}"
    );
    assert_eq!(
        s.ask("PUT /meta/dc:title", "Accept: application/json\r\n", PAGE).1,
        r#"{"dc:title":"A <title"}"#
    );
    assert_eq!(s.ask("PUT /meta/none", "", PAGE).0, 404);
    assert_eq!(s.ask("PUT /meta", "Accept: image/png\r\n", PAGE).0, 406);
    let (_, all) = s.ask(
        "PUT /rmeta/text",
        "writeLimit: 3\r\n",
        b"\xd1\x8f\xd1\x8f\xd1\x8f\xd1\x8f\xd1\x8f",
    );
    assert!(
        all.starts_with("[{") && all.contains(r#""X-TIKA:content":"яяя""#) && all.contains("write_limit_reached"),
        "{all}"
    );
    let name = "Content-Disposition: attachment; filename=\"a.csv\"\r\n";
    assert_eq!(
        s.ask("PUT /detect/stream", name, b"a,b\n1,2\n"),
        (200, "text/csv".into())
    );
    let form =
        "--b\r\nContent-Disposition: form-data; name=\"upload\"; filename=\"a.txt\"\r\n\r\nwithin a form\r\n--b--\r\n";
    let kind = "Content-Type: multipart/form-data; boundary=b\r\nAccept: text/plain\r\n";
    assert_eq!(
        s.ask("POST /tika/form", kind, form.as_bytes()),
        (200, "within a form".into())
    );
}

#[test]
fn files_that_are_not_read() {
    let s = Server::start(&["--max-file", "1k", "--workers", "1", "--unpacked", "10"]);
    assert_eq!(s.ask("PUT /tika", "", b"%PDF-1.7 nothing").0, 422);
    let (code, all) = s.ask("PUT /rmeta", "", b"%PDF-1.7 nothing");
    assert!(code == 200 && all.contains("container_exception"), "{all}");
    assert_eq!(s.ask("PUT /tika", "", b"").0, 422);
    assert_eq!(s.ask("PUT /tika", "", &[b' '; 1025]).0, 413);
    let form = [
        &b"--b\r\nContent-Disposition: form-data; name=\"u\"\r\n\r\n"[..],
        &[b' '; 1025],
        b"\r\n--b--\r\n",
    ]
    .concat();
    assert_eq!(
        s.ask(
            "POST /tika/form",
            "Content-Type: multipart/form-data; boundary=b\r\n",
            &form
        )
        .0,
        413
    );
    assert_eq!(
        s.ask(
            "POST /tika/form",
            "Content-Type: multipart/form-data; boundary=b\r\n",
            b"--b"
        )
        .0,
        400
    );
    // a type that nobody reads has no text
    let (code, meta) = s.ask("PUT /meta", "", b"\x89PNG\r\n\x1a\n");
    assert!(code == 200 && meta.contains("Content-Type,image/png"), "{meta}");
    // and the server goes on
    assert_eq!(
        s.ask("PUT /tika", "Accept: text/plain\r\n", b"still here"),
        (200, "still here".into())
    );
}

/// Linux alone holds a process to its memory.
#[test]
#[cfg(target_os = "linux")]
fn memory_ends_a_process_and_not_the_server() {
    let s = Server::start(&["--memory", "64m"]);
    let (code, why) = s.ask("PUT /tika", "", &b"many words ".repeat(5 << 20));
    assert!(code == 422 && why.contains("memory"), "{code} {why}");
    assert_eq!(
        s.ask("PUT /tika", "Accept: text/plain\r\n", b"still here"),
        (200, "still here".into())
    );
}
