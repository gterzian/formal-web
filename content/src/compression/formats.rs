//! <https://compression.spec.whatwg.org/>

use brotli::enc::StandardAlloc;
use brotli::enc::encode::{
    BrotliEncoderOperation, BrotliEncoderParameter, BrotliEncoderStateStruct,
};
use brotli::enc::interface::{
    InputPair, InputReferenceMut, PredictionModeContextMap, StaticCommand,
};
use brotli::{BrotliDecompressStream, BrotliResult, BrotliState};
use flate2::{Compress, Compression, Crc, Decompress, FlushCompress, FlushDecompress, Status};

const BUFFER_SIZE: usize = 32 * 1024;

const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03];

const GZIP_FLAG_FHCRC: u8 = 1 << 1;
const GZIP_FLAG_FEXTRA: u8 = 1 << 2;
const GZIP_FLAG_FNAME: u8 = 1 << 3;
const GZIP_FLAG_FCOMMENT: u8 = 1 << 4;
const GZIP_FLAG_RESERVED: u8 = 1 << 5 | 1 << 6 | 1 << 7;

/// <https://compression.spec.whatwg.org/#enumdef-compressionformat>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompressionFormat {
    /// <https://compression.spec.whatwg.org/#dom-compressionformat-brotli>
    Brotli,
    /// <https://compression.spec.whatwg.org/#dom-compressionformat-deflate>
    Deflate,
    /// <https://compression.spec.whatwg.org/#dom-compressionformat-deflate-raw>
    DeflateRaw,
    /// <https://compression.spec.whatwg.org/#dom-compressionformat-gzip>
    Gzip,
}

impl CompressionFormat {
    pub(crate) const IDL_VALUES: [&'static str; 4] = ["brotli", "deflate", "deflate-raw", "gzip"];

    pub(crate) fn from_idl_value(value: &str) -> Option<Self> {
        match value {
            "brotli" => Some(Self::Brotli),
            "deflate" => Some(Self::Deflate),
            "deflate-raw" => Some(Self::DeflateRaw),
            "gzip" => Some(Self::Gzip),
            _ => None,
        }
    }
}

/// <https://compression.spec.whatwg.org/#compression-context>
pub(crate) struct CompressionContext {
    codec: CompressionCodec,
}

enum CompressionCodec {
    Deflate(DeflateCompressor),
    DeflateRaw(DeflateCompressor),
    Gzip(DeflateCompressor),
    Brotli(Box<BrotliCompressor>),
}

impl CompressionContext {
    pub(crate) fn new(format: CompressionFormat) -> Self {
        let codec = match format {
            CompressionFormat::Deflate => CompressionCodec::Deflate(DeflateCompressor::new(true)),
            CompressionFormat::DeflateRaw => {
                CompressionCodec::DeflateRaw(DeflateCompressor::new(false))
            }
            CompressionFormat::Gzip => CompressionCodec::Gzip(DeflateCompressor::new_gzip()),
            CompressionFormat::Brotli => {
                CompressionCodec::Brotli(Box::new(BrotliCompressor::new()))
            }
        };
        Self { codec }
    }

    pub(crate) fn compress(&mut self, input: &[u8], finish: bool) -> Result<Vec<u8>, ()> {
        match &mut self.codec {
            CompressionCodec::Deflate(compressor) => compressor.compress(input, finish),
            CompressionCodec::DeflateRaw(compressor) => compressor.compress(input, finish),
            CompressionCodec::Gzip(compressor) => compressor.compress(input, finish),
            CompressionCodec::Brotli(compressor) => compressor.compress(input, finish),
        }
    }
}

/// <https://compression.spec.whatwg.org/#compression-context>
pub(crate) struct DecompressionContext {
    codec: DecompressionCodec,
}

enum DecompressionCodec {
    Deflate(FlateDecompressor),
    DeflateRaw(FlateDecompressor),
    Gzip(GzipDecompressor),
    Brotli(Box<BrotliDecompressor>),
}

impl DecompressionContext {
    pub(crate) fn new(format: CompressionFormat) -> Self {
        let codec = match format {
            CompressionFormat::Deflate => DecompressionCodec::Deflate(FlateDecompressor::new(true)),
            CompressionFormat::DeflateRaw => {
                DecompressionCodec::DeflateRaw(FlateDecompressor::new(false))
            }
            CompressionFormat::Gzip => DecompressionCodec::Gzip(GzipDecompressor::new()),
            CompressionFormat::Brotli => {
                DecompressionCodec::Brotli(Box::new(BrotliDecompressor::new()))
            }
        };
        Self { codec }
    }

