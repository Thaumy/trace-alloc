use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{self, Component, Path, PathBuf};

use clap::Parser;
use object::{Object, ObjectSegment, ObjectSymbol};
use serde::ser::SerializeSeq;
use serde::{Serialize, Serializer};
use trace_alloc::dump::{Event, EventStream};

const MAX_IMAGE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Serialize)]
struct Sample {
    count: Count,
    call_chain: Vec<String>,
}

#[derive(Clone, Copy, Serialize)]
struct Count {
    acc_bytes: u64,
    alive_bytes: usize,
    peak_alive_bytes: usize,
    realloc_growth_count: u64,
    realloc_shrink_count: u64,
}

#[derive(Parser)]
#[command(version, about = "Symbolize trace-alloc sample dumps")]
struct Args {
    #[arg(value_name = "DUMP")]
    dump: PathBuf,
}

fn main() -> io::Result<()> {
    let args = Args::parse();

    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(args.dump)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "input must be a regular file",
        ));
    }
    let mut read_error = None;
    let mut bytes = BufReader::new(file)
        .bytes()
        .map_while(|byte| byte.map_err(|error| read_error = Some(error)).ok())
        .fuse();
    let mut symbolizer = Symbolizer {
        modules: Vec::new(),
    };

    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    {
        let mut serializer = serde_json::Serializer::pretty(&mut writer);
        let mut sequence = serializer.serialize_seq(None)?;
        for event in EventStream::new(&mut bytes) {
            match event {
                Ok(Event::LoadELf { rt_addr, path }) => {
                    if let Some(module) = Module::load(rt_addr, &path) {
                        symbolizer.modules.push(module);
                    }
                }
                Ok(Event::Sample {
                    acc_bytes,
                    alive_bytes,
                    peak_alive_bytes,
                    realloc_growth_count,
                    realloc_shrink_count,
                    call_chain,
                }) => {
                    let output = Sample {
                        count: Count {
                            acc_bytes,
                            alive_bytes,
                            peak_alive_bytes,
                            realloc_growth_count,
                            realloc_shrink_count,
                        },
                        call_chain: call_chain
                            .into_iter()
                            .map(|address| symbolizer.symbolize(address))
                            .collect(),
                    };
                    sequence.serialize_element(&output)?;
                }
                Err(range) => {
                    return Err(read_error.unwrap_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("malformed event at bytes {}..{}", range.start, range.end),
                        )
                    }));
                }
            }
        }
        if let Some(error) = read_error {
            return Err(error);
        }
        sequence.end()?;
    }
    writer.write_all(b"\n")?;
    writer.flush()
}

struct Symbolizer {
    modules: Vec<Module>,
}

impl Symbolizer {
    fn symbolize(&self, address: u64) -> String {
        if address == 0 {
            return "<null>".to_string();
        }
        for module in &self.modules {
            if let Some(symbol) = module.resolve(address) {
                return symbol;
            }
        }
        format!("0x{address:x}")
    }
}

struct Module {
    symbols: Vec<(u64, u64, String)>,
    segments: Vec<(u64, u64)>,
    base: u64,
}

impl Module {
    fn load(base: u64, path: &Path) -> Option<Self> {
        let path = path::absolute(path).ok()?;
        if path.components().any(|part| part == Component::ParentDir)
            || path.canonicalize().ok()? != path
        {
            return None;
        }
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return None;
        }
        let object = object::File::parse(&*bytes).ok()?;

        let segments = object
            .segments()
            .map(|segment| (segment.address(), segment.size()))
            .collect::<Vec<_>>();
        let mut symbols = object
            .symbols()
            .filter_map(|symbol| {
                let name = symbol.name().ok()?;
                let address = symbol.address();
                if address == 0 {
                    return None;
                }
                let name = addr2line::demangle_auto(Cow::Borrowed(name), None).into_owned();
                Some((address, symbol.size(), name))
            })
            .collect::<Vec<_>>();
        symbols.sort_by_key(|symbol| symbol.0);

        Some(Self {
            symbols,
            segments,
            base,
        })
    }

    fn resolve(&self, address: u64) -> Option<String> {
        let base = self.base;
        if address < base || !address_in_segments(&self.segments, base, address) {
            return None;
        }

        let rva = address - base;

        lookup_symbol(&self.symbols, rva).map(|(_, _, name)| name.clone())
    }
}

fn lookup_symbol(symbols: &[(u64, u64, String)], address: u64) -> Option<&(u64, u64, String)> {
    let index = match symbols.binary_search_by_key(&address, |symbol| symbol.0) {
        Ok(index) => index,
        Err(0) => return None,
        Err(index) => index - 1,
    };
    let symbol = &symbols[index];
    let end = if symbol.1 == 0 {
        symbols[index + 1..]
            .iter()
            .find(|next| next.0 > symbol.0)?
            .0
    } else {
        symbol.0.saturating_add(symbol.1)
    };
    if address >= end {
        return None;
    }
    Some(symbol)
}

fn address_in_segments(segments: &[(u64, u64)], base: u64, address: u64) -> bool {
    segments.iter().any(|&(vaddr, size)| {
        let start = base.saturating_add(vaddr);
        let end = start.saturating_add(size);
        address >= start && address < end
    })
}
