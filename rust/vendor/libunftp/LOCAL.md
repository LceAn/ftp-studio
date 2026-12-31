# libunftp 0.25.1 for FTP Studio

This directory contains the library sources from [libunftp 0.25.1](https://crates.io/crates/libunftp/0.25.1)
under Apache-2.0. See [COPYRIGHT](COPYRIGHT) and [LICENSE](LICENSE).

The original `libunftp-0.25.1.crate` SHA-256 is `10f316e1fae9d332237166aee2201a3f311259a41859053c7c77a14c492e6eae`.
The source came from the archive pinned in the previous Cargo lockfile. Only `src/`,
the library manifest and licensing files are included.

## Local changes on 2026-12-31

- The manifest omits upstream examples, integration test registrations and development dependencies.
- `src/server/datachan.rs` finishes the FTPS upload stream on a clean EOF. The storage
  backend consumes the reader, leaving no stream for the caller to shut down later.
  `TlsUpload` sends the closing notification in the final read, preserves read errors
  and passes empty buffers through. Plain FTP and download writers are unchanged.

Run the cross-process test in the [repository guide](../../../README.md) with
a strict Python TLS client. When upstream handles upload shutdown, remove this
override and repeat the upload, download and missing-certificate tests.