    pub(crate) fn decompress(&mut self, input: &[u8]) -> DecompressionOutcome {
        match &mut self.codec {
            DecompressionCodec::Deflate(decompressor) => decompressor.decompress(input),
            DecompressionCodec::DeflateRaw(decompressor) => decompressor.decompress(input),
            DecompressionCodec::Gzip(decompressor) => decompressor.decompress(input),
            DecompressionCodec::Brotli(decompressor) => decompressor.decompress(input),
        }
    }

    pub(crate) fn finish(&mut self) -> DecompressionOutcome {
        match &mut self.codec {
            DecompressionCodec::Deflate(decompressor) => decompressor.finish(),
            DecompressionCodec::DeflateRaw(decompressor) => decompressor.finish(),
            DecompressionCodec::Gzip(decompressor) => decompressor.finish(),
            DecompressionCodec::Brotli(decompressor) => decompressor.finish(),
        }
    }
}

pub(crate) struct DecompressionOutcome {
    pub(crate) bytes: Vec<u8>,
    pub(crate) failed: bool,
    pub(crate) trailing: bool,
    pub(crate) ended: bool,
}

struct DeflateCompressor {
    compressor: Compress,
    gzip: bool,
    gzip_crc: Crc,
    gzip_isize: u32,
    gzip_header_written: bool,
    finished: bool,
}

impl DeflateCompressor {
    fn new(zlib_header: bool) -> Self {
        Self {
            compressor: Compress::new(Compression::default(), zlib_header),
            gzip: false,
            gzip_crc: Crc::new(),
            gzip_isize: 0,
            gzip_header_written: false,
            finished: false,
        }
    }

    fn new_gzip() -> Self {
        Self {
            compressor: Compress::new(Compression::default(), false),
            gzip: true,
            gzip_crc: Crc::new(),
            gzip_isize: 0,
            gzip_header_written: false,
            finished: false,
        }
    }

    fn compress(&mut self, input: &[u8], finish: bool) -> Result<Vec<u8>, ()> {
        if self.finished {
            return Ok(Vec::new());
        }
        if !finish && input.is_empty() {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        if self.gzip {
            if !self.gzip_header_written {
                self.gzip_header_written = true;
                output.extend_from_slice(&GZIP_HEADER);
            }
            self.gzip_crc.update(input);
            self.gzip_isize = self.gzip_isize.wrapping_add(input.len() as u32);
        }
        let flush = if finish {
            FlushCompress::Finish
        } else {
            FlushCompress::None
        };
        let mut consumed = 0usize;
        loop {
            if output.capacity() - output.len() < BUFFER_SIZE {
                output.reserve(BUFFER_SIZE);
            }
            let available_out = output.capacity() - output.len();
            let before_in = self.compressor.total_in();
            let before_out = self.compressor.total_out();
            let status = self
                .compressor
                .compress_vec(&input[consumed..], &mut output, flush)
                .map_err(|_| ())?;
            let consumed_now = (self.compressor.total_in() - before_in) as usize;
            consumed += consumed_now;
            let produced = (self.compressor.total_out() - before_out) as usize;
            match status {
                Status::StreamEnd => {
                    if self.gzip && finish {
                        output.extend_from_slice(&self.gzip_crc.sum().to_le_bytes());
                        output.extend_from_slice(&self.gzip_isize.to_le_bytes());
                    }
                    self.finished = true;
                    break;
                }
                Status::Ok | Status::BufError => {
                    if finish {
                        if produced == BUFFER_SIZE || produced == available_out {
                            continue;
                        }
                        if consumed_now == 0 && produced == 0 {
                            return Err(());
                        }
                        continue;
                    }
                    if produced == BUFFER_SIZE || produced == available_out {
                        continue;
                    }
                    if consumed < input.len() {
                        if consumed_now == 0 && produced == 0 {
                            return Err(());
                        }
                        continue;
                    }
                    break;
                }
            }
        }
        Ok(output)
    }
}

struct FlateDecompressor {
    inflate: Decompress,
    ended: bool,
}

impl FlateDecompressor {
    fn new(zlib_header: bool) -> Self {
        Self {
            inflate: Decompress::new(zlib_header),
            ended: false,
        }
    }

