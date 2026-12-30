//! The server. It answers as Apache Tika Server 3 does, as far as there is something to answer.
//!
//! It never reads a file itself: a process of its own does, with a limit of memory and time, and whatever becomes of that
//! process, the server goes on.

use crate::Options;
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{FromRequest, Multipart, Path, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Router;
use serde_json::{json, Map, Value};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

struct Server {
    options: Options,
    /// The program itself, which reads the files.
    program: std::path::PathBuf,
    /// Files that are held or read at one time; others wait.
    free: Semaphore,
}

type All = State<Arc<Server>>;

pub fn run(options: Options) -> ExitCode {
    let program = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return failed(&format!("the program does not find itself: {e}")),
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => return failed(&e.to_string()),
    };
    runtime.block_on(async {
        let listener = match tokio::net::TcpListener::bind(&options.listen).await {
            Ok(l) => l,
            Err(e) => return failed(&format!("{}: {e}", options.listen)),
        };
        match listener.local_addr() {
            Ok(a) => println!("ryntar-extract {} listens on http://{a}", env!("CARGO_PKG_VERSION")),
            Err(e) => return failed(&e.to_string()),
        }
        let server = Arc::new(Server {
            free: Semaphore::new(options.workers),
            options,
            program,
        });
        match axum::serve(listener, routes(server))
            .with_graceful_shutdown(ended())
            .await
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => failed(&e.to_string()),
        }
    })
}

fn failed(why: &str) -> ExitCode {
    eprintln!("{why}");
    ExitCode::FAILURE
}

/// Until the process is asked to end.
async fn ended() {
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(t) => t,
        Err(_) => return std::future::pending().await,
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

const NAME: &str = concat!("ryntar-extract ", env!("CARGO_PKG_VERSION"));

fn routes(server: Arc<Server>) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { format!("{NAME}. PUT a file to /tika, /meta, /rmeta or /detect/stream.\n") }),
        )
        .route("/version", get(|| async { NAME }))
        .route(
            "/tika",
            get(|| async { format!("This is {NAME}. Please PUT\n") }).put(tika),
        )
        .route("/tika/{form}", put(tika_as).post(tika_as))
        .route("/meta", put(meta))
        .route("/meta/form", post(meta))
        .route("/meta/{field}", put(meta_field))
        .route("/rmeta", put(rmeta))
        .route("/rmeta/form", post(rmeta))
        .route("/rmeta/form/{form}", post(rmeta_as))
        .route("/rmeta/{form}", put(rmeta_as))
        .route("/detect/stream", put(detect).post(detect))
        .route("/language/stream", put(language).post(language))
        .with_state(server)
}

/// What a file is answered with when it is not read.
enum Fail {
    /// The client asked for something that is not there, or sent too much.
    Status(StatusCode, String),
    /// The file is broken, encrypted or asks for too much.
    File(&'static str, String),
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Fail::Status(s, why) => (s, why + "\n").into_response(),
            Fail::File(_, why) => (StatusCode::UNPROCESSABLE_ENTITY, why + "\n").into_response(),
        }
    }
}

type Answer = Result<Response, Fail>;

struct File {
    bytes: Bytes,
    name: Option<String>,
}

impl Server {
    /// The file of a request: its body, or the first part of a form.
    async fn file(&self, request: Request) -> Result<File, Fail> {
        // (a client that sends slowly holds the place of others)
        let taken = tokio::time::timeout(self.options.limits.time, self.take(request)).await;
        taken.unwrap_or_else(|_| {
            Err(Fail::Status(
                StatusCode::REQUEST_TIMEOUT,
                "the file took too long to come".into(),
            ))
        })
    }

