//! Random access to a remote file through HTTP byte-range requests.
//!
//! [`RangeReader`] implements `Read + Seek` and fetches only the blocks a
//! reader touches, so a GeoTIFF decoder can read one window of a
//! cloud-optimized GeoTIFF without downloading the file. Every response must
//! be `206 Partial Content` for the requested range, and the resource must not
//! change while it is read (same `ETag`), or reading fails with a message.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{HttpClient, HttpError};

/// Bytes fetched per block. A COG header and a 1024² tile index fit in one.
const BLOCK: u64 = 256 * 1024;
/// Blocks fetched at most by one request.
const MAX_RUN: u64 = 16;

/// `Read + Seek` over a remote file, fetched in cached blocks on demand.
pub struct RangeReader {
    client: HttpClient,
    url: String,
    len: u64,
    pos: u64,
    etag: Option<Vec<u8>>,
    blocks: BTreeMap<u64, Vec<u8>>,
    fetched: u64,
    budget: u64,
    cancel: Option<Arc<AtomicBool>>,
}

impl RangeReader {
    /// Open `url`, learning its length from the first block. At most `budget`
    /// bytes may be fetched in total; `cancel` stops the next fetch.
    pub fn open(url: &str, budget: u64, cancel: Option<Arc<AtomicBool>>) -> Result<Self, String> {
        let mut reader = Self {
            client: HttpClient::new(std::time::Duration::from_secs(120), 3),
            url: url.to_owned(),
            len: u64::MAX,
            pos: 0,
            etag: None,
            blocks: BTreeMap::new(),
            fetched: 0,
            budget,
            cancel,
        };
        reader.fetch(0, 0)?;
        Ok(reader)
    }

    /// The remote file's length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the remote file is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes fetched so far.
    pub fn fetched(&self) -> u64 {
        self.fetched
    }

    /// Fetch blocks `first..=last` with one request.
    fn fetch(&mut self, first: u64, last: u64) -> Result<(), String> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|cancel| cancel.load(Ordering::Acquire))
        {
            return Err("cancelled".into());
        }
        let start = first * BLOCK;
        let end = ((last + 1) * BLOCK).min(self.len) - 1;
        let want = end - start + 1;
        if self.fetched + want > self.budget {
            return Err(format!(
                "reading `{}` would fetch more than {} bytes",
                self.url, self.budget
            ));
        }
        let response = self
            .client
            .get_range(&self.url, start, end)
            .map_err(|error| transport_error(&self.url, error))?;
        if response.status == 200 {
            return Err(format!(
                "`{}` does not serve byte ranges, so a window of it cannot be read",
                self.url
            ));
        }
        if response.status != 206 {
            return Err(format!("`{}` answered HTTP {}", self.url, response.status));
        }
        let header = |name: &str| {
            response
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        let range = header("content-range")
            .and_then(|value| String::from_utf8(value).ok())
            .ok_or_else(|| format!("`{}` sent a partial reply without Content-Range", self.url))?;
        let (got_start, got_end, total) = parse_content_range(&range)
            .ok_or_else(|| format!("`{}` sent Content-Range `{range}`", self.url))?;
        let etag = header("etag");
        if self.len == u64::MAX {
            self.len = total;
            self.etag = etag;
        } else if total != self.len || etag != self.etag {
            return Err(format!("`{}` changed while it was read", self.url));
        }
        let expected_end = end.min(total.saturating_sub(1));
        if got_start != start
            || got_end != expected_end
            || response.body.len() as u64 != got_end - got_start + 1
        {
            return Err(format!(
                "`{}` sent bytes {got_start}-{got_end} for {start}-{expected_end}",
                self.url
            ));
        }
        self.fetched += response.body.len() as u64;
        for (offset, block) in response.body.chunks(BLOCK as usize).enumerate() {
            self.blocks.insert(first + offset as u64, block.to_vec());
        }
        Ok(())
    }
}