    fn decompress(&mut self, input: &[u8]) -> DecompressionOutcome {
        if self.ended {
            if input.is_empty() {
                return DecompressionOutcome {
                    bytes: Vec::new(),
                    failed: false,
                    trailing: false,
                    ended: true,
                };
            }
            return DecompressionOutcome {
                bytes: Vec::new(),
                failed: true,
                trailing: false,
                ended: true,
            };
        }
        let mut bytes = Vec::new();
        let mut consumed = 0usize;
        loop {
            let mut buffer = [0u8; BUFFER_SIZE];
            let before_in = self.inflate.total_in();
            let before_out = self.inflate.total_out();
            let status = match self.inflate.decompress(
                &input[consumed..],
                &mut buffer,
                FlushDecompress::None,
            ) {
                Ok(status) => status,
                Err(_) => {
                    return DecompressionOutcome {
                        bytes: Vec::new(),
                        failed: true,
                        trailing: false,
                        ended: false,
                    };
                }
            };
            let consumed_now = (self.inflate.total_in() - before_in) as usize;
            consumed += consumed_now;
            let produced = (self.inflate.total_out() - before_out) as usize;
            bytes.extend_from_slice(&buffer[..produced]);
            match status {
                Status::StreamEnd => {
                    self.ended = true;
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: consumed < input.len(),
                        ended: true,
                    };
                }
                Status::Ok | Status::BufError => {
                    if produced == BUFFER_SIZE {
                        continue;
                    }
                    if consumed < input.len() {
                        if consumed_now == 0 && produced == 0 {
                            return DecompressionOutcome {
                                bytes: Vec::new(),
                                failed: true,
                                trailing: false,
                                ended: false,
                            };
                        }
                        continue;
                    }
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: false,
                        ended: false,
                    };
                }
            }
        }
    }

    fn finish(&mut self) -> DecompressionOutcome {
        if self.ended {
            return DecompressionOutcome {
                bytes: Vec::new(),
                failed: false,
                trailing: false,
                ended: true,
            };
        }
        let mut bytes = Vec::new();
        loop {
            let mut buffer = [0u8; BUFFER_SIZE];
            let before_out = self.inflate.total_out();
            let status = match self
                .inflate
                .decompress(&[], &mut buffer, FlushDecompress::Finish)
            {
                Ok(status) => status,
                Err(_) => {
                    return DecompressionOutcome {
                        bytes,
                        failed: true,
                        trailing: false,
                        ended: false,
                    };
                }
            };
            let produced = (self.inflate.total_out() - before_out) as usize;
            bytes.extend_from_slice(&buffer[..produced]);
            match status {
                Status::StreamEnd => {
                    self.ended = true;
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: false,
                        ended: true,
                    };
                }
                Status::Ok | Status::BufError => {
                    if produced == BUFFER_SIZE {
                        continue;
                    }
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: false,
                        ended: false,
                    };
                }
            }
        }
    }
}

enum GzipHeaderState {
    Fixed,
    ExtraLength { buffer: [u8; 2], length: usize },
    Extra { remaining: usize },
    Filename,
    Comment,
    HeaderCrc { buffer: [u8; 2], length: usize },
    Done,
}