    async fn take(&self, request: Request) -> Result<File, Fail> {
        let max = usize::try_from(self.options.max_file).unwrap_or(usize::MAX);
        let large = || {
            Fail::Status(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("the file has more than {max} bytes"),
            )
        };
        let bad = |e: String| Fail::Status(StatusCode::BAD_REQUEST, e);
        let headers = request.headers();
        let kind = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !kind.to_ascii_lowercase().starts_with("multipart/form-data") {
            let name = headers
                .get(header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .and_then(named);
            let size = headers
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
            if size.is_some_and(|s| s > self.options.max_file) {
                return Err(large());
            }
            // (it ends early only for its size or for a client that went away)
            let bytes = to_bytes(request.into_body(), max).await.map_err(|_| large())?;
            return Ok(File { bytes, name });
        }
        // (with the lines around the file)
        let (parts, body) = request.into_parts();
        let body = Body::new(http_body_util::Limited::new(body, max.saturating_add(64 << 10)));
        let mut request = Request::from_parts(parts, body);
        // (what is said here is the limit, not what is usual)
        axum::extract::DefaultBodyLimit::apply(axum::extract::DefaultBodyLimit::disable(), &mut request);
        let mut form = Multipart::from_request(request, &())
            .await
            .map_err(|e| bad(e.body_text()))?;
        let part = form.next_field().await.map_err(|e| bad(e.body_text()))?;
        let part = part.ok_or_else(|| bad("the form is empty".into()))?;
        let name = part.file_name().map(str::to_string);
        let bytes = part.bytes().await.map_err(|e| match e.status() {
            StatusCode::BAD_REQUEST => bad(e.body_text()),
            _ => large(),
        })?;
        match bytes.len() > max {
            true => Err(large()),
            false => Ok(File { bytes, name }),
        }
    }

    /// What the file says, by a process that is gone afterwards.
    async fn read(&self, request: Request) -> Result<Read, Fail> {
        let limit = request
            .headers()
            .get("writeLimit")
            .and_then(|v| v.to_str().ok()?.parse::<i64>().ok());
        let limit = limit.and_then(|l| usize::try_from(l).ok());
        let broken = |e: String| Fail::Status(StatusCode::INTERNAL_SERVER_ERROR, e);
        // (before the file is taken in, so that no more of them lie in memory than are read)
        let _turn = self.free.acquire().await.map_err(|e| broken(e.to_string()))?;
        let File { bytes, name } = self.file(request).await?;
        let size = bytes.len();
        if size == 0 {
            return Err(Fail::File("broken", "the file is empty".into()));
        }
        let began = Instant::now();
        let limits = &self.options.limits;
        let mut c = tokio::process::Command::new(&self.program);
        c.arg("--json").arg("--unpacked").arg(limits.unpacked.to_string());
        // (the limit counts characters, of up to four bytes)
        let text = limit.map_or(limits.text, |l| l.saturating_mul(4).min(limits.text));
        c.arg("--text").arg(text.to_string());
        c.arg("--time").arg(limits.time.as_secs().to_string());
        if let Some(m) = self.options.memory {
            c.arg("--memory").arg(m.to_string());
        }
        if let Some(n) = name {
            c.arg("--name").arg(n.replace('\0', ""));
        }
        c.arg("-")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = c
            .spawn()
            .map_err(|e| broken(format!("no process to read the file: {e}")))?;
        let (Some(mut to), Some(mut from)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(broken("no way to the process that reads the file".into()));
        };
        let work = async {
            let give = async move {
                // (one that ends before it has read all says why itself)
                let _ = to.write_all(&bytes).await;
                drop(to);
            };
            let mut said = Vec::new();
            let (_, took) = tokio::join!(give, from.read_to_end(&mut said));
            took.and(child.wait().await).map(|status| (said, status))
        };
        let time = limits.time + Duration::from_secs(1);
        let (said, status) = match tokio::time::timeout(time, work).await {
            Ok(done) => done.map_err(|e| broken(e.to_string()))?,
            Err(_) => return Err(Fail::File("limit", "the file goes past the limit of time".into())),
        };
        let Ok(Value::Object(mut said)) = serde_json::from_slice::<Value>(&said) else {
            let why = format!("reading the file took more memory than it may, or failed ({status})");
            return Err(Fail::File("limit", why));
        };
        let text_of = |v: Option<Value>| match v {
            Some(Value::String(s)) => s,
            _ => String::new(),
        };
        if let Some(e) = said.remove("error") {
            let why = text_of(said.remove("reason"));
            return match text_of(Some(e)).as_str() {
                // (as there: a file that nobody reads has a type and no text)
                "unsupported" => Ok(Read::unknown(why, size, began)),
                "encrypted" => Err(Fail::File("encrypted", why)),
                "limit" => Err(Fail::File("limit", why)),
                _ => Err(Fail::File("broken", why)),
            };
        }
        let mut text = text_of(said.remove("text"));
        let mut cut = said.remove("truncated").is_some();
        if let Some((end, _)) = limit.and_then(|l| text.char_indices().nth(l)) {
            text.truncate(end);
            cut = true;
        }
        let mut read = Read {
            meta: Map::new(),
            language: None,
            text,
            cut,
            millis: began.elapsed().as_millis(),
        };
        for (k, v) in said {
            read.say(&k, v);
        }
        read.meta.insert("Content-Length".into(), size.to_string().into());
        Ok(read)
    }
}

/// What came out of a file, with the names that Tika has.
struct Read {
    meta: Map<String, Value>,
    language: Option<Value>,
    text: String,
    cut: bool,
    millis: u128,
}

impl Read {
    fn unknown(why: String, size: usize, began: Instant) -> Read {
        // (`files of type T are not supported`)
        let kind = why.split(' ').nth(3).unwrap_or("application/octet-stream");
        let mut meta = Map::new();
        meta.insert("Content-Type".into(), kind.into());
        meta.insert("Content-Length".into(), size.to_string().into());
        Read {
            meta,
            language: None,
            text: String::new(),
            cut: false,
            millis: began.elapsed().as_millis(),
        }
    }

