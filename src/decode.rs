//! Stream content codings in reverse application order. Wire length and
//! decoded length are separate. Neither an error nor early EOF publishes a file.
use crate::{LoadError, transport::Body};
use bytes::Bytes;
use flate2::{Decompress, FlushDecompress, Status, bufread::MultiGzDecoder};
use http::{
    HeaderMap, StatusCode,
    header::{CONTENT_ENCODING, CONTENT_LENGTH},
};
use ruzstd::decoding::{
    FrameDecoder,
    errors::{FrameDecoderError, ReadFrameHeaderError},
};
use std::io::{self, BufRead, BufReader, Read};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinHandle,
};

pub(crate) const ACCEPT: &str = "gzip, deflate, br, zstd";
const BLOCK: usize = 32 * 1024;
const MAX_LAYERS: usize = 4;
static SLOTS: Semaphore = Semaphore::const_new(8);

#[derive(Debug, PartialEq)]
enum Coding {
    Gzip,
    Deflate,
    Brotli,
    Zstd,
}

fn codings(h: &HeaderMap) -> Result<Vec<Coding>, LoadError> {
    let mut layers = Vec::new();
    for value in h.get_all(CONTENT_ENCODING) {
        for item in value.to_str().map_err(|_| LoadError::Encoding)?.split(',') {
            let coding = match item.trim().to_ascii_lowercase().as_str() {
                "" | "identity" => continue,
                "gzip" | "x-gzip" => Coding::Gzip,
                "deflate" => Coding::Deflate,
                "br" => Coding::Brotli,
                "zstd" => Coding::Zstd,
                _ => return Err(LoadError::Encoding),
            };
            if layers.len() >= MAX_LAYERS {
                return Err(LoadError::Encoding);
            }
            layers.push(coding);
        }
    }
    layers.reverse();
    Ok(layers)
}

fn bad(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}
type Source = Box<dyn Read>;

// Read exactly two bytes even when they arrive in separate network chunks.
// Standard HTTP deflate has a zlib header. Some older servers send raw DEFLATE.
fn deflate(mut src: Source) -> io::Result<Source> {
    let mut prefix = [0; 2];
    src.read_exact(&mut prefix)?;
    let zlib =
        prefix[0] & 15 == 8 && prefix[0] >> 4 <= 7 && u16::from_be_bytes(prefix).is_multiple_of(31);
    Ok(Box::new(Inflate {
        src: BufReader::new(io::Cursor::new(prefix).chain(src)),
        state: Decompress::new(zlib),
        done: false,
    }))
}

struct Inflate<R> {
    src: R,
    state: Decompress,
    done: bool,
}
impl<R: BufRead> Read for Inflate<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let input = self.src.fill_buf()?;
            if self.done {
                return if input.is_empty() {
                    Ok(0)
                } else {
                    Err(bad("trailing deflate data"))
                };
            }
            let before = (self.state.total_in(), self.state.total_out());
            let flush = if input.is_empty() {
                FlushDecompress::Finish
            } else {
                FlushDecompress::None
            };
            let status = self
                .state
                .decompress(input, out, flush)
                .map_err(|_| bad("invalid deflate data"))?;
            let used = (self.state.total_in() - before.0) as usize;
            let produced = (self.state.total_out() - before.1) as usize;
            self.src.consume(used);
            self.done = status == Status::StreamEnd;
            if produced > 0 {
                return Ok(produced);
            }
            if !self.done && used == 0 {
                return Err(bad("incomplete deflate stream"));
            }
        }
    }
}

struct Brotli(brotli_decompressor::Decompressor<Source>);
impl Read for Brotli {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(out)?;
        if n == 0 && !out.is_empty() && self.0.get_mut().read(&mut [0])? != 0 {
            return Err(bad("trailing Brotli data"));
        }
        Ok(n)
    }
}

// Decode one frame at a time, verifying the advertised size and checksum.
// BufReader preserves bytes read ahead for the following frame.
struct Zstd {
    src: BufReader<Source>,
    frame: Option<FrameDecoder>,
    total: u64,
    seen: bool,
}
impl Read for Zstd {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(frame) = &mut self.frame {
                while frame.can_collect() == 0 && !frame.is_finished() {
                    frame
                        .decode_blocks(
                            &mut self.src,
                            ruzstd::decoding::BlockDecodingStrategy::UptoBlocks(1),
                        )
                        .map_err(io::Error::other)?;
                }
                let n = frame.read(out)?;
                self.total += n as u64;
                if n > 0 {
                    return Ok(n);
                }
                if !frame.is_finished()
                    || (frame.content_size() != 0 && frame.content_size() != self.total)
                {
                    return Err(bad("wrong Zstandard frame size"));
                }
                if let Some(checksum) = frame.get_checksum_from_data()
                    && frame.get_calculated_checksum() != Some(checksum)
                {
                    return Err(bad("Zstandard checksum mismatch"));
                }
                self.frame = None;
            }
            if self.src.fill_buf()?.is_empty() {
                return if self.seen {
                    Ok(0)
                } else {
                    Err(bad("missing Zstandard frame"))
                };
            }
            let mut frame = FrameDecoder::new();
            frame.set_max_window_size(8 * 1024 * 1024);
            match frame.init(&mut self.src) {
                Ok(()) => {
                    self.total = 0;
                    self.frame = Some(frame);
                }
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let n = io::copy(&mut self.src.by_ref().take(length as u64), &mut io::sink())?;
                    if n != length as u64 {
                        return Err(bad("truncated skippable frame"));
                    }
                }
                Err(e) => return Err(io::Error::other(e)),
            }
            self.seen = true;
        }
    }
}