struct GzipHeaderParser {
    fixed: [u8; 10],
    fixed_length: usize,
    flags: u8,
    crc: Option<Crc>,
    state: GzipHeaderState,
}

impl GzipHeaderParser {
    fn new() -> Self {
        Self {
            fixed: [0; 10],
            fixed_length: 0,
            flags: 0,
            crc: None,
            state: GzipHeaderState::Fixed,
        }
    }

    fn is_done(&self) -> bool {
        matches!(self.state, GzipHeaderState::Done)
    }

    fn feed(&mut self, byte: u8) -> Result<(), ()> {
        match &mut self.state {
            GzipHeaderState::Fixed => {
                self.fixed[self.fixed_length] = byte;
                self.fixed_length += 1;
                if self.fixed_length < self.fixed.len() {
                    return Ok(());
                }
                if self.fixed[0] != 0x1f || self.fixed[1] != 0x8b || self.fixed[2] != 8 {
                    return Err(());
                }
                self.flags = self.fixed[3];
                if self.flags & GZIP_FLAG_RESERVED != 0 {
                    return Err(());
                }
                if self.flags & GZIP_FLAG_FHCRC != 0 {
                    let mut crc = Crc::new();
                    crc.update(&self.fixed);
                    self.crc = Some(crc);
                }
                self.advance_after_fixed();
                Ok(())
            }
            GzipHeaderState::ExtraLength { buffer, length } => {
                if let Some(crc) = self.crc.as_mut() {
                    crc.update(&[byte]);
                }
                buffer[*length] = byte;
                *length += 1;
                if *length == 2 {
                    let extra_length = usize::from(u16::from_le_bytes(*buffer));
                    if extra_length == 0 {
                        self.advance_after_extra();
                    } else {
                        self.state = GzipHeaderState::Extra {
                            remaining: extra_length,
                        };
                    }
                }
                Ok(())
            }
            GzipHeaderState::Extra { remaining } => {
                if let Some(crc) = self.crc.as_mut() {
                    crc.update(&[byte]);
                }
                *remaining -= 1;
                if *remaining == 0 {
                    self.advance_after_extra();
                }
                Ok(())
            }
            GzipHeaderState::Filename => {
                if let Some(crc) = self.crc.as_mut() {
                    crc.update(&[byte]);
                }
                if byte == 0 {
                    self.advance_after_filename();
                }
                Ok(())
            }
            GzipHeaderState::Comment => {
                if let Some(crc) = self.crc.as_mut() {
                    crc.update(&[byte]);
                }
                if byte == 0 {
                    self.advance_after_comment();
                }
                Ok(())
            }
            GzipHeaderState::HeaderCrc { buffer, length } => {
                buffer[*length] = byte;
                *length += 1;
                if *length == 2 {
                    let stored = u16::from_le_bytes(*buffer);
                    let computed = self
                        .crc
                        .as_ref()
                        .map(|crc| crc.sum() as u16)
                        .unwrap_or_default();
                    if stored != computed {
                        return Err(());
                    }
                    self.state = GzipHeaderState::Done;
                }
                Ok(())
            }
            GzipHeaderState::Done => Err(()),
        }
    }

    fn advance_after_fixed(&mut self) {
        if self.flags & GZIP_FLAG_FEXTRA != 0 {
            self.state = GzipHeaderState::ExtraLength {
                buffer: [0; 2],
                length: 0,
            };
        } else {
            self.advance_after_extra();
        }
    }

    fn advance_after_extra(&mut self) {
        if self.flags & GZIP_FLAG_FNAME != 0 {
            self.state = GzipHeaderState::Filename;
        } else {
            self.advance_after_filename();
        }
    }

    fn advance_after_filename(&mut self) {
        if self.flags & GZIP_FLAG_FCOMMENT != 0 {
            self.state = GzipHeaderState::Comment;
        } else {
            self.advance_after_comment();
        }
    }