    fn say(&mut self, key: &str, v: Value) {
        let names: &[&str] = match key {
            "content_type" => &["Content-Type"],
            "title" => &["dc:title"],
            "author" => &["dc:creator"],
            "keywords" => &["meta:keyword", "dc:subject"],
            "description" => &["dc:description"],
            "created" => &["dcterms:created"],
            "modified" => &["dcterms:modified"],
            "language" => {
                self.language = Some(v);
                return;
            }
            "charset" => {
                if let (Some(Value::String(t)), Some(c)) = (self.meta.get_mut("Content-Type"), v.as_str()) {
                    t.push_str("; charset=");
                    t.push_str(c);
                }
                return;
            }
            "subject" => &["dc:subject"],
            "modifier" => &["meta:last-author"],
            "print_date" => &["meta:print-date"],
            "comments" => &["w:Comments"],
            "creator_tool" => &["xmp:CreatorTool"],
            "metadata_date" => &["xmp:MetadataDate"],
            "latitude" => &["geo:lat"],
            "longitude" => &["geo:long"],
            "identifier" => &["dc:identifier"],
            "publisher" => &["dc:publisher"],
            "contributor" => &["dc:contributor"],
            "rights" => &["dc:rights"],
            "source" => &["dc:source"],
            "relation" => &["dc:relation"],
            "coverage" => &["dc:coverage"],
            "type" => &["dc:type"],
            "format" => &["dc:format"],
            _ => return,
        };
        for n in names {
            self.meta.insert((*n).into(), v.clone());
        }
    }

    /// All as JSON has it: the metadata, and the text by its form.
    fn json(mut self, form: Form) -> Map<String, Value> {
        let content = match form {
            Form::Text => Some(std::mem::take(&mut self.text)),
            Form::Html | Form::Xml => Some(self.page(Form::Html)),
            Form::None | Form::Json => None,
        };
        let mut all = self.meta;
        all.insert("X-TIKA:Parsed-By".into(), json!([NAME]));
        if let Some(c) = content {
            all.insert("X-TIKA:content".into(), c.into());
        }
        if self.cut {
            all.insert("X-TIKA:EXCEPTION:write_limit_reached".into(), "true".into());
        }
        all
    }

