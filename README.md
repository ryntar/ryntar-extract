# ryntar-extract

Text and metadata out of files: a Rust library and a command. Made for search engines that index what people send them, so
files are not trusted: what is unpacked, how deep it lies and how much text comes out all have limits.

**Early work, version 0.1 is not released yet.**

| Format | State |
|---|---|
| docx, xlsx, pptx (and docm, xlsm, pptm) | works |
| HTML, plain text (the encoding is found out) | works |
| PDF | next |
| odt, ods, odp, rtf, epub | planned |
| HTTP server that answers as Apache Tika Server does | planned |

Not planned for the first version: text in pictures (OCR), old doc, xls and ppt, mail, archives.

## Command

```
cargo install --git https://github.com/ryntar/ryntar-extract ryntar-extract-cli
ryntar-extract report.docx
ryntar-extract --meta report.docx
```

## Library

```rust
let doc = ryntar_extract::extract(&std::fs::read("report.docx")?, &Default::default())?;
println!("{:?} by {:?}: {}", doc.title, doc.author, doc.text);
```

`Limits` holds how much a file may ask for. A file that goes past them, is broken or is encrypted gives an `Error`.

## What the text is like

A line for each paragraph, tabs before the cells of a table. Notes and comments stand where they are referred to, lists have
their numbers, cells of a sheet are shown as their number format shows them. Files within a file, such as a workbook in a
document, follow with their names. Text that was deleted while changes were tracked is left out.

## Licence

Apache 2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). This project is not part of the Apache Software Foundation; "Apache Tika"
is its mark and is named here only to say what we compare with.