fn transport_error(url: &str, error: HttpError) -> String {
    let reason = match error {
        HttpError::InvalidRequest => "the request is invalid",
        HttpError::Timeout => "it timed out",
        HttpError::HostNotFound => "the host could not be resolved",
        HttpError::Connection => "the connection failed",
        HttpError::Tls => "TLS failed",
        HttpError::Transport => "the transfer failed",
        HttpError::Body => "the reply could not be read",
    };
    format!("reading `{url}` failed: {reason}")
}

/// `bytes START-END/TOTAL`.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let block = self.pos / BLOCK;
        if !self.blocks.contains_key(&block) {
            let wanted_end = (self.pos + buf.len() as u64).min(self.len) - 1;
            let mut last = (wanted_end / BLOCK).min(block + MAX_RUN - 1);
            if let Some((&cached, _)) = self.blocks.range(block..=last).next() {
                last = cached - 1;
            }
            self.fetch(block, last).map_err(std::io::Error::other)?;
        }
        let data = &self.blocks[&block];
        let offset = (self.pos - block * BLOCK) as usize;
        let n = buf.len().min(data.len() - offset);
        buf[..n].copy_from_slice(&data[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.len.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.pos.checked_add_signed(offset),
        };
        self.pos = target.ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start")
        })?;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    /// Serve `body` with byte ranges (or ignoring them) until dropped, and
    /// count the bytes sent.
    fn serve(body: Vec<u8>, ranges: bool) -> (String, Arc<std::sync::atomic::AtomicU64>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/band.tif", listener.local_addr().unwrap());
        let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counter = sent.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut range = None;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (a, b) = value.trim().split_once('-').unwrap();
                        range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                    }
                }
                let reply = match range.filter(|_| ranges) {
                    Some((a, b)) => {
                        let b = b.min(body.len() - 1);
                        let mut head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                            b - a + 1,
                            body.len()
                        )
                        .into_bytes();
                        head.extend_from_slice(&body[a..=b]);
                        counter.fetch_add((b - a + 1) as u64, Ordering::Relaxed);
                        head
                    }
                    None => {
                        let mut head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        head.extend_from_slice(&body);
                        head
                    }
                };
                let _ = stream.write_all(&reply);
            }
        });
        (url, sent)
    }

    #[test]
    fn reads_scattered_ranges_and_fetches_only_their_blocks() {
        let body: Vec<u8> = (0..4 * BLOCK as usize).map(|i| (i % 251) as u8).collect();
        let (url, sent) = serve(body.clone(), true);
        let mut reader = RangeReader::open(&url, u64::MAX, None).unwrap();
        assert_eq!(reader.len(), body.len() as u64);
        let mut tail = [0u8; 100];
        reader.seek(SeekFrom::End(-100)).unwrap();
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(&tail[..], &body[body.len() - 100..]);
        let mut head = [0u8; 10];
        reader.seek(SeekFrom::Start(5)).unwrap();
        reader.read_exact(&mut head).unwrap();
        assert_eq!(&head[..], &body[5..15]);
        // Block 0 and the last block only: two of four blocks.
        assert_eq!(reader.fetched(), 2 * BLOCK);
        assert_eq!(sent.load(Ordering::Relaxed), 2 * BLOCK);
    }

    #[test]
    fn a_server_without_ranges_a_budget_and_cancellation_are_errors() {
        let body = vec![7u8; 2 * BLOCK as usize];
        let (plain, _) = serve(body.clone(), false);
        let error = RangeReader::open(&plain, u64::MAX, None).err().unwrap();
        assert!(error.contains("does not serve byte ranges"), "{error}");

        let (url, _) = serve(body, true);
        let mut reader = RangeReader::open(&url, BLOCK, None).unwrap();
        reader.seek(SeekFrom::Start(BLOCK)).unwrap();
        let error = reader.read(&mut [0u8; 8]).unwrap_err().to_string();
        assert!(error.contains("would fetch more than"), "{error}");

        let cancel = Arc::new(AtomicBool::new(true));
        let error = RangeReader::open(&url, u64::MAX, Some(cancel))
            .err()
            .unwrap();
        assert_eq!(error, "cancelled");
    }
}