    fn page(&self, form: Form) -> String {
        let mut out = String::with_capacity(self.text.len() + 1000);
        if form == Form::Xml {
            out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
        }
        out.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\">\n<head>\n");
        for (k, v) in &self.meta {
            let all = v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice);
            for v in all.iter().filter_map(Value::as_str) {
                out.push_str(&format!("<meta name=\"{}\" content=\"{}\"/>\n", Escaped(k), Escaped(v)));
            }
        }
        let title = self.meta.get("dc:title").and_then(Value::as_str).unwrap_or("");
        out.push_str(&format!("<title>{}</title>\n</head>\n<body>\n", Escaped(title)));
        for line in self.text.lines().filter(|l| !l.trim().is_empty()) {
            out.push_str(&format!("<p>{}</p>\n", Escaped(line)));
        }
        out.push_str("</body></html>");
        out
    }
}

struct Escaped<'a>(&'a str);

impl std::fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use std::fmt::Write;
        for c in self.0.chars() {
            match c {
                '&' => f.write_str("&amp;")?,
                '<' => f.write_str("&lt;")?,
                '>' => f.write_str("&gt;")?,
                '"' => f.write_str("&quot;")?,
                // (XML has no way to write them)
                '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                    f.write_char('\u{fffd}')?
                }
                c => f.write_char(c)?,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Xml,
    Html,
    Text,
    Json,
    /// Metadata only.
    None,
}

/// The first of these types that the client takes, by what it likes best.
fn accepted<T: Copy>(headers: &HeaderMap, offers: &[(&str, T)]) -> Result<T, Fail> {
    let said = headers.get_all(header::ACCEPT).iter().filter_map(|v| v.to_str().ok());
    let said = said.collect::<Vec<_>>().join(",").to_ascii_lowercase();
    let mut wanted: Vec<(f32, &str)> = Vec::new();
    for one in said.split(',').filter(|s| !s.trim().is_empty()) {
        let mut parts = one.split(';').map(str::trim);
        let kind = parts.next().unwrap_or("");
        let q = parts.find_map(|p| p.strip_prefix("q=")?.parse().ok()).unwrap_or(1.0);
        wanted.push((q, kind));
    }
    if wanted.is_empty() {
        wanted.push((1.0, "*/*"));
    }
    wanted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let fits = |want: &str, offer: &str| {
        want == "*/*"
            || want == offer
            || want
                .strip_suffix("/*")
                .is_some_and(|w| offer.split('/').next() == Some(w))
    };
    let mut best = wanted.iter().filter(|(q, _)| *q > 0.0);
    best.find_map(|(_, w)| offers.iter().find(|(o, _)| fits(w, o)))
        .map(|(_, t)| *t)
        .ok_or_else(|| {
            Fail::Status(
                StatusCode::NOT_ACCEPTABLE,
                "none of the types asked for can be given".into(),
            )
        })
}

