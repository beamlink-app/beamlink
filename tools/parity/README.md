# Golden files

The golden files under `crates/*/tests/golden` pin the bytes the Mac app exchanges
with phones already in use, plus the files and command output other parts read.
They were recorded from the previous Mac implementation, which is no longer in
this repository, and neither are the generators named in their headers.

Treat them as a frozen contract: when a test against a golden fails, fix the
code. Add a new golden (`_v2`) only for a deliberate format change that older
phones can still read.

`msquic-layout` is the exception. It measures the pinned MsQuic headers with
clang and can be run again after a MsQuic upgrade.