fn stack(mut input: Source, layers: Vec<Coding>) -> io::Result<Source> {
    for coding in layers {
        input = match coding {
            Coding::Gzip => Box::new(MultiGzDecoder::new(BufReader::new(input))),
            Coding::Brotli => {
                Box::new(Brotli(brotli_decompressor::Decompressor::new(input, 16384)))
            }
            Coding::Deflate => deflate(input)?,
            Coding::Zstd => Box::new(Zstd {
                src: BufReader::new(input),
                frame: None,
                total: 0,
                seen: false,
            }),
        };
    }
    Ok(input)
}

struct Input {
    rx: mpsc::Receiver<Bytes>,
    pending: Bytes,
}
impl Read for Input {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pending.is_empty() {
            let Some(next) = self.rx.blocking_recv() else {
                return Ok(0);
            };
            self.pending = next;
        }
        let n = out.len().min(self.pending.len());
        out[..n].copy_from_slice(&self.pending.split_to(n));
        Ok(n)
    }
}

pub(crate) enum Stream {
    Plain(Body),
    Decoded(Pipeline),
}

// Bounded channels apply backpressure in both directions. Abort the network
// producer even if a caller cancels the download while the server is stalled.
pub(crate) struct Pipeline {
    pump: JoinHandle<Result<(), LoadError>>,
    worker: JoinHandle<io::Result<()>>,
    output: mpsc::Receiver<Bytes>,
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        self.pump.abort();
        self.worker.abort();
    }
}

impl Stream {
    pub(crate) async fn open(
        mut body: Body,
        headers: &mut HeaderMap,
        length: &mut Option<u64>,
        status: StatusCode,
    ) -> Result<Self, LoadError> {
        if matches!(
            status,
            StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED | StatusCode::RESET_CONTENT
        ) || *length == Some(0)
        {
            return Ok(Self::Plain(body));
        }
        let layers = codings(headers)?;
        if layers.is_empty() {
            return Ok(Self::Plain(body));
        }
        let wire_length = length.take();
        headers.remove(CONTENT_ENCODING);
        headers.remove(CONTENT_LENGTH);
        let permit = SLOTS.acquire().await.map_err(|_| LoadError::Encoding)?;
        let (input, rx) = mpsc::channel(2);
        let (tx, output) = mpsc::channel(2);
        let pump = tokio::spawn(async move {
            let mut wire = 0u64;
            while let Some(chunk) = body.chunk().await? {
                wire = wire
                    .checked_add(chunk.len() as u64)
                    .ok_or(LoadError::InvalidLength)?;
                if wire_length.is_some_and(|n| wire > n) {
                    return Err(LoadError::InvalidLength);
                }
                if input.send(chunk).await.is_err() {
                    return Err(LoadError::Encoding);
                }
            }
            if wire_length.is_some_and(|n| wire != n) {
                return Err(LoadError::InvalidLength);
            }
            Ok(())
        });
        let worker = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut stream = stack(
                Box::new(Input {
                    rx,
                    pending: Bytes::new(),
                }),
                layers,
            )?;
            let mut buf = vec![0; BLOCK];
            loop {
                let n = stream.read(&mut buf)?;
                if n == 0 || tx.blocking_send(Bytes::copy_from_slice(&buf[..n])).is_err() {
                    return Ok(());
                }
            }
        });
        Ok(Self::Decoded(Pipeline {
            pump,
            worker,
            output,
        }))
    }

    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, LoadError> {
        match self {
            Self::Plain(b) => b.chunk().await,
            Self::Decoded(p) => {
                if let Some(chunk) = p.output.recv().await {
                    return Ok(Some(chunk));
                }
                (&mut p.worker)
                    .await
                    .map_err(|_| LoadError::Encoding)?
                    .map_err(LoadError::Decode)?;
                (&mut p.pump).await.map_err(|_| LoadError::Encoding)??;
                Ok(None)
            }
        }
    }
}
