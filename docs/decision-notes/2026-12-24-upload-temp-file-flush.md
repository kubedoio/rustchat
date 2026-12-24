# Decision Note: Flush upload temp files before S3 upload

**Date:** 2026-12-24
**PR:** #654
**Risk tier:** elevated

## What was decided

Await `file.flush()` and close multipart temp files before uploading them from disk to S3 in both v1 (`/api/v1/files`) and v4 (`/api/v4/files`) upload handlers. Keep DB size/metadata and S3 key layout unchanged.

## Why

`tokio::fs::File::write_all` returns after queueing the blocking write while it can still be in flight (`State::Busy`), and dropping the file does not await that write. Small single-chunk uploads could race `ByteStream::from_path` stat/read and store 0-byte or short objects while metadata and thumbnails looked correct (observed on `main` `6b6c6840` `j4_files` failure). Awaiting flush guarantees complete bytes on disk before S3 upload and propagates write errors; changing S3 keys or buffering whole uploads in memory was unnecessary.