fn typed(kind: &'static str, body: String) -> Response {
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

fn said_as_json(v: &impl serde::Serialize) -> Answer {
    let s = serde_json::to_string(v);
    let s = s.map_err(|e| Fail::Status(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(typed("application/json", s))
}

async fn tika(State(server): All, request: Request) -> Answer {
    let form = accepted(
        request.headers(),
        &[
            ("text/xml", Form::Xml),
            ("text/plain", Form::Text),
            ("text/html", Form::Html),
            ("application/json", Form::Json),
            ("application/xml", Form::Xml),
        ],
    )?;
    let read = server.read(request).await?;
    Ok(match form {
        Form::Text => typed("text/plain; charset=UTF-8", read.text),
        Form::Json => return said_as_json(&read.json(Form::Html)),
        Form::Html => typed("text/html; charset=UTF-8", read.page(form)),
        _ => typed("text/xml; charset=UTF-8", read.page(form)),
    })
}

/// `/tika/text` and the like give JSON with the text in this form; `/tika/form` takes the file out of a form.
async fn tika_as(State(server): All, Path(form): Path<String>, request: Request) -> Answer {
    if form == "form" {
        return tika(State(server), request).await;
    }
    let form = form_of(&form)?;
    said_as_json(&server.read(request).await?.json(form))
}

fn form_of(name: &str) -> Result<Form, Fail> {
    match name {
        "text" => Ok(Form::Text),
        "html" => Ok(Form::Html),
        "xml" => Ok(Form::Xml),
        "ignore" => Ok(Form::None),
        _ => Err(Fail::Status(
            StatusCode::NOT_FOUND,
            format!("no form [{name}]: text, html, xml or ignore"),
        )),
    }
}

const META: [(&str, bool); 2] = [("text/csv", false), ("application/json", true)];

/// The metadata and the language, which only this place tells.
async fn metadata(server: &Server, request: Request) -> Result<Map<String, Value>, Fail> {
    let mut read = server.read(request).await?;
    let language = read.language.take();
    let mut all = read.json(Form::None);
    all.extend(language.map(|l| ("language".to_string(), l)));
    Ok(all)
}

async fn meta(State(server): All, request: Request) -> Answer {
    let json = accepted(request.headers(), &META)?;
    let all = metadata(&server, request).await?;
    match json {
        true => said_as_json(&all),
        false => Ok(typed(
            "text/csv; charset=UTF-8",
            all.iter().map(|(k, v)| row(k, v)).collect(),
        )),
    }
}

async fn meta_field(State(server): All, Path(field): Path<String>, request: Request) -> Answer {
    let json = accepted(request.headers(), &META)?;
    let mut all = metadata(&server, request).await?;
    let v = all.remove(&field);
    let v = v.ok_or_else(|| Fail::Status(StatusCode::NOT_FOUND, format!("Failed to get metadata field {field}")))?;
    match json {
        true => said_as_json(&json!({ field: v })),
        false => Ok(typed("text/csv; charset=UTF-8", row(&field, &v))),
    }
}

/// A row of CSV: the name and the values.
fn row(name: &str, v: &Value) -> String {
    let one = |s: &str| match s.contains(['"', ',', '\n', '\r']) {
        true => format!("\"{}\"", s.replace('"', "\"\"")),
        false => s.to_string(),
    };
    let values: Vec<String> = match v {
        Value::Array(all) => all.iter().filter_map(Value::as_str).map(one).collect(),
        v => vec![one(v.as_str().unwrap_or(""))],
    };
    format!("{},{}\n", one(name), values.join(","))
}

async fn rmeta(state: All, request: Request) -> Answer {
    rmeta_as(state, Path("xml".into()), request).await
}

/// A list of files: always one here, whose text has that of the files within it.
async fn rmeta_as(State(server): All, Path(form): Path<String>, request: Request) -> Answer {
    let form = form_of(&form)?;
    accepted(request.headers(), &[("application/json", ())])?;
    let all = match server.read(request).await {
        Ok(read) => {
            let millis = read.millis;
            let mut all = read.json(form);
            all.insert("X-TIKA:parse_time_millis".into(), millis.to_string().into());
            all
        }
        // (that a file is not read is no error of the request here)
        Err(Fail::File(kind, why)) => {
            let mut all = Map::new();
            all.insert("X-TIKA:EXCEPTION:container_exception".into(), why.into());
            if kind == "encrypted" {
                all.insert("X-TIKA:encrypted".into(), "true".into());
            }
            all
        }
        Err(e) => return Err(e),
    };
    let mut all = all;
    all.insert("X-TIKA:embedded_depth".into(), "0".into());
    said_as_json(&[all])
}

async fn detect(State(server): All, request: Request) -> Answer {
    let broken = |e: String| Fail::Status(StatusCode::INTERNAL_SERVER_ERROR, e);
    let _turn = server.free.acquire().await.map_err(|e| broken(e.to_string()))?;
    let file = server.file(request).await?;
    let look = move || ryntar_extract::detect(&file.bytes, file.name.as_deref());
    let kind = tokio::task::spawn_blocking(look)
        .await
        .map_err(|e| broken(e.to_string()))?;
    Ok(typed("text/plain", kind.into()))
}

async fn language(State(server): All, request: Request) -> Answer {
    let read = server.read(request).await?;
    let l = read.language.as_ref().and_then(Value::as_str).unwrap_or("");
    Ok(typed("text/plain", l.into()))
}

/// The name in `attachment; filename="a.pdf"`.
fn named(disposition: &str) -> Option<String> {
    let at = disposition.to_ascii_lowercase().find("filename=")?;
    let rest = disposition[at + 9..].trim_start();
    let name = match rest.strip_prefix('"') {
        Some(r) => r.split('"').next(),
        None => rest.split(';').next(),
    };
    name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
}