    fn advance_after_comment(&mut self) {
        self.advance_after_header_crc();
    }

    fn advance_after_header_crc(&mut self) {
        if self.flags & GZIP_FLAG_FHCRC != 0 {
            self.state = GzipHeaderState::HeaderCrc {
                buffer: [0; 2],
                length: 0,
            };
        } else {
            self.state = GzipHeaderState::Done;
        }
    }
}

struct GzipDecompressor {
    header: GzipHeaderParser,
    inflate: Decompress,
    deflate_done: bool,
    data_crc: Crc,
    data_isize: u32,
    trailer: [u8; 8],
    trailer_length: usize,
    ended: bool,
}

impl GzipDecompressor {
    fn new() -> Self {
        Self {
            header: GzipHeaderParser::new(),
            inflate: Decompress::new(false),
            deflate_done: false,
            data_crc: Crc::new(),
            data_isize: 0,
            trailer: [0; 8],
            trailer_length: 0,
            ended: false,
        }
    }

    fn decompress(&mut self, input: &[u8]) -> DecompressionOutcome {
        if self.ended {
            if input.is_empty() {
                return DecompressionOutcome {
                    bytes: Vec::new(),
                    failed: false,
                    trailing: false,
                    ended: true,
                };
            }
            return DecompressionOutcome {
                bytes: Vec::new(),
                failed: true,
                trailing: false,
                ended: true,
            };
        }
        let mut bytes = Vec::new();
        let mut index = 0usize;
        while !self.header.is_done() {
            if index >= input.len() {
                return DecompressionOutcome {
                    bytes,
                    failed: false,
                    trailing: false,
                    ended: false,
                };
            }
            if self.header.feed(input[index]).is_err() {
                return DecompressionOutcome {
                    bytes: Vec::new(),
                    failed: true,
                    trailing: false,
                    ended: false,
                };
            }
            index += 1;
        }
        if !self.deflate_done {
            loop {
                let mut buffer = [0u8; BUFFER_SIZE];
                let before_in = self.inflate.total_in();
                let before_out = self.inflate.total_out();
                let status = match self.inflate.decompress(
                    &input[index..],
                    &mut buffer,
                    FlushDecompress::None,
                ) {
                    Ok(status) => status,
                    Err(_) => {
                        return DecompressionOutcome {
                            bytes: Vec::new(),
                            failed: true,
                            trailing: false,
                            ended: false,
                        };
                    }
                };
                let consumed = (self.inflate.total_in() - before_in) as usize;
                index += consumed;
                let produced = (self.inflate.total_out() - before_out) as usize;
                if produced > 0 {
                    let decoded = &buffer[..produced];
                    bytes.extend_from_slice(decoded);
                    self.data_crc.update(decoded);
                    self.data_isize = self.data_isize.wrapping_add(produced as u32);
                }
                match status {
                    Status::StreamEnd => {
                        self.deflate_done = true;
                        break;
                    }
                    Status::Ok | Status::BufError => {
                        if produced == BUFFER_SIZE {
                            continue;
                        }
                        if index < input.len() {
                            if consumed == 0 && produced == 0 {
                                return DecompressionOutcome {
                                    bytes: Vec::new(),
                                    failed: true,
                                    trailing: false,
                                    ended: false,
                                };
                            }
                            continue;
                        }
                        return DecompressionOutcome {
                            bytes,
                            failed: false,
                            trailing: false,
                            ended: false,
                        };
                    }
                }
            }
        }
        while self.trailer_length < self.trailer.len() && index < input.len() {
            self.trailer[self.trailer_length] = input[index];
            self.trailer_length += 1;
            index += 1;
        }
        if self.trailer_length == self.trailer.len() {
            let expected_crc = u32::from_le_bytes([
                self.trailer[0],
                self.trailer[1],
                self.trailer[2],
                self.trailer[3],
            ]);
            let expected_isize = u32::from_le_bytes([
                self.trailer[4],
                self.trailer[5],
                self.trailer[6],
                self.trailer[7],
            ]);
            if expected_crc != self.data_crc.sum() || expected_isize != self.data_isize {
                return DecompressionOutcome {
                    bytes: Vec::new(),
                    failed: true,
                    trailing: false,
                    ended: false,
                };
            }
            self.ended = true;
            return DecompressionOutcome {
                bytes,
                failed: false,
                trailing: index < input.len(),
                ended: true,
            };
        }
        DecompressionOutcome {
            bytes,
            failed: false,
            trailing: false,
            ended: false,
        }
    }

