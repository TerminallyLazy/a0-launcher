//! Docker's non-TTY stream multiplexes stdout and stderr. Consume one line at
//! a time, retaining separate partial lines and never queuing the log history.

use super::{
    Engine, error,
    transport::{send, transport_error},
};
use anyhow::Result;
use bytes::{Buf, Bytes};
use reqwest::{Method, Response};
use serde_json::{Value, json};

const MAX_FRAME: usize = 8 << 20;
const MAX_PARTIAL: usize = 1 << 20;

fn tail(options: &Value) -> usize {
    options["maxLines"]
        .as_u64()
        .or_else(|| options["tailLines"].as_u64())
        .unwrap_or(500)
        .min(1500) as usize
}

struct Decoder {
    tty: bool,
    stderr: bool,
    max_partial: usize,
    max_frame: usize,
    header: [u8; 8],
    header_size: usize,
    remaining: usize,
    stream: usize,
    partial: [Vec<u8>; 2],
}

impl Decoder {
    fn new(tty: bool, options: &Value) -> Self {
        let bounded = |field: &str, maximum: usize| {
            options[field]
                .as_u64()
                .filter(|n| *n > 0)
                .unwrap_or(maximum as u64)
                .min(maximum as u64) as usize
        };
        Self {
            tty,
            stderr: options["includeStderr"] != false,
            max_partial: bounded("maxPartialBytes", MAX_PARTIAL),
            max_frame: bounded("maxMuxBufferBytes", MAX_FRAME),
            header: [0; 8],
            header_size: 0,
            remaining: 0,
            stream: 0,
            partial: [Vec::new(), Vec::new()],
        }
    }

    fn line(&mut self, index: usize, partial: bool) -> Value {
        let bytes = &mut self.partial[index];
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        let mut event = json!({"stream":if index==0 {"stdout"} else {"stderr"},"line":String::from_utf8_lossy(bytes)});
        if partial {
            event["partial"] = json!(true);
        }
        bytes.clear();
        event
    }

    fn decode(&mut self, data: &mut Bytes) -> Result<Option<Value>> {
        while !data.is_empty() {
            if self.tty {
                self.remaining = data.len();
            } else if self.remaining == 0 {
                let n = (8 - self.header_size).min(data.len());
                data.copy_to_slice(&mut self.header[self.header_size..self.header_size + n]);
                self.header_size += n;
                if self.header_size < 8 {
                    return Ok(None);
                }
                self.header_size = 0;
                self.stream = usize::from(self.header[0] == 2);
                self.remaining = u32::from_be_bytes(self.header[4..8].try_into().unwrap()) as usize;
                if self.remaining > self.max_frame
                    || !matches!(self.header[0], 1 | 2)
                    || self.header[1..4] != [0; 3]
                {
                    return Err(error("DOCKER_ERROR", "Invalid Docker log frame."));
                }
                continue;
            }
            let n = data.len().min(self.remaining);
            if self.stream == 1 && !self.stderr {
                data.advance(n);
                self.remaining -= n;
                continue;
            }
            let line = &mut self.partial[self.stream];
            let chunk = &data[..n.min(self.max_partial - line.len() + 1)];
            let (end, newline) = match chunk.iter().position(|b| *b == b'\n') {
                Some(n) => (n, true),
                None => (chunk.len(), false),
            };
            line.extend_from_slice(&chunk[..end]);
            let consumed = end + usize::from(newline);
            data.advance(consumed);
            self.remaining -= consumed;
            if newline || line.len() > self.max_partial {
                return Ok(Some(self.line(self.stream, !newline)));
            }
        }
        Ok(None)
    }

    fn flush(&mut self) -> Option<Value> {
        let index = self.partial.iter().position(|p| !p.is_empty())?;
        Some(self.line(index, true))
    }
}

