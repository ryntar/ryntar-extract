# ryntar-extract

Text and metadata out of files: a Rust library, a command and an HTTP server. Made for search engines that index what people send them, so
files are not trusted: what is unpacked, how deep it lies and how much text comes out all have limits.

**Early work, version 0.1 is not released yet.**

| Format | State |
|---|---|
| docx, xlsx, pptx (and docm, xlsm, pptm) | works |
| HTML, XML, JSON, CSV, plain text (the encoding is found out) | works |
| PDF, by [hayro](https://github.com/LaurenzV/hayro) | works |
| odt, ods, odp, epub, rtf | works |
| doc, xls, ppt of Office 97 to 2003; doc and xls of Office 95 | works |

Not planned for the first version: text in pictures (OCR), mail, archives, workbooks older than Excel 5.

A file with a password is not read. A workbook that is only protected against changes is: Excel encrypts it with a password that it
knows itself.

## Command

```
cargo install --git https://github.com/ryntar/ryntar-extract ryntar-extract-cli
ryntar-extract report.docx
ryntar-extract --meta report.docx
```

## Server

```
ryntar-extract serve --listen 127.0.0.1:9998
curl -T report.docx -H 'Accept: text/plain' http://127.0.0.1:9998/tika
```

It has the addresses of Apache Tika Server 3, so that a client of that one can ask this one: `PUT /tika` (XML, HTML, text or JSON by
`Accept`), `/tika/text`, `/meta`, `/meta/FIELD`, `/rmeta`, `/rmeta/text`, `/detect/stream`, `/language/stream`, and forms by
`POST /tika/form`, `/meta/form`, `/rmeta/form`. The header `writeLimit` is kept to.

What is different: `/rmeta` gives one entry for a file, with the text of the files within it; the metadata are title, author,
keywords, description, dates, type and size, no more; there is no `/unpack` and no `/translate`.

Every file is read by a process of its own, which has a limit of memory (`--memory`, on Linux) and time (`--time`). A file that
breaks it is answered with 422, and the server goes on. Whoever can reach the server can use it: there is no password, so by
default it listens on this machine only.

The `Dockerfile` makes an image of 29 MB that listens on port 9998.

## Library

```rust
let doc = ryntar_extract::extract(&std::fs::read("report.docx")?, &Default::default())?;
println!("{:?} by {:?}: {}", doc.title, doc.author, doc.text);
```

`Limits` holds how much a file may ask for. A file that goes past them, is broken or is encrypted gives an `Error`.

PDF needs `panic = "unwind"`, which is the default: a page is left that way when it takes too long. Two things stay open there:
one stream is unpacked to its end before the time is looked at, and in an encrypted file the streams of objects are not measured
before they are unpacked. A server that takes files from anyone does better to read them in a process with a limit of memory.

## What the text is like

A line for each paragraph, tabs before the cells of a table. Notes and comments stand where they are referred to, lists have
their numbers, cells of a sheet are shown as their number format shows them. Files within a file, such as a workbook in a
document, follow with their names. Text that was deleted while changes were tracked is left out.

The lines of a PDF are the lines on the page, in the order they are drawn; an empty line stands where there is more room. After a
page follow its notes and links, after the last page the outline, the fields of the form with what is filled in (also of a form of
LiveCycle, XFA), and the files within.

## Licence

Apache 2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). This project is not part of the Apache Software Foundation; "Apache Tika"
is its mark and is named here only to say what we compare with.