    fn finish(&mut self) -> DecompressionOutcome {
        if self.ended {
            return DecompressionOutcome {
                bytes: Vec::new(),
                failed: false,
                trailing: false,
                ended: true,
            };
        }
        let mut bytes = Vec::new();
        if !self.deflate_done && self.header.is_done() {
            loop {
                let mut buffer = [0u8; BUFFER_SIZE];
                let before_out = self.inflate.total_out();
                let status =
                    match self
                        .inflate
                        .decompress(&[], &mut buffer, FlushDecompress::Finish)
                    {
                        Ok(status) => status,
                        Err(_) => {
                            return DecompressionOutcome {
                                bytes,
                                failed: true,
                                trailing: false,
                                ended: false,
                            };
                        }
                    };
                let produced = (self.inflate.total_out() - before_out) as usize;
                if produced > 0 {
                    let decoded = &buffer[..produced];
                    bytes.extend_from_slice(decoded);
                    self.data_crc.update(decoded);
                    self.data_isize = self.data_isize.wrapping_add(produced as u32);
                }
                match status {
                    Status::StreamEnd => {
                        self.deflate_done = true;
                        break;
                    }
                    Status::Ok | Status::BufError => {
                        if produced == BUFFER_SIZE {
                            continue;
                        }
                        break;
                    }
                }
            }
        }
        DecompressionOutcome {
            bytes,
            failed: false,
            trailing: false,
            ended: self.ended,
        }
    }
}

struct BrotliCompressor {
    state: BrotliEncoderStateStruct<StandardAlloc>,
    total_out: Option<usize>,
    finished: bool,
}

impl BrotliCompressor {
    fn new() -> Self {
        let mut state = BrotliEncoderStateStruct::new(StandardAlloc::default());
        state.set_parameter(BrotliEncoderParameter::BROTLI_PARAM_QUALITY, 5);
        state.set_parameter(BrotliEncoderParameter::BROTLI_PARAM_LGWIN, 22);
        Self {
            state,
            total_out: Some(0),
            finished: false,
        }
    }

    fn compress(&mut self, input: &[u8], finish: bool) -> Result<Vec<u8>, ()> {
        if self.finished {
            return Ok(Vec::new());
        }
        if !finish && input.is_empty() {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        let mut nop_callback = |_: &mut PredictionModeContextMap<InputReferenceMut>,
                                _: &mut [StaticCommand],
                                _: InputPair,
                                _: &mut StandardAlloc| {};
        if finish {
            loop {
                let mut output_buffer = [0u8; BUFFER_SIZE];
                let mut available_in = 0usize;
                let mut input_offset = 0usize;
                let mut available_out = output_buffer.len();
                let mut output_offset = 0usize;
                let ok = self.state.compress_stream(
                    BrotliEncoderOperation::BROTLI_OPERATION_FINISH,
                    &mut available_in,
                    &[],
                    &mut input_offset,
                    &mut available_out,
                    &mut output_buffer,
                    &mut output_offset,
                    &mut self.total_out,
                    &mut nop_callback,
                );
                if !ok {
                    return Err(());
                }
                output.extend_from_slice(&output_buffer[..output_offset]);
                if self.state.is_finished() {
                    self.finished = true;
                    break;
                }
                if output_offset == 0 && !self.state.has_more_output() {
                    return Err(());
                }
            }
        } else {
            let mut available_in = input.len();
            let mut input_offset = 0usize;
            while available_in != 0 {
                let mut output_buffer = [0u8; BUFFER_SIZE];
                let mut available_out = output_buffer.len();
                let mut output_offset = 0usize;
                let ok = self.state.compress_stream(
                    BrotliEncoderOperation::BROTLI_OPERATION_PROCESS,
                    &mut available_in,
                    input,
                    &mut input_offset,
                    &mut available_out,
                    &mut output_buffer,
                    &mut output_offset,
                    &mut self.total_out,
                    &mut nop_callback,
                );
                if !ok {
                    return Err(());
                }
                output.extend_from_slice(&output_buffer[..output_offset]);
            }
        }
        Ok(output)
    }
}

struct BrotliDecompressor {
    state: BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>,
    total_out: usize,
    ended: bool,
}

impl BrotliDecompressor {
    fn new() -> Self {
        Self {
            state: BrotliState::new_strict(
                StandardAlloc::default(),
                StandardAlloc::default(),
                StandardAlloc::default(),
            ),
            total_out: 0,
            ended: false,
        }
    }