/// Pause by leaving the stream unpolled, resume by calling next, stop by
/// dropping it. No detached task keeps an abandoned connection alive.
pub struct LogStream {
    response: Response,
    decoder: Decoder,
    chunk: Bytes,
    flush: bool,
    ended: bool,
}

impl LogStream {
    pub async fn next(&mut self) -> Result<Option<Value>> {
        while !self.ended {
            if let Some(event) = self.decoder.decode(&mut self.chunk)? {
                return Ok(Some(event));
            }
            match self.response.chunk().await.map_err(transport_error)? {
                Some(chunk) => self.chunk = chunk,
                None => self.ended = true,
            }
        }
        Ok(if self.flush {
            self.decoder.flush()
        } else {
            None
        })
    }
}

impl Engine {
    pub async fn log_stream(&self, id: &str, options: &Value, follow: bool) -> Result<LogStream> {
        let info = self.inspect(id).await?;
        let decoder = Decoder::new(info["Config"]["Tty"] == true, options);
        let request = self
            .request(Method::GET, &["containers", id, "logs"])?
            .query(&[
                ("stdout", true),
                ("stderr", decoder.stderr),
                ("follow", follow),
                ("timestamps", options["timestamps"] == true),
            ])
            .query(&[("tail", tail(options))]);
        Ok(LogStream {
            response: send(if follow {
                request
            } else {
                request.timeout(std::time::Duration::from_secs(60))
            })
            .await?,
            decoder,
            chunk: Bytes::new(),
            flush: options["flushPartialOnEnd"] != false,
            ended: false,
        })
    }

    pub(super) async fn snapshot_logs(&self, id: &str, options: &Value) -> Result<Value> {
        let mut logs = self.log_stream(id, options, false).await?;
        let mut lines = Vec::new();
        let mut total = 0;
        while lines.len() < tail(options) {
            let Some(event) = logs.next().await? else {
                break;
            };
            total += event["line"].as_str().map_or(0, str::len);
            if total > 32 << 20 {
                return Err(error(
                    "OUTPUT_TOO_LARGE",
                    "Log output exceeded the read limit.",
                ));
            }
            lines.push(event);
        }
        Ok(json!({"mode":"snapshot","aborted":false,"lines":lines}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_handles_split_utf8_frames_and_keeps_streams_independent() {
        let mut decoder = Decoder::new(false, &Value::Null);
        let mut lines = Vec::new();
        for (stream, payload) in [
            (1, &b"hello \xce"[..]),
            (2, &b"stderr\r\nlast"[..]),
            (1, &b"\xb1\n"[..]),
        ] {
            let header = [stream, 0, 0, 0, 0, 0, 0, payload.len() as u8];
            for byte in header.iter().chain(payload) {
                if let Some(line) = decoder
                    .decode(&mut Bytes::copy_from_slice(&[*byte]))
                    .unwrap()
                {
                    lines.push(line);
                }
            }
        }
        lines.extend(decoder.flush());
        assert_eq!(
            Value::Array(lines),
            json!([
                {"stream":"stderr","line":"stderr"},{"stream":"stdout","line":"hello α"},
                {"stream":"stderr","line":"last","partial":true}
            ])
        );
    }

    #[test]
    fn tty_and_invalid_frame_bounds() {
        let mut decoder = Decoder::new(true, &json!({"maxPartialBytes":4}));
        let mut data = Bytes::from_static(b"abcdeeg\n");
        assert_eq!(
            decoder.decode(&mut data).unwrap(),
            Some(json!({"stream":"stdout","line":"abcde","partial":true}))
        );
        assert_eq!(
            decoder.decode(&mut data).unwrap(),
            Some(json!({"stream":"stdout","line":"eg"}))
        );
        let mut decoder = Decoder::new(false, &Value::Null);
        let mut oversize = Bytes::from_static(&[1, 0, 0, 0, 255, 255, 255, 255]);
        assert!(decoder.decode(&mut oversize).is_err());
    }
}