    fn decompress(&mut self, input: &[u8]) -> DecompressionOutcome {
        if self.ended {
            if input.is_empty() {
                return DecompressionOutcome {
                    bytes: Vec::new(),
                    failed: false,
                    trailing: false,
                    ended: true,
                };
            }
            return DecompressionOutcome {
                bytes: Vec::new(),
                failed: true,
                trailing: false,
                ended: true,
            };
        }
        let mut bytes = Vec::new();
        let mut available_in = input.len();
        let mut input_offset = 0usize;
        loop {
            let mut output_buffer = [0u8; BUFFER_SIZE];
            let mut available_out = output_buffer.len();
            let mut output_offset = 0usize;
            let result = BrotliDecompressStream(
                &mut available_in,
                &mut input_offset,
                input,
                &mut available_out,
                &mut output_offset,
                &mut output_buffer,
                &mut self.total_out,
                &mut self.state,
            );
            bytes.extend_from_slice(&output_buffer[..output_offset]);
            match result {
                BrotliResult::ResultSuccess => {
                    self.ended = true;
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: input_offset < input.len(),
                        ended: true,
                    };
                }
                BrotliResult::ResultFailure => {
                    return DecompressionOutcome {
                        bytes: Vec::new(),
                        failed: true,
                        trailing: false,
                        ended: false,
                    };
                }
                BrotliResult::NeedsMoreOutput => continue,
                BrotliResult::NeedsMoreInput => {
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: false,
                        ended: false,
                    };
                }
            }
        }
    }

    fn finish(&mut self) -> DecompressionOutcome {
        if self.ended {
            return DecompressionOutcome {
                bytes: Vec::new(),
                failed: false,
                trailing: false,
                ended: true,
            };
        }
        let mut bytes = Vec::new();
        loop {
            let mut output_buffer = [0u8; BUFFER_SIZE];
            let mut available_in = 0usize;
            let mut input_offset = 0usize;
            let mut available_out = output_buffer.len();
            let mut output_offset = 0usize;
            let result = BrotliDecompressStream(
                &mut available_in,
                &mut input_offset,
                &[],
                &mut available_out,
                &mut output_offset,
                &mut output_buffer,
                &mut self.total_out,
                &mut self.state,
            );
            bytes.extend_from_slice(&output_buffer[..output_offset]);
            match result {
                BrotliResult::ResultSuccess => {
                    self.ended = true;
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: false,
                        ended: true,
                    };
                }
                BrotliResult::ResultFailure => {
                    return DecompressionOutcome {
                        bytes,
                        failed: true,
                        trailing: false,
                        ended: false,
                    };
                }
                BrotliResult::NeedsMoreOutput => continue,
                BrotliResult::NeedsMoreInput => {
                    return DecompressionOutcome {
                        bytes,
                        failed: false,
                        trailing: false,
                        ended: false,
                    };
                }
            }
        }
    }
}
